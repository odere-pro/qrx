use crate::bundle::printable;
use crate::checklist::Checklist;
use crate::control::State;
use crate::guide::Prompt;
use crate::link::FileStatus;
use crate::progress::{keep_end, keep_start, text_width, time_left};
use crate::render::{self, QUIET};
use crate::send::human_bytes;
use crate::session::{Look, Pane, Session};
use std::time::Duration;

pub const SYSTEM_VERSION: u8 = 5;
const GAP: usize = 2;
const BAR_ROWS: usize = 2;
const HINT_COLS: usize = 40;
const HINT_ROWS: usize = 7;
const HINT_ROWS_OF_A_QUESTION: usize = 4;
const PROGRESS_COLS: usize = 20;
const DETAIL_ROWS: usize = 3;
const BELOW_ROWS: usize = 5;
const TWO_COLUMNS: usize = 80;
const MARGIN: usize = 1;
const WAITS_FOR_LINK: &str = "waiting for the other laptop";
const WAITS_AGAIN: &str = "the other side left, waiting for it";
const LINK_LOST: &str = "connection lost, trying again";
const WAITS_FOR_CHOICE: &str = "connected, the other side chooses";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub x: usize,
    pub y: usize,
    pub cols: usize,
    pub rows: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub system: (usize, usize),
    pub hints: Area,
    pub detail: Option<Area>,
    pub bar: Area,
}

pub fn layout(cols: usize, rows: usize, version: u8) -> Option<Layout> {
    let (data_cols, data_rows) = (render::terminal_cols(version, QUIET), render::terminal_rows(version, QUIET));
    let (system_cols, system_rows) =
        (render::terminal_cols(SYSTEM_VERSION, QUIET), render::terminal_rows(SYSTEM_VERSION, QUIET));
    let code_cols = data_cols + GAP + system_cols;
    let code_rows = data_rows.max(system_rows);
    if cols < code_cols || rows < code_rows + BAR_ROWS {
        return None;
    }
    let below = Area { x: 0, y: code_rows, cols, rows: rows - code_rows - BAR_ROWS };
    let (under_x, side_x) = (data_cols + GAP, code_cols + GAP);
    let under = Area { x: under_x, y: system_rows, cols: cols - under_x, rows: code_rows - system_rows };
    let beside = Area { x: side_x, y: 0, cols: cols.saturating_sub(side_x), rows: code_rows };
    let has_room = |area: &Area| area.rows >= HINT_ROWS && area.cols >= HINT_COLS;
    let (hints, detail) = match [under, beside].into_iter().find(has_room) {
        Some(hints) => (hints, below),
        None => {
            let left = below.rows.checked_sub(HINT_ROWS)?;
            (Area { rows: HINT_ROWS, ..below }, Area { y: below.y + HINT_ROWS, rows: left, ..below })
        }
    };
    let detail = Some(detail).filter(|area| area.rows >= BELOW_ROWS);
    if detail.is_none() && hints.rows < HINT_ROWS + DETAIL_ROWS {
        return None;
    }
    let bar = Area { x: 0, y: rows - BAR_ROWS, cols, rows: BAR_ROWS };
    Some(Layout { system: (data_cols + GAP, 0), hints, detail, bar })
}

pub fn smallest_window(version: u8) -> (usize, usize) {
    let cols = render::terminal_cols(version, QUIET) + GAP + render::terminal_cols(SYSTEM_VERSION, QUIET);
    let rows = (1..).find(|&rows| layout(cols, rows, version).is_some()).unwrap_or(usize::MAX);
    (cols, rows)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Plain,
    Title,
    Good,
    Busy,
    Bad,
    Faint,
    Bar,
    BarGood,
    BarBad,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub tone: Tone,
}

fn line(text: impl Into<String>, tone: Tone) -> Line {
    Line { text: text.into(), tone }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub area: Area,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, Default)]
pub struct Camera {
    pub label: Option<String>,
    pub error: Option<String>,
}

pub enum Asked<'a> {
    Nothing,
    Path(&'a Prompt),
    Files(&'a Checklist),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Scroll {
    pub list: usize,
    pub first: [Option<usize>; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Rows(isize),
    Pages(isize),
    Top,
    End,
    Follow,
    OtherList,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Speed {
    pub bytes_per_second: f64,
    pub seconds_left: f64,
}

pub struct Scene<'a> {
    pub session: &'a Session,
    pub camera: &'a Camera,
    pub asked: Asked<'a>,
    pub tip: Option<&'a str>,
    pub speed: Option<Speed>,
    pub elapsed: Duration,
    pub scroll: Scroll,
}

struct FileList<'a> {
    slot: usize,
    title: String,
    pane: &'a Pane,
    word: Word,
    area: Area,
}

impl FileList<'_> {
    fn room(&self) -> usize {
        self.area.rows.saturating_sub(1)
    }

    fn last_first(&self) -> usize {
        self.pane.entries.len().saturating_sub(self.room())
    }

    fn first(&self, scroll: &Scroll) -> usize {
        let followed = || point_of_interest(self.pane).saturating_sub(self.room() / 3);
        scroll.first[self.slot].unwrap_or_else(followed).min(self.last_first())
    }
}

