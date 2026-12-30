//! Machine load for clients: GPU, VRAM, CPU, RAM, temperatures and watts, read from `/proc` and `/sys` (Linux,
//! amdgpu, Intel RAPL) and, for an NVIDIA GPU, from `nvidia-smi`. A sensor that is missing reads as `None`.
//! CPU load and CPU watts are differences between two readings, so a sampler keeps the previous one.
//!
//! One sampler for the whole server (`Hub`): sensors are read on its own thread, never on the request runtime, once
//! per `STREAM_EVERY` however many clients listen, and only while someone does — amdgpu reads can be slow and wake an
//! idle GPU.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;
use verso_api::ServerStats;

use crate::nvidia::{Gpu, Nvidia};

/// Where the numbers come from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Source {
    /// Sensors of this machine.
    #[default]
    System,
    /// Plausible changing numbers, for the mock: clients are developed on machines without the GPU.
    Simulated,
}

/// How long the first reading of a new sampler waits, so that CPU load has an interval to be measured over.
const FIRST_SAMPLE: Duration = Duration::from_millis(400);
/// How often the sampler reads while clients listen.
const STREAM_EVERY: Duration = Duration::from_secs(2);

/// The shared sampler. Clients subscribe; the sampling thread starts with the first subscriber and stops after the
/// last one is gone. The value is `None` while the thread is not running, so a value seen is at most one period old.
pub struct Hub(Arc<Inner>);

struct Inner {
    source: Source,
    latest: watch::Sender<Option<ServerStats>>,
    /// Whether the sampling thread runs; it checks for subscribers and exits under this lock.
    running: Mutex<bool>,
}

impl Hub {
    pub fn new(source: Source) -> Self {
        Self(Arc::new(Inner { source, latest: watch::Sender::new(None), running: Mutex::new(false) }))
    }

    /// Readings from now on: the current one if the sampler runs, then a new one every `STREAM_EVERY`.
    pub fn subscribe(&self) -> watch::Receiver<Option<ServerStats>> {
        let receiver = self.0.latest.subscribe();
        let mut running = self.0.running.lock().unwrap_or_else(|e| e.into_inner());
        if !*running {
            *running = true;
            let inner = self.0.clone();
            let spawned = std::thread::Builder::new().name("verso-stats".into()).spawn(move || sample(&inner));
            if let Err(e) = spawned {
                *running = false;
                eprintln!("cannot start the load sampler: {e}");
            }
        }
        receiver
    }

    /// The freshest reading: the shared one if the sampler runs, otherwise the first of a new run (~0.4 s).
    pub async fn latest(&self) -> Option<ServerStats> {
        let mut receiver = self.subscribe();
        receiver.wait_for(Option::is_some).await.ok().and_then(|value| value.clone())
    }
}

/// The sampling thread: reads until nobody listens.
fn sample(inner: &Inner) {
    let mut sampler = Sampler::new(inner.source);
    std::thread::sleep(FIRST_SAMPLE);
    loop {
        inner.latest.send_replace(Some(sampler.read()));
        std::thread::sleep(STREAM_EVERY);
        let mut running = inner.running.lock().unwrap_or_else(|e| e.into_inner());
        if inner.latest.receiver_count() == 0 {
            inner.latest.send_replace(None);
            *running = false;
            return;
        }
    }
}

enum Sampler {
    System(Box<Sensors>),
    Simulated(Instant),
}

impl Sampler {
    fn new(source: Source) -> Self {
        match source {
            Source::System => Self::System(Box::new(Sensors::find())),
            Source::Simulated => Self::Simulated(Instant::now()),
        }
    }

    fn read(&mut self) -> ServerStats {
        match self {
            Self::System(sensors) => sensors.read(),
            Self::Simulated(start) => simulated(start.elapsed().as_secs_f64()),
        }
    }
}

/// Paths are found once; if a sensor disappears (GPU reset) its value is `None`.
struct Sensors {
    cpu_temp: Option<PathBuf>,
    gpu: Option<PathBuf>,
    gpu_edge: Option<PathBuf>,
    gpu_junction: Option<PathBuf>,
    gpu_power: Option<PathBuf>,
    nvidia: Nvidia,
    /// Whether the GPU to show is the NVIDIA one; it stays so when that one stops answering.
    nvidia_shown: bool,
    /// Whether the kernel shows an NVIDIA card, with or without a driver that can be asked.
    nvidia_card: bool,
    rapl: PathBuf,
    rapl_max: Option<u64>,
    prev_cpu: (u64, u64),
    prev_rapl: (Option<u64>, Instant),
}

