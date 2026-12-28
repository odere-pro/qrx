use crate::bundle::printable;
use crate::checklist::Checklist;
use crate::control::State;
use crate::guide::Prompt;
use crate::link::FileStatus;
use crate::progress::{keep_end, keep_start, text_width, time_left};
use crate::render::{self, QUIET};
use crate::send::human_bytes;
use crate::session::{Look, Pane, Session};

pub const SYSTEM_VERSION: u8 = 5;
const GAP: usize = 2;
const FOOTER: usize = 1;
const SIDE_COLS: usize = 40;
const STATUS_ROWS: usize = 7;
const DETAIL_ROWS: usize = 3;
const BELOW_ROWS: usize = 5;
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
    pub status: Area,
    pub detail: Option<Area>,
    pub footer: Area,
}

pub fn layout(cols: usize, rows: usize, version: u8) -> Option<Layout> {
    let (data_cols, data_rows) = (render::terminal_cols(version, QUIET), render::terminal_rows(version, QUIET));
    let (system_cols, system_rows) =
        (render::terminal_cols(SYSTEM_VERSION, QUIET), render::terminal_rows(SYSTEM_VERSION, QUIET));
    let code_cols = data_cols + GAP + system_cols;
    let code_rows = data_rows.max(system_rows);
    if cols < code_cols || rows < code_rows + FOOTER {
        return None;
    }
    let below = Area { x: 0, y: code_rows, cols, rows: rows - code_rows - FOOTER };
    let side_x = code_cols + GAP;
    let beside = if cols >= side_x + SIDE_COLS {
        Area { x: side_x, y: 0, cols: cols - side_x, rows: code_rows }
    } else {
        let x = data_cols + GAP;
        Area { x, y: system_rows, cols: cols - x, rows: code_rows - system_rows }
    };
    let (status, detail) = if beside.rows >= STATUS_ROWS {
        let detail = (below.rows >= BELOW_ROWS).then_some(below);
        (beside, detail)
    } else {
        let left = below.rows.checked_sub(STATUS_ROWS)?;
        let detail = Area { y: below.y + STATUS_ROWS, rows: left, ..below };
        (Area { rows: STATUS_ROWS, ..below }, (left >= BELOW_ROWS).then_some(detail))
    };
    if detail.is_none() && status.rows < STATUS_ROWS + DETAIL_ROWS {
        return None;
    }
    let footer = Area { x: 0, y: rows - FOOTER, cols, rows: FOOTER };
    Some(Layout { system: (data_cols + GAP, 0), status, detail, footer })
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
    pub pictures: u64,
    pub error: Option<String>,
}

pub enum Asked<'a> {
    Nothing,
    Path(&'a Prompt),
    Files(&'a Checklist),
}

pub struct Scene<'a> {
    pub session: &'a Session,
    pub camera: &'a Camera,
    pub asked: Asked<'a>,
    pub tip: Option<&'a str>,
    pub seconds_left: Option<f64>,
}

pub fn blocks(scene: &Scene, layout: &Layout) -> Vec<Block> {
    let is_asking = !matches!(scene.asked, Asked::Nothing);
    let mut blocks = vec![Block { area: layout.footer, lines: vec![line(format!(" {}", keys(scene)), Tone::Faint)] }];
    match layout.detail {
        Some(area) => {
            let status = Area { cols: layout.status.cols.saturating_sub(MARGIN), ..layout.status };
            blocks.push(Block { area: layout.status, lines: status_lines(scene, status.cols, status.rows) });
            blocks.extend(detail(scene, area));
        }
        None => {
            let area = layout.status;
            let rows = if is_asking { 1 } else { STATUS_ROWS };
            let mut lines = status_lines(scene, area.cols, rows);
            let used = lines.len();
            for part in detail(scene, Area { rows: area.rows - used, ..area }) {
                lines.extend(part.lines);
            }
            blocks.push(Block { area, lines });
        }
    }
    for block in &mut blocks {
        block.lines.truncate(block.area.rows);
        for line in &mut block.lines {
            line.text = keep_start(&line.text, block.area.cols);
        }
    }
    blocks
}

fn keys(scene: &Scene) -> String {
    let session = scene.session;
    let mut keys: Vec<&str> = Vec::new();
    match scene.asked {
        Asked::Path(_) => return "enter accepts | tab completes a name | esc goes back".into(),
        Asked::Files(_) => return "space ticks | a ticks all new files | enter accepts | q stops".into(),
        Asked::Nothing => {}
    }
    if session.is_leaving() {
        return "telling the other side | q quits now".into();
    }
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
    keys.join(" | ")
}

