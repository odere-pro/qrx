use crossterm::terminal;
use std::collections::VecDeque;
use std::io::{Write, stderr};
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::bundle::printable;
use crate::control::State;
use crate::decode::Sight;
use crate::protocol::{Meta, OTI_LEN};
use crate::recv::RecvStats;
use crate::send::human_bytes;

const RATE_WINDOW: f64 = 10.0;
const RATE_AFTER: f64 = 1.0;
const QUIET_AFTER: f64 = 3.0;
const SIGHT_LASTS: f64 = 1.5;
const REDRAW: Duration = Duration::from_millis(100);
const TICK: Duration = Duration::from_millis(500);
const BAR: std::ops::RangeInclusive<usize> = 10..=30;
const MOST_FILES: usize = 10;
pub const LINE_COLS: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileProgress {
    pub name: String,
    pub size: u64,
    pub held: u64,
    pub total: u64,
}

impl FileProgress {
    pub fn is_complete(&self) -> bool {
        self.held >= self.total
    }

    fn rank(&self) -> u8 {
        match self.held {
            held if held >= self.total => 2,
            0 => 1,
            _ => 0,
        }
    }

    fn line(&self, cols: usize, done: &str) -> String {
        let state = match self.rank() {
            2 => done.to_string(),
            1 => "waiting".to_string(),
            _ => format!("{}%", percent(self.held, self.total)),
        };
        let size = human_bytes(self.size);
        let room = cols.saturating_sub(2 + 8 + 2 + 3 + size.len());
        format!("  {state:>8}  {} ({size})", keep_end(&printable(&self.name), room))
    }
}

pub fn per_file(meta: &Meta, body: u64, transfer_len: u64, count: &dyn Fn(Range<u64>) -> (u64, u64)) -> Vec<FileProgress> {
    let longest = transfer_len.saturating_sub(body);
    let (mut start, mut last_end) = (0, 0);
    meta.files
        .iter()
        .map(|file| {
            let end = file.end.min(longest);
            if end > last_end {
                (start, last_end) = (last_end, end);
            }
            let (held, total) = count(body + start..body + last_end);
            FileProgress { name: file.name.clone(), size: file.size, held, total }
        })
        .collect()
}

pub fn list_files(files: &[FileProgress], cols: usize, room: usize, done: &str) -> Vec<String> {
    let room = room.min(MOST_FILES);
    if room == 0 {
        return Vec::new();
    }
    let shown = if files.len() > room { room - 1 } else { files.len() };
    let mut chosen: Vec<usize> = (0..files.len()).collect();
    chosen.sort_by_key(|&index| files[index].rank());
    chosen.truncate(shown);
    chosen.sort();
    let mut lines: Vec<String> = chosen.iter().map(|&index| files[index].line(cols, done)).collect();
    if shown < files.len() {
        lines.push(format!("  and {} more", files.len() - shown));
    }
    lines
}

fn with_bar(done: u64, text: &str, cols: usize) -> String {
    let bar = cols.saturating_sub(text.len() + 2).clamp(*BAR.start(), *BAR.end());
    let filled = bar * done as usize / 100;
    format!("[{}{}]{text}", "#".repeat(filled), "-".repeat(bar - filled))
}

#[derive(Debug, Clone, Default)]
pub struct Showing {
    pub state: State,
    pub shown: u64,
    pub planned: u64,
    pub frames: u64,
    pub fps: f64,
    pub resend: bool,
    pub files: Vec<FileProgress>,
}

impl Showing {
    fn everything(&self) -> String {
        match self.files.len() {
            _ if self.resend => format!("{} missing packets", self.planned),
            0 => format!("{} packets", self.planned),
            1 => "1 file".to_string(),
            files => format!("{files} files"),
        }
    }

    fn part(&self) -> String {
        let complete = self.files.iter().filter(|file| file.is_complete()).count();
        match self.files.len() {
            0 => format!("{} of {}", self.shown, self.everything()),
            _ => format!("{complete} of {}", self.everything()),
        }
    }