impl Sensors {
    fn find() -> Self {
        // Every CPU package has its own hwmon (two Intel CPUs: "Package id 0" and "Package id 1"), so labels are
        // looked for across all of them.
        let cpus: Vec<PathBuf> = children(Path::new("/sys/class/hwmon"), "hwmon")
            .into_iter()
            .filter(|h| matches!(read(&h.join("name")).as_deref(), Some("coretemp" | "k10temp")))
            .collect();
        // The discrete GPU is the card with more VRAM.
        let gpu = children(Path::new("/sys/class/drm"), "card")
            .into_iter()
            .map(|card| card.join("device"))
            .filter_map(|d| number(&d.join("mem_info_vram_total")).map(|total| (total, d)))
            .max_by_key(|(total, _)| *total)
            .map(|(_, d)| d);
        let gpu_hwmon = gpu.as_ref().and_then(|g| children(&g.join("hwmon"), "hwmon").into_iter().next());
        let gpu_power = gpu_hwmon
            .as_ref()
            .and_then(|h| [h.join("power1_average"), h.join("power1_input")].into_iter().find(|p| number(p).is_some()));
        // By default the kernel shows the RAPL counter to root only: see systemd/ai-rapl.conf.
        let rapl = PathBuf::from("/sys/class/powercap/intel-rapl:0/energy_uj");
        Self {
            cpu_temp: ["Package id 0", "Tctl", "Tdie"]
                .into_iter()
                .find_map(|label| cpus.iter().find_map(|h| temp_input(Some(h), &[label]))),
            gpu_edge: temp_input(gpu_hwmon.as_deref(), &["edge"]),
            gpu_junction: temp_input(gpu_hwmon.as_deref(), &["junction"]),
            gpu,
            gpu_power,
            nvidia: Nvidia::new(),
            nvidia_shown: false,
            nvidia_card: children(Path::new("/sys/class/drm"), "card")
                .iter()
                .any(|card| read(&card.join("device/vendor")).as_deref() == Some("0x10de")),
            rapl_max: number(Path::new("/sys/class/powercap/intel-rapl:0/max_energy_range_uj")),
            prev_cpu: cpu_times(),
            prev_rapl: (number(&rapl), Instant::now()),
            rapl,
        }
    }

    fn read(&mut self) -> ServerStats {
        let memory = memory();
        let mem = |key: &str| memory.iter().find(|(k, _)| k == key).map(|(_, v)| *v);
        let (idle, total) = cpu_times();
        let (d_idle, d_total) = (idle.saturating_sub(self.prev_cpu.0), total.saturating_sub(self.prev_cpu.1));
        self.prev_cpu = (idle, total);
        let energy = number(&self.rapl);
        let now = Instant::now();
        let (prev_energy, prev_time) = std::mem::replace(&mut self.prev_rapl, (energy, now));
        let cpu_w = cpu_watts(prev_energy, energy, now.duration_since(prev_time).as_secs_f64(), self.rapl_max);
        let nvidia = self.nvidia.read();
        let amd = self.amd();
        if let Some(gpu) = &nvidia {
            self.nvidia_shown = is_main(gpu, amd.as_ref());
        }
        let known = amd.is_some() || self.nvidia_shown || self.nvidia_card;
        let gpu = if self.nvidia_shown { nvidia } else { amd }.unwrap_or_default();
        // A total of only some parts would read as the whole machine: without the RAPL counter, or with a GPU whose
        // power is unknown, there is no total.
        let watts = match (cpu_w, gpu.watts) {
            (Some(cpu), Some(gpu)) => Some(cpu + gpu),
            (Some(cpu), None) if !known => Some(cpu),
            _ => None,
        };
        ServerStats {
            sampled_at: crate::db::rfc3339(crate::db::now_ms()),
            vram: gpu.vram,
            vram_total: gpu.vram_total,
            gpu_busy: gpu.busy,
            ram: mem("MemTotal").zip(mem("MemAvailable")).map(|(t, a)| t.saturating_sub(a)),
            ram_total: mem("MemTotal"),
            swap: mem("SwapTotal").zip(mem("SwapFree")).map(|(t, f)| t.saturating_sub(f)),
            swap_total: mem("SwapTotal"),
            cpu: (d_total > 0).then(|| (100.0 * (1.0 - d_idle as f64 / d_total as f64)).round() as u8),
            cpu_temp: celsius(&self.cpu_temp),
            gpu_temp: gpu.temp,
            gpu_hot: gpu.hot,
            cpu_w,
            gpu_w: gpu.watts,
            watts,
        }
    }