fn point_of_interest(pane: &Pane) -> usize {
    let find = |wanted: &[FileStatus]| pane.statuses.iter().position(|status| wanted.contains(status));
    find(&[FileStatus::Moving])
        .or_else(|| find(&[FileStatus::Changed, FileStatus::Failed, FileStatus::Unfinished]))
        .or_else(|| find(&[FileStatus::Offered, FileStatus::Waiting]))
        .unwrap_or(0)
}

pub fn scroll(scene: &Scene, layout: &Layout, step: Step) -> Scroll {
    let mut scroll = scene.scroll;
    let (_, area) = hints_and_detail(scene, layout);
    let (_, lists) = file_lists(scene, area);
    let Some(active) = lists.iter().position(|list| list.slot == scroll.list).or((!lists.is_empty()).then_some(0)) else {
        return scroll;
    };
    let list = &lists[active];
    let first = list.first(&scroll);
    let next = match step {
        Step::OtherList => {
            scroll.list = lists[(active + 1) % lists.len()].slot;
            return scroll;
        }
        Step::Follow => {
            scroll.first = [None; 2];
            return scroll;
        }
        Step::Rows(by) => first.saturating_add_signed(by),
        Step::Pages(by) => first.saturating_add_signed(by * list.room().max(1) as isize),
        Step::Top => 0,
        Step::End => list.last_first(),
    };
    scroll.first[list.slot] = (list.last_first() > 0).then_some(next.min(list.last_first()));
    scroll
}

fn hints_and_detail(scene: &Scene, layout: &Layout) -> (Block, Area) {
    let area = layout.hints;
    if let Some(detail) = layout.detail {
        let lines = hint_lines(scene, detail, area.cols.saturating_sub(MARGIN), area.rows);
        return (Block { area, lines }, detail);
    }
    let rows = if matches!(scene.asked, Asked::Nothing) { HINT_ROWS } else { HINT_ROWS_OF_A_QUESTION };
    let lines = hint_lines(scene, Area { rows: area.rows - rows, ..area }, area.cols, rows);
    let used = lines.len();
    let detail = Area { y: area.y + used, rows: area.rows - used, ..area };
    (Block { area: Area { rows: used, ..area }, lines }, detail)
}

fn hint_lines(scene: &Scene, detail: Area, cols: usize, rows: usize) -> Vec<Line> {
    let mut lines: Vec<Line> =
        advice(scene).iter().flat_map(|text| wrap(text, cols)).map(|text| line(text, Tone::Title)).collect();
    let mut keys: Vec<String> = keys(scene, detail).into_iter().map(str::to_string).collect();
    let gap = usize::from(!lines.is_empty());
    if lines.len() + gap + keys.len() <= rows {
        lines.extend((0..gap).map(|_| Line::default()));
    } else {
        keys = wrap(&keys.join(" | "), cols);
        lines.truncate(rows.saturating_sub(keys.len()));
    }
    lines.extend(keys.into_iter().map(|text| line(text, Tone::Plain)));
    lines
}

pub fn blocks(scene: &Scene, layout: &Layout) -> Vec<Block> {
    let (hints, area) = hints_and_detail(scene, layout);
    let (state, tone) = link_status(scene, layout.bar.cols);
    let bar = vec![line(state, tone), line(stats(scene, layout.bar.cols), Tone::Bar)];
    let mut blocks = vec![Block { area: layout.bar, lines: bar }, hints];
    blocks.extend(detail(scene, area));
    for block in &mut blocks {
        block.lines.truncate(block.area.rows);
        for line in &mut block.lines {
            line.text = keep_start(&line.text, block.area.cols);
        }
    }
    blocks
}

fn clock(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    match secs / 3600 {
        0 => format!("{}:{:02}", secs / 60, secs % 60),
        hours => format!("{hours}:{:02}:{:02}", secs % 3600 / 60, secs % 60),
    }
}

