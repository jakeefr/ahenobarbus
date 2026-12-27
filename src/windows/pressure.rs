//! How busy this PC is: processor time and physical memory, as Windows counts them.
use std::time::{Duration, Instant};

/// Pressure starts at the first number and ends below the second, so that a
/// value around one limit does not switch it on and off.
const CPU: (u32, u32) = (90, 75);
pub const MEMORY: (u32, u32) = (90, 85);

/// Average processor use over half a second to smooth out short bursts.
pub const WINDOW: Duration = Duration::from_millis(500);

use windows_sys::Win32::{
    Foundation::FILETIME,
    System::{
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::GetSystemTimes,
    },
};

fn ticks(time: FILETIME) -> u64 {
    (time.dwHighDateTime as u64) << 32 | time.dwLowDateTime as u64
}

/// Processor time since the start of Windows, within the calling processor group.
#[derive(Clone, Copy)]
struct Times {
    idle: u64,
    total: u64,
}

fn times() -> Option<Times> {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } != 0;
    // Kernel time already contains the idle time.
    ok.then(|| Times { idle: ticks(idle), total: ticks(kernel).saturating_add(ticks(user)) })
}

fn memory() -> Option<u32> {
    let mut status = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) } != 0;
    (ok && status.dwMemoryLoad <= 100).then_some(status.dwMemoryLoad)
}

/// Percent busy between two moments; None if no time passed or a counter went back.
fn busy(old: Times, new: Times) -> Option<u32> {
    let total = new.total.checked_sub(old.total).filter(|t| *t > 0)?;
    let idle = new.idle.checked_sub(old.idle)?.min(total);
    Some(((total - idle) as u128 * 100 / total as u128) as u32)
}

/// Without a reading there is no pressure: a broken counter must not hold jobs back forever.
fn pressed(was: bool, value: Option<u32>, (start, end): (u32, u32)) -> bool {
    value.is_some_and(|v| v >= if was { end } else { start })
}

/// Percentages from 0 to 100. None means unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    pub cpu: Option<u32>,
    pub memory: Option<u32>,
}

#[derive(Default)]
pub struct Monitor {
    since: Option<(Instant, Times)>,
    cpu: Option<u32>,
    cpu_pressed: bool,
    memory_pressed: bool,
}

impl Monitor {
    /// The processor needs two samples at least half a second apart, so `cpu` is
    /// None at first. Samples that come sooner repeat the last value.
    pub fn sample(&mut self) -> Reading {
        let now = Instant::now();
        if self.since.is_none_or(|(then, _)| now.duration_since(then) >= WINDOW) {
            self.advance(now, times());
        }
        Reading { cpu: self.cpu, memory: memory() }
    }

    /// Takes a sample. True while the processor or the memory is nearly full.
    pub fn pressured(&mut self) -> bool {
        let reading = self.sample();
        self.judge(reading)
    }

    fn advance(&mut self, now: Instant, new: Option<Times>) {
        self.cpu = self.since.zip(new).and_then(|((_, old), new)| busy(old, new));
        self.since = new.map(|t| (now, t));
    }

    fn judge(&mut self, reading: Reading) -> bool {
        self.cpu_pressed = pressed(self.cpu_pressed, reading.cpu, CPU);
        self.memory_pressed = pressed(self.memory_pressed, reading.memory, MEMORY);
        self.cpu_pressed || self.memory_pressed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(idle: u64, total: u64) -> Times {
        Times { idle, total }
    }

    #[test]
    fn busy_is_the_part_that_was_not_idle() {
        assert_eq!(busy(at(100, 200), at(125, 300)), Some(75));
        assert_eq!(busy(at(0, 0), at(100, 100)), Some(0));
        assert_eq!(busy(at(5, 0), at(5, 100)), Some(100));
        assert_eq!(busy(at(0, 0), at(0, u64::MAX)), Some(100));
    }

    #[test]
    fn strange_counters_are_harmless() {
        assert_eq!(busy(at(1, 100), at(1, 100)), None);
        assert_eq!(busy(at(1, 100), at(1, 50)), None);
        assert_eq!(busy(at(10, 100), at(5, 200)), None);
        assert_eq!(busy(at(0, 0), at(200, 100)), Some(0));
    }

    #[test]
    fn a_failed_reading_starts_over() {
        let (mut m, now) = (Monitor::default(), Instant::now());
        m.advance(now, Some(at(0, 0)));
        assert_eq!(m.cpu, None);
        m.advance(now, Some(at(50, 100)));
        assert_eq!(m.cpu, Some(50));
        m.advance(now, None);
        assert!(m.cpu.is_none() && m.since.is_none());
        m.advance(now, Some(at(60, 200)));
        assert_eq!(m.cpu, None);
        m.advance(now, Some(at(60, 300)));
        assert_eq!(m.cpu, Some(100));
    }

    #[test]
    fn pressure_starts_high_and_ends_lower() {
        let mut m = Monitor::default();
        let mut cpu = |v| m.judge(Reading { cpu: v, memory: Some(50) });
        assert!(!cpu(None) && !cpu(Some(89)));
        assert!(cpu(Some(90)) && cpu(Some(75)));
        assert!(!cpu(Some(74)) && !cpu(Some(89)));
        assert!(cpu(Some(100)) && !cpu(None));
    }

    #[test]
    fn processor_and_memory_are_judged_apart() {
        let mut m = Monitor::default();
        let mut both = |cpu, memory| m.judge(Reading { cpu: Some(cpu), memory: Some(memory) });
        assert!(both(95, 50));
        // The processor is still pressed, but the memory never was.
        assert!(both(80, 87));
        assert!(!both(10, 87));
        assert!(both(10, 90) && both(10, 85));
        assert!(!both(80, 84));
    }

    #[test]
    fn windows_answers() {
        assert_eq!(std::mem::size_of::<MEMORYSTATUSEX>(), 64);
        let first = times().unwrap();
        assert!(first.idle > 0 && first.idle <= first.total);
        let reading = Monitor::default().sample();
        assert_eq!(reading.cpu, None);
        assert!(reading.memory.is_some_and(|m| m > 0 && m <= 100));
    }
}
