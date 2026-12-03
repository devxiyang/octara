use octara_core::model::memory::MemoryPressure;
use std::{
    fs,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const SYSTEM_PSI: &str = "/proc/pressure/memory";

pub(crate) struct Monitor {
    cgroup: Option<PathBuf>,
    deadline: Instant,
    events: Option<Events>,
    pressure: MemoryPressure,
}

impl Monitor {
    pub(crate) fn new(now: Instant) -> Option<Self> {
        let cgroup = fs::read_to_string("/proc/self/cgroup").ok().and_then(|text| cgroup_path(&text)).filter(|path| path.is_dir());
        let events = cgroup.as_deref().and_then(read_events);
        if cgroup.is_none() && !Path::new(SYSTEM_PSI).is_file() {
            return None;
        }
        Some(Self { cgroup, deadline: now, events, pressure: MemoryPressure::Normal })
    }

    pub(crate) fn deadline(&self) -> Instant {
        self.deadline
    }

    pub(crate) fn poll(&mut self, now: Instant) -> Option<MemoryPressure> {
        if now < self.deadline {
            return None;
        }
        self.deadline = now + POLL_INTERVAL;
        let psi = self
            .cgroup
            .as_ref()
            .and_then(|group| fs::read_to_string(group.join("memory.pressure")).ok())
            .or_else(|| fs::read_to_string(SYSTEM_PSI).ok())
            .as_deref()
            .and_then(psi_pressure);
        let events = self.cgroup.as_deref().and_then(read_events);
        let transition = events.zip(self.events).map(|(latest, previous)| latest.pressure_since(previous));
        if let Some(events) = events {
            self.events = Some(events);
        }
        let pressure = psi.into_iter().chain(transition).max()?;
        (std::mem::replace(&mut self.pressure, pressure) != pressure).then_some(pressure)
    }
}

fn cgroup_path(text: &str) -> Option<PathBuf> {
    let relative = Path::new(text.lines().find_map(|line| line.strip_prefix("0::/"))?);
    relative.components().all(|component| matches!(component, Component::Normal(_))).then(|| Path::new("/sys/fs/cgroup").join(relative))
}

#[derive(Clone, Copy, Default)]
struct Events {
    high: u64,
    max: u64,
    oom: u64,
    oom_kill: u64,
}

impl Events {
    fn parse(text: &str) -> Option<Self> {
        let mut events = Self::default();
        let mut seen = false;
        for line in text.lines() {
            let mut columns = line.split_ascii_whitespace();
            let counter = match columns.next() {
                Some("high") => &mut events.high,
                Some("max") => &mut events.max,
                Some("oom") => &mut events.oom,
                Some("oom_kill") => &mut events.oom_kill,
                _ => continue,
            };
            *counter = columns.next()?.parse().ok()?;
            seen = true;
        }
        seen.then_some(events)
    }

    fn pressure_since(self, previous: Self) -> MemoryPressure {
        if self.max > previous.max || self.oom > previous.oom || self.oom_kill > previous.oom_kill {
            MemoryPressure::Critical
        } else if self.high > previous.high {
            MemoryPressure::Warning
        } else {
            MemoryPressure::Normal
        }
    }
}

fn read_events(cgroup: &Path) -> Option<Events> {
    Events::parse(&fs::read_to_string(cgroup.join("memory.events")).ok()?)
}

fn psi_pressure(text: &str) -> Option<MemoryPressure> {
    // avg10 is the 10-second percentage of stalled wall time.
    const WARNING_PARTIAL_STALL: f32 = 10.0;
    const CRITICAL_FULL_STALL: f32 = 1.0;
    text.lines()
        .filter_map(|line| {
            let mut columns = line.split_ascii_whitespace();
            let (threshold, pressure) = match columns.next()? {
                "some" => (WARNING_PARTIAL_STALL, MemoryPressure::Warning),
                "full" => (CRITICAL_FULL_STALL, MemoryPressure::Critical),
                _ => return None,
            };
            let stalled: f32 = columns.find_map(|column| column.strip_prefix("avg10="))?.parse().ok()?;
            (0.0..=100.0).contains(&stalled).then_some(if stalled >= threshold { pressure } else { MemoryPressure::Normal })
        })
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_stalls_and_cgroup_counter_advances_classify_pressure() {
        assert_eq!(psi_pressure("some avg10=9.99\nfull avg10=0.99"), Some(MemoryPressure::Normal));
        assert_eq!(psi_pressure("some avg10=10.00\nfull avg10=0.99"), Some(MemoryPressure::Warning));
        assert_eq!(psi_pressure("some avg10=30.00\nfull avg10=1.00"), Some(MemoryPressure::Critical));

        let prior = Events::parse("low 8\nhigh 16\nmax 2\noom 0\noom_kill 0").unwrap();
        let warning = Events::parse("high 17\nmax 2").unwrap();
        let critical = Events::parse("high 17\nmax 3").unwrap();
        assert_eq!(warning.pressure_since(prior), MemoryPressure::Warning);
        assert_eq!(critical.pressure_since(warning), MemoryPressure::Critical);
        assert_eq!(critical.pressure_since(critical), MemoryPressure::Normal);
        assert!(cgroup_path("0::/../../other").is_none());
    }
}