    fn headline(&self, cols: usize, short: bool) -> String {
        let state = self.state.label();
        if self.shown >= self.planned {
            let passes = self.frames as f64 / self.planned.max(1) as f64;
            return format!("{state} | {} shown | repair frames follow ({passes:.1}x)", self.everything());
        }
        let done = percent(self.shown, self.planned);
        let mut text = format!(" {done:>3}%");
        if !short {
            text += &format!(" | {} shown", self.part());
        }
        if self.state == State::InProgress {
            text += &format!(" | {}", time_left((self.planned - self.shown) as f64 / self.fps));
        }
        format!("{state} | {}", with_bar(done, &text, cols.saturating_sub(state.len() + 3)))
    }

    pub fn lines(&self, note: Option<&str>, details: &str, cols: usize, rows: usize) -> Vec<String> {
        let note = note.map(|note| format!("{note} | ")).unwrap_or_default();
        let keys = self.state.keys();
        let taken = note.len() + if rows < 2 { keys.len() + 3 } else { 0 };
        let headline = format!("{note}{}", self.headline(cols.saturating_sub(taken), rows < 2));
        let mut lines = match rows {
            0 | 1 => vec![format!("{headline} | {keys} | {details}")],
            2 => vec![headline, format!("{keys} | {details}")],
            _ => vec![headline, keys.to_string(), details.to_string()],
        };
        lines.extend(list_files(&self.files, cols, rows.saturating_sub(3), "shown"));
        lines.iter().map(|line| keep_start(line, cols)).collect()
    }

    pub fn verdict(&self) -> String {
        if self.shown >= self.planned {
            return format!("{}: {} shown in full; the receiver says if it needs more", self.state.label(), self.everything());
        }
        let mut lines = vec![format!("{}: {} shown in full", self.state.label(), self.part())];
        let open: Vec<FileProgress> = self.files.iter().filter(|file| !file.is_complete()).cloned().collect();
        lines.extend(list_files(&open, LINE_COLS, MOST_FILES, "shown"));
        lines.join("\n")
    }
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub stats: RecvStats,
    pub transfer: Option<(u32, [u8; OTI_LEN])>,
    pub symbol_size: usize,
    pub complete: bool,
    pub files: Vec<FileProgress>,
}

fn percent(part: u64, whole: u64) -> u64 {
    (100 * part.min(whole)).checked_div(whole).unwrap_or(0)
}

fn width(c: char) -> usize {
    match c {
        '\0'..'\u{1100}' | '\u{2010}'..='\u{2027}' | '\u{2190}'..='\u{21ff}' | '\u{2500}'..='\u{25fc}' | '✓' | '✗' => 1,
        _ => 2,
    }
}

pub(crate) fn text_width(text: &str) -> usize {
    text.chars().map(width).sum()
}

pub(crate) fn keep_start(text: &str, cols: usize) -> String {
    let mut used = 0;
    text.chars()
        .take_while(|&c| {
            used += width(c);
            used <= cols
        })
        .collect()
}

pub(crate) fn keep_end(text: &str, cols: usize) -> String {
    if text_width(text) <= cols {
        return text.to_string();
    }
    let mut used = 3;
    let mut tail: Vec<char> = text
        .chars()
        .rev()
        .take_while(|&c| {
            used += width(c);
            used <= cols
        })
        .collect();
    tail.reverse();
    format!("...{}", tail.into_iter().collect::<String>())
}

pub(crate) fn time_left(secs: f64) -> String {
    let secs = secs.ceil() as u64;
    match secs {
        0..60 => format!("about {secs} s left"),
        60..3600 => format!("about {} min {} s left", secs / 60, secs % 60),
        _ => format!("about {} h {} min left", secs / 3600, secs % 3600 / 60),
    }
}

#[derive(Default)]
struct Board {
    snapshot: Snapshot,
    window: VecDeque<(f64, u64)>,
    last_new: f64,
    last_picture: f64,
    sights: Vec<(f64, Sight)>,
    opening: bool,
    paused: bool,
    keys: bool,
    ended: Option<State>,
}

impl Board {
    fn state(&self) -> State {
        match self.ended {
            Some(state) => state,
            None if self.paused => State::Paused,
            None if self.snapshot.stats.packets_needed == 0 => State::NotStarted,
            None => State::InProgress,
        }
    }

