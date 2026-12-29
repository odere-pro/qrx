use std::time::Duration;

use crate::link::Progress;

const STEPS: [f64; 8] = [5.0, 7.5, 10.0, 12.5, 15.0, 20.0, 24.0, 30.0];
const FIRST_STEP: usize = 4;
const WINDOW: Duration = Duration::from_secs(4);
const TRIES_AGAIN_AFTER: Duration = Duration::from_secs(60);
const GAIN: f64 = 1.05;
const READS_BADLY: f64 = 0.6;
const COLOUR_FAILS_BELOW: f64 = 0.36;
const COLOUR_WINDOWS: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Change {
    Speed { fps: f64, read_percent: u32 },
    Colour { is_on: bool, read_percent: u32 },
}

#[derive(Debug)]
struct Colour {
    is_allowed: bool,
    is_on: bool,
    bad_windows: u8,
    off_since: Duration,
    wait: Duration,
}

impl Colour {
    fn follow(&mut self, now: Duration, read: f64) -> Option<bool> {
        if !self.is_allowed {
            return None;
        }
        if self.is_on {
            if read >= COLOUR_FAILS_BELOW {
                (self.bad_windows, self.wait) = (0, TRIES_AGAIN_AFTER);
                return None;
            }
            self.bad_windows += 1;
            if self.bad_windows < COLOUR_WINDOWS {
                return None;
            }
            (self.is_on, self.bad_windows, self.off_since) = (false, 0, now);
            return Some(false);
        }
        if now.saturating_sub(self.off_since) < self.wait {
            return None;
        }
        (self.is_on, self.wait) = (true, 2 * self.wait);
        Some(true)
    }
}

#[derive(Debug)]
pub struct Tempo {
    fixed: Option<f64>,
    step: usize,
    from: Option<(Duration, Progress)>,
    tried: Option<(usize, f64)>,
    worse: [Option<Duration>; STEPS.len()],
    read_percent: Option<u32>,
    colour: Colour,
}

impl Tempo {
    pub fn new(fixed: Option<f64>, colour: bool) -> Tempo {
        let colour = Colour { is_allowed: colour, is_on: colour, bad_windows: 0, off_since: Duration::ZERO, wait: TRIES_AGAIN_AFTER };
        Tempo { fixed, step: FIRST_STEP, from: None, tried: None, worse: [None; STEPS.len()], read_percent: None, colour }
    }

    pub fn fps(&self) -> f64 {
        self.fixed.unwrap_or(STEPS[self.step])
    }

    pub fn is_in_colour(&self) -> bool {
        self.colour.is_on
    }

    pub fn read_percent(&self) -> Option<u32> {
        self.read_percent
    }

    pub fn follow(&mut self, now: Duration, progress: Option<Progress>) -> Option<Change> {
        let Some(progress) = progress else {
            (self.from, self.read_percent) = (None, None);
            return None;
        };
        let (since, before) = *self.from.get_or_insert((now, progress));
        if before.object != progress.object || progress.held < before.held || progress.shown < before.shown {
            self.from = Some((now, progress));
            return None;
        }
        let (shown, held) = (progress.shown - before.shown, (progress.held - before.held) as f64);
        if now - since < WINDOW || shown == 0 {
            return None;
        }
        self.from = Some((now, progress));
        let read = held / shown as f64;
        let read_percent = (100.0 * read.min(1.0)).round() as u32;
        self.read_percent = Some(read_percent);
        if let Some(is_on) = self.colour.follow(now, read) {
            (self.tried, self.worse) = (None, [None; STEPS.len()]);
            return Some(Change::Colour { is_on, read_percent });
        }
        if self.fixed.is_some() {
            return None;
        }
        let next = self.next_step(now, read, held / (now - since).as_secs_f64());
        let is_new = next != self.step;
        self.step = next;
        is_new.then(|| Change::Speed { fps: self.fps(), read_percent })
    }

    fn next_step(&mut self, now: Duration, read: f64, rate: f64) -> usize {
        if let Some((from, rate_from)) = self.tried.take() {
            if rate < rate_from * GAIN {
                self.worse[self.step] = Some(now);
                return from;
            }
            self.worse[from] = Some(now);
        }
        let is_open = |step: &usize| self.worse[*step].is_none_or(|at| now - at >= TRIES_AGAIN_AFTER);
        let slower = self.step.checked_sub(1).filter(|_| read < READS_BADLY);
        let faster = Some(self.step + 1).filter(|step| *step < STEPS.len());
        let Some(next) = [slower, faster].into_iter().flatten().find(is_open) else {
            return self.step;
        };
        self.tried = Some((self.step, rate));
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Kind, Object};