fn status_lines(scene: &Scene, cols: usize, rows: usize) -> Vec<Line> {
    let session = scene.session;
    let state = if scene.camera.error.is_some() && !session.is_busy() { State::Error } else { session.state() };
    let tone = match state {
        State::Error | State::Stopped => Tone::Bad,
        State::Finished => Tone::Good,
        _ => Tone::Title,
    };
    let more = if session.peer_is_gone() { " | the other side left" } else { "" };
    let sight = session.sight();
    let camera = match (&scene.camera.error, &scene.camera.label) {
        (Some(_), _) => (false, "camera: no picture".to_string()),
        (None, Some(label)) => (true, printable(label)),
        (None, None) => (false, "camera: opening".to_string()),
    };
    let mut lines = vec![line(format!("{}{more}", state.label()), tone)];
    let checks = [
        camera,
        (sight.reads_system, "this camera reads the other screen".to_string()),
        (sight.is_seen, "the other camera reads this screen".to_string()),
    ];
    lines.extend(checks.map(|(works, text)| {
        if works { line(format!("✓ {text}"), Tone::Good) } else { line(format!("· {text}"), Tone::Faint) }
    }));
    let panes = [("sending", session.sending()), ("receiving", session.receiving())];
    let with_bytes = rows > STATUS_ROWS + 2;
    for (name, pane) in panes.into_iter().filter_map(|(name, pane)| Some((name, pane?))) {
        lines.push(progress_line(name, pane, cols));
        if with_bytes {
            let left = scene.seconds_left.filter(|_| !pane.is_over).map(|secs| format!(", {}", time_left(secs)));
            let moved = format!("{} of {}", human_bytes(pane.moved_bytes()), human_bytes(pane.wanted_bytes()));
            lines.push(line(format!("{:10}{moved}{}", "", left.unwrap_or_default()), Tone::Faint));
        }
    }
    if let Some((text, tone)) = advice(scene) {
        let room = rows.saturating_sub(lines.len());
        lines.extend(wrap(&text, cols).into_iter().take(room).map(|text| line(text, tone)));
    }
    lines.truncate(rows);
    lines
}

fn progress_line(name: &str, pane: &Pane, cols: usize) -> Line {
    let (done, all) = (pane.count(FileStatus::Done), pane.wanted_files());
    let percent = pane.percent();
    let text = format!(" {percent:>3}%  {done} of {all}");
    let bar = cols.saturating_sub(10 + 2 + text.len()).min(30);
    let filled = bar * percent as usize / 100;
    let tone = match (pane.is_over, pane.totals().is_complete()) {
        (false, _) => Tone::Busy,
        (true, true) => Tone::Good,
        (true, false) => Tone::Bad,
    };
    line(format!("{name:<10}[{}{}]{text}", "#".repeat(filled), "-".repeat(bar - filled)), tone)
}