    fn resume_clock(&mut self, now: f64) {
        self.window.clear();
        self.last_new = now;
        self.last_picture = now;
    }

    fn pause(&mut self, now: f64, paused: bool) {
        self.paused = paused;
        self.resume_clock(now);
    }

    fn observe(&mut self, now: f64, snapshot: Snapshot, sight: Sight) {
        if snapshot.stats.frames_seen > self.snapshot.stats.frames_seen {
            self.last_picture = now;
            self.sights.retain(|(at, seen)| *seen != sight && now - at < SIGHT_LASTS);
            self.sights.push((now, sight));
        }
        let (before, after) = (self.snapshot.stats.packets_unique, snapshot.stats.packets_unique);
        if snapshot.transfer != self.snapshot.transfer || after < before {
            self.window.clear();
            self.last_new = now;
        } else if after > before {
            self.last_new = now;
        }
        self.window.push_back((now, after));
        while self.window.len() > 2 && now - self.window[1].0 >= RATE_WINDOW {
            self.window.pop_front();
        }
        self.snapshot = snapshot;
    }

    fn packets_per_second(&self, now: f64) -> Option<f64> {
        let (first, last) = (self.window.front()?, self.window.back()?);
        let secs = now - first.0;
        (secs >= RATE_AFTER).then(|| (last.1 - first.1) as f64 / secs)
    }

    fn headline(&self, now: f64, cols: usize) -> String {
        let (state, stats) = (self.state(), &self.snapshot.stats);
        let active = matches!(state, State::NotStarted | State::InProgress);
        let done = if self.snapshot.complete { 100 } else { percent(stats.packets_unique, stats.packets_needed).min(99) };
        let rate = self.packets_per_second(now).filter(|_| stats.packets_needed > 0 && active);
        let missing = stats.packets_needed.saturating_sub(stats.packets_unique).max(1);
        let speed = rate.map(|rate| format!(" | {:.1} KB/s", rate * self.snapshot.symbol_size as f64 / 1024.0)).unwrap_or_default();
        let left = match rate {
            _ if self.snapshot.complete => " | complete".to_string(),
            _ if !active => String::new(),
            _ if self.opening => " | opening the camera".to_string(),
            _ if stats.packets_needed == 0 => " | waiting for the first frame".to_string(),
            Some(rate) if rate > 0.0 => format!(" | {}", time_left(missing as f64 / rate)),
            Some(_) => " | time left unknown".to_string(),
            None => " | estimating the time left".to_string(),
        };
        let label = state.label();
        format!("{label} | {}", with_bar(done, &format!(" {done:>3}%{speed}{left}"), cols.saturating_sub(label.len() + 3)))
    }

    fn sight(&self, now: f64) -> Sight {
        self.sights.iter().filter(|(at, _)| now - at < SIGHT_LASTS).map(|(_, sight)| *sight).max().unwrap_or_default()
    }

    fn remark(&self, now: f64) -> Option<String> {
        if self.snapshot.complete || self.opening || self.paused || self.ended.is_some() {
            return None;
        }
        let dark = now - self.last_picture;
        if dark >= QUIET_AFTER {
            return Some(format!("no new picture for {dark:.0} s"));
        }
        let quiet = now - self.last_new;
        let nothing_yet = self.snapshot.stats.packets_needed == 0;
        if self.snapshot.stats.frames_seen == 0 || (!nothing_yet && quiet < QUIET_AFTER) {
            return None;
        }
        let seen = self.sight(now).describe();
        Some(if nothing_yet { seen } else { format!("no new packet for {quiet:.0} s: {seen}") })
    }

    fn file_lines(&self, cols: usize, room: usize) -> Vec<String> {
        let files = &self.snapshot.files;
        if files.is_empty() || room < 2 {
            return Vec::new();
        }
        let received = files.iter().filter(|file| file.is_complete()).count();
        let note = if self.snapshot.complete || self.ended.is_some() { "" } else { "; gaps fill in when the transfer completes" };
        let mut lines = vec![format!("{received} of {} files received{note}", files.len())];
        lines.extend(list_files(files, cols, room - 1, "received"));
        lines
    }