    fn run(tempo: &mut Tempo, seconds: u32, reads: impl Fn(f64, bool) -> f64) -> Vec<Change> {
        let object = Object { id: 7, kind: Kind::List };
        let (mut shown, mut held, mut changes) = (0.0, 0.0, Vec::new());
        for tick in 0..seconds * 10 {
            let codes = tempo.fps() / 10.0 * if tempo.is_in_colour() { 3.0 } else { 1.0 };
            shown += codes;
            held += codes * reads(tempo.fps(), tempo.is_in_colour());
            let progress = Progress { object, shown: shown as u32, held: held as u32 };
            changes.extend(tempo.follow(Duration::from_millis(100 * tick as u64), Some(progress)));
        }
        changes
    }

    fn speeds(tempo: &mut Tempo, seconds: u32, reads: impl Fn(f64) -> f64) -> Vec<f64> {
        let changes = run(tempo, seconds, |fps, _| reads(fps));
        changes.iter().map(|change| if let Change::Speed { fps, .. } = change { *fps } else { 0.0 }).collect()
    }

    #[test]
    fn the_pictures_get_faster_while_more_codes_arrive_each_second() {
        let mut tempo = Tempo::new(None, false);
        assert_eq!(tempo.fps(), 15.0);
        assert_eq!(speeds(&mut tempo, 30, |_| 1.0), [20.0, 24.0, 30.0]);
        assert_eq!(speeds(&mut Tempo::new(None, false), 30, |_| 0.75), [20.0, 24.0, 30.0], "lost codes cost nothing if more arrive");
    }

    #[test]
    fn a_speed_that_brings_no_more_codes_is_left_and_not_tried_again_soon() {
        let camera_limit = |fps: f64| (22.0 / fps).min(1.0);
        assert_eq!(speeds(&mut Tempo::new(None, false), 60, camera_limit), [20.0, 24.0, 30.0, 24.0]);
        assert_eq!(speeds(&mut Tempo::new(None, false), 140, camera_limit), [20.0, 24.0, 30.0, 24.0, 30.0, 24.0]);
    }

    #[test]
    fn a_camera_that_is_too_slow_gets_slower_pictures() {
        let slow_camera = |fps: f64| if fps > 12.5 { 0.3 } else { 0.97 };
        assert_eq!(speeds(&mut Tempo::new(None, false), 40, slow_camera), [12.5]);
        assert_eq!(speeds(&mut Tempo::new(None, false), 40, |fps| 3.0 / fps), [12.5, 15.0, 20.0, 15.0], "an equal result is not worth a change");
    }

    #[test]
    fn a_fixed_speed_and_a_missing_answer_change_nothing() {
        let mut fixed = Tempo::new(Some(60.0), false);
        assert_eq!(run(&mut fixed, 30, |_, _| 0.1), []);
        assert_eq!((fixed.fps(), fixed.read_percent()), (60.0, Some(10)));
        let mut tempo = Tempo::new(None, false);
        assert_eq!(tempo.follow(Duration::from_secs(100), None), None);
        assert_eq!((tempo.fps(), tempo.read_percent()), (15.0, None));
    }

    #[test]
    fn colour_codes_that_are_not_read_give_way_to_black_and_white() {
        let mut tempo = Tempo::new(Some(10.0), true);
        assert!(tempo.is_in_colour());
        assert_eq!(run(&mut tempo, 30, |_, _| 0.9), [], "colour stays while it is read");
        let mut tempo = Tempo::new(Some(10.0), true);
        let no_colour = |_, is_in_colour| if is_in_colour { 0.0 } else { 0.95 };
        assert_eq!(run(&mut tempo, 60, no_colour), [Change::Colour { is_on: false, read_percent: 0 }]);
        assert!(!tempo.is_in_colour());
        let later: Vec<bool> =
            run(&mut tempo, 190, no_colour).iter().map(|change| matches!(change, Change::Colour { is_on: true, .. })).collect();
        assert_eq!(later, [true, false], "the next try comes later each time");
        assert!(!Tempo::new(None, false).is_in_colour());
    }

    #[test]
    fn colour_that_works_again_is_tried_soon_after_the_next_failure() {
        let at = Duration::from_secs;
        let mut colour = Colour { is_allowed: true, is_on: true, bad_windows: 0, off_since: Duration::ZERO, wait: TRIES_AGAIN_AFTER };
        assert_eq!([colour.follow(at(4), 0.1), colour.follow(at(8), 0.1)], [None, Some(false)]);
        assert_eq!([colour.follow(at(67), 0.9), colour.follow(at(68), 0.9)], [None, Some(true)]);
        assert_eq!(colour.follow(at(72), 0.9), None, "colour is read");
        assert_eq!([colour.follow(at(76), 0.1), colour.follow(at(80), 0.1)], [None, Some(false)]);
        assert_eq!([colour.follow(at(139), 0.9), colour.follow(at(140), 0.9)], [None, Some(true)], "60 s later, not 120 s");
        assert_eq!([colour.follow(at(144), 0.1), colour.follow(at(148), 0.1)], [None, Some(false)]);
        assert_eq!([colour.follow(at(267), 0.9), colour.follow(at(268), 0.9)], [None, Some(true)], "no good window: the wait is 120 s");
    }
}