    /// The AMD GPU, if there is one.
    fn amd(&self) -> Option<Gpu> {
        let gpu = self.gpu.as_ref()?;
        Some(Gpu {
            vram: number(&gpu.join("mem_info_vram_used")),
            vram_total: number(&gpu.join("mem_info_vram_total")),
            busy: number(&gpu.join("gpu_busy_percent")).map(|p| p.min(100) as u8),
            temp: celsius(&self.gpu_edge),
            hot: celsius(&self.gpu_junction),
            watts: self.gpu_power.as_deref().and_then(number).map(|uw| uw as f64 / 1e6),
        })
    }
}

/// Whether the NVIDIA GPU is the one that works here: a processor by AMD brings a small GPU of its own.
fn is_main(nvidia: &Gpu, amd: Option<&Gpu>) -> bool {
    amd.is_none_or(|amd| nvidia.vram_total > amd.vram_total)
}

/// Power from two readings of an energy counter in µJ that wraps around at `wrap`.
fn cpu_watts(e0: Option<u64>, e1: Option<u64>, seconds: f64, wrap: Option<u64>) -> Option<f64> {
    let (e0, e1) = (e0?, e1?);
    if seconds <= 0.0 {
        return None;
    }
    let delta = if e1 >= e0 { e1 - e0 } else { (wrap? + e1).checked_sub(e0)? };
    Some(delta as f64 / 1e6 / seconds)
}

/// Idle (idle + iowait) and total jiffies from the first line of `/proc/stat`.
fn cpu_times() -> (u64, u64) {
    parse_cpu_times(&read(Path::new("/proc/stat")).unwrap_or_default())
}

/// Only the first 8 columns (user … steal): guest and guest_nice are already counted in user and nice, so adding them
/// would count virtual machines twice and show the load too low.
fn parse_cpu_times(text: &str) -> (u64, u64) {
    let values: Vec<u64> =
        text.lines().next().unwrap_or("").split_whitespace().skip(1).take(8).filter_map(|v| v.parse().ok()).collect();
    (values.iter().skip(3).take(2).sum(), values.iter().sum())
}

/// `/proc/meminfo` in bytes.
fn memory() -> Vec<(String, u64)> {
    let text = read(Path::new("/proc/meminfo")).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            Some((key.to_owned(), value.split_whitespace().next()?.parse::<u64>().ok()? * 1024))
        })
        .collect()
}

/// `tempN_input` of the first sensor whose label is one of `labels`, in their order.
fn temp_input(hwmon: Option<&Path>, labels: &[&str]) -> Option<PathBuf> {
    let hwmon = hwmon?;
    let names: Vec<PathBuf> = fs::read_dir(hwmon)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("temp") && n.ends_with("_label"))
        })
        .collect();
    labels.iter().find_map(|label| {
        let found = names.iter().find(|p| read(p).as_deref() == Some(*label))?;
        let name = found.file_name()?.to_str()?.strip_suffix("_label")?;
        Some(hwmon.join(format!("{name}_input")))
    })
}

/// Entries of `dir` whose names start with `prefix` followed by a digit, sorted.
fn children(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| {
                    e.file_name().to_str().and_then(|n| n.strip_prefix(prefix)).is_some_and(|rest| {
                        rest.chars().next().is_some_and(|c| c.is_ascii_digit())
                            && rest.chars().all(|c| c.is_ascii_digit())
                    })
                })
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

/// A temperature of the kernel, in thousandths of a degree.
fn celsius(path: &Option<PathBuf>) -> Option<f64> {
    path.as_deref().and_then(number).map(|m| m as f64 / 1000.0)
}