fn transfer_text(is_sending: bool, pane: &Pane, detail: Detail) -> String {
    let files = format!("{} of {}", pane.count(FileStatus::Done), pane.wanted_files());
    let bytes = format!(", {} of {}", human_bytes(pane.moved_bytes()), human_bytes(pane.wanted_bytes()));
    let bytes = if detail == Detail::Files { String::new() } else { bytes };
    if pane.is_over {
        return format!("{} {files}{bytes}", if is_sending { "sent" } else { "saved" });
    }
    let percent = pane.percent();
    let filled = PROGRESS_COLS * percent as usize / 100;
    let picture = format!("[{}{}] ", "#".repeat(filled), "-".repeat(PROGRESS_COLS - filled));
    let picture = if detail == Detail::Picture { picture } else { String::new() };
    format!("{} {picture}{percent}%, {files}{bytes}", if is_sending { "sending" } else { "receiving" })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Detail {
    Picture,
    Bytes,
    Files,
}

fn stats(scene: &Scene, cols: usize) -> String {
    let session = scene.session;
    let panes: Vec<(bool, &Pane)> = [(true, session.sending()), (false, session.receiving())]
        .into_iter()
        .filter_map(|(is_sending, pane)| Some((is_sending, pane.filter(|pane| !pane.waits_for_choice())?)))
        .collect();
    let failed: usize =
        panes.iter().map(|(_, pane)| pane.totals()).map(|totals| totals.changed + totals.failed + totals.unfinished).sum();
    let with = |detail: Detail| {
        let mut parts = vec![format!("active time {}", clock(scene.elapsed))];
        parts.extend(panes.iter().map(|&(is_sending, pane)| transfer_text(is_sending, pane, detail)));
        parts.extend((failed > 0).then(|| format!("{failed} not finished")));
        format!(" {}", parts.join(" | "))
    };
    let texts = [Detail::Picture, Detail::Bytes, Detail::Files].map(with);
    let mut text = texts.iter().find(|text| text_width(text) <= cols).unwrap_or(&texts[2]).clone();
    let speed = scene.speed.map(|speed| [format!("{}/s", human_bytes(speed.bytes_per_second as u64)), time_left(speed.seconds_left)]);
    for part in speed.into_iter().flatten() {
        let next = format!("{text} | {part}");
        if text_width(&next) <= cols {
            text = next;
        }
    }
    fill(text, cols)
}

fn fill(text: String, cols: usize) -> String {
    let rest = cols.saturating_sub(text_width(&text));
    text + &" ".repeat(rest)
}

fn state_text(scene: &Scene) -> (String, Tone) {
    let (state, tone) = headline(scene);
    let more = if scene.session.peer_is_gone() && state != WAITS_AGAIN { " | the other side left" } else { "" };
    (format!("{state}{more}"), tone)
}

fn checks(scene: &Scene) -> [(bool, String); 3] {
    let sight = scene.session.sight();
    let camera = match (&scene.camera.error, &scene.camera.label) {
        (Some(_), _) => (false, "camera: no picture".to_string()),
        (None, Some(label)) => (true, printable(label)),
        (None, None) => (false, "camera: opening".to_string()),
    };
    [
        camera,
        (sight.reads_system, "this camera reads the other screen".to_string()),
        (sight.is_seen, "the other camera reads this screen".to_string()),
    ]
}

fn marked((works, text): &(bool, String)) -> String {
    format!("{} {text}", if *works { "✓" } else { "·" })
}

fn link_status(scene: &Scene, cols: usize) -> (String, Tone) {
    let (state, tone) = state_text(scene);
    let bar = match tone {
        Tone::Bad => Tone::BarBad,
        _ if scene.session.is_linked() => Tone::BarGood,
        _ => Tone::Bar,
    };
    let full = checks(scene);
    let mut plain = full.clone();
    if plain[0].0 {
        plain[0].1 = "camera".into();
    }
    let mut short = plain.clone();
    short[1].1 = "reads the other screen".into();
    short[2].1 = "is read there".into();
    let texts = [full, plain, short].map(|checks| format!(" {state} | {}", checks.each_ref().map(marked).join(" | ")));
    let text = texts.iter().find(|text| text_width(text) <= cols).unwrap_or(&texts[2]).clone();
    (fill(text, cols), bar)
}

fn keys(scene: &Scene, detail: Area) -> Vec<&'static str> {
    let session = scene.session;
    match scene.asked {
        Asked::Path(_) => return vec!["enter accepts", "tab completes a name", "esc goes back"],
        Asked::Files(_) => {
            return vec!["up and down move", "space ticks", "a ticks all new files", "enter accepts", "q stops"];
        }
        Asked::Nothing => {}
    }
    if session.is_leaving() {
        return vec!["q quits now"];
    }
    let mut keys = Vec::new();
    if scene.camera.error.is_some() {
        keys.push("r tries the camera again");
    }
    if session.can_offer() {
        keys.push("s sends files");
    }
    if session.is_busy() {
        keys.push(if session.state() == State::Paused { "space continues" } else { "space pauses" });
        keys.push("q stops both sides");
    } else {
        keys.push("o changes the folder");
        keys.push("q quits");
    }
    let (_, lists) = file_lists(scene, detail);
    if lists.iter().any(|list| list.last_first() > 0) {
        keys.push("up and down scroll");
        if lists.len() > 1 {
            keys.push("tab changes the list");
        }
        if scene.scroll.first.iter().any(Option::is_some) {
            keys.push("f follows");
        }
    }
    keys
}

fn headline(scene: &Scene) -> (&'static str, Tone) {
    let session = scene.session;
    if scene.camera.error.is_some() && !session.is_busy() {
        return (State::Error.label(), Tone::Bad);
    }
    match session.state() {
        state @ (State::Error | State::Stopped) => (state.label(), Tone::Bad),
        state @ State::Finished => (state.label(), Tone::Good),
        state @ State::Paused => (state.label(), Tone::Title),
        State::NotStarted | State::InProgress if !session.is_linked() => match (session.peer_is_gone(), session.was_linked()) {
            (true, _) => (WAITS_AGAIN, Tone::Title),
            (false, true) => (LINK_LOST, Tone::Bad),
            (false, false) => (WAITS_FOR_LINK, Tone::Title),
        },
        State::NotStarted | State::InProgress if session.asking().is_some() => ("choose the files to save", Tone::Title),
        State::NotStarted => ("connected", Tone::Good),
        State::InProgress if session.sending().is_some_and(Pane::waits_for_choice) && session.receiving().is_none_or(|pane| pane.is_over) => {
            (WAITS_FOR_CHOICE, Tone::Title)
        }
        state @ State::InProgress => (state.label(), Tone::Title),
    }
}