    fn lines(&self, now: f64, cols: usize, rows: usize) -> Vec<String> {
        let stats = &self.snapshot.stats;
        let resumed = if stats.packets_resumed > 0 { format!(" ({} kept from before)", stats.packets_resumed) } else { String::new() };
        let damaged = if stats.codes_damaged > 0 { format!(" | damaged {}", stats.codes_damaged) } else { String::new() };
        let refused = stats.refused.as_ref().map(|why| format!(" | refused: {}", printable(why))).unwrap_or_default();
        let mut lines = vec![
            self.headline(now, cols),
            format!(
                "frames {} | decoded {}{damaged} | packets {}/{}{resumed} | {now:.0} s{refused}",
                stats.frames_seen, stats.frames_decoded, stats.packets_unique, stats.packets_needed
            ),
        ];
        lines.extend((self.keys && self.ended.is_none()).then(|| self.state().keys().to_string()));
        lines.extend(self.remark(now));
        let room = rows.saturating_sub(lines.len() + 1);
        lines.extend(self.file_lines(cols, room));
        lines.truncate(rows.saturating_sub(1).max(1));
        lines.iter().map(|line| keep_start(line, cols)).collect()
    }
}

pub(crate) fn terminal_size() -> (u16, u16) {
    terminal::size().ok().filter(|&(cols, rows)| cols > 0 && rows > 0).unwrap_or((80, 24))
}

struct Screen {
    board: Board,
    started: Instant,
    drawn: usize,
    size: (u16, u16),
}

impl Screen {
    fn rewind(&self) -> String {
        match self.drawn {
            0 => String::new(),
            1 => "\r".to_string(),
            lines => format!("\r\x1b[{}A", lines - 1),
        }
    }

    fn draw(&mut self) {
        let size = terminal_size();
        if size != self.size {
            self.size = size;
            if self.drawn > 0 {
                let _ = stderr().lock().write_all(b"\r\n");
            }
            self.drawn = 0;
        }
        let lines = self.board.lines(self.started.elapsed().as_secs_f64(), (size.0 - 1).max(1) as usize, size.1 as usize);
        let text = format!("{}{}\x1b[K\x1b[J", self.rewind(), lines.join("\x1b[K\r\n"));
        self.drawn = lines.len();
        let _ = stderr().lock().write_all(text.as_bytes());
    }

    fn say(&mut self, text: &str) {
        let line = format!("{}\x1b[J{text}\r\n", self.rewind());
        self.drawn = 0;
        let _ = stderr().lock().write_all(line.as_bytes());
    }
}

pub struct Progress {
    screen: Arc<Mutex<Screen>>,
    last_draw: Option<Instant>,
    stop: Option<mpsc::Sender<()>>,
    ticker: Option<JoinHandle<()>>,
}

