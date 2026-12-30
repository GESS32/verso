//! When the queued and the running work is expected to start and end.
//!
//! How long a run takes comes from earlier runs of its tool, those with the most similar settings, and from the size of
//! its files where that tells. When it starts comes from playing the queue through in virtual time by the rules of `schedule`: the lanes, the engine that runs first, the
//! turn, the starts of engines. The steps a pipeline has not started join in as if they were queued when the ones
//! before them end. Nothing is stored; the result is shared until the database changes.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value};
use tokio::sync::watch;
use tokio::time::Instant;
use verso_api::manifest::{FieldType, Manifest, file_values};
use verso_api::{EngineState, Estimate};

use crate::db::{self, PastRun, Unfinished};
use crate::executor::{CPU_SLOTS, LIGHT_SLOTS};
use crate::i18n::{Part, Parts};
use crate::pipeline::{self, Wait};
use crate::schedule::{self, Lane};
use crate::{App, station, tools};

/// How many of the most similar runs the usual time is taken from.
const SIMILAR: usize = 20;
/// With fewer of them the size of the files is not looked at: any few points lie near some line.
const SIZED: usize = 4;
/// Without changes in the database the forecast still moves: a run takes longer than expected.
const FRESH: Duration = Duration::from_secs(1);
/// The engines change through the queue, which reads the station by itself; an older reading does for the rest.
const STATION_FRESH: Duration = Duration::from_secs(60);

#[derive(Debug, Default)]
pub struct Forecast {
    /// By the id of a run, a batch or a pipeline.
    estimates: HashMap<String, Estimate>,
}

impl Forecast {
    pub fn of(&self, id: &str) -> Option<Estimate> {
        self.estimates.get(id).cloned()
    }
}

/// The latest forecast, with what tells of a change since.
#[derive(Default)]
pub struct Shared(tokio::sync::Mutex<Option<Latest>>);

type Latest = (watch::Receiver<()>, Instant, Arc<Forecast>);

/// What the executor tells of the GPU's lane, beside what the database and the station say.
#[derive(Debug, Clone, Default)]
pub struct Gpu {
    /// Since when its runs go without a pause or a switch.
    pub turn: Option<Instant>,
    /// The engine being started, and since when.
    pub starting: Option<(String, Instant)>,
}

/// Put the estimates into an answer. One about finished work costs nothing.
pub async fn fill(app: &App, answer: &mut impl Parts) {
    let mut open = false;
    answer.parts(&mut |part| {
        open |= match part {
            Part::Run(run) => !run.status.is_final(),
            Part::Batch(batch) => !batch.status.is_settled(),
            Part::Pipeline(pipeline) => pipeline.finished_at.is_none(),
        }
    });
    if !open {
        return;
    }
    let forecast = current(app).await;
    answer.parts(&mut |part| match part {
        Part::Run(run) if !run.status.is_final() => run.estimate = forecast.of(&run.run_id),
        Part::Batch(batch) => batch.estimate = forecast.of(&batch.batch_id),
        Part::Pipeline(pipeline) => pipeline.estimate = forecast.of(&pipeline.pipeline_id),
        Part::Run(_) => {}
    });
}

pub async fn current(app: &App) -> Arc<Forecast> {
    let mut last = app.forecast.0.lock().await;
    // The signal of a change follows its answer: after this turn on the database thread it has been given.
    let _ = app.db.call(|_| Ok(())).await;
    if let Some((changes, at, forecast)) = &*last
        && at.elapsed() < FRESH
        && !changes.has_changed().unwrap_or(true)
    {
        return forecast.clone();
    }
    let changes = app.db.changes();
    let forecast = read(app).await.unwrap_or_else(|e| {
        eprintln!("cannot estimate the queue: {e}");
        Forecast::default()
    });
    let forecast = Arc::new(forecast);
    *last = Some((changes, Instant::now(), forecast.clone()));
    forecast
}

/// What of an input may tell how long the tool takes: numbers, switches, choices and which files are given. A text says
/// little by its content, and a null is a value that is not known yet.
fn shape(manifest: &Manifest, input: &Map<String, Value>) -> Map<String, Value> {
    let of = |f: &verso_api::manifest::Field| {
        let given = input.get(&f.name);
        let value = match f.kind {
            FieldType::File | FieldType::Files => given.map(|_| Value::Bool(true)),
            FieldType::Integer | FieldType::Number | FieldType::Boolean => given.or(f.default.as_ref()).cloned(),
            FieldType::String if f.options.is_some() => given.or(f.default.as_ref()).cloned(),
            FieldType::String | FieldType::Path => None,
        };
        value.filter(|v| !v.is_null()).map(|v| (f.name.clone(), v))
    };
    manifest.input.iter().filter_map(of).collect()
}

