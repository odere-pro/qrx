use crate::bundle::printable;
use crate::checklist::Checklist;
use crate::control::State;
use crate::guide::Prompt;
use crate::link::{FileStatus, Flow};
use crate::log::{Mark, Speed, clock};
use crate::progress::{keep_end, keep_start, text_width};
use crate::protocol::DATA_OVERHEAD;
use crate::render::{self, QUIET};
use crate::send::human_bytes;
use crate::session::{Look, Pane, Session};
use qrcode::EcLevel;
use std::ops::RangeInclusive;
use std::time::Duration;

pub const SYSTEM_VERSION: u8 = 5;
const FONT_CAN_BE_SMALLER: f32 = 4.2;
const FONT_IS_SMALL: f32 = 3.5;
const GAP: usize = 2;
const ROW_GAP: usize = 1;
const BAR_ROWS: usize = 1;
const HINT_COLS: usize = 40;
const HINT_ROWS: usize = 7;
const HINT_ROWS_OF_A_QUESTION: usize = 4;
const PROGRESS_COLS: usize = 10;
const DETAIL_ROWS: usize = 3;
const BELOW_ROWS: usize = 5;
const ROWS_FOR_A_LOG: usize = 12;
const LOG_ROWS: RangeInclusive<usize> = 5..=15;
const LOG_TIME_COLS: usize = 9;
const TWO_COLUMNS: usize = 80;
const MARGIN: usize = 1;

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
    pub data: (usize, usize),
    pub hints: Area,
    pub detail: Option<Area>,
    pub bar: Area,
}