fn advice(scene: &Scene) -> Option<String> {
    if let Some(tip) = scene.tip {
        return Some(tip.to_string());
    }
    if scene.session.is_leaving() {
        return Some("Telling the other side that this side stops.".into());
    }
    if scene.camera.error.is_some() {
        return None;
    }
    if scene.camera.label.is_none() {
        return Some("If macOS asks for the camera, allow it.".into());
    }
    let text = match scene.session.look() {
        Look::Linked => return None,
        Look::NotSeen => "Turn this screen to the other camera. It does not read this screen yet.",
        Look::OnlySystem => "The small code is read, the large code is not. Move the laptops closer.",
        Look::OnlyData => "The large code is read, the small code is not. Turn the laptops until both codes are in view.",
        Look::Unclear => "A code is in view but it is not clear. Change the distance or the light.",
        Look::OtherVersion => "The other side runs another qrx version or qrx send. Start the same qrx there.",
        Look::Mirror => "The camera sees this screen. Turn it to the other laptop.",
        Look::Foreign => "The code in view is not from qrx. Start qrx on the other laptop.",
        Look::Nothing => "Point this camera at the other screen. Both codes must be in view, and qrx must run there.",
    };
    Some(text.to_string())
}

fn wrap(text: &str, cols: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for paragraph in text.lines() {
        let mut open = String::new();
        for word in paragraph.split_whitespace() {
            if !open.is_empty() && text_width(&open) + 1 + text_width(word) > cols {
                lines.push(std::mem::take(&mut open));
            }
            if !open.is_empty() {
                open.push(' ');
            }
            open.push_str(word);
        }
        lines.push(open);
    }
    lines
}

fn detail(scene: &Scene, area: Area) -> Vec<Block> {
    match scene.asked {
        Asked::Path(prompt) => return vec![Block { area, lines: prompt_lines(prompt, area.cols, area.rows) }],
        Asked::Files(list) => {
            let folder = scene.session.out().display().to_string();
            return vec![Block { area, lines: checklist_lines(list, &folder, area.cols, area.rows) }];
        }
        Asked::Nothing => {}
    }
    let (mut head, lists) = file_lists(scene, area);
    if lists.is_empty() {
        if head.lines.is_empty() {
            let folder = printable(&scene.session.out().display().to_string());
            head.lines.push(line(format!("Files from the other side go into {folder}."), Tone::Plain));
        }
        return vec![head];
    }
    let is_choice = lists.len() > 1 && lists.iter().any(|list| list.last_first() > 0);
    let active = |list: &FileList| is_choice && list.slot == scene.scroll.list;
    let blocks = lists.iter().map(|list| Block { area: list.area, lines: list_lines(list, &scene.scroll, active(list)) });
    std::iter::once(head).chain(blocks).collect()
}

fn file_lists<'a>(scene: &Scene<'a>, area: Area) -> (Block, Vec<FileList<'a>>) {
    let session = scene.session;
    let mut head = messages(scene, area.cols, area.rows);
    let folder = printable(&session.out().display().to_string());
    let outgoing = session.sending().map(|pane| {
        let word: Word = if session.was_linked() { sending_word } else { ready_word };
        let title = match (pane.waits_for_choice(), session.was_linked()) {
            (true, false) => format!("Ready to send {}, {}", entries(pane), human_bytes(pane.wanted_bytes())),
            (true, true) => format!("Offered {}, {}", entries(pane), human_bytes(pane.wanted_bytes())),
            (false, _) if pane.is_over => format!("Sent, {}", entries(pane)),
            (false, _) => format!("Sending {}", entries(pane)),
        };
        (0, title, pane, word)
    });
    let incoming =
        session.receiving().map(|pane| {
        let verb = if pane.is_over { "Received," } else { "Receiving" };
        (1, format!("{verb} {} into {folder}", entries(pane)), pane, receiving_word as Word)
    });
    let panes: Vec<_> = [outgoing, incoming].into_iter().flatten().collect();
    if panes.is_empty() {
        return (Block { area, lines: head }, Vec::new());
    }
    let used = head.len().min(area.rows.saturating_sub(DETAIL_ROWS));
    head.truncate(used);
    let rest = Area { y: area.y + used, rows: area.rows - used, ..area };
    let count = panes.len();
    let is_beside = count == 2 && rest.cols >= TWO_COLUMNS;
    let mut y = rest.y;
    let lists = panes.into_iter().enumerate().map(|(place, (slot, title, pane, word))| {
        let area = if is_beside {
            Area { x: rest.x + place * (rest.cols / 2), cols: rest.cols / 2, ..rest }
        } else {
            Area { y, rows: (rest.rows + place) / count, ..rest }
        };
        y += area.rows;
        FileList { slot, title, pane, word, area }
    });
    (Block { area: Area { rows: used, ..area }, lines: head }, lists.collect())
}