/// What a run is compared with others by.
#[derive(Debug, Default)]
struct Likeness {
    shape: Map<String, Value>,
    /// Of its files together; `None` without files or if one is not made yet.
    bytes: Option<i64>,
    /// Whether it works on the GPU: with a setting that says so, the same task takes many times longer without.
    gpu: bool,
}

/// The file a value of an input names.
fn file_id(value: &Value) -> Option<&str> {
    value["upload_id"].as_str().or_else(|| value["artifact_id"].as_str())
}

/// The runs of a tool that succeeded, the latest first, and whether those that do not say it worked on the GPU.
struct Past(Vec<PastRun>, bool);

impl Past {
    /// The median of the most similar runs that took longer than `beyond`, each as if its files were of this size.
    fn usual(&self, like: &Likeness, beyond: i64) -> Option<i64> {
        let same = |given: Option<&Value>, wanted: &Value| match (given, wanted) {
            (Some(Value::Object(_) | Value::Array(_)), Value::Bool(true)) => true,
            (Some(a), b) => a == b || a.as_f64().is_some_and(|a| Some(a) == b.as_f64()),
            (None, _) => false,
        };
        let alike = |run: &PastRun| like.shape.iter().filter(|(k, v)| same(run.input.get(*k), v)).count();
        let scored: Vec<_> = {
            let same_place = self.0.iter().filter(|run| run.gpu.unwrap_or(self.1) == like.gpu);
            same_place.map(|run| (alike(run), run)).collect()
        };
        let best = scored.iter().map(|(score, _)| *score).max()?;
        let similar: Vec<_> =
            scored.iter().filter(|(score, _)| *score == best).take(SIMILAR).map(|(_, r)| *r).collect();
        let sized = like.bytes.and_then(|bytes| by_size(&similar, bytes));
        let times = sized.unwrap_or_else(|| similar.iter().map(|r| r.ms as f64).collect());
        median(times.into_iter().filter(|ms| *ms > beyond as f64).collect()).map(|ms| ms.round() as i64)
    }
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    values.sort_unstable_by(f64::total_cmp);
    let half = values.len() / 2;
    match values.len() {
        0 => None,
        n if n % 2 == 1 => Some(values[half]),
        _ => Some((values[half - 1] + values[half]) / 2.0),
    }
}

/// How long each of these runs would have taken with files of `bytes`; `None` where the size does not explain the
/// times. A line through the medians (Theil-Sen): one run with a cold cache does not turn it.
fn by_size(runs: &[&PastRun], bytes: i64) -> Option<Vec<f64>> {
    let points: Vec<_> = runs.iter().filter_map(|r| Some((r.bytes.filter(|b| *b > 0)? as f64, r.ms as f64))).collect();
    if points.len() < SIZED {
        return None;
    }
    let pairs = points.iter().enumerate().flat_map(|(i, a)| points[i + 1..].iter().map(move |b| (a, b)));
    // Sizes that hardly differ would say more of chance than of the size.
    let apart = pairs.filter(|(a, b)| a.0.max(b.0) >= 1.5 * a.0.min(b.0));
    let slope = median(apart.map(|(a, b)| (b.1 - a.1) / (b.0 - a.0)).collect()).filter(|slope| *slope > 0.0)?;
    let base = median(points.iter().map(|(size, ms)| ms - slope * size).collect())?;
    let away = |of: &dyn Fn(f64) -> f64| median(points.iter().map(|(size, ms)| (ms - of(*size)).abs()).collect());
    let middle = median(points.iter().map(|(_, ms)| *ms).collect())?;
    if away(&|size| base + slope * size)? > away(&|_| middle)? / 2.0 {
        return None;
    }
    let bytes = bytes as f64;
    // Below zero at no size: then the time goes with the size alone.
    let moved = |(size, ms): &(f64, f64)| if base < 0.0 { ms * bytes / size } else { ms + slope * (bytes - size) };
    Some(points.iter().map(moved).map(|ms| ms.max(0.0)).collect())
}

