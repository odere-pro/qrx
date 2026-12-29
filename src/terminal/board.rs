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
const FONT_CAN_BE_SMALLER: f32 = 5.0;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grid {
    pub version: u8,
    pub across: usize,
    pub down: usize,
}

impl Grid {
    pub fn one(version: u8) -> Grid {
        Grid { version, across: 1, down: 1 }
    }

    pub fn codes(&self) -> usize {
        self.across * self.down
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
        (index % self.across * (cols + GAP), index / self.across * (rows + ROW_GAP))
    }

    fn largest(cols: usize, rows: usize, version: u8, most: usize, roomy: bool) -> Option<Grid> {
        let fits = |grid: &Grid| grid.codes() <= most && layout(cols, rows, *grid).is_some_and(|layout| !roomy || layout.detail.is_some());
        let one = Some(Grid::one(version)).filter(fits)?;
        let wide = (1..).map(|across| Grid { across, ..one }).take_while(fits).last()?;
        (1..).map(|down| Grid { down, ..wide }).take_while(fits).last()
    }

    pub fn best(cols: usize, rows: usize, versions: RangeInclusive<u8>, most: usize) -> Option<Grid> {
        let bytes = |grid: &Grid| (grid.bytes(), std::cmp::Reverse(grid.codes()));
        let best = |roomy| versions.clone().filter_map(|version| Grid::largest(cols, rows, version, most, roomy)).max_by_key(bytes);
        best(true).or_else(|| best(false))
    }
}