fn entries(pane: &Pane) -> String {
    match pane.entries.len() {
        1 => "1 entry".to_string(),
        count => format!("{count} entries"),
    }
}

fn messages(scene: &Scene, cols: usize, rows: usize) -> Vec<Line> {
    let error = scene.camera.error.as_deref().or(scene.session.error());
    let mut lines: Vec<Line> =
        error.into_iter().flat_map(|error| wrap(error, cols)).map(|text| line(printable(&text), Tone::Bad)).collect();
    if let Some(note) = scene.session.notes().last() {
        lines.push(line(keep_start(&printable(note), cols), Tone::Faint));
    }
    lines.truncate(rows);
    lines
}

type Word = fn(FileStatus) -> &'static str;

pub fn sending_word(status: FileStatus) -> &'static str {
    match status {
        FileStatus::Offered => "offered",
        FileStatus::Waiting => "waiting",
        FileStatus::Moving => "sending",
        FileStatus::Done => "sent",
        FileStatus::Same => "already there",
        FileStatus::Refused => "not wanted",
        FileStatus::Changed => "changed",
        FileStatus::Failed => "failed",
        FileStatus::Unfinished => "unfinished",
    }
}

fn ready_word(status: FileStatus) -> &'static str {
    match status {
        FileStatus::Offered => "ready",
        other => sending_word(other),
    }
}

pub fn receiving_word(status: FileStatus) -> &'static str {
    match status {
        FileStatus::Offered => "offered",
        FileStatus::Moving => "receiving",
        FileStatus::Done => "saved",
        FileStatus::Same => "already here",
        FileStatus::Refused => "not chosen",
        other => sending_word(other),
    }
}

fn status_tone(status: FileStatus) -> Tone {
    match status {
        FileStatus::Moving => Tone::Busy,
        FileStatus::Done => Tone::Good,
        FileStatus::Changed | FileStatus::Failed | FileStatus::Unfinished => Tone::Bad,
        FileStatus::Same | FileStatus::Refused => Tone::Faint,
        FileStatus::Offered | FileStatus::Waiting => Tone::Plain,
    }
}

fn named(path: &str, is_folder: bool, size: u64, room: usize) -> String {
    let path = printable(path);
    if is_folder {
        return keep_end(&format!("{path}/"), room);
    }
    let size = format!(" ({})", human_bytes(size));
    format!("{}{size}", keep_end(&path, room.saturating_sub(size.len())))
}

fn list_lines(list: &FileList, scroll: &Scroll, is_active: bool) -> Vec<Line> {
    let (pane, cols) = (list.pane, list.area.cols.saturating_sub(MARGIN));
    let (first, room, count) = (list.first(scroll), list.room(), pane.entries.len());
    let place = if count > room && room > 0 { format!("{}-{} of {count} | ", first + 1, first + room) } else { String::new() };
    let mark = if is_active { "> " } else { "" };
    let mut lines = vec![line(keep_start(&format!("{mark}{place}{}", list.title), cols), Tone::Title)];
    for (listed, &status) in pane.entries.iter().zip(&pane.statuses).skip(first).take(room) {
        let name = named(&listed.path, listed.is_folder(), listed.size(), cols.saturating_sub(15));
        lines.push(line(format!("{:>13}  {name}", (list.word)(status)), status_tone(status)));
    }
    lines
}

fn prompt_lines(prompt: &Prompt, cols: usize, rows: usize) -> Vec<Line> {
    let mut lines: Vec<Line> = wrap(prompt.title(), cols).into_iter().map(|text| line(text, Tone::Title)).collect();
    lines.push(line(format!("> {}_", keep_end(&printable(prompt.line()), cols.saturating_sub(3))), Tone::Plain));
    let hint = prompt.hint().map(|hint| wrap(&printable(hint), cols)).unwrap_or_default();
    lines.extend(hint.into_iter().map(|text| line(text, Tone::Busy)));
    lines.truncate(rows);
    lines
}