/// One run or step to play through.
#[derive(Debug, Clone)]
struct Job {
    /// With the station's own id of the engine.
    lane: Lane,
    /// How long it goes from its start, of a running one from now.
    ms: i64,
    /// `ms` is all it takes, not the least.
    sure: bool,
    /// Not before this time.
    ready: i64,
    running: bool,
    /// It waits for the user or the station: nobody knows when it starts.
    held: bool,
    switch: bool,
    after: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Slot {
    start: i64,
    end: i64,
    sure_start: bool,
    sure_end: bool,
}

/// The GPU's lane at the beginning, with times in milliseconds.
#[derive(Default)]
struct Lanes {
    /// The engines that run.
    engines: HashSet<String>,
    /// The engine being started, and when it is up.
    starting: Option<(String, i64)>,
    turn: Option<i64>,
    /// The longest turn, zero for none.
    limit: i64,
    /// How long the start of an engine takes, where known.
    starts: HashMap<String, i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Event {
    Ended(usize),
    EngineUp,
    Ready(usize),
}

/// The jobs beside the GPU: so many at once, the first come first.
struct Beside {
    free: usize,
    queue: VecDeque<usize>,
    /// Something before took a time nobody knows, so every start from then on is the earliest possible.
    doubt: bool,
}

/// Play the jobs through from `now`; `None` for one that waits for something nobody knows. The order of the queue is
/// the order of `jobs`.
fn play(jobs: &[Job], mut gpu: Lanes, now: i64) -> Vec<Option<Slot>> {
    let mut slots: Vec<Option<Slot>> = vec![None; jobs.len()];
    let mut left: Vec<usize> = jobs.iter().map(|j| j.after.len()).collect();
    let mut sure = vec![true; jobs.len()];
    let mut next: Vec<Vec<usize>> = vec![vec![]; jobs.len()];
    let mut events = BinaryHeap::new();
    let mut beside = [LIGHT_SLOTS, CPU_SLOTS].map(|free| Beside { free, queue: VecDeque::new(), doubt: false });
    let of = |lane: &Lane| usize::from(*lane == Lane::Cpu);
    // The runs that wait for the GPU by engine, each with its place in the queue.
    let mut waiting: HashMap<Option<&str>, VecDeque<(usize, usize)>> = HashMap::new();
    let (mut taken, mut doubt, mut order) = (false, false, 0);
    for (i, job) in jobs.iter().enumerate() {
        job.after.iter().for_each(|&before| next[before].push(i));
        if job.running {
            slots[i] = Some(Slot { start: now, end: now + job.ms, sure_start: true, sure_end: job.sure });
            events.push(Reverse((now + job.ms, Event::Ended(i))));
            match &job.lane {
                Lane::Gpu(engine) => {
                    (taken, doubt) = (true, !job.sure);
                    gpu.engines.extend(engine.clone());
                }
                lane => {
                    let lane = &mut beside[of(lane)];
                    lane.free = lane.free.saturating_sub(1);
                    lane.doubt |= !job.sure;
                }
            }
        } else if job.after.is_empty() && !job.held {
            events.push(Reverse((job.ready.max(now), Event::Ready(i))));
        }
    }
    if let Some((_, up)) = gpu.starting.as_ref().filter(|_| !taken) {
        taken = true;
        events.push(Reverse((*up, Event::EngineUp)));
    }
    while let Some(Reverse((t, mut event))) = events.pop() {
        // All that happens at this time comes before anything starts.
        loop {
            match event {
                Event::Ended(i) => {
                    match &jobs[i].lane {
                        Lane::Gpu(_) => taken = false,
                        lane => beside[of(lane)].free += 1,
                    }
                    for &after in &next[i] {
                        left[after] -= 1;
                        sure[after] &= slots[i].is_some_and(|s| s.sure_end);
                        if left[after] == 0 && !jobs[after].held {
                            events.push(Reverse((jobs[after].ready.max(t), Event::Ready(after))));
                        }
                    }
                }
                Event::EngineUp => {
                    taken = false;
                    gpu.engines = gpu.starting.take().map(|(engine, _)| engine).into_iter().collect();
                }
                Event::Ready(i) => {
                    order += 1;
                    match &jobs[i].lane {
                        Lane::Gpu(engine) => waiting.entry(engine.as_deref()).or_default().push_back((order, i)),
                        lane => beside[of(lane)].queue.push_back(i),
                    }
                }
            }
            match events.peek() {
                Some(Reverse((at, _))) if *at == t => event = events.pop().map_or(event, |Reverse((_, e))| e),
                _ => break,
            }
        }
        let mut start = |i: usize, doubt: &mut bool| {
            let (job, end) = (&jobs[i], t.saturating_add(jobs[i].ms));
            let sure_start = sure[i] && !*doubt;
            *doubt |= !job.sure;
            slots[i] = Some(Slot { start: t, end, sure_start, sure_end: sure_start && job.sure });
            events.push(Reverse((end, Event::Ended(i))));
        };
        for lane in &mut beside {
            while lane.free > 0
                && let Some(i) = lane.queue.pop_front()
            {
                lane.free -= 1;
                start(i, &mut lane.doubt);
            }
        }
        if taken {
            continue;
        }
        let runs = |engine: &Option<&str>| engine.is_none_or(|e| gpu.engines.contains(e));
        let first = |own: bool| {
            let queues = waiting.iter().filter(|(engine, _)| runs(engine) == own);
            queues.filter_map(|(engine, queue)| Some((*queue.front()?, *engine))).min()
        };
        let (own, other) = (first(true), first(false));
        let over = gpu.limit > 0 && gpu.turn.is_some_and(|turn| t - turn >= gpu.limit);
        match (own, other) {
            (Some(((_, i), engine)), other) if !(over && other.is_some()) => {
                waiting.get_mut(&engine).map(VecDeque::pop_front);
                taken = true;
                gpu.turn.get_or_insert(t);
                start(i, &mut doubt);
            }
            (_, Some(((_, i), Some(engine)))) => {
                let known = gpu.starts.get(engine);
                // Without the consent the start may be refused.
                doubt |= known.is_none() || !(jobs[i].switch || gpu.engines.is_empty());
                (taken, gpu.turn) = (true, None);
                gpu.starting = Some((engine.to_owned(), t));
                events.push(Reverse((t.saturating_add(known.copied().unwrap_or(0)), Event::EngineUp)));
            }
            _ => gpu.turn = None,
        }
    }
    slots
}

/// The estimate of a run, or of a batch or a pipeline as a whole, from its jobs.
struct Whole<'a> {
    /// How long each takes by itself, if known.
    seconds: Vec<Option<i64>>,
    slots: Vec<Option<&'a Slot>>,
    open: bool,
}

impl Whole<'_> {
    fn estimate(&self, now: i64) -> Option<Estimate> {
        let known: Vec<_> = self.seconds.iter().flatten().collect();
        let seconds = (!known.is_empty()).then(|| known.iter().copied().sum::<i64>());
        let slots: Option<Vec<_>> = self.slots.iter().copied().collect();
        let end = slots.and_then(|slots| slots.iter().map(|s| s.end).max()).filter(|_| seconds.is_some());
        let at_least =
            self.open || known.len() < self.seconds.len() || self.slots.iter().flatten().any(|s| !s.sure_end);
        made(seconds, None, end, at_least, now)
    }
}