fn advice(scene: &Scene) -> Option<(String, Tone)> {
    if let Some(tip) = scene.tip {
        return Some((tip.to_string(), Tone::Bad));
    }
    if scene.camera.error.is_some() || scene.session.is_leaving() {
        return None;
    }
    if scene.camera.label.is_none() {
        return Some(("If macOS asks for the camera, allow it.".into(), Tone::Plain));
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
        Look::Nothing => "Point this camera at the other screen.",
    };
    let pictures = scene.camera.pictures;
    let is_blind = scene.session.look() == Look::Nothing;
    let count = if is_blind { format!(" No code in {pictures} pictures.") } else { String::new() };
    Some((format!("{text}{count}"), Tone::Plain))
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
    let inner = Area { x: area.x, cols: area.cols, ..area };
    match scene.asked {
        Asked::Path(prompt) => return vec![Block { area, lines: prompt_lines(prompt, inner.cols, inner.rows) }],
        Asked::Files(list) => {
            let folder = scene.session.out().display().to_string();
            return vec![Block { area, lines: checklist_lines(list, &folder, inner.cols, inner.rows) }];
        }
        Asked::Nothing => {}
    }
    let mut head = messages(scene, area.cols, area.rows);
    let session = scene.session;
    let folder = printable(&session.out().display().to_string());
    let outgoing = session.sending().map(|pane| (format!("Sending {}", entries(pane)), pane, sending_word as Word));
    let incoming =
        session.receiving().map(|pane| (format!("Receiving {} into {folder}", entries(pane)), pane, receiving_word as Word));
    let panes: Vec<_> = [outgoing, incoming].into_iter().flatten().collect();
    if panes.is_empty() {
        if head.is_empty() {
            head.push(line("Press s to send files.", Tone::Plain));
            head.push(line(format!("Files from the other side go into {folder}."), Tone::Plain));
        }
        return vec![Block { area, lines: head }];
    }
    let used = head.len().min(area.rows.saturating_sub(DETAIL_ROWS));
    head.truncate(used);
    let rest = Area { y: area.y + used, rows: area.rows - used, ..area };
    let mut blocks = vec![Block { area: Area { rows: used, ..area }, lines: head }];
    if panes.len() == 2 && rest.cols >= TWO_COLUMNS {
        let half = rest.cols / 2;
        for (place, (title, pane, word)) in panes.into_iter().enumerate() {
            let area = Area { x: rest.x + place * half, cols: half, ..rest };
            blocks.push(Block { area, lines: pane_lines(&title, pane, word, half - MARGIN, rest.rows) });
        }
        return blocks;
    }
    let mut y = rest.y;
    let count = panes.len();
    for (place, (title, pane, word)) in panes.into_iter().enumerate() {
        let rows = (rest.rows + place) / count;
        let mut lines = pane_lines(&title, pane, word, rest.cols, rows);
        lines.resize(rows, Line::default());
        blocks.push(Block { area: Area { y, rows, ..rest }, lines });
        y += rows;
    }
    blocks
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

fn urgency(status: FileStatus) -> u8 {
    match status {
        FileStatus::Moving => 0,
        FileStatus::Changed | FileStatus::Failed | FileStatus::Unfinished => 1,
        FileStatus::Offered | FileStatus::Waiting => 2,
        FileStatus::Done => 3,
        FileStatus::Same | FileStatus::Refused => 4,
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

fn pane_lines(title: &str, pane: &Pane, word: Word, cols: usize, rows: usize) -> Vec<Line> {
    let mut lines = vec![line(title, Tone::Title)];
    let room = rows.saturating_sub(1);
    let count = pane.entries.len();
    let shown = if count > room { room.saturating_sub(1) } else { count };
    let mut chosen: Vec<usize> = (0..count).collect();
    chosen.sort_by_key(|&index| urgency(pane.statuses[index]));
    chosen.truncate(shown);
    chosen.sort();
    for index in chosen {
        let (listed, status) = (&pane.entries[index], pane.statuses[index]);
        let name = named(&listed.path, listed.is_folder(), listed.size(), cols.saturating_sub(15));
        lines.push(line(format!("{:>13}  {name}", word(status)), status_tone(status)));
    }
    if shown < count && room > 0 {
        lines.push(line(format!("{:>13}  and {} more", "", count - shown), Tone::Faint));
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
    let mut lines = vec![line(title, Tone::Title)];
    let room = rows.saturating_sub(1).max(1);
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
    use crate::offer::{List, Listed, Standing};
    use crate::session::Settings;
    use crate::verify::Entry;
    use qrcode::EcLevel;
    use std::path::PathBuf;

    fn session() -> Session {
        let symbol_size = symbol_size_for(render::capacity(10, EcLevel::L).unwrap()).unwrap();
        Session::new(Settings { own: 1, out: PathBuf::from("in"), symbol_size, max_bytes: 1 << 20, accept_new: false })
    }

    fn working_camera() -> Camera {
        Camera { label: Some("camera:0 (1920x1080)".into()), pictures: 42, error: None }
    }

    fn scene<'a>(session: &'a Session, camera: &'a Camera, asked: Asked<'a>) -> Scene<'a> {
        Scene { session, camera, asked, tip: None, seconds_left: None }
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
                let areas: Vec<Area> = [data, system, layout.status, layout.footer].into_iter().chain(layout.detail).collect();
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
        assert_eq!(smallest_window(10), (104, 32));
        assert_eq!(smallest_window(15), (124, 42));
    }

    #[test]
    fn the_first_screen_says_what_works_and_what_to_do() {
        let (session, camera) = (session(), working_camera());
        for (cols, rows) in [(104, 32), (160, 48)] {
            let shown = text(&blocks(&scene(&session, &camera, Asked::Nothing), &layout(cols, rows, 10).unwrap()), cols, rows);
            for expected in [
                "not started",
                "✓ camera:0 (1920x1080)",
                "· this camera reads the other screen",
                "· the other camera reads this screen",
                "Point this camera at the other screen.",
                "Press s to send files.",
                "s sends files | o changes the folder | q quits",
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
        let layout = layout(104, 32, 10).unwrap();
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

    #[test]
    fn a_long_list_shows_the_files_that_move_first() {
        let mut statuses = vec![FileStatus::Done; 40];
        statuses[30] = FileStatus::Moving;
        statuses[35] = FileStatus::Failed;
        statuses[39] = FileStatus::Waiting;
        let lines = pane_lines("Sending", &pane(statuses), sending_word, 60, 6);
        let texts: Vec<&str> = lines.iter().map(|line| line.text.trim()).collect();
        let expected =
            ["Sending", "sent  f0 (100 B)", "sending  f30 (100 B)", "failed  f35 (100 B)", "waiting  f39 (100 B)", "and 36 more"];
        assert_eq!(texts, expected);
    }

    #[test]
    fn progress_counts_the_part_of_the_open_batch() {
        use FileStatus::*;
        let pane = pane(vec![Done, Moving, Waiting, Waiting, Same, Refused]);
        assert_eq!((pane.moved_bytes(), pane.wanted_bytes(), pane.percent(), pane.wanted_files()), (150, 400, 37, 4));
        assert_eq!(progress_line("sending", &pane, 60).text, "sending   [###########-------------------]  37%  1 of 4");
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