pub fn layout(cols: usize, rows: usize, grid: Grid) -> Option<Layout> {
    let (data_cols, data_rows) = grid.size();
    let (system_cols, system_rows) = (render::terminal_cols(SYSTEM_VERSION, QUIET), render::terminal_rows(SYSTEM_VERSION, QUIET));
    let code_cols = system_cols + GAP + data_cols;
    let code_rows = data_rows.max(system_rows);
    if cols < code_cols || rows < code_rows + BAR_ROWS {
        return None;
    }
    let below = Area { x: 0, y: code_rows, cols, rows: rows - code_rows - BAR_ROWS };
    let side_x = code_cols + GAP;
    let under = Area { x: 0, y: system_rows, cols: system_cols, rows: code_rows - system_rows };
    let beside = Area { x: side_x, y: 0, cols: cols.saturating_sub(side_x), rows: code_rows };
    let has_room = |area: &Area| area.rows >= HINT_ROWS && area.cols >= HINT_COLS;
    let (hints, detail) = match [under, beside].into_iter().find(has_room) {
        Some(hints) => {
            let fits = |area: &Area| *area != hints && area.rows >= BELOW_ROWS && area.cols >= HINT_COLS;
            (hints, [below, beside].into_iter().find(fits))
        }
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
    Some(Layout { system: (0, 0), data: (system_cols + GAP, 0), hints, detail, bar })
}

pub fn smallest_window(version: u8) -> (usize, usize) {
    let cols = render::terminal_cols(version, QUIET) + GAP + render::terminal_cols(SYSTEM_VERSION, QUIET);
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
        Look::Linked => return scene.rate.map(rate_text).or_else(|| scene.module_px.map(size_text)),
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

fn rate_text(rate: Rate) -> String {
    let mut text = format!("{} pictures/s, each with {}.", rate.fps, codes_text(rate.codes, rate.is_in_colour));
    if let Some(percent) = rate.read_percent {
        text += &format!(" The other side reads {percent} %.");
        text += match percent {
            90.. => "\nFor more speed, make the font smaller: more codes fit.",
            0..60 if rate.fps <= 10.0 => "\nMake the font larger, or move the laptops closer.",
            _ => "",
        };
    }
    text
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
    let entries = session.log().last(rows - 1).map(|entry| {
        let tone = match entry.mark {
            Mark::Info => Tone::Plain,
            Mark::Good => Tone::Good,
            Mark::Busy => Tone::Busy,
            Mark::Warn => Tone::Warn,
            Mark::Bad => Tone::Bad,
        };
        line(keep_start(&format!("{:>7}  {}", clock(entry.at), printable(&entry.text)), cols.saturating_sub(MARGIN)), tone)
    });
    std::iter::once(line("Log", Tone::Title)).chain(entries).collect()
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
        assert_eq!(best(240, 52), Grid { version: 17, across: 2, down: 1 });
        assert_eq!(Grid::best(240, 52, 5..=20, 1), Some(Grid::one(20)));
        assert_eq!(Grid::best(240, 52, 19..=19, usize::MAX), Some(Grid::one(19)), "two codes would leave no room for the log");
        assert_eq!((best(240, 52).bytes(), Grid::one(10).bytes()), (1228, 241));
        assert_eq!(Grid::best(240, 52, 10..=10, usize::MAX), Some(Grid { version: 10, across: 3, down: 1 }));
        assert_eq!(Grid::best(60, 20, 5..=20, usize::MAX), None);
        for (cols, rows) in [(104, 32), (150, 46), (240, 52), (240, 66), (300, 90), (400, 60)] {
            let grid = best(cols, rows);
            let layout = layout(cols, rows, grid).unwrap();
            let (code_cols, code_rows) = grid.code_size();
            let codes = (0..grid.codes()).map(|index| grid.place(index)).map(|(x, y)| Area {
                x: layout.data.0 + x,
                y,
                cols: code_cols,
                rows: code_rows,
            });
            let others = [layout.hints, layout.bar, Area { x: layout.system.0, y: layout.system.1, cols: 41, rows: 21 }];
            let areas: Vec<Area> = codes.chain(others).chain(layout.detail).collect();
            for (index, a) in areas.iter().enumerate() {
                assert!(a.x + a.cols <= cols && a.y + a.rows <= rows, "{cols}x{rows} {grid:?} {a:?}");
                for b in &areas[index + 1..] {
                    assert!(a.x + a.cols <= b.x || b.x + b.cols <= a.x || a.y + a.rows <= b.y || b.y + b.rows <= a.y, "{a:?} over {b:?}");
                }
            }
        }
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
        for (cols, rows) in [(104, 32), (128, 55), (200, 60)] {
            let layout = layout(cols, rows, Grid::one(10)).unwrap();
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
    fn each_fact_is_on_the_screen_once() {
        let camera = working_camera();
        for session in [session(), offering(3), offering(300)] {
            for (cols, rows) in [(104, 32), (128, 40), (150, 46), (220, 70)] {
                let layout = layout(cols, rows, Grid::one(10)).unwrap();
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
        assert_eq!(size_text(4.2), "One square of the other screen is 4.2 camera pixels wide.");
        assert_eq!(size_text(5.0), "One square of the other screen is 5.0 camera pixels wide.\nThe font there can be smaller: more codes fit.");
        assert_eq!(size_text(3.4), "One square of the other screen is 3.4 camera pixels wide.\nIf codes are lost, make the font there larger.");
        assert_eq!(size_text(3.5), "One square of the other screen is 3.5 camera pixels wide.");
    }

    #[test]
    fn the_sender_sees_how_well_the_other_side_reads() {
        let rate = |read_percent| rate_text(Rate { fps: 12.5, codes: 2, is_in_colour: false, read_percent });
        assert_eq!(rate(None), "12.5 pictures/s, each with 2 codes.");
        assert_eq!(
            rate(Some(97)),
            "12.5 pictures/s, each with 2 codes. The other side reads 97 %.\nFor more speed, make the font smaller: more codes fit."
        );
        assert_eq!(rate(Some(75)), "12.5 pictures/s, each with 2 codes. The other side reads 75 %.");
        assert_eq!(rate(Some(20)), "12.5 pictures/s, each with 2 codes. The other side reads 20 %.", "fast pictures may lose codes");
        let slow = Rate { fps: 5.0, codes: 1, is_in_colour: true, read_percent: Some(20) };
        assert_eq!(
            rate_text(slow),
            "5 pictures/s, each with 1 colour code. The other side reads 20 %.\nMake the font larger, or move the laptops closer."
        );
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
}