/// `None` if it says nothing: "not before now" is no news.
fn made(ms: Option<i64>, start: Option<i64>, end: Option<i64>, at_least: bool, now: i64) -> Option<Estimate> {
    let time = |at: Option<i64>| at.filter(|at| !at_least || *at > now + 1000).map(whole_second);
    let estimate = Estimate {
        seconds: ms.map(|ms| (ms.max(0) as u64).div_ceil(1000)),
        starts_at: time(start),
        finishes_at: time(end),
        at_least,
    };
    let says = estimate.seconds.is_some() || estimate.starts_at.is_some() || estimate.finishes_at.is_some();
    says.then_some(estimate)
}

fn whole_second(ms: i64) -> String {
    db::rfc3339((ms + 500).div_euclid(1000) * 1000)
}

/// A tool as the forecast needs it.
struct Known {
    manifest: Option<Manifest>,
    lane: Lane,
    past: Past,
}

impl Known {
    fn likeness(&self, input: &Map<String, Value>, bytes: Option<i64>, lane: &Lane) -> Likeness {
        let shape = self.manifest.as_ref().map(|m| shape(m, input)).unwrap_or_default();
        Likeness { shape, bytes, gpu: matches!(lane, Lane::Gpu(_)) }
    }

    /// The size of the files in this input together, if all are known.
    fn bytes(&self, input: &Map<String, Value>, sizes: &HashMap<String, i64>) -> Option<i64> {
        let files = self.manifest.iter().flat_map(|m| &m.input).filter(|f| f.kind.is_file());
        let given = files.filter_map(|f| input.get(&f.name)).flat_map(file_values);
        let sizes: Vec<_> = given.map(|file| sizes.get(file_id(file)?).copied()).collect::<Option<_>>()?;
        (!sizes.is_empty()).then(|| sizes.iter().sum())
    }
}