impl Layout {
    fn has_a_place_for_the_log(&self) -> bool {
        self.detail.is_some() || self.hints.rows >= HINT_ROWS + ROWS_FOR_A_LOG
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Seat {
    #[default]
    OwnColumn,
    FirstCell,
}

impl Seat {
    pub fn label(self) -> &'static str {
        match self {
            Seat::OwnColumn => "own column",
            Seat::FirstCell => "first cell",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grid {
    pub version: u8,
    pub across: usize,
    pub down: usize,
    pub system: Seat,
}

impl Grid {
    pub fn one(version: u8) -> Grid {
        Grid { version, across: 1, down: 1, system: Seat::OwnColumn }
    }

    fn cells_before_the_data(&self) -> usize {
        usize::from(self.system == Seat::FirstCell)
    }

    pub fn codes(&self) -> usize {
        (self.across * self.down).saturating_sub(self.cells_before_the_data())
    }

    pub fn bytes(&self) -> usize {
        self.codes() * render::capacity(self.version, EcLevel::L).unwrap_or(0).saturating_sub(DATA_OVERHEAD)
    }

    fn code_size(&self) -> (usize, usize) {
        (render::terminal_cols(self.version, QUIET), render::terminal_rows(self.version, QUIET))
    }

    fn size(&self) -> (usize, usize) {
        let (cols, rows) = self.code_size();
        (self.across * (cols + GAP) - GAP, self.down * (rows + ROW_GAP) - ROW_GAP)
    }

    pub fn place(&self, index: usize) -> (usize, usize) {
        let (cols, rows) = self.code_size();
        let cell = index + self.cells_before_the_data();
        (cell % self.across * (cols + GAP), cell / self.across * (rows + ROW_GAP))
    }

    fn largest(cols: usize, rows: usize, version: u8, most: usize, roomy: bool, system: Seat) -> Option<Grid> {
        let has_room = |layout: Layout| !roomy || layout.has_a_place_for_the_log();
        let fits = |grid: &Grid| grid.codes() <= most && layout(cols, rows, *grid).is_some_and(has_room);
        layout(cols, rows, Grid::one(version))?;
        let (cell_cols, cell_rows) = Grid::one(version).code_size();
        let column = |across| (1..=rows / cell_rows).map(move |down| Grid { version, across, down, system });
        (1..=cols / cell_cols).flat_map(column).filter(fits).max_by_key(|grid| (grid.codes(), grid.across))
    }

    fn best_of(cols: usize, rows: usize, versions: RangeInclusive<u8>, most: usize, seats: &[Seat]) -> Option<Grid> {
        let rank = |grid: &Grid| (grid.bytes(), std::cmp::Reverse(grid.codes()), grid.system == Seat::OwnColumn);
        let largest = |version, roomy| seats.iter().filter_map(move |&seat| Grid::largest(cols, rows, version, most, roomy, seat));
        let best = |roomy| versions.clone().flat_map(|version| largest(version, roomy)).max_by_key(rank);
        best(true).or_else(|| best(false))
    }

    pub fn best(cols: usize, rows: usize, versions: RangeInclusive<u8>, most: usize) -> Option<Grid> {
        Grid::best_of(cols, rows, versions, most, &[Seat::OwnColumn, Seat::FirstCell])
    }
}

fn system_size() -> (usize, usize) {
    (render::terminal_cols(SYSTEM_VERSION, QUIET), render::terminal_rows(SYSTEM_VERSION, QUIET))
}

pub fn layout(cols: usize, rows: usize, grid: Grid) -> Option<Layout> {
    let (grid_cols, grid_rows) = grid.size();
    let (cell_cols, cell_rows) = grid.code_size();
    let (system_cols, system_rows) = system_size();
    let (code_cols, code_rows, data) = match grid.system {
        Seat::OwnColumn => (system_cols + GAP + grid_cols, grid_rows.max(system_rows), (system_cols + GAP, 0)),
        Seat::FirstCell if grid.codes() > 0 && cell_cols >= system_cols && cell_rows >= system_rows => (grid_cols, grid_rows, (0, 0)),
        Seat::FirstCell => return None,
    };
    if cols < code_cols || rows < code_rows + BAR_ROWS {
        return None;
    }
    let below = Area { x: 0, y: code_rows, cols, rows: rows - code_rows - BAR_ROWS };
    let side_x = code_cols + GAP;
    let beside = Area { x: side_x, y: 0, cols: cols.saturating_sub(side_x), rows: code_rows };
    let has_room = |area: &Area| area.rows >= HINT_ROWS && area.cols >= HINT_COLS;
    let holds_files = |area: &Area| area.rows >= BELOW_ROWS && area.cols >= HINT_COLS;
    let holds_the_log_too = |area: &Area| holds_files(area) && area.rows >= ROWS_FOR_A_LOG;
    let first_good = |areas: [Area; 3]| areas.into_iter().find(holds_the_log_too).or_else(|| areas.into_iter().find(holds_files));
    let places = match grid.system {
        Seat::OwnColumn => {
            let under = Area { x: 0, y: system_rows, cols: system_cols, rows: code_rows - system_rows };
            let hints = [under, beside].into_iter().find(has_room);
            hints.map(|hints| (hints, [below, beside].into_iter().find(|area| *area != hints && holds_files(area))))
        }
        Seat::FirstCell => {
            let right = Area { x: system_cols + GAP, y: 0, cols: cell_cols.saturating_sub(system_cols + GAP), rows: system_rows };
            let under = Area { x: 0, y: system_rows, cols: cell_cols, rows: cell_rows - system_rows };
            let top = Area { rows: under.rows.min(HINT_ROWS), ..under };
            let rest = Area { y: top.y + top.rows, rows: under.rows - top.rows, ..under };
            let (near, spare) = if has_room(&right) { (right, under) } else { (top, rest) };
            if has_room(&under) {
                let detail = first_good([below, beside, spare]);
                Some((if detail == Some(spare) { near } else { under }, detail))
            } else {
                Some(beside).filter(has_room).map(|hints| (hints, Some(below).filter(holds_files)))
            }
        }
    };
    let (hints, detail) = match places {
        Some(places) => places,
        None => {
            let left = below.rows.checked_sub(HINT_ROWS)?;
            let detail = Area { y: below.y + HINT_ROWS, rows: left, ..below };
            (Area { rows: HINT_ROWS, ..below }, Some(detail).filter(|area| area.rows >= BELOW_ROWS))
        }
    };
    if detail.is_none() && hints.rows < HINT_ROWS + DETAIL_ROWS {
        return None;
    }
    let bar = Area { x: 0, y: rows - BAR_ROWS, cols, rows: BAR_ROWS };
    Some(Layout { system: (0, 0), data, hints, detail, bar })
}

pub fn smallest_window(version: u8) -> (usize, usize) {
    let cols = render::terminal_cols(version, QUIET) + GAP + system_size().0;
    let rows = (1..).find(|&rows| layout(cols, rows, Grid::one(version)).is_some()).unwrap_or(usize::MAX);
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
    Warn,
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

pub struct Scene<'a> {
    pub session: &'a Session,
    pub camera: &'a Camera,
    pub asked: Asked<'a>,
    pub tip: Option<&'a str>,
    pub speed: Option<Speed>,
    pub elapsed: Duration,
    pub scroll: Scroll,
    pub hides_files: bool,
    pub rate: Option<Rate>,
    pub module_px: Option<f32>,
    pub peer_module_px: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    pub fps: f64,
    pub codes: usize,
    pub is_in_colour: bool,
    pub read_percent: Option<u32>,
}

fn shows_files(scene: &Scene, rows: usize) -> bool {
    let has_room_for_one = rows < ROWS_FOR_A_LOG && !scene.session.log().is_empty();
    scene.hides_files == has_room_for_one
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

pub fn time_text(time: Duration) -> String {
    match time.as_secs() {
        secs if secs >= 60 && secs % 60 == 0 => format!("{} min", secs / 60),
        secs => format!("{secs} s"),
    }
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
        keys = join_keys(&keys, cols);
        lines.truncate(rows.saturating_sub(keys.len()));
    }
    lines.extend(keys.into_iter().map(|text| line(text, Tone::Plain)));
    lines
}

pub fn blocks(scene: &Scene, layout: &Layout) -> Vec<Block> {
    let (hints, area) = hints_and_detail(scene, layout);
    let mut blocks = bar(scene, layout.bar);
    blocks.push(hints);
    blocks.extend(detail(scene, area));
    for block in &mut blocks {
        block.lines.truncate(block.area.rows);
        for line in &mut block.lines {
            line.text = keep_start(&line.text, block.area.cols);
        }
    }
    blocks
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Detail {
    Picture,
    Bytes,
    Files,
}

type Part = Vec<Line>;

fn one(text: impl Into<String>, tone: Tone) -> Part {
    vec![line(text, tone)]
}

fn state_part(scene: &Scene) -> Part {
    let session = scene.session;
    if scene.camera.error.is_some() && !session.is_busy() {
        return one("✗ error", Tone::Bad);
    }
    let only_sends = session.receiving().is_none_or(|pane| pane.is_over);
    match session.state() {
        State::Error => one("✗ error", Tone::Bad),
        State::Stopped => one("■ stopped", Tone::Bad),
        State::Finished => one("✓ finished", Tone::Good),
        State::Paused => one("‖ paused", Tone::Warn),
        State::NotStarted | State::InProgress if !session.is_linked() => match session.was_linked() && !session.peer_is_gone() {
            true => one("✗ connection lost", Tone::Bad),
            false => one("○ not connected", Tone::Warn),
        },
        State::NotStarted | State::InProgress if session.asking().is_some() => one("● choose files", Tone::Warn),
        State::NotStarted if session.list_in().is_some() => one("● reading list", Tone::Good),
        State::NotStarted => one("● connected", Tone::Good),
        State::InProgress if only_sends && session.list_out().is_some() => one("● sending list", Tone::Good),
        State::InProgress if only_sends && session.waits_for_the_other_choice() => one("● other side chooses", Tone::Good),
        State::InProgress => one("● in progress", Tone::Good),
    }
}

fn link_parts(scene: &Scene) -> Vec<Part> {
    let (session, sight) = (scene.session, scene.session.sight());
    if session.peer_is_gone() {
        return vec![one("○ other side left", Tone::Warn)];
    }
    if session.is_linked() {
        return Vec::new();
    }
    let check = |works: bool, text: &str| match works {
        true => one(format!("✓ {text}"), Tone::Good),
        false => one(format!("· {text}"), Tone::Faint),
    };
    let camera = match scene.camera.error {
        Some(_) => one("✗ camera", Tone::Bad),
        None => {
            let number = scene.camera.label.as_deref().and_then(|label| label.split(' ').next());
            check(scene.camera.label.is_some(), number.filter(|name| name.starts_with("camera:")).unwrap_or("camera"))
        }
    };
    vec![camera, check(sight.reads_system, "this side reads"), check(sight.is_seen, "other side reads")]
}

fn progress_part(start: String, percent: u64, files: &str, (moved, whole): (u64, u64), detail: Detail) -> Part {
    let filled = PROGRESS_COLS * percent.min(100) as usize / 100;
    let mut part = one(start, Tone::Busy);
    if detail == Detail::Picture {
        part.push(line("━".repeat(filled), Tone::Busy));
        part.push(line(format!("{} ", "─".repeat(PROGRESS_COLS - filled)), Tone::Faint));
    }
    part.push(line(format!("{percent}%{files}"), Tone::Busy));
    if detail != Detail::Files {
        part.push(line(format!(" {}/{}", human_bytes(moved), human_bytes(whole)), Tone::Faint));
    }
    part
}

fn list_part(arrow: &str, flow: Flow, detail: Detail) -> Part {
    let percent = (100 * flow.bytes).checked_div(flow.all_bytes).unwrap_or(0);
    progress_part(format!("{arrow} list "), percent, "", (flow.bytes, flow.all_bytes), detail)
}

fn transfer_part(arrow: &str, pane: &Pane, detail: Detail) -> Part {
    let files = format!("{}/{}", pane.count(FileStatus::Done), pane.wanted_files());
    if pane.is_over {
        return one(format!("{arrow} {files}"), if pane.totals().is_complete() { Tone::Good } else { Tone::Bad });
    }
    let bytes = (pane.moved_bytes(), pane.wanted_bytes());
    progress_part(format!("{arrow} "), pane.percent(), &format!(" {files}"), bytes, detail)
}

fn width(parts: &[Part]) -> usize {
    parts.iter().map(|part| 2 + part.iter().map(|line| text_width(&line.text)).sum::<usize>()).sum()
}

fn bar_parts(scene: &Scene, cols: usize) -> Vec<Part> {
    let session = scene.session;
    let panes: Vec<(&str, &Pane)> = [("↑", session.sending()), ("↓", session.receiving())]
        .into_iter()
        .filter_map(|(arrow, pane)| Some((arrow, pane.filter(|pane| !pane.waits_for_choice())?)))
        .collect();
    let failed: usize =
        panes.iter().map(|(_, pane)| pane.totals()).map(|totals| totals.changed + totals.failed + totals.unfinished).sum();
    let with = |detail: Detail| {
        let mut parts = vec![state_part(scene)];
        parts.extend(link_parts(scene));
        let lists = [("↑", session.list_out()), ("↓", session.list_in())];
        parts.extend(lists.into_iter().filter_map(|(arrow, flow)| Some(list_part(arrow, flow?, detail))));
        parts.extend(panes.iter().map(|(arrow, pane)| transfer_part(arrow, pane, detail)));
        parts.extend((failed > 0).then(|| one(format!("✗ {failed} not finished"), Tone::Bad)));
        parts.push(one(format!("active {}", clock(scene.elapsed)), Tone::Faint));
        parts
    };
    let choices = [Detail::Picture, Detail::Bytes, Detail::Files].map(with);
    let mut parts = choices.iter().find(|parts| width(parts) <= cols).unwrap_or(&choices[2]).clone();
    for text in scene.speed.into_iter().flat_map(|speed| {
        [format!("{}/s", human_bytes(speed.bytes_per_second as u64)), format!("{} left", speed.left())]
    }) {
        let next = one(text, Tone::Faint);
        if width(&parts) + width(std::slice::from_ref(&next)) <= cols {
            parts.push(next);
        }
    }
    parts
}

fn bar(scene: &Scene, area: Area) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut x = area.x;
    let end = area.x + area.cols;
    for (place, part) in bar_parts(scene, area.cols).into_iter().enumerate() {
        let gap = line(" ".repeat(if place == 0 { 1 } else { 2 }), Tone::Plain);
        for line in std::iter::once(gap).chain(part) {
            let cols = text_width(&line.text).min(end - x);
            if cols > 0 {
                blocks.push(Block { area: Area { x, cols, ..area }, lines: vec![line] });
                x += cols;
            }
        }
    }
    blocks.push(Block { area: Area { x, cols: end - x, ..area }, lines: vec![Line::default()] });
    blocks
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
    if session.sending().is_some() || session.receiving().is_some() {
        keys.push(if shows_files(scene, detail.rows) { "h hides the files" } else { "h shows the files" });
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
        Look::Linked if scene.session.waits_for_the_other_choice() => "Press enter on the other laptop to accept the files.",
        Look::Linked => return scene.rate.map(|rate| rate_text(rate, scene.peer_module_px)).or_else(|| scene.module_px.map(size_text)),
        Look::NotSeen => "Turn this screen to the other camera. It does not read this screen yet.",
        Look::OnlySystem => "The small code is read, the large code is not. Move the laptops closer.",
        Look::OnlyData => "The large code is read, the small code is not. Turn the laptops until both codes are in view.",
        Look::Unclear => "A code is in view but it is not clear. Change the distance. In a dark room, lower the screen brightness.",
        Look::OtherVersion => "The other side runs another qrx version or qrx send. Start the same qrx there.",
        Look::Mirror => "The camera sees this screen. Turn it to the other laptop.",
        Look::Foreign => "The code in view is not from qrx. Start qrx on the other laptop.",
        Look::Nothing => "Start qrx on the other laptop. Point this camera at its two codes. In a dark room, lower the brightness of both screens.",
    };
    Some(text.to_string())
}

pub fn codes_text(codes: usize, is_in_colour: bool) -> String {
    let kind = if is_in_colour { "colour " } else { "" };
    format!("{codes} {kind}code{}", if codes == 1 { "" } else { "s" })
}

fn rate_text(rate: Rate, peer_module_px: Option<f32>) -> String {
    let mut text = format!("{} pictures/s, each with {}.", rate.fps, codes_text(rate.codes, rate.is_in_colour));
    if let Some(percent) = rate.read_percent {
        text += &format!(" The other side reads {percent} %.");
    }
    match (peer_module_px, rate.read_percent) {
        (Some(module_px), _) => text + "\n" + &own_size_text(module_px),
        (None, Some(90..)) => text + "\nFor more speed, make the font smaller: more codes fit.",
        (None, Some(0..60)) if rate.fps <= 10.0 => text + "\nMake the font larger, or move the laptops closer.",
        (None, _) => text,
    }
}

fn own_size_text(module_px: f32) -> String {
    let text = format!("One square of this screen is {module_px:.1} camera pixels wide there.");
    match module_px {
        px if px >= FONT_CAN_BE_SMALLER => text + " The font here can be smaller: more codes fit.",
        px if px < FONT_IS_SMALL => text + " If codes are lost, make the font here larger.",
        _ => text,
    }
}

pub fn size_text(module_px: f32) -> String {
    let text = format!("One square of the other screen is {module_px:.1} camera pixels wide.");
    match module_px {
        px if px >= FONT_CAN_BE_SMALLER => text + "\nThe font there can be smaller: more codes fit.",
        px if px < FONT_IS_SMALL => text + "\nIf codes are lost, make the font there larger.",
        _ => text,
    }
}

fn join_keys(keys: &[String], cols: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for key in keys {
        match lines.last_mut().filter(|open| text_width(open) + 3 + text_width(key) <= cols) {
            Some(open) => *open += &format!(" | {key}"),
            None => lines.push(key.clone()),
        }
    }
    lines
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
    if lists.is_empty() && head.lines.is_empty() && scene.session.log().is_empty() {
        let folder = printable(&scene.session.out().display().to_string());
        head.lines.push(line(format!("Files from the other side go into {folder}."), Tone::Plain));
    }
    if lists.is_empty() {
        head.area.rows = head.lines.len().min(area.rows);
    }
    let used = head.area.rows + lists.iter().map(|list| list.area.y + list.area.rows - area.y - head.area.rows).max().unwrap_or(0);
    let log = Area { y: area.y + used, rows: area.rows - used, ..area };
    let is_choice = lists.len() > 1 && lists.iter().any(|list| list.last_first() > 0);
    let active = |list: &FileList| is_choice && list.slot == scene.scroll.list;
    let blocks = lists.iter().map(|list| Block { area: list.area, lines: list_lines(list, &scene.scroll, active(list)) });
    let log = Block { area: log, lines: log_lines(scene.session, log.cols, log.rows) };
    std::iter::once(head).chain(blocks).chain([log]).collect()
}

fn log_rows(session: &Session, rows: usize) -> usize {
    if session.log().is_empty() || rows < ROWS_FOR_A_LOG { 0 } else { (rows * 2 / 5).clamp(*LOG_ROWS.start(), *LOG_ROWS.end()) }
}

fn log_lines(session: &Session, cols: usize, rows: usize) -> Vec<Line> {
    if session.log().is_empty() || rows < 2 {
        return Vec::new();
    }
    let room = cols.saturating_sub(MARGIN);
    let entries: Vec<Line> = session.log().last(rows - 1).flat_map(|entry| {
        let tone = match entry.mark {
            Mark::Info => Tone::Plain,
            Mark::Good => Tone::Good,
            Mark::Busy => Tone::Busy,
            Mark::Warn => Tone::Warn,
            Mark::Bad => Tone::Bad,
        };
        let parts = wrap(&printable(&entry.text), room.saturating_sub(LOG_TIME_COLS).max(1));
        let time = std::iter::once(format!("{:>7}  ", clock(entry.at))).chain(std::iter::repeat(" ".repeat(LOG_TIME_COLS)));
        time.zip(parts).map(|(time, part)| line(keep_start(&format!("{time}{part}"), room), tone)).collect::<Vec<Line>>()
    }).collect();
    let newest = entries.len().saturating_sub(rows - 1);
    std::iter::once(line("Log", Tone::Title)).chain(entries.into_iter().skip(newest)).collect()
}

fn file_lists<'a>(scene: &Scene<'a>, area: Area) -> (Block, Vec<FileList<'a>>) {
    let session = scene.session;
    let mut head = messages(scene, area.cols, area.rows);
    let folder = printable(&session.out().display().to_string());
    let outgoing = session.sending().map(|pane| {
        let word: Word = if session.was_linked() { sending_word } else { ready_word };
        let title = match (pane.waits_for_choice(), session.was_linked()) {
            (true, false) => format!("Ready to send {}, {}", pane.entry_count(), human_bytes(pane.wanted_bytes())),
            (true, true) => format!("Offered {}, {}", pane.entry_count(), human_bytes(pane.wanted_bytes())),
            (false, _) if pane.is_over => format!("Sent, {}", pane.entry_count()),
            (false, _) => format!("Sending {}", pane.entry_count()),
        };
        (0, title, pane, word)
    });
    let incoming =
        session.receiving().map(|pane| {
        let verb = if pane.is_over { "Received," } else { "Receiving" };
        (1, format!("{verb} {} into {folder}", pane.entry_count()), pane, receiving_word as Word)
    });
    let panes: Vec<_> = [outgoing, incoming].into_iter().flatten().collect();
    if panes.is_empty() || !shows_files(scene, area.rows) {
        return (Block { area, lines: head }, Vec::new());
    }
    let used = head.len().min(area.rows.saturating_sub(DETAIL_ROWS));
    head.truncate(used);
    let rest = area.rows - used;
    let rest = Area { y: area.y + used, rows: rest - log_rows(session, rest), ..area };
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

fn messages(scene: &Scene, cols: usize, rows: usize) -> Vec<Line> {
    let error = scene.camera.error.as_deref().or(scene.session.error());
    let mut lines: Vec<Line> =
        error.into_iter().flat_map(|error| wrap(error, cols)).map(|text| line(printable(&text), Tone::Bad)).collect();
    let has_log = !shows_files(scene, rows) || log_rows(scene.session, rows) > 0;
    if let Some(note) = scene.session.notes().last().filter(|_| !has_log) {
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
    use image::{GrayImage, Luma, imageops};
    use std::path::PathBuf;

    fn session() -> Session {
        let symbol_size = symbol_size_for(render::capacity(10, EcLevel::L).unwrap()).unwrap();
        Session::new(Settings { own: 1, out: PathBuf::from("in"), symbol_size, max_bytes: 1 << 20, accept_new: false })
    }

    fn working_camera() -> Camera {
        Camera { label: Some("camera:0 (1920x1080)".into()), error: None }
    }

    fn scene<'a>(session: &'a Session, camera: &'a Camera, asked: Asked<'a>) -> Scene<'a> {
        Scene {
            session,
            camera,
            asked,
            tip: None,
            speed: None,
            elapsed: Duration::from_secs(75),
            scroll: Scroll::default(),
            hides_files: false,
            rate: None,
            module_px: None,
            peer_module_px: None,
        }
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
                let layout = layout(cols, rows, Grid::one(version)).unwrap();
                let data = Area {
                    x: layout.data.0,
                    y: layout.data.1,
                    cols: render::terminal_cols(version, QUIET),
                    rows: render::terminal_rows(version, QUIET),
                };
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
            assert_eq!(layout(least_cols, least_rows - 1, Grid::one(version)), None);
            assert_eq!(layout(least_cols - 1, least_rows + 50, Grid::one(version)), None);
        }
        assert_eq!(smallest_window(10), (104, 32));
        assert_eq!(smallest_window(15), (124, 42));
    }

    #[test]
    fn a_large_window_is_filled_with_codes_that_do_not_overlap() {
        let best = |cols, rows| Grid::best(cols, rows, 5..=20, usize::MAX).unwrap();
        assert_eq!(best(104, 32), Grid::one(10));
        assert_eq!(best(127, 55), Grid::one(15));
        assert_eq!(best(240, 52), Grid { across: 2, ..Grid::one(19) });
        assert_eq!(Grid::best(240, 52, 5..=20, 1), Some(Grid::one(20)));
        assert_eq!(layout(240, 52, best(240, 52)).unwrap().detail, None, "the log is in the column under the small code");
        assert_eq!(Grid::best(240, 52, 17..=17, usize::MAX), Some(Grid { across: 2, ..Grid::one(17) }));
        assert_eq!((best(240, 52).bytes(), Grid::one(10).bytes()), (1540, 249));
        assert_eq!(Grid::best(240, 52, 10..=10, usize::MAX), Some(Grid { across: 3, ..Grid::one(10) }));
        assert_eq!(Grid::best(60, 20, 5..=20, usize::MAX), None);
        for (cols, rows) in [(104, 32), (150, 46), (240, 52), (240, 66), (300, 90), (400, 60)] {
            assert_apart(cols, rows, best(cols, rows));
        }
    }

    fn assert_apart(cols: usize, rows: usize, grid: Grid) -> Layout {
        let layout = layout(cols, rows, grid).unwrap_or_else(|| panic!("{grid:?} does not fit {cols}x{rows}"));
        let (code_cols, code_rows) = grid.code_size();
        let codes = (0..grid.codes()).map(|index| grid.place(index)).map(|(x, y)| Area {
            x: layout.data.0 + x,
            y: layout.data.1 + y,
            cols: code_cols,
            rows: code_rows,
        });
        let others = [layout.hints, layout.bar, Area { x: layout.system.0, y: layout.system.1, cols: 41, rows: 21 }];
        let areas: Vec<Area> = codes.chain(others).chain(layout.detail).collect();
        for (index, a) in areas.iter().enumerate() {
            assert!(a.x + a.cols <= cols && a.y + a.rows <= rows, "{cols}x{rows} {grid:?} {a:?}");
            for b in &areas[index + 1..] {
                let apart = a.x + a.cols <= b.x || b.x + b.cols <= a.x || a.y + a.rows <= b.y || b.y + b.rows <= a.y;
                assert!(apart, "{grid:?}: {a:?} over {b:?}");
            }
        }
        layout
    }

    fn in_the_first_cell(version: u8, across: usize, down: usize) -> Grid {
        Grid { version, across, down, system: Seat::FirstCell }
    }

    const ANY_COUNT: usize = usize::MAX;
    const OLD: &[Seat] = &[Seat::OwnColumn];

    #[test]
    fn the_small_code_takes_the_first_cell_if_that_gives_more_bytes() {
        let old = |cols, rows, versions| Grid::best_of(cols, rows, versions, ANY_COUNT, OLD).unwrap();
        let new = |cols, rows, versions| Grid::best(cols, rows, versions, ANY_COUNT).unwrap();
        assert_eq!(old(266, 74, 11..=11), Grid { across: 3, down: 2, ..Grid::one(11) });
        assert_eq!(new(266, 74, 11..=11), in_the_first_cell(11, 4, 2));
        assert_eq!((old(266, 74, 11..=11).codes(), new(266, 74, 11..=11).codes()), (6, 7));
        assert_eq!(new(266, 74, 5..=20), in_the_first_cell(11, 4, 2));
        assert_eq!(new(264, 74, 5..=20), old(264, 74, 5..=20), "a fourth column needs 266 columns");

        assert_eq!(old(358, 94, 5..=20), Grid { across: 3, down: 2, ..Grid::one(17) });
        assert_eq!(new(358, 94, 5..=20), in_the_first_cell(16, 4, 2), "another version wins with the first cell");
        assert!(new(358, 94, 5..=20).bytes() > old(358, 94, 5..=20).bytes());

        assert_eq!(in_the_first_cell(11, 4, 1).bytes(), Grid { across: 3, ..Grid::one(11) }.bytes());
        assert_eq!(new(266, 50, 11..=11), Grid { across: 3, ..Grid::one(11) }, "equal bytes keep the column of the small code");

        assert_eq!(Grid::best(266, 74, 11..=11, 7), Some(in_the_first_cell(11, 4, 2)));
        assert_eq!(Grid::best(266, 74, 11..=11, 6), Some(Grid { across: 3, down: 2, ..Grid::one(11) }), "the limit counts data codes");
        assert_eq!(Grid::best(70, 80, 10..=10, ANY_COUNT), None, "the screen with one data code must fit too");
        assert_eq!(layout(200, 60, in_the_first_cell(4, 2, 1)), None, "a cell that is smaller than the small code");
        assert_eq!(layout(200, 60, in_the_first_cell(10, 1, 1)), None, "no data code");
    }

    #[test]
    fn a_grid_that_leaves_a_place_for_the_log_is_preferred_in_both_arrangements() {
        let tight = |seat| Grid::largest(242, 68, 11, ANY_COUNT, false, seat).unwrap();
        let codes = (tight(Seat::OwnColumn).codes(), tight(Seat::FirstCell).codes());
        assert_eq!(codes, (6, 5), "the column wins in this window");
        let grid = Grid::best(242, 68, 5..=20, ANY_COUNT).unwrap();
        assert_eq!(grid, Grid { across: 3, down: 2, ..Grid::one(11) });
        let shared = assert_apart(242, 68, grid);
        assert_eq!((shared.hints, shared.detail), (Area { x: 0, y: 21, cols: 41, rows: 46 }, None), "the column under the small code");
        assert!(shared.has_a_place_for_the_log(), "46 rows hold the hints, the files and the log");

        let short = Grid { across: 3, ..Grid::one(11) };
        assert!(!layout(242, 34, short).unwrap().has_a_place_for_the_log(), "12 rows under the small code are not enough");
        let grid = Grid::best(242, 34, 11..=11, ANY_COUNT).unwrap();
        assert_eq!(grid, Grid { across: 2, ..Grid::one(11) }, "two codes leave a place beside them");
        assert_eq!(assert_apart(242, 34, grid).detail, Some(Area { x: 177, y: 0, cols: 65, rows: 33 }));
        let rows_of_the_column = |version| layout(200, 60, Grid::one(version)).unwrap().hints.rows;
        assert_eq!((rows_of_the_column(14), rows_of_the_column(15)), (18, 20), "the hints need 7 rows, the files and the log 12");
        let has_a_place = |version, rows| layout(smallest_window(version).0, rows, Grid::one(version)).unwrap().has_a_place_for_the_log();
        assert!(!has_a_place(14, 40) && has_a_place(15, 42) && has_a_place(14, 45), "45 rows leave 5 rows below the code");
    }

    #[test]
    fn the_column_under_the_small_code_shows_the_hints_the_files_and_the_log() {
        let (mut session, camera) = (offering(300), working_camera());
        session.tell(Mark::Info, "↑ 6 colour codes on the screen, 6.0 KB in each picture");
        let grid = Grid::best(264, 74, 5..=20, ANY_COUNT).unwrap();
        assert_eq!(grid, Grid { across: 3, down: 2, ..Grid::one(12) });
        let layout = assert_apart(264, 74, grid);
        assert_eq!((layout.hints, layout.detail), (Area { x: 0, y: 21, cols: 41, rows: 50 }, None));
        let shown = text(&blocks(&scene(&session, &camera, Asked::Nothing), &layout), 264, 74);
        let column: Vec<&str> = shown.lines().take(73).collect();
        assert!(column[..21].iter().all(|line| line.is_empty()) && column.iter().all(|line| text_width(line) <= 41), "{shown}");
        for expected in [
            "Start qrx on the other laptop.",
            "space pauses | q stops both sides",
            "h hides the files | up and down scroll",
            "1-29 of 300 | Ready to send 300 entries",
            "ready  d/f001 (4 B)",
            "Log\n   0:00  ↑ 6 colour codes on the screen,\n         6.0 KB in each picture\n",
        ] {
            assert!(shown.contains(expected), "{expected:?} in\n{shown}");
        }
    }

    #[test]
    fn every_shape_of_the_grid_is_tried_within_the_limit_of_codes() {
        assert_eq!(Grid::best(260, 94, 5..=5, 16), Some(Grid { across: 4, down: 4, ..Grid::one(5) }), "not 5 x 3, which is the widest");
        assert_eq!(Grid::best(260, 94, 5..=5, 15), Some(Grid { across: 5, down: 3, ..Grid::one(5) }));
        assert_eq!(Grid::best(260, 94, 5..=5, 12), Some(Grid { across: 4, down: 3, ..Grid::one(5) }), "of 4 x 3 and 3 x 4, the wider one");
        assert_eq!(Grid::best(260, 94, 5..=5, ANY_COUNT), Some(Grid { across: 5, down: 4, ..Grid::one(5) }));
        for most in 1..=24 {
            let grid = Grid::best(260, 94, 5..=5, most).unwrap();
            assert!(grid.codes() <= most && grid.codes() >= most.min(20) * 2 / 3, "{most}: {grid:?}");
            assert_apart(260, 94, grid);
        }
    }

    #[test]
    fn the_files_go_where_the_log_fits_too_and_else_below_the_codes() {
        let short = assert_apart(322, 90, in_the_first_cell(14, 4, 2));
        assert_eq!(short.detail, Some(Area { x: 0, y: 79, cols: 322, rows: 10 }), "10 wide rows below, not 11 narrow rows in the cell");
        assert_eq!(short.hints, Area { x: 0, y: 21, cols: 77, rows: 18 }, "the hints have the cell");
        let tall = assert_apart(363, 102, in_the_first_cell(17, 4, 2));
        assert_eq!(tall.detail, Some(Area { x: 0, y: 21, cols: 89, rows: 24 }), "24 rows in the cell hold the log too, 10 below do not");
        let roomy = assert_apart(363, 110, in_the_first_cell(17, 4, 2));
        assert_eq!(roomy.detail, Some(Area { x: 0, y: 91, cols: 363, rows: 18 }), "below the codes if the log fits there too");
        let side = assert_apart(242, 68, in_the_first_cell(11, 3, 2));
        assert_eq!(side.detail, Some(Area { x: 201, y: 0, cols: 41, rows: 67 }), "beside the codes");
    }

    #[test]
    fn five_rows_in_the_first_cell_show_the_log_or_the_files() {
        let (mut session, camera) = (offering(30), working_camera());
        for number in 0..9 {
            session.tell(Mark::Busy, format!("step {number}"));
        }
        let layout = layout(363, 102, in_the_first_cell(11, 5, 3)).unwrap();
        let mut scene = scene(&session, &camera, Asked::Nothing);
        let shown = text(&blocks(&scene, &layout), 363, 102);
        let place: Vec<&str> = shown.lines().skip(28).take(5).collect();
        assert_eq!((place[0], place[4].trim()), ("Log", "0:00  step 8"), "{shown}");
        assert!(shown.contains("h shows the files") && !shown.contains("d/f001"), "{shown}");
        scene.hides_files = true;
        let shown = text(&blocks(&scene, &layout), 363, 102);
        let place: Vec<&str> = shown.lines().skip(28).take(5).collect();
        assert_eq!((place[0], place[1].trim()), ("1-4 of 30 | Ready to send 30 entries, 116 B", "ready  d/"), "{shown}");
        assert!(shown.contains("h hides the files") && shown.contains("up and down scroll") && !shown.contains("step 8"), "{shown}");
        let widest = shown.lines().take(101).map(text_width).max().unwrap();
        assert!(widest <= 65 && shown.lines().take(21).all(str::is_empty), "all texts are under the small code, in its cell: {shown}");
    }

    const PX: u32 = 4;

    fn glyph(screen: &mut GrayImage, x: usize, y: usize, sign: char, ink: u8) {
        let (left, top) = (x as u32 * PX, y as u32 * 2 * PX);
        for (i, j) in (0..PX - 1).flat_map(|i| (1..2 * PX - 1).map(move |j| (i, j))) {
            if (sign as u32 * 31 + i * 7 + j * 13 + i * j) % 5 < 2 {
                screen.put_pixel(left + i, top + j, Luma([ink]));
            }
        }
    }

    fn photo(cols: usize, rows: usize, grid: Grid, blocks: &[Block], (paper, ink): (u8, u8), module_px: f32) -> (GrayImage, Vec<Vec<u8>>) {
        let layout = layout(cols, rows, grid).unwrap();
        let mut screen = GrayImage::from_pixel(cols as u32 * PX, rows as u32 * 2 * PX, Luma([paper]));
        let bytes = render::capacity(grid.version, EcLevel::L).unwrap();
        let payload = |seed: usize| (0..bytes).map(|at| (at * 31 + seed * 97 + at * at % 251) as u8).collect::<Vec<u8>>();
        let mut shown = vec![(b"the small code".to_vec(), SYSTEM_VERSION, EcLevel::M, layout.system)];
        shown.extend((0..grid.codes()).map(|index| {
            let (x, y) = grid.place(index);
            (payload(index), grid.version, EcLevel::L, (layout.data.0 + x, layout.data.1 + y))
        }));
        for (data, version, level, (x, y)) in &shown {
            let (cols, rows) = (render::terminal_cols(*version, QUIET), render::terminal_rows(*version, QUIET));
            let (width, height) = (cols as u32 * PX, rows as u32 * 2 * PX);
            let (left, top) = (*x as i64 * i64::from(PX), *y as i64 * 2 * i64::from(PX));
            imageops::replace(&mut screen, &GrayImage::from_pixel(width, height, Luma([255])), left, top);
            imageops::replace(&mut screen, &render::to_image(&render::encode_qr(data, *version, *level).unwrap(), PX, QUIET), left, top);
        }
        for block in blocks {
            for (row, line) in block.lines.iter().enumerate() {
                for (column, sign) in line.text.chars().enumerate().filter(|(_, sign)| *sign != ' ') {
                    glyph(&mut screen, block.area.x + column, block.area.y + row, sign, ink);
                }
            }
        }
        let scale = module_px / PX as f32;
        let (width, height) = ((screen.width() as f32 * scale) as u32, (screen.height() as f32 * scale) as u32);
        let seen = imageops::blur(&imageops::resize(&screen, width, height, imageops::FilterType::Triangle), 1.0);
        let mut expected: Vec<Vec<u8>> = shown.into_iter().map(|(data, ..)| data).collect();
        expected.sort();
        (seen, expected)
    }

    #[test]
    fn a_camera_reads_each_code_with_the_texts_in_and_around_the_grid() {
        let (mut session, camera) = (offering(300), working_camera());
        for number in 0..30 {
            session.tell(Mark::Busy, format!("step {number} of the transfer"));
        }
        let grids = [
            (266, 74, in_the_first_cell(11, 4, 2)),
            (363, 102, in_the_first_cell(17, 4, 2)),
            (363, 102, in_the_first_cell(11, 5, 3)),
            (242, 68, in_the_first_cell(11, 3, 2)),
            (264, 74, Grid { across: 3, down: 2, ..Grid::one(11) }),
            (264, 74, Grid { across: 3, down: 2, ..Grid::one(12) }),
            (363, 102, Grid { across: 3, down: 2, ..Grid::one(19) }),
        ];
        for (cols, rows, grid) in grids {
            let layout = layout(cols, rows, grid).unwrap();
            let blocks = blocks(&scene(&session, &camera, Asked::Nothing), &layout);
            let signs = |area: Area| {
                let is_inside = |block: &&Block| block.area.x >= area.x && (area.y..area.y + area.rows).contains(&block.area.y);
                let lines = blocks.iter().filter(is_inside).flat_map(|block| &block.lines);
                lines.map(|line| line.text.split_whitespace().count()).sum::<usize>()
            };
            let has_texts = signs(layout.hints) > 5 && layout.detail.is_none_or(|detail| signs(detail) > 5);
            assert!(has_texts, "{grid:?}: the texts are on the screen");
            for theme in [(20, 230), (245, 20)] {
                for module_px in [3.5, 2.6] {
                    let (seen, expected) = photo(cols, rows, grid, &blocks, theme, module_px);
                    let mut read = crate::decode::read_picture(&crate::source::Picture::Gray(seen)).codes;
                    read.sort();
                    assert!(read == expected, "{grid:?} {theme:?} {module_px}: {} of {} codes", read.len(), expected.len());
                }
            }
        }
    }

    #[test]
    fn the_first_cell_holds_the_small_code_and_the_texts() {
        let grid = in_the_first_cell(11, 4, 2);
        assert_eq!([0, 1, 2, 3, 6].map(|index| grid.place(index)), [(67, 0), (134, 0), (201, 0), (0, 34), (201, 34)]);
        let small = assert_apart(266, 74, grid);
        assert_eq!((small.system, small.data), ((0, 0), (0, 0)));
        assert_eq!(small.hints, Area { x: 0, y: 21, cols: 65, rows: 12 }, "under the small code, in its cell");
        assert_eq!(small.detail, Some(Area { x: 0, y: 67, cols: 266, rows: 6 }), "below the codes");

        let tall = assert_apart(363, 102, in_the_first_cell(11, 5, 3));
        assert_eq!((tall.hints, tall.detail), (Area { x: 0, y: 21, cols: 65, rows: 7 }, Some(Area { x: 0, y: 28, cols: 65, rows: 5 })));
        assert_eq!(Grid::best(363, 102, 11..=11, ANY_COUNT), Some(in_the_first_cell(11, 5, 3)));

        let wide = assert_apart(363, 102, in_the_first_cell(17, 4, 2));
        assert_eq!(wide.hints, Area { x: 43, y: 0, cols: 46, rows: 21 }, "right of the small code, in its cell");
        assert_eq!(wide.detail, Some(Area { x: 0, y: 21, cols: 89, rows: 24 }), "under the small code, in its cell");

        let same_size = assert_apart(140, 60, in_the_first_cell(5, 3, 2));
        assert_eq!((same_size.hints.y, same_size.detail.map(|area| area.y)), (43, Some(50)), "a cell with no free part: {same_size:?}");
        let windows =
            [(266, 74, 5..=20), (266, 74, 11..=11), (363, 102, 11..=11), (304, 78, 5..=20), (350, 90, 5..=20), (372, 94, 5..=20)];
        for (cols, rows, versions) in windows {
            let grid = Grid::best(cols, rows, versions, ANY_COUNT).unwrap();
            assert_eq!(grid.system, Seat::FirstCell, "{cols}x{rows}");
            assert_apart(cols, rows, grid);
        }
        for version in 5..=20 {
            for (across, down) in [(2, 1), (1, 2), (3, 2), (2, 4)] {
                let grid = in_the_first_cell(version, across, down);
                let (cols, rows) = grid.size();
                for (more_cols, more_rows) in [(0, 13), (45, 1), (0, 30), (90, 40)] {
                    if layout(cols + more_cols, rows + more_rows, grid).is_some() {
                        assert_apart(cols + more_cols, rows + more_rows, grid);
                    }
                }
            }
        }
    }

    #[test]
    fn a_full_screen_of_a_16_inch_laptop_gets_these_codes() {
        let windows = [(242, 68), (264, 74), (290, 82), (322, 90), (363, 102)];
        let before = [(19, 2), (11, 6), (13, 6), (15, 6), (18, 6)];
        let cell = |grid: Grid| format!("v{} {:>2} x {:>4} B = {}", grid.version, grid.codes(), grid.bytes() / grid.codes(), grid.bytes());
        let mut table = "window  | codes | before                 | after                  | gain    ".to_string();
        table += &format!("| versions to 40 (DATA_OVERHEAD {DATA_OVERHEAD})\n");
        let mut chosen = Vec::new();
        for most in [16, ANY_COUNT] {
            for ((cols, rows), (version, codes)) in windows.into_iter().zip(before) {
                let before = Grid { across: codes, ..Grid::one(version) };
                let after = Grid::best(cols, rows, 5..=20, most).unwrap();
                let large = Grid::best(cols, rows, 5..=40, most).unwrap();
                let gain = 100.0 * after.bytes() as f64 / before.bytes() as f64 - 100.0;
                let limit = if most == 16 { "16" } else { "any" };
                assert!(after.bytes() > before.bytes(), "{cols}x{rows}");
                chosen.push((after.version, after.codes(), after.system, layout(cols, rows, after).unwrap().detail));
                let (before, after, large) = (cell(before), cell(after), cell(large));
                table += &format!("{cols}x{rows:<3} | {limit:>5} | {before} | {after} | {gain:>+5.1} % | {large}\n");
            }
        }
        println!("{table}");
        let with_16_codes = [(11, 6), (12, 6), (14, 6), (16, 6), (19, 6)].map(|(version, codes)| (version, codes, Seat::OwnColumn, None));
        assert_eq!(chosen[..5], with_16_codes, "\n{table}");
        assert_eq!(chosen[5..], with_16_codes, "the limit of 16 codes changes nothing at these sizes\n{table}");
    }

    #[test]
    fn the_first_screen_says_what_works_and_what_to_do() {
        let (session, camera) = (session(), working_camera());
        for (cols, rows) in [(104, 32), (160, 48)] {
            let shown = text(&blocks(&scene(&session, &camera, Asked::Nothing), &layout(cols, rows, Grid::one(10)).unwrap()), cols, rows);
            for expected in [
                " ○ not connected  ✓ camera:0  · this side reads  · other side reads  active 1:15",
                "Start qrx on the other laptop.",
                "s sends files",
                "o changes the folder",
                "q quits",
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
        let shown = text(&blocks(&scene(&session, &camera, Asked::Nothing), &layout(160, 48, Grid::one(10)).unwrap()), 160, 48);
        assert!(shown.contains("✗ error  ✗ camera  · this side reads") && shown.contains("In System Settings, allow Camera."), "{shown}");
        assert!(shown.contains("r tries the camera again"), "{shown}");
    }

    #[test]
    fn the_prompt_and_the_checklist_fit_the_smallest_window() {
        let (session, camera) = (session(), working_camera());
        let layout = layout(104, 32, Grid::one(10)).unwrap();
        let prompt = Prompt::new(Wanted::Files);
        let shown = text(&blocks(&scene(&session, &camera, Asked::Path(&prompt)), &layout), 104, 32);
        assert!(shown.contains("Which files or folders?") && shown.contains("> _"), "{shown}");

        let entries: Vec<Listed> = (0..30).map(|index| listed(&format!("file-{index:02}.txt"), 1024)).collect();
        let mut standings = vec![Standing::New; 30];
        standings[1] = Standing::Same;
        standings[2] = Standing::Different;
        let mut list = Checklist::new(&List { number: 1, entries }, &standings);
        let shown = text(&blocks(&scene(&session, &camera, Asked::Files(&list)), &layout), 104, 32);
        assert!(shown.contains("Save 28 of 30 (28.0 KB) into in?"), "{shown}");
        assert!(shown.contains("> [x] new          file-00.txt (1.0 KB)"), "{shown}");
        assert!(shown.contains("   -  already here file-01.txt"), "{shown}");
        assert!(shown.contains("  [ ] replace?     file-02.txt"), "{shown}");
        list.at = 29;
        let shown = text(&blocks(&scene(&session, &camera, Asked::Files(&list)), &layout), 104, 32);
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
        let one = Grid::one(10);
        for (cols, rows, grid) in [(104, 32, one), (128, 55, one), (200, 60, one), (363, 102, in_the_first_cell(11, 5, 3))] {
            let layout = layout(cols, rows, grid).unwrap();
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
    fn a_time_is_written_in_whole_minutes_or_in_seconds() {
        let text = |secs| time_text(Duration::from_secs(secs));
        assert_eq!((text(600), text(60), text(90), text(2)), ("10 min".to_string(), "1 min".to_string(), "90 s".to_string(), "2 s".to_string()));
    }

    #[test]
    fn each_fact_is_on_the_screen_once() {
        let camera = working_camera();
        for session in [session(), offering(3), offering(300)] {
            let one = Grid::one(10);
            let own_column = [(104, 32, one), (128, 40, one), (150, 46, one), (220, 70, one)];
            let first_cell =
                [(266, 74, in_the_first_cell(11, 4, 2)), (363, 102, in_the_first_cell(11, 5, 3)), (363, 102, in_the_first_cell(17, 4, 2))];
            for (cols, rows, grid) in own_column.into_iter().chain(first_cell) {
                let layout = layout(cols, rows, grid).unwrap();
                let shown = text(&blocks(&scene(&session, &camera, Asked::Nothing), &layout), cols, rows);
                let bar: Vec<&str> = shown.lines().skip(rows - 1).collect();
                assert_eq!(bar, [" ○ not connected  ✓ camera:0  · this side reads  · other side reads  active 1:15"], "{shown}");
                let words = shown.split_whitespace().collect::<Vec<_>>().join(" ");
                for fact in ["not connected", "✓ camera", "this side reads", "active", "q ", "entries"] {
                    assert!(words.matches(fact).count() <= 1, "{fact:?} {cols}x{rows}\n{shown}");
                }
                assert!(shown.contains("Start qrx on the other laptop."), "{shown}");
            }
        }
    }

    #[test]
    fn the_log_shows_the_newest_lines_and_gets_all_the_room_if_the_files_are_hidden() {
        let (mut session, camera) = (offering(300), working_camera());
        for number in 0..60 {
            session.tell(Mark::Busy, format!("step {number}"));
        }
        let layout = layout(128, 55, Grid::one(10)).unwrap();
        let mut scene = scene(&session, &camera, Asked::Nothing);
        let steps = |shown: &str| shown.lines().filter(|line| line.contains("step ")).count();
        let shown = text(&blocks(&scene, &layout), 128, 55);
        assert_eq!(steps(&shown), 8, "{shown}");
        assert!(shown.contains("Log\n   0:00  step 52\n") && shown.contains("step 59\n ○"), "{shown}");
        assert!(shown.contains("d/f001") && shown.contains("h hides the files"), "{shown}");
        scene.hides_files = true;
        let shown = text(&blocks(&scene, &layout), 128, 55);
        assert_eq!(steps(&shown), 22, "{shown}");
        assert!(!shown.contains("d/f001") && shown.contains("h shows the files") && !shown.contains("up and down scroll"), "{shown}");
        let small = super::layout(104, 32, Grid::one(10)).unwrap();
        let shown = text(&blocks(&scene, &small), 104, 32);
        assert!(shown.contains("d/f001") && shown.contains("h hides the files") && !shown.contains("step 59"), "{shown}");
        scene.hides_files = false;
        let shown = text(&blocks(&scene, &small), 104, 32);
        assert!(
            shown.contains("step 59") && shown.contains("h shows the files") && !shown.contains("d/f001"),
            "a small place shows the log first: {shown}"
        );
    }

    #[test]
    fn the_receiver_sees_how_large_the_squares_of_the_other_screen_are() {
        assert_eq!(size_text(4.1), "One square of the other screen is 4.1 camera pixels wide.");
        assert_eq!(size_text(4.2), "One square of the other screen is 4.2 camera pixels wide.\nThe font there can be smaller: more codes fit.");
        assert_eq!(size_text(3.4), "One square of the other screen is 3.4 camera pixels wide.\nIf codes are lost, make the font there larger.");
        assert_eq!(size_text(3.5), "One square of the other screen is 3.5 camera pixels wide.");
    }

    #[test]
    fn the_sender_sees_how_well_the_other_side_reads() {
        let rate = |read_percent| rate_text(Rate { fps: 12.5, codes: 2, is_in_colour: false, read_percent }, None);
        assert_eq!(rate(None), "12.5 pictures/s, each with 2 codes.");
        assert_eq!(
            rate(Some(97)),
            "12.5 pictures/s, each with 2 codes. The other side reads 97 %.\nFor more speed, make the font smaller: more codes fit."
        );
        assert_eq!(rate(Some(75)), "12.5 pictures/s, each with 2 codes. The other side reads 75 %.");
        assert_eq!(rate(Some(20)), "12.5 pictures/s, each with 2 codes. The other side reads 20 %.", "fast pictures may lose codes");
        let slow = Rate { fps: 5.0, codes: 1, is_in_colour: true, read_percent: Some(20) };
        assert_eq!(
            rate_text(slow, None),
            "5 pictures/s, each with 1 colour code. The other side reads 20 %.\nMake the font larger, or move the laptops closer."
        );
    }

    #[test]
    fn the_sender_sees_how_large_its_squares_are_in_the_other_camera() {
        let rate = Rate { fps: 15.0, codes: 6, is_in_colour: false, read_percent: Some(97) };
        let start = "15 pictures/s, each with 6 codes. The other side reads 97 %.\nOne square of this screen is";
        let right = (FONT_CAN_BE_SMALLER + FONT_IS_SMALL) / 2.0;
        assert_eq!(rate_text(rate, Some(right)), format!("{start} {right:.1} camera pixels wide there."), "the size is the better fact");
        assert_eq!(
            rate_text(rate, Some(FONT_CAN_BE_SMALLER)),
            format!("{start} {FONT_CAN_BE_SMALLER:.1} camera pixels wide there. The font here can be smaller: more codes fit.")
        );
        let small = FONT_IS_SMALL - 0.1;
        assert_eq!(
            rate_text(Rate { read_percent: None, ..rate }, Some(small)),
            format!("15 pictures/s, each with 6 codes.\nOne square of this screen is {small:.1} camera pixels wide there. If codes are lost, make the font here larger.")
        );
        assert_eq!(own_size_text(FONT_IS_SMALL), format!("One square of this screen is {FONT_IS_SMALL:.1} camera pixels wide there."));
    }

    #[test]
    fn the_progress_of_the_file_list_is_in_the_bar() {
        let flow = Flow { held: 33, needed: 83, bytes: 8192, all_bytes: 20480, ..Flow::default() };
        assert_eq!(written(&[list_part("↑", flow, Detail::Picture)]), "↑ list ━━━━────── 40% 8.0 KB/20.0 KB");
        assert_eq!(written(&[list_part("↓", Flow::default(), Detail::Files)]), "↓ list 0%");
    }

    #[test]
    fn files_are_only_ready_until_the_other_laptop_is_there() {
        let (session, camera) = (offering(3), working_camera());
        let shown = text(&blocks(&scene(&session, &camera, Asked::Nothing), &layout(128, 55, Grid::one(10)).unwrap()), 128, 55);
        for expected in ["not connected", "Ready to send 3 entries, 8 B", "ready  d/f001 (4 B)"] {
            assert!(shown.contains(expected), "{expected:?} in\n{shown}");
        }
        for wrong in ["in progress", "offered", "0%", "up and down scroll"] {
            assert!(!shown.contains(wrong), "{wrong:?} in\n{shown}");
        }
    }

    fn written(parts: &[Part]) -> String {
        parts.iter().map(|part| part.iter().map(|line| line.text.as_str()).collect::<String>()).collect::<Vec<_>>().join("  ")
    }

    #[test]
    fn the_bar_adds_the_speed_only_if_it_fits() {
        let (session, camera) = (session(), working_camera());
        let mut scene = scene(&session, &camera, Asked::Nothing);
        scene.speed = Some(Speed { bytes_per_second: 1126.4, seconds_left: 60.5 });
        assert!(written(&bar_parts(&scene, 104)).ends_with("active 1:15  1.1 KB/s  1:01 left"));
        assert!(written(&bar_parts(&scene, 80)).ends_with("active 1:15"));
        for cols in 1..120 {
            let area = Area { x: 0, y: 0, cols, rows: 1 };
            assert_eq!(bar(&scene, area).iter().map(|block| block.area.cols).sum::<usize>(), cols, "every cell is drawn once");
        }
    }

    #[test]
    fn progress_counts_the_part_of_the_open_batch() {
        use FileStatus::*;
        let mut pane = pane(vec![Done, Moving, Waiting, Waiting, Same, Refused]);
        let shown = |pane: &Pane, detail| written(&[transfer_part("↑", pane, detail)]);
        assert_eq!((pane.moved_bytes(), pane.wanted_bytes(), pane.percent(), pane.wanted_files()), (150, 400, 37, 4));
        assert_eq!(shown(&pane, Detail::Picture), "↑ ━━━─────── 37% 1/4 150 B/400 B");
        assert_eq!(shown(&pane, Detail::Bytes), "↑ 37% 1/4 150 B/400 B");
        assert_eq!(shown(&pane, Detail::Files), "↑ 37% 1/4");
        pane.is_over = true;
        assert_eq!(shown(&pane, Detail::Picture), "↑ 1/4");
    }

    #[test]
    fn names_are_cut_at_the_start_and_control_characters_are_not_drawn() {
        assert_eq!(named("a/very/long/path/name.txt", false, 5, 20), "...th/name.txt (5 B)");
        assert_eq!(named("bad\u{1b}[2J", false, 5, 40), "bad\\u{1b}[2J (5 B)");
        assert!(text_width(&named("資料/資料資料資料資料.txt", false, 5, 20)) <= 20);
        assert_eq!(named("docs", true, 0, 20), "docs/");
    }

    #[test]
    fn icons_take_one_cell_and_wide_names_take_two() {
        assert_eq!(text_width("✓✗●○■‖↑↓━─·"), 11);
        assert_eq!(text_width("資料✅"), 6);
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

    #[test]
    fn the_smallest_square_that_the_camera_model_reads_is_the_same_for_each_qr_version() {
        for version in [8, 14, 20] {
            let grid = Grid { across: 2, down: 2, ..Grid::one(version) };
            let (cols, rows) = (2 * (render::terminal_cols(version, QUIET) + GAP) + 60, 2 * (render::terminal_rows(version, QUIET) + ROW_GAP) + 4);
            let data_codes_read = |module_px: f32| {
                let (seen, expected) = photo(cols, rows, grid, &[], (255, 0), module_px);
                let read = crate::decode::read_picture(&crate::source::Picture::Gray(seen)).codes;
                expected.iter().filter(|code| code.len() > 20 && read.contains(code)).count()
            };
            assert_eq!((data_codes_read(2.2), data_codes_read(2.6)), (0, 4), "version {version}");
        }
    }
}
