//! The sensors of an NVIDIA GPU. Its driver puts nothing into `/sys`, so they are asked from `nvidia-smi`, which comes
//! with the driver. Every value may be missing: a GPU that shares the memory of the processor (GB10) has no memory of its
//! own to show, one split into parts (MIG) has no load, and both say `[N/A]`.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// How long an answer may take: without the persistence mode the driver wakes the GPU for every question.
const PATIENCE: Duration = Duration::from_secs(5);
/// After no answer the next question waits this long: most machines have no NVIDIA GPU, and a lost one stays lost.
const RETRY: Duration = Duration::from_secs(60);

/// What the sensors of a GPU show: bytes, percent, °C and watts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Gpu {
    pub vram: Option<u64>,
    pub vram_total: Option<u64>,
    pub busy: Option<u8>,
    pub temp: Option<f64>,
    pub hot: Option<f64>,
    pub watts: Option<f64>,
}

pub struct Nvidia {
    command: Vec<String>,
    patience: Duration,
    /// A question that ran out of time. One stuck in the driver does not end even when killed, so no other is asked
    /// until it is gone.
    stuck: Option<Child>,
    next: Instant,
}

impl Nvidia {
    pub fn new() -> Self {
        let query = "--query-gpu=memory.total,memory.used,utilization.gpu,temperature.gpu,power.draw";
        Self::asking(&["nvidia-smi", query, "--format=csv,noheader,nounits"], PATIENCE)
    }

    fn asking(command: &[&str], patience: Duration) -> Self {
        let command = command.iter().map(|word| (*word).to_owned()).collect();
        Self { command, patience, stuck: None, next: Instant::now() }
    }

    /// The GPU with the most memory; `None` when there is none or it does not answer.
    pub fn read(&mut self) -> Option<Gpu> {
        if let Some(child) = &mut self.stuck {
            if !matches!(child.try_wait(), Ok(Some(_))) {
                return None;
            }
            self.stuck = None;
        }
        if Instant::now() < self.next {
            return None;
        }
        let gpu = self.ask().as_deref().and_then(parse);
        if gpu.is_none() {
            self.next = Instant::now() + RETRY;
        }
        gpu
    }

    fn ask(&mut self) -> Option<String> {
        let (program, args) = self.command.split_first()?;
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let until = Instant::now() + self.patience;
        // a line for each GPU fits into the pipe, so the answer can be read after the end
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(_)) => return None,
                Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(10)),
                _ => {
                    let _ = child.kill();
                    self.stuck = Some(child);
                    return None;
                }
            }
        }
        let mut text = String::new();
        child.stdout.take()?.read_to_string(&mut text).ok()?;
        Some(text)
    }
}

/// The GPU with the most memory, the first of equal ones, from lines of `total, used, load, temperature, power` in MiB,
/// percent, °C and watts.
fn parse(text: &str) -> Option<Gpu> {
    text.lines().rev().filter_map(parse_line).max_by_key(|gpu| gpu.vram_total)
}

fn parse_line(line: &str) -> Option<Gpu> {
    let fields: Vec<&str> = line.split(',').map(str::trim).collect();
    let [total, used, busy, temp, watts] = fields[..] else { return None };
    let bytes = |mib: &str| mib.parse::<u64>().ok()?.checked_mul(1 << 20);
    // the temperature has decimals since the driver 620
    let decimal = |text: &str| text.parse::<f64>().ok().filter(|v| v.is_finite());
    let gpu = Gpu {
        vram: bytes(used),
        vram_total: bytes(total),
        busy: busy.parse::<u64>().ok().map(|p| p.min(100) as u8),
        temp: decimal(temp),
        hot: None,
        watts: decimal(watts),
    };
    (gpu != Gpu::default()).then_some(gpu)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    /// The values are of real cards, from the recordings of github.com/utkuozdemir/nvidia_gpu_exporter.
    #[test]
    fn real_cards_are_read() {
        let gpu = |total: Option<u64>, used: Option<u64>, busy, temp, watts| {
            let (vram_total, vram) = (total.map(|m| m * MIB), used.map(|m| m * MIB));
            Some(Gpu { vram, vram_total, busy, temp: Some(temp), hot: None, watts: Some(watts) })
        };
        let cases = [
            ("16376, 1474, 7, 46, 84.24\n", gpu(Some(16376), Some(1474), Some(7), 46.0, 84.24)), // RTX 4080 SUPER, 595
            ("7982, 586, 8, 39, 96.39\n", gpu(Some(7982), Some(586), Some(8), 39.0, 96.39)),     // RTX 2080 SUPER, 470
            ("8192, 5516, 7, 41.50, 98.48\n", gpu(Some(8192), Some(5516), Some(7), 41.5, 98.48)), // the same, 620
            ("[N/A], [N/A], 4, 46, 17.97\n", gpu(None, None, Some(4), 46.0, 17.97)),             // GB10
            ("81559, 11125, [N/A], 53, 433.78\n", gpu(Some(81559), Some(11125), None, 53.0, 433.78)), // H100 with MIG
        ];
        for (text, expected) in cases {
            assert_eq!(parse(text), expected, "{text}");
        }
    }

    #[test]
    fn the_gpu_with_the_most_memory_is_shown() {
        let total = |text: &str| parse(text).and_then(|gpu| gpu.vram_total);
        assert_eq!(total("8192, 1, 0, 30, 10\n24564, 2, 0, 31, 11\n"), Some(24564 * MIB));
        assert_eq!(total("[N/A], [N/A], 0, 30, 10\n8192, 2, 0, 31, 11\n"), Some(8192 * MIB));
        assert_eq!(
            parse("8192, 1, 0, 30, 10\n8192, 2, 0, 31, 11\n").unwrap().vram,
            Some(MIB),
            "not the first of equal ones"
        );
    }

    #[test]
    fn what_is_not_a_reading_is_nothing() {
        for text in
            ["", "No devices were found\n", "[N/A], [N/A], [N/A], [N/A], [N/A]\n", "1, 2, 3\n", "a, b, c, d, nan\n"]
        {
            assert_eq!(parse(text), None, "{text}");
        }
        assert_eq!(parse("32600000000000007, 2, 0, 36, 33.55\n").unwrap().vram_total, None, "more than fits");
    }

    #[test]
    fn a_failure_is_not_repeated_at_once() {
        for command in [&["/nonexistent/nvidia-smi"][..], &["sh", "-c", "echo 8192, 1, 0, 30, 10; exit 9"]] {
            let mut nvidia = Nvidia::asking(command, PATIENCE);
            assert_eq!(nvidia.read(), None);
            assert!(nvidia.next > Instant::now() + RETRY / 2, "{command:?} is asked again at once");
        }
        let mut nvidia = Nvidia::asking(&["echo", "8192, 1, 0, 30, 10"], PATIENCE);
        assert!(nvidia.read().is_some() && nvidia.read().is_some(), "a reading in every period");
    }

    #[test]
    fn a_question_without_an_answer_does_not_hold_the_others() {
        let mut nvidia = Nvidia::asking(&["sleep", "60"], Duration::from_millis(50));
        let start = Instant::now();
        assert_eq!(nvidia.read(), None);
        assert!(nvidia.stuck.is_some() && start.elapsed() < Duration::from_secs(10));
        nvidia.stuck.as_mut().unwrap().wait().unwrap();
        nvidia.read();
        assert!(nvidia.stuck.is_none(), "it is gone, but still waited for");
    }
}