async fn read(app: &App) -> rusqlite::Result<Forecast> {
    let (runs, pipelines) = app.db.call(db::unfinished).await?;
    let outlooks: Vec<_> = pipelines.iter().map(|(id, def, nodes)| (id, def, pipeline::outlook(def, nodes))).collect();
    let ahead = || outlooks.iter().flat_map(|(_, _, outlook)| &outlook.steps);

    let mut known: HashMap<(String, Option<String>), Known> = HashMap::new();
    let of_runs = runs.iter().map(|r| (r.tool_id.clone(), Some(r.tool_version.clone())));
    let wanted: HashSet<_> = of_runs.chain(ahead().map(|s| (s.tool_id.clone(), None))).collect();
    for (id, version) in wanted {
        let manifest = tools::find(app, &id, version.as_deref()).await?;
        let tool = id.clone();
        // Until the setting existed or was changed, the tool worked as its manifest says.
        let usual = manifest.as_ref().is_none_or(|m| m.uses_gpu(&Map::new()));
        let past = Past(app.db.call(move |c| db::past_runs(c, &tool)).await?, usual);
        let lane = tools::lane(app, manifest.as_ref()).await?;
        known.insert((id, version), Known { manifest, lane, past });
    }
    let station = match known.values().any(|k| matches!(k.lane, Lane::Gpu(Some(_)))) {
        true => station::lately(app, STATION_FRESH).await,
        false => None,
    };
    // An engine goes by the station's own id.
    for lane in known.values_mut().map(|k| &mut k.lane) {
        if let Lane::Gpu(Some(name)) = lane
            && let Some(engine) = station.as_ref().and_then(|s| schedule::find(s, name))
        {
            *name = engine.engine_id.clone();
        }
    }
    let starts = app.db.call(db::engine_starts).await?;
    let files: Vec<_> =
        ahead().flat_map(|s| s.input.values().flat_map(file_values).filter_map(file_id)).map(str::to_owned).collect();
    let sizes = app.db.call(move |c| db::file_sizes(c, &files)).await?;
    let (now, clock) = (db::now_ms(), Instant::now());
    let ago = |at: Instant| now - clock.saturating_duration_since(at).as_millis() as i64;
    let gpu = app.gpu.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let up = |engine: &str, since: i64| (since + starts.get(engine).copied().unwrap_or(0)).max(now + 1000);
    let of_station = station.iter().flat_map(|s| &s.engines);
    let begun = of_station.clone().find(|e| e.state == EngineState::Starting).map(|e| (e.engine_id.clone(), now));
    let starting = gpu.starting.map(|(engine, at)| (engine, ago(at))).or(begun);
    let lanes = Lanes {
        engines: of_station.filter(|e| e.state == EngineState::Running).map(|e| e.engine_id.clone()).collect(),
        starting: starting.map(|(engine, since)| (engine.clone(), up(&engine, since))),
        turn: gpu.turn.map(ago),
        limit: app.engine_turn.as_millis() as i64,
        starts,
    };

    // The jobs: the runs, then the steps ahead. Beside each, how long it takes by itself.
    let (mut jobs, mut usual) = (vec![], vec![]);
    let mut places: HashMap<&str, usize> = HashMap::new();
    for run in &runs {
        let tool = &known[&(run.tool_id.clone(), Some(run.tool_version.clone()))];
        let (job, ms) = job_of(run, tool, now);
        places.insert(&run.run_id, jobs.len());
        jobs.push(job);
        usual.push(ms);
    }
    let mut estimates = HashMap::new();
    let mut wholes: HashMap<&str, (Vec<usize>, bool)> = HashMap::new();
    for (i, run) in runs.iter().enumerate() {
        run.batch_id.iter().for_each(|id| wholes.entry(id).or_default().0.push(i));
    }
    for (id, def, outlook) in &outlooks {
        let first = jobs.len();
        let started = runs.iter().enumerate().filter(|(_, r)| r.pipeline_id.as_ref() == Some(*id)).map(|(i, _)| i);
        let mut own: Vec<usize> = started.collect();
        for step in &outlook.steps {
            let tool = &known[&(step.tool_id.clone(), None)];
            let ms = tool.past.usual(&tool.likeness(&step.input, tool.bytes(&step.input, &sizes), &tool.lane), -1);
            // A run the database told of a moment ago may be over by now.
            let place = |wait: &Wait| match wait {
                Wait::Run(id) => places.get(id.as_str()).copied(),
                Wait::Step(i) => Some(first + i),
            };
            own.push(jobs.len());
            jobs.push(Job {
                lane: tool.lane.clone(),
                ms: ms.unwrap_or(0),
                sure: ms.is_some() && !step.open,
                ready: now,
                running: false,
                held: false,
                switch: def.allow_engine_switch,
                after: step.after.iter().filter_map(place).collect(),
            });
            usual.push(ms);
        }
        wholes.insert(id, (own, outlook.open));
    }
    let slots = play(&jobs, lanes, now);
    for (i, run) in runs.iter().enumerate() {
        let (slot, ms) = (slots[i], usual[i]);
        let estimate = match run.started_at {
            Some(started) => {
                // Longer than any similar run and without progress: the time it should have ended says so.
                let end = if jobs[i].sure { slot.map(|s| s.end) } else { ms.map(|ms| started + ms) };
                made(ms, None, end, false, now)
            }
            None => {
                let end = slot.filter(|_| ms.is_some()).map(|s| s.end);
                let doubt = slot.is_some_and(|s| !s.sure_start) || (slot.is_some() && ms.is_none());
                made(ms, slot.map(|s| s.start), end, doubt, now)
            }
        };
        estimates.extend(estimate.map(|e| (run.run_id.clone(), e)));
    }
    for (id, (own, open)) in wholes {
        let seconds = own.iter().map(|&i| usual[i]).collect();
        let whole = Whole { seconds, slots: own.iter().map(|&i| slots[i].as_ref()).collect(), open };
        estimates.extend(whole.estimate(now).filter(|_| !own.is_empty()).map(|e| (id.to_owned(), e)));
    }
    Ok(Forecast { estimates })
}

