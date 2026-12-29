use std::time::Duration;

use crate::link::Progress;
use crate::protocol::Sees;

const STEPS: [f64; 8] = [5.0, 7.5, 10.0, 12.5, 15.0, 20.0, 24.0, 30.0];
const FIRST_STEP: usize = 4;
const CALM: f64 = 5.0;
const WINDOW: Duration = Duration::from_secs(4);
const TRIES_AGAIN_AFTER: Duration = Duration::from_secs(60);
const FIRST_WAIT: Duration = Duration::from_secs(12);
const SLOWER_AFTER: u32 = 2;
const GAIN: f64 = 1.05;
const READS_BADLY: f64 = 0.6;
const COLOUR_FAILS_BELOW: f64 = 0.36;
const COLOUR_WINDOWS: u8 = 2;
const SYSTEM_EVERY: Duration = Duration::from_millis(250);
const PHASE_WINDOW: Duration = Duration::from_secs(1);
const PHASE_READS_BADLY: f64 = 0.9;
const PHASE_SHIFTS: [f64; 2] = [0.25, 0.75];
const PHASE_HOLDS: Duration = Duration::from_secs(20);
const CAMERA_MARGIN: f64 = 1.1;
const COLOUR_LAYERS_OF_NO_COLOUR: u8 = 1;
const PHASE_WHOLE_PICTURES: u8 = 90;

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
    fn follow(&mut self, now: Duration, read: f64, seen_layers: Option<u8>) -> Option<bool> {
        if !self.is_allowed {
            return None;
        }
        if self.is_on {
            if read >= COLOUR_FAILS_BELOW {
                (self.bad_windows, self.wait) = (0, TRIES_AGAIN_AFTER);
                return None;
            }
            self.bad_windows += 1;
            let sees_no_colour = seen_layers.is_some_and(|layers| layers <= COLOUR_LAYERS_OF_NO_COLOUR);
            if self.bad_windows < COLOUR_WINDOWS && !sees_no_colour {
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

#[derive(Debug, Clone, Copy)]
struct Worse {
    at: Duration,
    wait: Duration,
}

#[derive(Debug)]
pub struct Tempo {
    fixed: Option<f64>,
    step: usize,
    from: Option<(Duration, Progress)>,
    tried: Option<(usize, f64)>,
    worse: [Option<Worse>; STEPS.len()],
    bad: (u32, f64),
    read_percent: Option<u32>,
    colour: Colour,
    sees: Sees,
}

impl Tempo {
    pub fn new(fixed: Option<f64>, colour: bool) -> Tempo {
        let colour = Colour { is_allowed: colour, is_on: colour, bad_windows: 0, off_since: Duration::ZERO, wait: TRIES_AGAIN_AFTER };
        Tempo { fixed, step: FIRST_STEP, from: None, tried: None, worse: [None; STEPS.len()], bad: (0, 0.0), read_percent: None, colour, sees: Sees::default() }
    }

    pub fn hear(&mut self, sees: Sees) {
        self.sees = sees;
    }

    pub fn fps(&self) -> f64 {
        self.fixed.unwrap_or(if self.from.is_some() { STEPS[self.step] } else { CALM })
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
        if let Some(is_on) = self.colour.follow(now, read, self.sees.layers) {
            (self.tried, self.worse, self.bad) = (None, [None; STEPS.len()], (0, 0.0));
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

    fn block(&mut self, step: usize, now: Duration) {
        let wait = self.worse[step].map_or(FIRST_WAIT, |worse| (2 * worse.wait).min(TRIES_AGAIN_AFTER));
        self.worse[step] = Some(Worse { at: now, wait });
    }

    fn next_step(&mut self, now: Duration, read: f64, rate: f64) -> usize {
        if let Some((from, rate_from)) = self.tried.take() {
            if rate < rate_from * GAIN {
                self.block(self.step, now);
                return from;
            }
            self.block(from, now);
            self.worse[self.step] = None;
        }
        self.bad = if read < READS_BADLY { (self.bad.0 + 1, self.bad.1 + rate) } else { (0, 0.0) };
        let is_open = |step: &usize| self.worse[*step].is_none_or(|worse| now - worse.at >= worse.wait);
        let slower = self.step.checked_sub(1).filter(|_| self.bad.0 >= SLOWER_AFTER);
        let is_in_reach = |step: &usize| self.sees.fps.is_none_or(|camera| STEPS[*step] <= f64::from(camera) * CAMERA_MARGIN);
        let faster = Some(self.step + 1).filter(|step| *step < STEPS.len() && self.bad.0 == 0).filter(is_in_reach);
        let Some(next) = [slower, faster].into_iter().flatten().find(is_open) else {
            return self.step;
        };
        let usual = if Some(next) == slower { self.bad.1 / self.bad.0 as f64 } else { rate };
        (self.tried, self.bad) = (Some((self.step, usual)), (0, 0.0));
        next
    }
}

#[derive(Debug, Default)]
pub struct Steady {
    shown: Option<(Duration, Vec<u8>)>,
}

impl Steady {
    pub fn show(&mut self, now: Duration, fresh: Vec<u8>) -> Vec<u8> {
        match &self.shown {
            Some((since, code)) if now.saturating_sub(*since) < SYSTEM_EVERY => code.clone(),
            _ => {
                self.shown = Some((now, fresh.clone()));
                fresh
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct Phase {
    from: Option<(Duration, Progress)>,
    shifts: u32,
    is_bad: bool,
    way: usize,
    moved_at: Option<Duration>,
    lasted: [Option<Duration>; 2],
    sees: Sees,
}

impl Phase {
    pub fn hear(&mut self, sees: Sees) {
        self.sees = sees;
    }

    pub fn follow(&mut self, now: Duration, progress: Option<Progress>, fps: f64) -> Option<Duration> {
        let Some(progress) = progress else {
            self.from = None;
            return None;
        };
        let (since, before) = *self.from.get_or_insert((now, progress));
        if before.object != progress.object || progress.held < before.held || progress.shown < before.shown {
            self.from = Some((now, progress));
            return None;
        }
        let (shown, held) = (progress.shown - before.shown, progress.held - before.held);
        if now.saturating_sub(since) < PHASE_WINDOW || shown == 0 {
            return None;
        }
        self.from = Some((now, progress));
        let are_pictures_whole = self.sees.full_percent.is_some_and(|percent| percent >= PHASE_WHOLE_PICTURES);
        if held as f64 / shown as f64 >= PHASE_READS_BADLY || are_pictures_whole {
            self.is_bad = false;
            return None;
        }
        if !std::mem::replace(&mut self.is_bad, true) {
            self.lasted[self.way] = self.moved_at.map(|at| now.saturating_sub(at)).or(self.lasted[self.way]);
            let other = 1 - self.way;
            let is_better = match (self.lasted[self.way], self.lasted[other]) {
                (Some(this), None) => this < PHASE_HOLDS,
                (Some(this), Some(that)) => that > this,
                _ => false,
            };
            self.way = if is_better { other } else { self.way };
        }
        self.moved_at = Some(now);
        self.shifts += 1;
        Some(Duration::from_secs_f64(PHASE_SHIFTS[self.way] / fps))
    }

    pub fn shifts(&self) -> u32 {
        self.shifts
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
        assert_eq!(speeds(&mut Tempo::new(None, false), 30, |_| 1.0), [20.0, 24.0, 30.0]);
        assert_eq!(speeds(&mut Tempo::new(None, false), 30, |_| 0.75), [20.0, 24.0, 30.0], "lost codes cost nothing if more arrive");
    }

    fn speeds_at(tempo: &mut Tempo, seconds: u32, reads: impl Fn(u32, f64) -> f64) -> Vec<(u32, f64)> {
        let object = Object { id: 7, kind: Kind::List };
        let (mut shown, mut held, mut changes) = (0.0, 0.0, Vec::new());
        for tick in 0..seconds * 10 {
            shown += tempo.fps() / 10.0;
            held += tempo.fps() / 10.0 * reads(tick / 10, tempo.fps());
            let progress = Progress { object, shown: shown as u32, held: held as u32 };
            if let Some(Change::Speed { fps, .. }) = tempo.follow(Duration::from_millis(100 * tick as u64), Some(progress)) {
                changes.push((tick / 10, fps));
            }
        }
        changes
    }

    #[test]
    fn a_speed_that_brings_no_more_codes_is_left_and_tried_again_later_each_time() {
        let camera_limit = |_, fps: f64| (22.0 / fps).min(1.0);
        let changes = speeds_at(&mut Tempo::new(None, false), 200, camera_limit);
        let tries: Vec<u32> = changes.iter().filter(|(_, fps)| *fps == 30.0).map(|(at, _)| *at).collect();
        let waits: Vec<u32> = tries.windows(2).map(|pair| pair[1] - pair[0]).collect();
        assert_eq!(waits, [16, 28, 52, 64], "each try of 30 lasts 4 s, and the wait grows from 12 s to 60 s");
        assert!(changes.iter().all(|(_, fps)| *fps >= 20.0), "{changes:?}");
    }

    #[test]
    fn one_bad_window_does_not_slow_the_pictures() {
        let a_dip = |at: u32, _| if (40..44).contains(&at) { 0.2 } else { 1.0 };
        let changes = speeds_at(&mut Tempo::new(None, false), 120, a_dip);
        assert_eq!(changes.iter().map(|(_, fps)| *fps).collect::<Vec<_>>(), [20.0, 24.0, 30.0], "{changes:?}");
    }

    #[test]
    fn a_slower_speed_after_a_long_loss_is_left_again_after_twelve_seconds() {
        let a_long_loss = |at: u32, _| if (40..52).contains(&at) { 0.2 } else { 1.0 };
        let changes = speeds_at(&mut Tempo::new(None, false), 120, a_long_loss);
        let after: Vec<(u32, f64)> = changes.into_iter().filter(|(at, _)| *at >= 40).collect();
        assert_eq!(after.first().map(|(_, fps)| *fps), Some(24.0), "{after:?}");
        let back = after.iter().find(|(_, fps)| *fps == 30.0).map(|(at, _)| *at);
        assert!(back.is_some_and(|at| at <= 76), "30 pictures/s come back within 24 s of the end of the loss: {after:?}");
        assert_eq!(after.last().map(|(_, fps)| *fps), Some(30.0), "{after:?}");
    }

    #[test]
    fn a_camera_that_is_too_slow_gets_slower_pictures() {
        let slow_camera = |fps: f64| if fps > 12.5 { 0.3 } else { 0.97 };
        assert_eq!(speeds(&mut Tempo::new(None, false), 20, slow_camera), [12.5], "two bad windows, then one step down");
        assert_eq!(speeds(&mut Tempo::new(None, false), 40, slow_camera), [12.5, 15.0, 12.5], "the faster speed is tried again after 12 s");
        assert_eq!(speeds(&mut Tempo::new(None, false), 40, |fps| 3.0 / fps), [12.5, 15.0, 12.5, 15.0], "an equal result is not worth a change");
    }

    #[test]
    fn a_fixed_speed_and_a_missing_answer_change_nothing() {
        let mut fixed = Tempo::new(Some(60.0), false);
        assert_eq!(run(&mut fixed, 30, |_, _| 0.1), []);
        assert_eq!((fixed.fps(), fixed.read_percent()), (60.0, Some(10)));
        let mut tempo = Tempo::new(None, false);
        assert_eq!(tempo.follow(Duration::from_secs(100), None), None);
        assert_eq!((tempo.fps(), tempo.read_percent()), (CALM, None));
    }

    #[test]
    fn the_pictures_are_slow_until_there_is_an_answer_to_follow() {
        let progress = Progress { object: Object { id: 7, kind: Kind::List }, shown: 0, held: 0 };
        let mut tempo = Tempo::new(None, false);
        assert_eq!(tempo.fps(), 5.0, "no answer yet");
        assert_eq!(tempo.follow(Duration::from_secs(1), Some(progress)), None);
        assert_eq!(tempo.fps(), 15.0, "an answer is followed");
        assert_eq!(tempo.follow(Duration::from_secs(2), None), None);
        assert_eq!(tempo.fps(), 5.0, "the answer is gone");
        assert_eq!(speeds(&mut tempo, 30, |_| 1.0), [20.0, 24.0, 30.0]);
        assert_eq!(tempo.follow(Duration::from_secs(40), None), None);
        assert_eq!(tempo.fps(), 5.0, "the speed that was found does not stay without an answer");
        let mut fixed = Tempo::new(Some(24.0), false);
        assert_eq!(fixed.fps(), 24.0);
        assert_eq!(fixed.follow(Duration::from_secs(1), Some(progress)), None);
        assert_eq!(fixed.fps(), 24.0);
        assert_eq!(fixed.follow(Duration::from_secs(2), None), None);
        assert_eq!(fixed.fps(), 24.0);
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
        assert_eq!([colour.follow(at(4), 0.1, None), colour.follow(at(8), 0.1, None)], [None, Some(false)]);
        assert_eq!([colour.follow(at(67), 0.9, None), colour.follow(at(68), 0.9, None)], [None, Some(true)]);
        assert_eq!(colour.follow(at(72), 0.9, None), None, "colour is read");
        assert_eq!([colour.follow(at(76), 0.1, None), colour.follow(at(80), 0.1, None)], [None, Some(false)]);
        assert_eq!([colour.follow(at(139), 0.9, None), colour.follow(at(140), 0.9, None)], [None, Some(true)], "60 s later, not 120 s");
        assert_eq!([colour.follow(at(144), 0.1, None), colour.follow(at(148), 0.1, None)], [None, Some(false)]);
        assert_eq!([colour.follow(at(267), 0.9, None), colour.follow(at(268), 0.9, None)], [None, Some(true)], "no good window: the wait is 120 s");
    }

    #[test]
    fn a_camera_that_reports_no_colour_layer_ends_the_colour_one_window_sooner() {
        let no_colour = |_, is_in_colour| if is_in_colour { 0.3 } else { 0.95 };
        let changes_in = |seconds, layers: Option<u8>| {
            let mut tempo = Tempo::new(Some(10.0), true);
            tempo.hear(Sees { layers, ..Sees::default() });
            run(&mut tempo, seconds, no_colour)
        };
        let off_after = |layers| (1..=12).find(|seconds| changes_in(*seconds, layers) == [Change::Colour { is_on: false, read_percent: 30 }]);
        assert_eq!(off_after(None), Some(9), "two windows of 4 s without the fact");
        assert_eq!(off_after(Some(1)), Some(5), "one window: the other camera reads one layer only");
        assert_eq!(off_after(Some(0)), Some(5));
        assert_eq!(off_after(Some(3)), Some(9), "all layers give codes, so the loss can have another cause");
        let mut tempo = Tempo::new(Some(10.0), true);
        tempo.hear(Sees { layers: Some(1), ..Sees::default() });
        assert_eq!(run(&mut tempo, 30, |_, _| 0.9), [], "codes that are read keep the colour, whatever the fact says");
    }

    #[test]
    fn the_pictures_do_not_get_faster_than_the_other_camera_takes_them() {
        let with_camera = |fps: Option<u8>| {
            let mut tempo = Tempo::new(None, false);
            tempo.hear(Sees { fps, ..Sees::default() });
            speeds(&mut tempo, 30, |_| 1.0)
        };
        assert_eq!(with_camera(None), [20.0, 24.0, 30.0]);
        assert_eq!(with_camera(Some(30)), [20.0, 24.0, 30.0]);
        assert_eq!(with_camera(Some(28)), [20.0, 24.0, 30.0], "a camera rate that is measured a little low changes nothing");
        assert_eq!(with_camera(Some(24)), [20.0, 24.0]);
        assert_eq!(with_camera(Some(15)), [0.0; 0], "the first speed is 15 pictures/s");
        assert_eq!(with_camera(Some(10)), [0.0; 0], "the camera rate never makes the pictures slower by itself");
        let mut tempo = Tempo::new(None, false);
        tempo.hear(Sees { fps: Some(10), ..Sees::default() });
        assert_eq!(speeds(&mut tempo, 40, |fps| if fps > 12.5 { 0.3 } else { 0.97 }), [12.5], "lost codes do, and 15 pictures/s is not tried again");
    }

    #[test]
    fn the_small_code_stays_the_same_for_a_quarter_of_a_second() {
        let at = Duration::from_millis;
        let mut steady = Steady::default();
        assert_eq!(steady.show(at(1000), vec![1]), [1]);
        assert_eq!(steady.show(at(1033), vec![2]), [1]);
        assert_eq!(steady.show(at(1249), vec![3]), [1]);
        assert_eq!(steady.show(at(1250), vec![4]), [4], "250 ms after the code was first shown");
        assert_eq!(steady.show(at(1499), vec![5]), [4], "the time counts from the first picture of a code");
        assert_eq!(steady.show(at(1500), vec![6]), [6]);
    }

    #[test]
    fn pictures_that_are_read_badly_for_one_second_come_a_quarter_of_a_picture_later() {
        let at = Duration::from_millis;
        let list = |shown, held| Some(Progress { object: Object { id: 7, kind: Kind::List }, shown, held });
        let answer = |shown, held| Some(Progress { object: Object { id: 8, kind: Kind::Answer }, shown, held });
        let mut phase = Phase::default();
        assert_eq!(phase.follow(at(0), list(0, 0), 30.0), None);
        assert_eq!(phase.follow(at(900), list(150, 0), 30.0), None, "the window is 1 s");
        assert_eq!(phase.follow(at(1000), list(180, 162), 30.0), None, "90 % is read well");
        assert_eq!(phase.shifts(), 0);
        assert_eq!(phase.follow(at(2000), list(360, 323), 30.0), Some(Duration::from_secs_f64(0.25 / 30.0)), "161 of 180 is below 90 %");
        assert_eq!(phase.follow(at(3000), list(450, 323), 15.0), Some(Duration::from_secs_f64(0.25 / 15.0)), "always the same direction");
        assert_eq!(phase.shifts(), 2);
        assert_eq!(phase.follow(at(4000), list(450, 323), 30.0), None, "nothing was shown");
        assert_eq!(phase.follow(at(4100), list(480, 323), 30.0), Some(Duration::from_secs_f64(0.25 / 30.0)));
        assert_eq!(phase.follow(at(4500), None, 30.0), None);
        assert_eq!(phase.follow(at(5100), list(750, 323), 30.0), None, "a missing answer starts a new window");
        assert_eq!(phase.follow(at(6000), list(1050, 323), 30.0), None);
        assert_eq!(phase.follow(at(6100), answer(60, 0), 30.0), None, "another object starts a new window");
        assert_eq!(phase.follow(at(6500), answer(30, 0), 30.0), None, "a count that goes down starts a new window");
        assert_eq!(phase.follow(at(7400), answer(300, 0), 30.0), None);
        assert_eq!(phase.follow(at(7500), answer(330, 0), 30.0), Some(Duration::from_secs_f64(0.25 / 30.0)));
        assert_eq!(phase.shifts(), 4);
    }

    #[test]
    fn the_picture_clock_stays_while_the_other_camera_reads_each_picture_completely() {
        let at = Duration::from_millis;
        let list = |shown, held| Some(Progress { object: Object { id: 7, kind: Kind::List }, shown, held });
        let whole = |full_percent| Sees { full_percent, ..Sees::default() };
        let mut phase = Phase::default();
        phase.hear(whole(Some(100)));
        assert_eq!(phase.follow(at(0), list(0, 0), 30.0), None);
        assert_eq!(phase.follow(at(2000), list(360, 180), 30.0), None, "half is lost, but no picture is mixed");
        phase.hear(whole(Some(90)));
        assert_eq!(phase.follow(at(4000), list(720, 360), 30.0), None);
        phase.hear(whole(Some(89)));
        assert_eq!(phase.follow(at(6000), list(1080, 540), 30.0), Some(Duration::from_secs_f64(0.25 / 30.0)), "mixed pictures move the clock");
        phase.hear(whole(None));
        assert_eq!(phase.follow(at(8000), list(1440, 720), 30.0), Some(Duration::from_secs_f64(0.25 / 30.0)), "not known: the rule is as before");
        phase.hear(whole(Some(100)));
        assert_eq!(phase.follow(at(10000), list(1800, 900), 30.0), None);
        assert_eq!(phase.shifts(), 2);
    }

    const PICTURE: f64 = 1.0 / 30.0;
    const EXPOSURE: f64 = 0.006;
    const CAMERA_STARTS: f64 = 0.010;
    const CODES: u32 = 6;

    struct Seen {
        longest_blind: f64,
        held_share: f64,
        shifts: u32,
    }

    fn drifting_camera(seconds: u32, drift: f64, moves_the_clock: bool) -> Seen {
        let object = Object { id: 7, kind: Kind::List };
        let mut phase = Phase::default();
        let (mut changes, mut next_change) = (Vec::new(), 0.0);
        let (mut camera, mut last_clean, mut longest_blind) = (CAMERA_STARTS, CAMERA_STARTS, 0.0_f64);
        let (mut last_held, mut held) = (None, 0);
        for tick in 1..=seconds as u64 * 10 {
            let now = tick as f64 / 10.0;
            while next_change <= now {
                changes.push(next_change);
                next_change += PICTURE;
            }
            while camera + EXPOSURE <= now {
                let picture = changes.iter().rposition(|change| *change <= camera + EXPOSURE).filter(|at| changes[*at] < camera);
                if let Some(picture) = picture {
                    (longest_blind, last_clean) = (longest_blind.max(camera - last_clean), camera);
                    if last_held != Some(picture) {
                        (last_held, held) = (Some(picture), held + 1);
                    }
                }
                camera += PICTURE * drift;
            }
            let progress = Progress { object, shown: CODES * changes.len() as u32, held: CODES * held };
            let shift = phase.follow(Duration::from_millis(100 * tick), Some(progress), 1.0 / PICTURE);
            if moves_the_clock {
                next_change += shift.map_or(0.0, |shift| shift.as_secs_f64());
            }
        }
        let longest_blind = longest_blind.max(seconds as f64 - last_clean);
        Seen { longest_blind, held_share: held as f64 / changes.len() as f64, shifts: phase.shifts() }
    }

    #[test]
    fn a_camera_that_drifts_into_the_picture_change_is_moved_out_of_it() {
        let alone = drifting_camera(120, 1.0007, false);
        assert!(alone.longest_blind > 5.0, "without a move the camera is blind for {:.1} s", alone.longest_blind);
        let moved = drifting_camera(120, 1.0007, true);
        assert!(moved.longest_blind < 5.0, "blind for {:.1} s after {} moves", moved.longest_blind, moved.shifts);
        assert!(moved.held_share > 0.95, "{:.3} of the pictures are held after {} moves", moved.held_share, moved.shifts);
    }

    #[test]
    fn the_clock_moves_help_for_a_slower_and_for_a_faster_camera() {
        for drift in [0.9980, 0.9990, 0.9997, 1.0003, 1.0010, 1.0020] {
            let (alone, moved) = (drifting_camera(240, drift, false), drifting_camera(240, drift, true));
            assert!(moved.longest_blind < 3.0, "drift {drift}: blind for {:.1} s", moved.longest_blind);
            assert!(moved.held_share > alone.held_share + 0.05, "drift {drift}: {:.3} with moves, {:.3} without", moved.held_share, alone.held_share);
            assert!(moved.held_share > 0.94, "drift {drift}: {:.3} of the pictures are held", moved.held_share);
        }
    }

    #[test]
    fn a_move_that_does_not_hold_for_twenty_seconds_goes_the_other_way_next_time() {
        let object = Object { id: 7, kind: Kind::List };
        let mut phase = Phase::default();
        let (mut shown, mut held) = (0, 0);
        let mut windows = |phase: &mut Phase, reads: &[u32]| -> Vec<Option<u64>> {
            let moves = reads.iter().map(|read| {
                let moved = phase.follow(Duration::from_secs(2 * (shown / 100) as u64), Some(Progress { object, shown, held }), 25.0);
                (shown, held) = (shown + 100, held + read);
                moved.map(|moved| moved.as_millis() as u64)
            });
            moves.collect()
        };
        assert_eq!(windows(&mut phase, &[10, 95, 95, 10]), [None, Some(10), None, None], "the first move is a quarter of 40 ms");
        assert_eq!(windows(&mut phase, &[95]), [Some(30)], "the loss came back after 6 s: three quarters go the other way");
        assert_eq!(windows(&mut phase, &[95; 12]), [None; 12]);
        assert_eq!(windows(&mut phase, &[10, 10, 95]), [None, Some(30), Some(30)], "this way held for 26 s, so it stays");
        assert_eq!(phase.shifts(), 4);
    }
}