fn number(path: &Path) -> Option<u64> {
    read(path)?.parse().ok()
}

/// A desktop with a 16 GB GPU under a slowly changing load.
fn simulated(t: f64) -> ServerStats {
    const GB: f64 = (1u64 << 30) as f64;
    let wave = |period: f64, phase: f64| 0.5 + 0.5 * (t / period * std::f64::consts::TAU + phase).sin();
    let gpu_busy = 20.0 + 75.0 * wave(40.0, 0.0);
    let cpu = 8.0 + 30.0 * wave(17.0, 1.0);
    let gpu_w = 25.0 + 2.6 * gpu_busy;
    let cpu_w = 15.0 + 1.5 * cpu;
    ServerStats {
        sampled_at: crate::db::rfc3339(crate::db::now_ms()),
        vram: Some(((4.0 + 9.0 * wave(120.0, 2.0)) * GB) as u64),
        vram_total: Some((16.0 * GB) as u64),
        gpu_busy: Some(gpu_busy.round() as u8),
        ram: Some(((14.0 + 6.0 * wave(90.0, 0.5)) * GB) as u64),
        ram_total: Some((64.0 * GB) as u64),
        swap: Some(0),
        swap_total: Some((8.0 * GB) as u64),
        cpu: Some(cpu.round() as u8),
        cpu_temp: Some((45.0 + 0.4 * cpu).round()),
        gpu_temp: Some((40.0 + 0.35 * gpu_busy).round()),
        gpu_hot: Some((48.0 + 0.45 * gpu_busy).round()),
        cpu_w: Some(cpu_w.round()),
        gpu_w: Some(gpu_w.round()),
        watts: Some((cpu_w + gpu_w).round()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_watts_handles_wrap_and_missing_readings() {
        assert_eq!(cpu_watts(Some(1_000_000), Some(3_000_000), 2.0, None), Some(1.0));
        assert_eq!(cpu_watts(Some(9_000_000), Some(1_000_000), 1.0, Some(10_000_000)), Some(2.0));
        assert_eq!(cpu_watts(Some(9_000_000), Some(1_000_000), 1.0, None), None);
        assert_eq!(cpu_watts(None, Some(1), 1.0, None), None);
        assert_eq!(cpu_watts(Some(1), Some(2), 0.0, None), None);
    }

    #[test]
    fn the_gpu_in_the_processor_does_not_hide_the_nvidia_one() {
        let gpu = |gib: Option<u64>| Gpu { vram_total: gib.map(|g| g << 30), ..Gpu::default() };
        assert!(is_main(&gpu(Some(16)), Some(&gpu(Some(2)))));
        assert!(is_main(&gpu(None), None), "a GPU without memory of its own is still the only one");
        assert!(!is_main(&gpu(Some(8)), Some(&gpu(Some(16)))));
    }

    #[test]
    fn guest_time_is_not_counted_twice() {
        // user nice system idle iowait irq softirq steal guest guest_nice
        let (idle, total) = parse_cpu_times("cpu  600 0 100 250 50 0 0 0 500 0\ncpu0 1 2 3");
        assert_eq!((idle, total), (300, 1000));
    }

    #[tokio::test]
    async fn clients_share_one_sampler_that_stops_without_them() {
        let hub = Hub::new(Source::Simulated);
        let (a, b) = tokio::join!(hub.latest(), hub.latest());
        assert_eq!(a.unwrap().sampled_at, b.unwrap().sampled_at, "two clients got different readings");
        let mut stream = hub.subscribe();
        stream.changed().await.unwrap();
        assert!(stream.borrow().is_some());
        drop(stream);
        // The thread notices nobody listens after its next period.
        tokio::time::sleep(STREAM_EVERY + Duration::from_millis(500)).await;
        assert!(!*hub.0.running.lock().unwrap());
        assert!(hub.0.latest.borrow().is_none(), "a stale reading is left for the next client");
    }

    #[test]
    fn simulated_numbers_stay_in_range() {
        for t in 0..300 {
            let s = simulated(t as f64);
            assert!(s.gpu_busy.unwrap() <= 100 && s.cpu.unwrap() <= 100);
            assert!(s.vram.unwrap() < s.vram_total.unwrap() && s.ram.unwrap() < s.ram_total.unwrap());
        }
    }
}