/// A run as a job, and how long it takes by itself.
fn job_of(run: &Unfinished, tool: &Known, now: i64) -> (Job, Option<i64>) {
    // One that runs goes on where it was started, whatever the settings say now.
    let lane = match (run.gpu, &tool.lane) {
        (Some(true), Lane::Cpu) => Lane::Gpu(None),
        (Some(false), Lane::Gpu(_)) => Lane::Cpu,
        (_, lane) => lane.clone(),
    };
    let like = tool.likeness(&run.input, run.input_bytes, &lane);
    let usual = tool.past.usual(&like, -1);
    let (ms, sure) = match run.started_at {
        None => (usual, usual.is_some()),
        Some(started) => {
            let elapsed = (now - started).max(0);
            // The runs that took longer than this one so far say how long it may still take, then its own progress.
            let longer = tool.past.usual(&like, elapsed).map(|ms| ms - elapsed);
            let progress = run.progress.filter(|p| (0.05..=1.0).contains(p));
            let left = longer.or(progress.map(|p| (elapsed as f64 * (1.0 - p) / p) as i64));
            (left.or(Some(elapsed / 4)), left.is_some())
        }
    };
    let held = [schedule::NEEDS_CONSENT, schedule::BUSY, schedule::UNAVAILABLE];
    let job = Job {
        lane,
        ms: ms.unwrap_or(0),
        sure,
        ready: run.retry_at.unwrap_or(now),
        running: run.started_at.is_some(),
        held: run.started_at.is_none() && run.wait.as_deref().is_some_and(|w| held.contains(&w)),
        switch: run.switch,
        after: vec![],
    };
    (job, usual)
}

