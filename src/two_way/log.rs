use std::collections::VecDeque;
use std::time::Duration;

const MOST_ENTRIES: usize = 1000;
const PACE_AFTER: Duration = Duration::from_secs(3);
const MOST_SECONDS: f64 = 359_999.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Info,
    Good,
    Busy,
    Warn,
    Bad,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub at: Duration,
    pub mark: Mark,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Log {
    entries: VecDeque<Entry>,
    told: u64,
}

impl Log {
    pub fn tell(&mut self, at: Duration, mark: Mark, text: impl Into<String>) {
        self.entries.push_back(Entry { at, mark, text: text.into() });
        self.told += 1;
        if self.entries.len() > MOST_ENTRIES {
            self.entries.pop_front();
        }
    }

    pub fn last(&self, count: usize) -> impl Iterator<Item = &Entry> {
        self.entries.iter().skip(self.entries.len().saturating_sub(count))
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn told(&self) -> u64 {
        self.told
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Speed {
    pub bytes_per_second: f64,
    pub seconds_left: f64,
}

impl Speed {
    pub fn left(&self) -> String {
        clock(Duration::from_secs_f64(self.seconds_left.min(MOST_SECONDS).ceil()))
    }
}

#[derive(Debug, Default)]
pub struct Pace {
    from: Option<(Duration, u64)>,
}

impl Pace {
    pub fn stop(&mut self) {
        self.from = None;
    }

    pub fn speed(&mut self, now: Duration, moved: u64, whole: u64) -> Option<Speed> {
        let (since, before) = *self.from.get_or_insert((now, moved));
        if moved < before {
            self.from = Some((now, moved));
            return None;
        }
        let (time, gained) = (now.saturating_sub(since), moved - before);
        let bytes_per_second = gained as f64 / time.as_secs_f64();
        let left = whole.saturating_sub(moved) as f64;
        (time >= PACE_AFTER && gained > 0).then_some(Speed { bytes_per_second, seconds_left: left / bytes_per_second })
    }
}

pub fn clock(time: Duration) -> String {
    let secs = time.as_secs();
    match secs / 3600 {
        0 => format!("{}:{:02}", secs / 60, secs % 60),
        hours => format!("{hours}:{:02}:{:02}", secs % 3600 / 60, secs % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_keeps_the_newest_entries() {
        let mut log = Log::default();
        assert!(log.is_empty() && log.last(3).next().is_none());
        for number in 0..MOST_ENTRIES + 5 {
            log.tell(Duration::ZERO, Mark::Info, number.to_string());
        }
        let last: Vec<&str> = log.last(2).map(|entry| entry.text.as_str()).collect();
        assert_eq!(last, ["1003", "1004"]);
        assert_eq!(log.last(usize::MAX).count(), MOST_ENTRIES);
    }

    #[test]
    fn the_speed_needs_time_and_new_bytes() {
        let at = Duration::from_secs;
        let mut pace = Pace::default();
        assert_eq!(pace.speed(at(10), 100, 1000), None);
        assert_eq!(pace.speed(at(12), 200, 1000), None, "too early");
        assert_eq!(pace.speed(at(20), 100, 1000), None, "nothing moved");
        let speed = pace.speed(at(20), 600, 1000).unwrap();
        assert_eq!((speed.bytes_per_second, speed.left()), (50.0, "0:08".to_string()));
        assert_eq!(pace.speed(at(21), 0, 5000), None, "the next object starts again");
        assert_eq!(pace.speed(at(31), 1000, 5000).unwrap().bytes_per_second, 100.0);
    }

    #[test]
    fn the_clock_shows_hours_only_if_there_are_some() {
        assert_eq!(clock(Duration::from_secs(75)), "1:15");
        assert_eq!(clock(Duration::from_secs(3 * 3600 + 62)), "3:01:02");
    }
}