fn checklist_lines(list: &Checklist, folder: &str, cols: usize, rows: usize) -> Vec<Line> {
    let (count, bytes) = list.ticked();
    let title = format!("Save {count} of {} ({}) into {}?", list.items.len(), human_bytes(bytes), printable(folder));
    let room = rows.saturating_sub(1).max(1);
    let place = if list.items.len() > room { format!(" | line {} of {}", list.at + 1, list.items.len()) } else { String::new() };
    let mut lines = vec![line(format!("{title}{place}"), Tone::Title)];
    let first = list.at.saturating_sub(room / 2).min(list.items.len().saturating_sub(room));
    for (index, item) in list.items.iter().enumerate().skip(first).take(room) {
        let cursor = if index == list.at { ">" } else { " " };
        let start = format!("{cursor} {} {:<12} ", item.mark(), item.label());
        let name = named(&item.path, item.is_folder, item.size, cols.saturating_sub(start.len()));
        let tone = match index == list.at {
            true => Tone::Busy,
            false if item.is_ticked => Tone::Plain,
            false => Tone::Faint,
        };
        lines.push(line(format!("{start}{name}"), tone));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guide::Wanted;
    use crate::link::{Flow, symbol_size_for};
    use crate::offer::{List, Listed, Offer, Standing};
    use crate::session::Settings;
    use crate::verify::Entry;
    use qrcode::EcLevel;
    use std::path::PathBuf;

    fn session() -> Session {
        let symbol_size = symbol_size_for(render::capacity(10, EcLevel::L).unwrap()).unwrap();
        Session::new(Settings { own: 1, out: PathBuf::from("in"), symbol_size, max_bytes: 1 << 20, accept_new: false })
    }

    fn working_camera() -> Camera {
        Camera { label: Some("camera:0 (1920x1080)".into()), error: None }
    }

    fn scene<'a>(session: &'a Session, camera: &'a Camera, asked: Asked<'a>) -> Scene<'a> {
        Scene { session, camera, asked, tip: None, speed: None, elapsed: Duration::from_secs(75), scroll: Scroll::default() }
    }

    fn listed(path: &str, size: u64) -> Listed {
        Listed { path: path.into(), entry: Entry::File { size, sha256: "0".repeat(64), mode: 0o644 } }
    }

    fn text(blocks: &[Block], cols: usize, rows: usize) -> String {
        let mut screen = vec![vec![' '; cols]; rows];
        for block in blocks {
            assert!(block.lines.len() <= block.area.rows, "{block:?}");
            for (row, line) in block.lines.iter().enumerate() {
                assert!(text_width(&line.text) <= block.area.cols, "{line:?} in {:?}", block.area);
                for (column, c) in line.text.chars().enumerate() {
                    screen[block.area.y + row][block.area.x + column] = c;
                }
            }
        }
        screen.iter().map(|row| row.iter().collect::<String>().trim_end().to_string() + "\n").collect()
    }

    #[test]
    fn nothing_overlaps_a_code_or_leaves_the_window() {
        for version in 5..=15 {
            let (least_cols, least_rows) = smallest_window(version);
            for (cols, rows) in [(0, 0), (60, 0), (0, 12), (80, 30)].map(|(x, y)| (least_cols + x, least_rows + y)) {
                let layout = layout(cols, rows, version).unwrap();
                let data = Area { x: 0, y: 0, cols: render::terminal_cols(version, QUIET), rows: render::terminal_rows(version, QUIET) };
                let system = Area {
                    x: layout.system.0,
                    y: layout.system.1,
                    cols: render::terminal_cols(SYSTEM_VERSION, QUIET),
                    rows: render::terminal_rows(SYSTEM_VERSION, QUIET),
                };
                let areas: Vec<Area> = [data, system, layout.hints, layout.bar].into_iter().chain(layout.detail).collect();
                for (index, a) in areas.iter().enumerate() {
                    assert!(a.x + a.cols <= cols && a.y + a.rows <= rows, "{version} {cols}x{rows} {a:?}");
                    for b in &areas[index + 1..] {
                        let apart = a.x + a.cols <= b.x || b.x + b.cols <= a.x || a.y + a.rows <= b.y || b.y + b.rows <= a.y;
                        assert!(apart, "{version} {cols}x{rows}: {a:?} over {b:?}");
                    }
                }
            }
            assert_eq!(layout(least_cols, least_rows - 1, version), None);
            assert_eq!(layout(least_cols - 1, least_rows + 50, version), None);
        }
        assert_eq!(smallest_window(10), (104, 33));
        assert_eq!(smallest_window(15), (124, 43));
    }

    #[test]
    fn the_first_screen_says_what_works_and_what_to_do() {
        let (session, camera) = (session(), working_camera());
        for (cols, rows) in [(104, 33), (160, 48)] {
            let shown = text(&blocks(&scene(&session, &camera, Asked::Nothing), &layout(cols, rows, 10).unwrap()), cols, rows);
            for expected in [
                "waiting for the other laptop",
                "| ✓ camera",
                "reads the other screen | · ",
                "Point this camera at the other screen.",
                "s sends files",
                "o changes the folder",
                "q quits",
                "active time 1:15",
            ] {
                assert!(shown.contains(expected), "{expected:?} at {cols}x{rows} in\n{shown}");
            }
        }
    }

    #[test]
    fn an_error_of_the_camera_is_shown_in_full() {
        let session = session();
        let error = "camera 0 gave no picture within 15 s.\nmacOS may be waiting for permission. In System Settings, allow Camera.";
        let camera = Camera { error: Some(error.into()), ..Camera::default() };
        let shown = text(&blocks(&scene(&session, &camera, Asked::Nothing), &layout(160, 48, 10).unwrap()), 160, 48);
        assert!(shown.contains("· camera: no picture") && shown.contains("In System Settings, allow Camera."), "{shown}");
        assert!(shown.contains("r tries the camera again"), "{shown}");
    }

    #[test]
    fn the_prompt_and_the_checklist_fit_the_smallest_window() {
        let (session, camera) = (session(), working_camera());
        let layout = layout(104, 33, 10).unwrap();
        let prompt = Prompt::new(Wanted::Files);
        let shown = text(&blocks(&scene(&session, &camera, Asked::Path(&prompt)), &layout), 104, 33);
        assert!(shown.contains("Which files or folders?") && shown.contains("> _"), "{shown}");

        let entries: Vec<Listed> = (0..30).map(|index| listed(&format!("file-{index:02}.txt"), 1024)).collect();
        let mut standings = vec![Standing::New; 30];
        standings[1] = Standing::Same;
        standings[2] = Standing::Different;
        let mut list = Checklist::new(&List { number: 1, entries }, &standings);
        let shown = text(&blocks(&scene(&session, &camera, Asked::Files(&list)), &layout), 104, 33);
        assert!(shown.contains("Save 28 of 30 (28.0 KB) into in?"), "{shown}");
        assert!(shown.contains("> [x] new          file-00.txt (1.0 KB)"), "{shown}");
        assert!(shown.contains("   -  already here file-01.txt"), "{shown}");
        assert!(shown.contains("  [ ] replace?     file-02.txt"), "{shown}");
        list.at = 29;
        let shown = text(&blocks(&scene(&session, &camera, Asked::Files(&list)), &layout), 104, 33);
        assert!(shown.contains("> [x] new          file-29.txt"), "the cursor is always in view: {shown}");
    }

    fn pane(statuses: Vec<FileStatus>) -> Pane {
        let entries = (0..statuses.len()).map(|index| listed(&format!("f{index}"), 100)).collect();
        Pane { entries, statuses, flow: Flow { held: 1, needed: 2, ..Flow::default() }, is_over: false }
    }

    fn shown_list(pane: &Pane, scroll: &Scroll, rows: usize) -> Vec<String> {
        let area = Area { x: 0, y: 0, cols: 60, rows };
        let list = FileList { slot: 0, title: "Sending".into(), pane, word: sending_word, area };
        list_lines(&list, scroll, false).iter().map(|line| line.text.trim().to_string()).collect()
    }

    #[test]
    fn a_long_list_follows_the_file_that_moves_until_a_person_scrolls() {
        let mut statuses = vec![FileStatus::Done; 40];
        statuses[30] = FileStatus::Moving;
        let mut pane = pane(statuses);
        let follow = Scroll::default();
        assert_eq!(
            shown_list(&pane, &follow, 5),
            ["30-33 of 40 | Sending", "sent  f29 (100 B)", "sending  f30 (100 B)", "sent  f31 (100 B)", "sent  f32 (100 B)"]
        );
        let scrolled = Scroll { list: 0, first: [Some(2), None] };
        assert_eq!(shown_list(&pane, &scrolled, 3), ["3-4 of 40 | Sending", "sent  f2 (100 B)", "sent  f3 (100 B)"]);
        let far = Scroll { list: 0, first: [Some(500), None] };
        assert_eq!(shown_list(&pane, &far, 3), ["39-40 of 40 | Sending", "sent  f38 (100 B)", "sent  f39 (100 B)"]);
        pane.statuses[30] = FileStatus::Done;
        pane.statuses[12] = FileStatus::Failed;
        assert!(shown_list(&pane, &follow, 4).contains(&"failed  f12 (100 B)".to_string()));
        assert_eq!(shown_list(&pane, &follow, 41)[0], "Sending", "a list that fits needs no place");
    }

    fn offering(count: usize) -> Session {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("d");
        std::fs::create_dir(&root).unwrap();
        for index in 1..count {
            std::fs::write(root.join(format!("f{index:03}")), "text").unwrap();
        }
        let mut session = session();
        session.offer(Offer::build(&[root]).unwrap()).unwrap();
        session
    }

    #[test]
    fn every_file_of_a_long_list_can_be_reached() {
        let (session, camera) = (offering(540), working_camera());
        for (cols, rows) in [(104, 33), (128, 55), (200, 60)] {
            let layout = layout(cols, rows, 10).unwrap();
            let mut scene = scene(&session, &camera, Asked::Nothing);
            let mut seen = std::collections::BTreeSet::new();
            for _ in 0..540 {
                let shown = text(&blocks(&scene, &layout), cols, rows);
                seen.extend(shown.split_whitespace().filter(|word| word.starts_with("d/")).map(str::to_string));
                let next = scroll(&scene, &layout, Step::Pages(1));
                if next == scene.scroll {
                    break;
                }
                scene.scroll = next;
            }
            assert_eq!(seen.len(), 540, "{cols}x{rows}");
            for (step, expected) in [(Step::Top, "d/f001"), (Step::End, "d/f539"), (Step::Rows(-1), "d/f538")] {
                scene.scroll = scroll(&scene, &layout, step);
                let shown = text(&blocks(&scene, &layout), cols, rows);
                assert!(shown.contains(expected), "{step:?} {cols}x{rows}\n{shown}");
            }
            let shown = text(&blocks(&scene, &layout), cols, rows);
            let words: Vec<&str> = shown.split_whitespace().collect();
            assert!(words.join(" ").contains("up and down scroll") && shown.contains("f follows"), "{shown}");
            assert_eq!(scroll(&scene, &layout, Step::Follow), Scroll::default());
        }
    }

    #[test]
    fn the_first_line_fits_the_smallest_window() {
        let room = layout(104, 33, 10).unwrap().bar.cols - " | · camera: no picture | · reads the other screen | · is read there".chars().count() - 1;
        for text in [WAITS_FOR_LINK, WAITS_AGAIN, LINK_LOST, WAITS_FOR_CHOICE, "finished | the other side left"] {
            assert!(text.len() <= room, "{text:?} needs more than {room}");
        }
    }

    #[test]
    fn each_fact_is_on_the_screen_once() {
        let camera = working_camera();
        for session in [session(), offering(3), offering(300)] {
            for (cols, rows) in [(104, 33), (128, 40), (150, 46), (220, 70)] {
                let layout = layout(cols, rows, 10).unwrap();
                let shown = text(&blocks(&scene(&session, &camera, Asked::Nothing), &layout), cols, rows);
                let bar: Vec<&str> = shown.lines().skip(rows - 2).collect();
                assert!(bar[0].starts_with(" waiting for the other laptop | ✓ camera"), "{shown}");
                assert_eq!(bar[1], " active time 1:15", "{shown}");
                let words = shown.split_whitespace().collect::<Vec<_>>().join(" ");
                for fact in ["waiting for", "camera |", "reads the other screen", "active time", "q ", "entries"] {
                    assert!(words.matches(fact).count() <= 1, "{fact:?} {cols}x{rows}\n{shown}");
                }
                assert!(shown.contains("Point this camera at the other screen."), "{shown}");
            }
        }
        let session = session();
        let wide = text(&blocks(&scene(&session, &camera, Asked::Nothing), &layout(150, 46, 10).unwrap()), 150, 46);
        assert!(wide.contains("✓ camera:0 (1920x1080) | · this camera reads the other screen | · the other camera"), "{wide}");
        let broken = Camera { error: Some("no permission".into()), ..Camera::default() };
        let (state, tone) = link_status(&scene(&session, &broken, Asked::Nothing), 104);
        assert!(state.starts_with(" error | · camera: no picture |") && tone == Tone::BarBad, "{state}");
        assert_eq!(text_width(&state), 104);
    }

    #[test]
    fn files_are_only_ready_until_the_other_laptop_is_there() {
        let (session, camera) = (offering(3), working_camera());
        let shown = text(&blocks(&scene(&session, &camera, Asked::Nothing), &layout(128, 55, 10).unwrap()), 128, 55);
        for expected in ["waiting for the other laptop", "Ready to send 3 entries, 8 B", "ready  d/f001 (4 B)"] {
            assert!(shown.contains(expected), "{expected:?} in\n{shown}");
        }
        for wrong in ["in progress", "offered", "0%", "up and down scroll"] {
            assert!(!shown.contains(wrong), "{wrong:?} in\n{shown}");
        }
    }

    #[test]
    fn the_stats_name_the_time_and_the_speed() {
        let (session, camera) = (offering(3), working_camera());
        let mut scene = scene(&session, &camera, Asked::Nothing);
        scene.speed = Some(Speed { bytes_per_second: 1126.4, seconds_left: 61.0 });
        assert_eq!(stats(&scene, 120).trim(), "active time 1:15 | 1.1 KB/s | about 1 min 1 s left");
        assert_eq!(stats(&scene, 30).trim(), "active time 1:15 | 1.1 KB/s");
        assert_eq!(clock(Duration::from_secs(3 * 3600 + 62)), "3:01:02");
        assert_eq!(text_width(&stats(&scene, 120)), 120);
    }

    #[test]
    fn progress_counts_the_part_of_the_open_batch() {
        use FileStatus::*;
        let mut pane = pane(vec![Done, Moving, Waiting, Waiting, Same, Refused]);
        assert_eq!((pane.moved_bytes(), pane.wanted_bytes(), pane.percent(), pane.wanted_files()), (150, 400, 37, 4));
        assert_eq!(transfer_text(true, &pane, Detail::Picture), "sending [#######-------------] 37%, 1 of 4, 150 B of 400 B");
        assert_eq!(transfer_text(false, &pane, Detail::Bytes), "receiving 37%, 1 of 4, 150 B of 400 B");
        assert_eq!(transfer_text(false, &pane, Detail::Files), "receiving 37%, 1 of 4");
        pane.is_over = true;
        assert_eq!(transfer_text(true, &pane, Detail::Picture), "sent 1 of 4, 150 B of 400 B");
    }

    #[test]
    fn names_are_cut_at_the_start_and_control_characters_are_not_drawn() {
        assert_eq!(named("a/very/long/path/name.txt", false, 5, 20), "...th/name.txt (5 B)");
        assert_eq!(named("bad\u{1b}[2J", false, 5, 40), "bad\\u{1b}[2J (5 B)");
        assert!(text_width(&named("資料/資料資料資料資料.txt", false, 5, 20)) <= 20);
        assert_eq!(named("docs", true, 0, 20), "docs/");
    }

    #[test]
    fn both_directions_have_their_own_words() {
        use FileStatus::*;
        let all = [Offered, Waiting, Moving, Done, Same, Refused, Changed, Failed, Unfinished];
        assert_eq!(
            all.map(sending_word),
            ["offered", "waiting", "sending", "sent", "already there", "not wanted", "changed", "failed", "unfinished"]
        );
        assert_eq!(
            all.map(receiving_word),
            ["offered", "waiting", "receiving", "saved", "already here", "not chosen", "changed", "failed", "unfinished"]
        );
    }
}