/// Whether the estimate a client has still does: it would be sent again with every change otherwise, as each run ends a
/// little earlier or later than expected. The further the time, the less a shift matters.
pub fn close(sent: &Value, new: &Value, now: i64) -> bool {
    let at = |v: &Value, name: &str| v[name].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok());
    let near = |name| match (at(sent, name), at(new, name)) {
        (Some(a), Some(b)) => {
            let (a, b) = (a.as_millisecond(), b.as_millisecond());
            (a - b).abs() <= ((b - now) / 10).max(2000)
        }
        (a, b) => a == b,
    };
    sent["at_least"] == new["at_least"] && sent["seconds"] == new["seconds"] && near("starts_at") && near("finishes_at")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const S: i64 = 1000;

    fn job(engine: &str, seconds: i64) -> Job {
        let lane = match engine {
            "light" => Lane::Light,
            "cpu" => Lane::Cpu,
            engine => Lane::Gpu(Some(engine.into())),
        };
        Job { lane, ms: seconds * S, sure: true, ready: 0, running: false, held: false, switch: true, after: vec![] }
    }

    fn lanes(running: &str) -> Lanes {
        Lanes {
            engines: [running.to_owned()].into(),
            starts: [("a".into(), 10 * S), ("b".into(), 20 * S)].into(),
            limit: 3600 * S,
            ..Default::default()
        }
    }

    /// The seconds each job starts and ends at.
    fn times(slots: &[Option<Slot>]) -> Vec<Option<(i64, i64)>> {
        slots.iter().map(|s| s.map(|s| (s.start / S, s.end / S))).collect()
    }

    #[test]
    fn the_running_engine_goes_first_and_the_lanes_go_beside_each_other() {
        let jobs = [job("b", 5), job("a", 5), job("light", 1), job("a", 5), job("cpu", 7), job("cpu", 1)];
        let slots = play(&jobs, lanes("a"), 0);
        // Both runs of `a`, then 20 s for the start of `b`.
        let expected = [(30, 35), (0, 5), (0, 1), (5, 10), (0, 7), (7, 8)];
        assert_eq!(times(&slots), expected.map(Some));
        assert!(slots.iter().flatten().all(|s| s.sure_start && s.sure_end));
    }

    #[test]
    fn a_turn_ends_and_the_engine_comes_back() {
        let jobs = [job("a", 30), job("b", 5), job("a", 30), job("a", 30)];
        let slots = play(&jobs, Lanes { limit: 60 * S, ..lanes("a") }, 0);
        assert_eq!(times(&slots), [(0, 30), (80, 85), (30, 60), (95, 125)].map(Some));
        // The turn began before now.
        let slots = play(&jobs, Lanes { limit: 60 * S, turn: Some(-40 * S), ..lanes("a") }, 0);
        assert_eq!(times(&slots), [(0, 30), (50, 55), (65, 95), (95, 125)].map(Some));
    }

    #[test]
    fn what_runs_now_and_an_engine_on_its_way_hold_the_lane() {
        let running = Job { running: true, ..job("a", 4) };
        let slots = play(&[running, job("a", 5)], Lanes::default(), 100 * S);
        assert_eq!(times(&slots), [(100, 104), (104, 109)].map(Some), "its engine runs, whatever the station said");
        let starting = Lanes { starting: Some(("b".into(), 8 * S)), ..lanes("a") };
        assert_eq!(times(&play(&[job("b", 5)], starting, 0)), [Some((8, 13))]);
    }

    #[test]
    fn steps_join_the_queue_when_those_before_them_end() {
        let step = Job { after: vec![0], ..job("b", 5) };
        let last = Job { after: vec![1, 2], ..job("light", 1) };
        // The run queued meanwhile is of the engine that runs, so it goes before the switch.
        let slots = play(&[job("a", 5), step, job("a", 10), last], lanes("a"), 0);
        assert_eq!(times(&slots), [(0, 5), (35, 40), (5, 15), (40, 41)].map(Some));
    }

    #[test]
    fn what_waits_for_the_user_has_no_time_and_an_unknown_time_makes_the_later_ones_the_least() {
        let held = Job { held: true, ..job("b", 5) };
        let after = Job { after: vec![0], ..job("light", 1) };
        assert_eq!(times(&play(&[held, after, job("a", 1)], lanes("a"), 0)), [None, None, Some((0, 1))]);

        let unknown = Job { sure: false, ms: 0, ..job("a", 0) };
        let slots = play(&[job("a", 5), unknown, job("a", 5), job("light", 1)], lanes("a"), 0);
        let sure: Vec<_> = slots.iter().flatten().map(|s| (s.sure_start, s.sure_end)).collect();
        assert_eq!(sure, [(true, true), (true, false), (false, false), (true, true)]);
        // A switch without the consent may be refused, one with it is not.
        let sure = |switch| play(&[Job { switch, ..job("b", 5) }], lanes("a"), 0)[0].unwrap().sure_start;
        assert_eq!((sure(true), sure(false)), (true, false));
    }

    #[test]
    fn a_long_queue_is_played_at_once() {
        let jobs: Vec<_> = (0..10_000).map(|i| job(if i % 2 == 0 { "a" } else { "b" }, 1)).collect();
        let slots = play(&jobs, lanes("a"), 0);
        assert_eq!(slots.iter().flatten().map(|s| s.end).max(), Some(10_050 * S), "two turns of an hour");
    }

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn the_usual_time_is_that_of_similar_runs() {
        let manifest = Manifest::parse(
            &json!({
                "schema_version": 1, "id": "t/t", "version": "1.0.0", "title": "T", "summary": "S",
                "input": [
                    { "name": "prompt", "type": "string", "required": true },
                    { "name": "size", "type": "integer", "default": 512 },
                    { "name": "mode", "type": "string", "enum": ["fast", "good"], "default": "fast" },
                    { "name": "image", "type": "file" }
                ],
                "output": { "description": "A picture", "media_types": ["image/png"] },
                "timeout_seconds": 60, "executor": { "type": "process", "command": "true", "args": [] }
            })
            .to_string(),
        )
        .unwrap();
        let small = shape(&manifest, &map(json!({ "prompt": "a" })));
        assert_eq!(small, map(json!({ "size": 512, "mode": "fast" })), "the defaults count, a text does not");
        let unknown = shape(&manifest, &map(json!({ "prompt": null, "size": null, "image": null })));
        assert_eq!(unknown, map(json!({ "mode": "fast", "image": true })), "a value an earlier step gives");

        let run = |size: i64, seconds: i64| PastRun {
            input: map(json!({ "prompt": "x", "size": size, "mode": "fast" })),
            bytes: None,
            gpu: None,
            ms: seconds * S,
        };
        let past = Past(vec![run(1024, 60), run(512, 2), run(1024, 50), run(512, 4), run(1024, 40)], true);
        let usual =
            |shape: Value, beyond: i64| past.usual(&Likeness { shape: map(shape), bytes: None, gpu: true }, beyond);
        assert_eq!(usual(small.into(), -1), Some(3 * S), "the mean of the middle two");
        assert_eq!(usual(json!({ "size": 1024.0 }), -1), Some(50 * S));
        assert_eq!(usual(json!({ "size": 1024 }), 55 * S), Some(60 * S), "it already runs longer than most");
        assert_eq!(usual(json!({ "size": 1024 }), 70 * S), None);
        assert_eq!(usual(json!({ "size": 2048 }), -1), Some(40 * S), "nothing similar: any run");
        assert_eq!(Past(vec![], true).usual(&Likeness::default(), -1), None);
    }

    #[test]
    fn a_task_without_the_gpu_is_not_compared_with_those_on_it() {
        let run = |gpu: Option<bool>, seconds: i64| PastRun { input: Map::new(), bytes: None, gpu, ms: seconds * S };
        let usual = |past: Vec<PastRun>, before: bool, gpu: bool| {
            Past(past, before).usual(&Likeness { gpu, ..Default::default() }, -1).map(|ms| ms / S)
        };
        let past = || vec![run(Some(false), 50), run(Some(true), 2), run(None, 4), run(None, 4)];
        assert_eq!(usual(past(), true, true), Some(4), "the older runs were on the GPU, as the manifest says");
        assert_eq!(usual(past(), true, false), Some(50));
        assert_eq!(usual(past()[1..].iter().map(|r| run(r.gpu, r.ms / S)).collect(), true, false), None, "unknown yet");
        assert_eq!(usual(past(), false, true), Some(2));
    }

    #[test]
    fn the_size_of_the_files_counts_where_it_explains_the_time() {
        const MB: i64 = 1 << 20;
        let past = |runs: &[(i64, i64)]| {
            let run = |&(mb, seconds): &(i64, i64)| PastRun {
                input: Map::new(),
                bytes: (mb > 0).then_some(mb * MB),
                gpu: None,
                ms: seconds * S,
            };
            Past(runs.iter().map(run).collect(), true)
        };
        let usual = |runs: &[(i64, i64)], mb: i64, beyond: i64| {
            let like = Likeness { shape: Map::new(), bytes: (mb > 0).then_some(mb * MB), gpu: true };
            past(runs).usual(&like, beyond * S).map(|ms| ms / S)
        };
        // Five seconds and two for each megabyte, once with a cold cache.
        let speech = [(10, 25), (100, 205), (30, 65), (50, 160), (20, 45)];
        assert_eq!(usual(&speech, 200, -1), Some(405));
        assert_eq!(usual(&speech, 1, -1), Some(7));
        assert_eq!(usual(&speech, 200, 420), Some(460), "it runs longer than expected, as one did before");
        assert_eq!(usual(&speech, 0, -1), Some(65), "the file is not made yet");
        let pictures = [(1, 9), (8, 10), (3, 11), (2, 10), (5, 9), (4, 10)];
        assert_eq!(usual(&pictures, 100, -1), Some(10), "the size says nothing of the time");
        assert_eq!(usual(&speech[..3], 200, -1), Some(65), "too few to tell");
        assert_eq!(usual(&[(10, 20), (11, 40), (10, 22), (11, 38)], 100, -1), Some(30), "all of about one size");
        assert_eq!(usual(&[(10, 1), (20, 40), (40, 80), (80, 200)], 1, -1), Some(2), "never less than nothing");
        assert_eq!(usual(&[(0, 30), (10, 25), (20, 45), (0, 30), (40, 85), (80, 165)], 160, -1), Some(325));
    }

    #[test]
    fn a_small_shift_is_not_sent_again() {
        let at = |seconds: i64| db::rfc3339(seconds * S);
        let estimate = |finish: i64| json!({ "seconds": 5, "finishes_at": at(finish) });
        assert!(close(&estimate(100), &estimate(102), 90 * S));
        assert!(!close(&estimate(100), &estimate(103), 90 * S));
        assert!(close(&estimate(1000), &estimate(1080), 0), "a tenth of the time left");
        assert!(!close(&estimate(100), &json!({ "seconds": 5 }), 90 * S), "it is not known any more");
        assert!(!close(&estimate(100), &json!({ "seconds": 5, "finishes_at": at(100), "at_least": true }), 90 * S));
    }
}