fn hold(screen: &Mutex<Screen>) -> MutexGuard<'_, Screen> {
    screen.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Progress {
    pub fn start(started: Instant) -> Self {
        let board = Board { last_picture: started.elapsed().as_secs_f64(), opening: true, ..Board::default() };
        let screen = Arc::new(Mutex::new(Screen { board, started, drawn: 0, size: (0, 0) }));
        let (stop, stopped) = mpsc::channel::<()>();
        let shared = Arc::clone(&screen);
        let ticker = std::thread::spawn(move || {
            while stopped.recv_timeout(TICK) == Err(mpsc::RecvTimeoutError::Timeout) {
                hold(&shared).draw();
            }
        });
        Progress { screen, last_draw: None, stop: Some(stop), ticker: Some(ticker) }
    }

    pub fn is_due(&self) -> bool {
        self.last_draw.is_none_or(|at| at.elapsed() >= REDRAW)
    }

    pub fn show(&mut self, snapshot: Snapshot, sight: Sight) {
        let mut screen = hold(&self.screen);
        let now = screen.started.elapsed().as_secs_f64();
        screen.board.observe(now, snapshot, sight);
        screen.draw();
        self.last_draw = Some(Instant::now());
    }

    fn change(&self, change: impl FnOnce(&mut Board, f64)) {
        let mut screen = hold(&self.screen);
        let now = screen.started.elapsed().as_secs_f64();
        change(&mut screen.board, now);
        screen.draw();
    }

    pub fn on_pause(&self) -> impl Fn(bool) + Send + 'static {
        let screen = Arc::clone(&self.screen);
        move |paused| {
            let mut screen = hold(&screen);
            let now = screen.started.elapsed().as_secs_f64();
            screen.board.pause(now, paused);
            screen.draw();
        }
    }

    pub fn show_keys(&self) {
        self.change(|board, _| board.keys = true);
    }

    pub fn opened(&self) {
        self.change(|board, now| {
            board.opening = false;
            board.resume_clock(now);
        });
    }

    pub fn finish(&self, state: State) {
        self.change(|board, _| board.ended = Some(state));
    }

    pub fn say(&self, text: &str) {
        hold(&self.screen).say(text);
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(ticker) = self.ticker.take() {
            let _ = ticker.join();
        }
        if hold(&self.screen).drawn > 0 {
            let _ = stderr().lock().write_all(b"\r\n");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(have: u64, needed: u64, resumed: u64) -> Snapshot {
        let stats = RecvStats {
            frames_seen: have + 1,
            packets_unique: have,
            packets_needed: needed,
            packets_resumed: resumed,
            ..RecvStats::default()
        };
        Snapshot { stats, transfer: Some((1, [0; OTI_LEN])), symbol_size: 1024, ..Snapshot::default() }
    }

    fn file(name: &str, held: u64, total: u64) -> FileProgress {
        FileProgress { name: name.into(), size: 2048, held, total }
    }

    fn text(board: &Board, now: f64) -> String {
        board.lines(now, 100, 40).join("\n")
    }

    #[test]
    fn bar_percent_speed_and_time_left() {
        let mut board = Board::default();
        for second in 0..=20u64 {
            board.observe(second as f64, snapshot(second * 2, 100, 0), Sight::Frame);
        }
        let shown = text(&board, 20.0);
        assert!(shown.starts_with("in progress | [############------------------]  40% | 2.0 KB/s | about 30 s left\n"), "{shown}");
        assert!(shown.contains("frames 41 | decoded 0 | packets 40/100 | 20 s"), "{shown}");
    }

    #[test]
    fn damaged_frames_are_counted_once_there_are_any() {
        let mut board = Board::default();
        let mut some = snapshot(4, 9, 0);
        board.observe(0.0, some.clone(), Sight::Frame);
        assert!(!text(&board, 0.0).contains("damaged"));
        some.stats.codes_damaged = 2;
        board.observe(1.0, some, Sight::Frame);
        assert!(text(&board, 1.0).contains("decoded 0 | damaged 2 | packets 4/9"));
    }

    #[test]
    fn packets_kept_from_before_do_not_count_as_speed() {
        let mut board = Board::default();
        board.observe(0.0, Snapshot::default(), Sight::Nothing);
        for second in 1..=5u64 {
            board.observe(second as f64, snapshot(799 + second, 1000, 800), Sight::Frame);
        }
        let shown = text(&board, 5.0);
        assert!(shown.contains(" 80% | 1.0 KB/s | about 3 min 16 s left"), "{shown}");
        assert!(shown.contains("packets 804/1000 (800 kept from before)"), "{shown}");
    }

    #[test]
    fn the_estimate_follows_the_recent_speed() {
        let mut board = Board::default();
        for second in 0..=100u64 {
            let have = if second <= 50 { second * 10 } else { 500 + second - 50 };
            board.observe(second as f64, snapshot(have, 1000, 0), Sight::Frame);
        }
        assert_eq!(board.packets_per_second(100.0), Some(1.0));
        assert!(board.window.len() <= 12, "{}", board.window.len());
    }

    #[test]
    fn silence_is_reported() {
        let mut board = Board::default();
        board.observe(0.0, snapshot(5, 10, 0), Sight::Frame);
        assert!(!text(&board, 2.0).contains("no new"));
        let mut same = snapshot(5, 10, 0);
        same.stats.frames_seen = 90;
        board.observe(6.0, same, Sight::Unreadable);
        let shown = text(&board, 6.0);
        assert!(shown.contains("no new packet for 6 s: a QR code is in view but cannot be read"), "{shown}");
        assert!(text(&board, 12.0).contains("no new picture for 6 s"));
    }

    #[test]
    fn says_what_is_in_view_before_anything_decodes() {
        for (sight, words) in [
            (Sight::Nothing, "no QR code in view"),
            (Sight::Unreadable, "cannot be read"),
            (Sight::Foreign, "not from qrx"),
            (Sight::OtherVersion(2), "version 2"),
        ] {
            let mut board = Board::default();
            let looking = Snapshot { stats: RecvStats { frames_seen: 1, ..RecvStats::default() }, ..Snapshot::default() };
            board.observe(1.0, looking, sight);
            let shown = text(&board, 1.0);
            assert!(shown.contains(words) && shown.contains("waiting for the first frame"), "{shown}");
        }
    }

    #[test]
    fn a_code_that_is_read_now_and_then_does_not_flicker() {
        let mut board = Board::default();
        for (frames, at, sight) in [(1, 1.0, Sight::Unreadable), (2, 1.1, Sight::Nothing), (3, 1.2, Sight::Nothing)] {
            let looking = Snapshot { stats: RecvStats { frames_seen: frames, ..RecvStats::default() }, ..Snapshot::default() };
            board.observe(at, looking, sight);
        }
        assert_eq!(board.sight(1.2), Sight::Unreadable);
        assert_eq!(board.sight(2.6), Sight::Nothing);
    }

    #[test]
    fn files_are_waiting_partly_there_or_received() {
        let mut board = Board::default();
        let files = vec![file("docs/a.txt", 4, 4), file("docs/b.txt", 1, 3), file("docs/c.txt", 0, 2)];
        board.observe(0.0, Snapshot { files, ..snapshot(5, 9, 0) }, Sight::Frame);
        let shown = text(&board, 0.0);
        assert!(shown.contains("1 of 3 files received; gaps fill in when the transfer completes"), "{shown}");
        assert!(shown.contains("  received  docs/a.txt (2.0 KB)"), "{shown}");
        assert!(shown.contains("       33%  docs/b.txt (2.0 KB)"), "{shown}");
        assert!(shown.contains("   waiting  docs/c.txt (2.0 KB)"), "{shown}");
    }

    #[test]
    fn long_lists_show_the_files_on_their_way() {
        let mut board = Board::default();
        let mut files: Vec<FileProgress> = (0..40).map(|n| file(&format!("f{n}"), 2, 2)).collect();
        files[30].held = 1;
        files[35].held = 0;
        board.observe(0.0, Snapshot { files, ..snapshot(5, 9, 0) }, Sight::Frame);
        let lines = board.lines(0.0, 80, 24);
        assert!(lines.len() < 24);
        let shown = lines.join("\n");
        assert!(shown.contains("50%  f30 ") && shown.contains("waiting  f35 ") && shown.contains("  and 31 more"), "{shown}");
        assert_eq!(board.lines(0.0, 80, 6).len(), 5);
        assert_eq!(board.lines(0.0, 80, 1).len(), 1);
    }

    #[test]
    fn lines_fit_the_terminal_and_names_are_escaped() {
        let mut board = Board::default();
        let long = format!("evil\u{1b}[2J/{}/the-end.txt", "\u{6f22}".repeat(80));
        board.observe(0.0, Snapshot { files: vec![file(&long, 0, 2)], ..snapshot(5, 9, 0) }, Sight::Frame);
        for cols in [1usize, 5, 20, 60, 400] {
            for line in board.lines(0.0, cols, 24) {
                assert!(line.chars().map(width).sum::<usize>() <= cols, "{cols}: {line}");
                assert!(!line.contains(char::is_control), "{line:?}");
            }
        }
        assert!(board.lines(0.0, 60, 24).iter().any(|line| line.contains("...") && line.contains("the-end.txt")));
    }

    #[test]
    fn complete_is_the_only_hundred_percent() {
        let mut board = Board::default();
        board.observe(0.0, snapshot(9, 9, 0), Sight::Frame);
        assert!(text(&board, 0.0).contains("]  99% |"));
        board.observe(1.0, Snapshot { complete: true, files: vec![file("a", 1, 1)], ..snapshot(9, 9, 0) }, Sight::Frame);
        let shown = text(&board, 1.0);
        assert!(shown.contains("100% | 0.0 KB/s | complete") && shown.ends_with("1 of 1 files received\n  received  a (2.0 KB)"), "{shown}");
    }

    #[test]
    fn every_state_has_its_name_on_the_first_line() {
        let mut board = Board { opening: true, keys: true, ..Board::default() };
        assert!(text(&board, 9.0).starts_with("not started | [") && text(&board, 9.0).contains("opening the camera"));
        assert!(!text(&board, 9.0).contains("no new picture"));
        board.opening = false;
        board.observe(0.0, snapshot(5, 10, 0), Sight::Frame);
        assert!(text(&board, 0.0).starts_with("in progress | [") && text(&board, 0.0).contains("space pauses | q stops"));

        board.pause(1.0, true);
        let shown = text(&board, 60.0);
        assert!(shown.starts_with("paused | [") && shown.contains(" 50%\n") && shown.contains("space continues"), "{shown}");
        assert!(!shown.contains("no new"), "{shown}");
        board.pause(60.0, false);
        assert!(text(&board, 61.0).starts_with("in progress | [") && !text(&board, 61.0).contains("no new"));

        for (state, name) in [(State::Stopped, "stopped"), (State::Finished, "finished"), (State::Error, "error")] {
            board.ended = Some(state);
            let shown = text(&board, 99.0);
            assert!(shown.starts_with(&format!("{name} | [")) && !shown.contains("q stops"), "{shown}");
        }
    }

    #[test]
    fn long_waits_are_readable() {
        assert_eq!(time_left(0.2), "about 1 s left");
        assert_eq!(time_left(61.0), "about 1 min 1 s left");
        assert_eq!(time_left(7300.0), "about 2 h 1 min left");
    }

    fn showing(shown: u64, frames: u64, files: Vec<FileProgress>) -> Showing {
        Showing { state: State::InProgress, shown, planned: 100, frames, fps: 10.0, resend: false, files }
    }

    #[test]
    fn the_sender_shows_how_far_it_is() {
        let half = showing(50, 50, vec![file("a.txt", 4, 4), file("b.txt", 1, 4)]);
        let lines = half.lines(None, "v20-L", 100, 6);
        assert_eq!(lines[0], "in progress | [###############---------------]  50% | 1 of 2 files shown | about 5 s left");
        assert_eq!(lines[1..], ["space pauses | q stops", "v20-L", "     shown  a.txt (2.0 KB)", "       25%  b.txt (2.0 KB)"]);
        assert_eq!(half.lines(Some("read 4/9 packets"), "v20-L", 200, 1).len(), 1);
        assert!(half.lines(Some("read 4/9 packets"), "v20-L", 200, 1)[0].starts_with("read 4/9 packets | in progress | [###"));
        let half = Showing { state: State::Stopped, ..half };
        assert_eq!(half.verdict(), "stopped: 1 of 2 files shown in full\n       25%  b.txt (2.0 KB)");

        let all = showing(100, 140, vec![file("a.txt", 4, 4), file("b.txt", 4, 4)]);
        assert_eq!(all.lines(None, "v20-L", 100, 1), ["in progress | 2 files shown | repair frames follow (1.4x) | space pauses | q stops | v20-L"]);
        let all = Showing { state: State::Finished, ..all };
        assert_eq!(all.verdict(), "finished: 2 files shown in full; the receiver says if it needs more");
    }

    #[test]
    fn a_resend_counts_packets() {
        let resend = Showing { resend: true, ..showing(25, 25, vec![]) };
        assert!(resend.headline(100, false).contains(" 25% | 25 of 100 missing packets shown | about 8 s left"));
    }

    #[test]
    fn the_key_that_quits_is_visible_in_a_small_terminal() {
        let line = &showing(5, 5, vec![file("a", 0, 9); 12]).lines(None, "v6-L", 80, 1)[0];
        assert!(line.contains("space pauses | q stops") && line.chars().count() <= 80, "{line}");
        let paused = Showing { state: State::Paused, ..showing(5, 5, vec![]) };
        let line = &paused.lines(None, "v6-L", 80, 1)[0];
        assert!(line.starts_with("paused | [") && line.contains("space continues | q stops"), "{line}");
        assert!(!line.contains(" left"), "{line}");
    }
}
