use anyhow::{Context, Result, anyhow, bail};
use crossterm::cursor::MoveTo;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::queue;
use crossterm::style::{Attribute, Color, ResetColor, SetAttribute, SetForegroundColor};
use crossterm::terminal::{BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate};
use qrcode::EcLevel;
use serde::Serialize;
use std::io::{self, BufWriter, Stdout, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crate::board::{self, Asked, Block, Camera, Layout, Line, SYSTEM_VERSION, Scene, Scroll, Speed, Step, Tone};
use crate::bundle::{self, printable};
use crate::checklist::Checklist;
use crate::control::{self, Command, State};
use crate::decode;
use crate::eyes::{Eyes, Seen};
use crate::guide::{self, Prompt, Typed, Wanted};
use crate::link::{FileStatus, SILENCE, symbol_size_for};
use crate::offer::Offer;
use crate::picker::{self, Choice};
use crate::progress::{terminal_size, text_width};
use crate::render::{self, QUIET, QrMatrix};
use crate::send::{self, TerminalGuard};
use crate::session::{Pane, Session, Settings, Totals};
use crate::source::{self, SourceSpec};

pub const DEFAULT_FPS: f64 = 5.0;
pub const AUTO_VERSION_MAX: u8 = 10;
const AUTO_VERSION_MIN: u8 = 5;
const DATA_EC: EcLevel = EcLevel::L;
const SYSTEM_EC: EcLevel = EcLevel::M;
const LONGEST_WAIT: Duration = Duration::from_millis(20);
const REDRAW_EVERY: Duration = Duration::from_millis(200);
const GOODBYE: Duration = Duration::from_millis(1500);
const SETTLE: Duration = Duration::from_secs(1);
const PACE_AFTER: f64 = 5.0;
const TEST_PX: u32 = 4;
const WHEEL_SENDS_ARROWS: &[u8] = b"\x1b[?1007h";

pub struct AppOpts {
    pub paths: Vec<PathBuf>,
    pub out: PathBuf,
    pub source: Option<SourceSpec>,
    pub accept_new: bool,
    pub once: bool,
    pub fps: f64,
    pub qr_version: Option<u8>,
    pub max_bytes: u64,
    pub picture: Option<PathBuf>,
    pub test_screen: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
pub struct Transfer {
    pub done: usize,
    pub same: usize,
    pub refused: usize,
    pub failed: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct AppResult {
    pub ok: bool,
    pub state: State,
    pub error: Option<String>,
    pub folder: PathBuf,
    pub sent: Option<Transfer>,
    pub received: Option<Transfer>,
    pub notes: Vec<String>,
    pub exit_code: u8,
}

impl Transfer {
    fn of(pane: &Pane) -> Transfer {
        let Totals { done, same, refused, .. } = pane.totals();
        let failed = [FileStatus::Changed, FileStatus::Failed, FileStatus::Unfinished];
        Transfer { done, same, refused, failed: failed.into_iter().flat_map(|status| pane.names(status)).collect() }
    }

    fn line(&self, words: [&str; 3]) -> String {
        let mut line = format!("{} {}", words[0], self.done);
        for (count, word) in [(self.same, words[1]), (self.refused, words[2]), (self.failed.len(), "not finished")] {
            if count > 0 {
                line += &format!(", {word} {count}");
            }
        }
        line + "\n"
    }
}

impl AppResult {
    pub fn render(&self) -> String {
        if self.ok && self.sent.is_none() && self.received.is_none() {
            return "nothing was sent or received\n".to_string();
        }
        let mut text = format!("{}\n", self.state.label());
        if let Some(sent) = &self.sent {
            text += &sent.line(["sent", "already there", "not wanted"]);
        }
        if let Some(received) = &self.received {
            text += &received.line(["received", "already here", "not chosen"]);
            text += &format!("folder: {}\n", printable(&self.folder.display().to_string()));
        }
        for name in [&self.sent, &self.received].into_iter().flatten().flat_map(|transfer| &transfer.failed) {
            text += &format!("  not finished: {}\n", printable(name));
        }
        for note in self.notes.iter().chain(&self.error) {
            text += &format!("  {}\n", printable(note));
        }
        text
    }
}

enum Mode {
    Board,
    Path(Prompt),
    Files(Checklist),
}

struct Codes {
    data: Option<QrMatrix>,
    system: QrMatrix,
}

#[derive(Default)]
struct Pace {
    from: Option<(Instant, u64)>,
}

impl Pace {
    fn speed(&mut self, session: &Session, now: Instant) -> Option<Speed> {
        let open = || [session.sending(), session.receiving()].into_iter().flatten().filter(|pane| !pane.is_over);
        let moved: u64 = open().map(Pane::moved_bytes).sum();
        let left = open().map(Pane::wanted_bytes).sum::<u64>().saturating_sub(moved);
        if left == 0 || session.state() != State::InProgress {
            self.from = None;
            return None;
        }
        let (since, before) = *self.from.get_or_insert((now, moved));
        if moved < before {
            self.from = None;
            return None;
        }
        let (secs, gained) = ((now - since).as_secs_f64(), moved - before);
        let bytes_per_second = gained as f64 / secs;
        (secs >= PACE_AFTER && gained > 0).then_some(Speed { bytes_per_second, seconds_left: left as f64 / bytes_per_second })
    }
}

struct App<'a> {
    opts: &'a AppOpts,
    session: Session,
    spec: SourceSpec,
    camera: Camera,
    eyes: Option<Eyes>,
    mode: Mode,
    building: Option<Receiver<Result<Offer>>>,
    version: u8,
    codes: Option<Codes>,
    codes_changed: bool,
    size: (u16, u16),
    drawn: Vec<Block>,
    pace: Pace,
    scroll: Scroll,
    started: Instant,
    settled_at: Option<Instant>,
    leaving_at: Option<Instant>,
    quits_now: bool,
    screen: BufWriter<Stdout>,
}

fn choose_camera(opts: &AppOpts) -> Result<Option<SourceSpec>> {
    if let Some(source) = &opts.source {
        return Ok(Some(source.clone()));
    }
    let mut cameras = source::camera::list().map(|listing| source::camera::choices(&listing)).unwrap_or_default();
    cameras.retain(|(_, name)| !name.contains("iPhone"));
    let names: Vec<String> = cameras.iter().map(|(index, name)| format!("{name} (camera:{index})")).collect();
    let picked = if cameras.len() > 1 && !opts.once { picker::choose("Which camera looks at the other laptop?", &names, None)? } else { None };
    let index = match picked {
        Some(Choice::Stopped | Choice::TimedOut) => return Ok(None),
        Some(Choice::Item(place)) => cameras[place].0,
        None => cameras.first().map_or(0, |(index, _)| *index),
    };
    Ok(Some(SourceSpec::Camera(index)))
}

fn version_that_fits(requested: Option<u8>, cols: usize, rows: usize) -> Option<u8> {
    let fits = |version: &u8| board::layout(cols, rows, *version).is_some();
    match requested {
        Some(version) => Some(version).filter(fits),
        None => (AUTO_VERSION_MIN..=AUTO_VERSION_MAX).rev().find(fits),
    }
}

fn ask_for_room(out: &mut impl Write, version: u8, (cols, rows): (u16, u16)) -> Result<()> {
    let (need_cols, need_rows) = board::smallest_window(version);
    queue!(out, BeginSynchronizedUpdate, Clear(ClearType::All), MoveTo(0, 0))?;
    write!(
        out,
        "This window is {cols} x {rows}. The two codes need {need_cols} x {need_rows}. \
         Enlarge the window or make the font smaller. q quits."
    )?;
    queue!(out, EndSynchronizedUpdate)?;
    out.flush().context("cannot draw")
}

fn wait_for_room(requested: Option<u8>) -> Result<Option<u8>> {
    let mut out = io::stdout();
    loop {
        let (cols, rows) = terminal_size();
        if let Some(version) = version_that_fits(requested, cols as usize, rows as usize) {
            return Ok(Some(version));
        }
        ask_for_room(&mut out, requested.unwrap_or(AUTO_VERSION_MAX), (cols, rows))?;
        if control::command(&event::read()?) == Some(Command::Stop) {
            return Ok(None);
        }
    }
}

fn build(paths: Vec<PathBuf>) -> Receiver<Result<Offer>> {
    let (sender, built) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(Offer::build(&paths));
    });
    built
}

fn stopped_before_start(opts: &AppOpts) -> AppResult {
    AppResult {
        ok: false,
        state: State::Stopped,
        error: None,
        folder: opts.out.clone(),
        sent: None,
        received: None,
        notes: Vec::new(),
        exit_code: 130,
    }
}

pub fn run(opts: &AppOpts) -> Result<AppResult> {
    if !guide::possible() {
        bail!("qrx needs a terminal to show its codes; run it in a terminal window");
    }
    send::check_fps(opts.fps)?;
    bundle::check_writable(&opts.out)?;
    opts.picture.as_deref().map_or(Ok(()), source::check_picture_path)?;
    if !opts.paths.is_empty() {
        bundle::sources(&opts.paths)?;
    }
    let Some(spec) = choose_camera(opts)? else { return Ok(stopped_before_start(opts)) };
    let _guard = TerminalGuard::enter()?;
    let Some(version) = wait_for_room(opts.qr_version)? else { return Ok(stopped_before_start(opts)) };
    let mut app = App::new(opts, spec, version)?;
    let ended = app.live();
    app.session.close();
    app.eyes = None;
    ended.map(|()| app.result())
}

impl<'a> App<'a> {
    fn new(opts: &'a AppOpts, spec: SourceSpec, version: u8) -> Result<App<'a>> {
        let session = Session::new(Settings {
            own: rand::random::<u32>().max(1),
            out: opts.out.clone(),
            symbol_size: symbol_size_for(render::capacity(version, DATA_EC)?)?,
            max_bytes: opts.max_bytes,
            accept_new: opts.accept_new,
        });
        Ok(App {
            opts,
            session,
            eyes: Some(Eyes::open(spec.clone(), opts.picture.clone())),
            spec,
            camera: Camera::default(),
            mode: Mode::Board,
            building: (!opts.paths.is_empty()).then(|| build(opts.paths.clone())),
            version,
            codes: None,
            codes_changed: false,
            size: terminal_size(),
            drawn: Vec::new(),
            pace: Pace::default(),
            scroll: Scroll::default(),
            started: Instant::now(),
            settled_at: None,
            leaving_at: None,
            quits_now: false,
            screen: BufWriter::with_capacity(1 << 17, io::stdout()),
        })
    }

    fn live(&mut self) -> Result<()> {
        let started = self.started;
        self.screen.write_all(WHEEL_SENDS_ARROWS)?;
        let frame_time = Duration::from_secs_f64(1.0 / self.opts.fps);
        let mut next_code = started;
        let mut next_draw = started;
        while !self.quits_now {
            self.look(started)?;
            self.take_offer()?;
            self.follow_the_question();
            let now = Instant::now();
            if now >= next_code && self.layout().is_some() {
                self.next_codes()?;
                next_code = (next_code + frame_time).max(now);
                next_draw = now;
            }
            if now >= next_draw {
                self.draw(now)?;
                next_draw = now + REDRAW_EVERY;
            }
            if self.is_over(now) {
                break;
            }
            let wait = next_code.saturating_duration_since(Instant::now()).min(LONGEST_WAIT);
            if event::poll(wait)? {
                self.take(event::read()?)?;
                while !self.quits_now && event::poll(Duration::ZERO)? {
                    self.take(event::read()?)?;
                }
                next_draw = now;
            }
        }
        Ok(())
    }

    fn look(&mut self, started: Instant) -> Result<()> {
        let news: Vec<Seen> = self.eyes.iter().flat_map(Eyes::news).collect();
        for seen in news {
            match seen {
                Seen::Opened(label) => self.camera.label = Some(label),
                Seen::Picture(reading) => {
                    let is_unclear = reading.codes.is_empty() && reading.sight == decode::Sight::Unreadable;
                    self.session.read(&reading.codes, is_unclear, started.elapsed())?;
                }
                Seen::Failed(error) => {
                    self.camera = Camera { error: Some(error), ..Camera::default() };
                    self.eyes = None;
                }
            }
        }
        self.session.tick(started.elapsed());
        self.session.work()
    }

    fn take_offer(&mut self) -> Result<()> {
        let built = match self.building.as_ref().map(Receiver::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => return Ok(()),
            Some(Ok(built)) => built,
            Some(Err(TryRecvError::Disconnected)) => Err(anyhow!("cannot read the files")),
        };
        self.building = None;
        self.scroll.first[0] = None;
        if let Err(error) = built.and_then(|offer| self.session.offer(offer)) {
            self.session.fail(format!("nothing is sent: {error:#}"));
        }
        Ok(())
    }

    fn follow_the_question(&mut self) {
        match (self.session.asking(), &self.mode) {
            (Some(asking), Mode::Board) => {
                self.mode = Mode::Files(Checklist::new(&asking.list, &asking.standings));
                self.scroll.first[1] = None;
            }
            (None, Mode::Files(_)) => self.mode = Mode::Board,
            _ => {}
        }
    }

    fn next_codes(&mut self) -> Result<()> {
        let (data, system) = self.session.codes();
        let codes = Codes {
            data: data.map(|data| render::encode_qr(&data, self.version, DATA_EC)).transpose()?,
            system: render::encode_qr(&system, SYSTEM_VERSION, SYSTEM_EC)?,
        };
        if let Some(file) = &self.opts.test_screen {
            render::write_picture(&render::side_by_side(codes.data.as_ref(), &codes.system, TEST_PX), file)?;
        }
        self.codes = Some(codes);
        self.codes_changed = true;
        Ok(())
    }

    fn is_over(&mut self, now: Instant) -> bool {
        if self.opts.once && self.camera.error.is_some() {
            return true;
        }
        if self.opts.once && self.session.is_settled() && self.building.is_none() {
            if now - *self.settled_at.get_or_insert(now) >= SETTLE {
                self.session.leave();
            }
        } else {
            self.settled_at = None;
        }
        if !self.session.is_leaving() {
            return false;
        }
        let waited = now - *self.leaving_at.get_or_insert(now);
        if self.session.peer_is_gone() {
            return waited >= GOODBYE;
        }
        self.session.may_leave() || (self.opts.once && waited >= 2 * SILENCE)
    }

    fn take(&mut self, event: Event) -> Result<()> {
        if let Event::Resize(cols, rows) = event {
            self.size = (cols, rows);
            self.drawn.clear();
        }
        let Event::Key(key) = &event else { return Ok(()) };
        if key.kind == KeyEventKind::Release {
            return Ok(());
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.quit();
            return Ok(());
        }
        match &mut self.mode {
            Mode::Path(prompt) => {
                let typed = prompt.key(key);
                self.accept(typed)
            }
            Mode::Files(_) if key.code == KeyCode::Char('q') => {
                self.quit();
                Ok(())
            }
            Mode::Files(list) => match list.key(key) {
                Some((want, replace)) => {
                    self.mode = Mode::Board;
                    self.session.answer(want, replace)
                }
                None => Ok(()),
            },
            Mode::Board => {
                self.command(key, &event);
                Ok(())
            }
        }
    }

    fn accept(&mut self, typed: Typed) -> Result<()> {
        match typed {
            Typed::Editing => return Ok(()),
            Typed::Back => {}
            Typed::Files(paths) => self.building = Some(build(paths)),
            Typed::Folder(folder) => {
                if let Err(error) = self.session.save_into(folder) {
                    self.session.note(format!("{error:#}"));
                }
            }
        }
        self.mode = Mode::Board;
        Ok(())
    }

    fn command(&mut self, key: &KeyEvent, event: &Event) {
        match key.code {
            KeyCode::Char('s') if self.session.can_offer() && self.building.is_none() => {
                self.mode = Mode::Path(Prompt::new(Wanted::Files));
            }
            KeyCode::Char('o') if !self.session.is_busy() => self.mode = Mode::Path(Prompt::new(Wanted::Folder)),
            KeyCode::Char('r') if self.camera.error.is_some() => {
                self.camera = Camera::default();
                self.eyes = Some(Eyes::open(self.spec.clone(), self.opts.picture.clone()));
            }
            KeyCode::Up | KeyCode::Char('k') => self.scroll(Step::Rows(-1)),
            KeyCode::Down | KeyCode::Char('j') => self.scroll(Step::Rows(1)),
            KeyCode::PageUp => self.scroll(Step::Pages(-1)),
            KeyCode::PageDown => self.scroll(Step::Pages(1)),
            KeyCode::Home => self.scroll(Step::Top),
            KeyCode::End => self.scroll(Step::End),
            KeyCode::Tab => self.scroll(Step::OtherList),
            KeyCode::Char('f') => self.scroll(Step::Follow),
            _ => match control::command(event) {
                Some(Command::Pause) if self.session.is_busy() => self.session.toggle_pause(),
                Some(Command::Stop) => self.quit(),
                _ => {}
            },
        }
    }

    fn quit(&mut self) {
        self.quits_now = self.session.is_leaving();
        self.session.leave();
        self.mode = Mode::Board;
    }

    fn layout(&self) -> Option<Layout> {
        board::layout(self.size.0 as usize, self.size.1 as usize, self.version)
    }

    fn scene(&self, speed: Option<Speed>, now: Instant) -> Scene<'_> {
        let asked = match &self.mode {
            Mode::Board => Asked::Nothing,
            Mode::Path(prompt) => Asked::Path(prompt),
            Mode::Files(list) => Asked::Files(list),
        };
        let tip = self.building.is_some().then_some("Reading the files to send.");
        let (session, camera, scroll) = (&self.session, &self.camera, self.scroll);
        Scene { session, camera, asked, tip, speed, elapsed: now - self.started, scroll }
    }

    fn scroll(&mut self, step: Step) {
        if let Some(layout) = self.layout() {
            self.scroll = board::scroll(&self.scene(None, Instant::now()), &layout, step);
        }
    }

    fn draw(&mut self, now: Instant) -> Result<()> {
        let Some(layout) = self.layout() else {
            self.drawn.clear();
            return ask_for_room(&mut self.screen, self.version, self.size);
        };
        let speed = self.pace.speed(&self.session, now);
        let blocks = board::blocks(&self.scene(speed, now), &layout);
        let is_new = self.drawn.is_empty();
        queue!(self.screen, BeginSynchronizedUpdate)?;
        if is_new {
            queue!(self.screen, Clear(ClearType::All))?;
        }
        if let Some(codes) = self.codes.as_ref().filter(|_| is_new || self.codes_changed) {
            for (code, x) in [(codes.data.as_ref(), 0), (Some(&codes.system), layout.system.0)] {
                for (row, line) in code.map(|code| render::ansi_lines(code, QUIET)).unwrap_or_default().iter().enumerate() {
                    queue!(self.screen, MoveTo(x as u16, (layout.system.1 + row) as u16))?;
                    self.screen.write_all(line.as_bytes())?;
                }
            }
        }
        for block in blocks.iter().filter(|block| is_new || !self.drawn.contains(block)) {
            draw_block(&mut self.screen, block)?;
        }
        queue!(self.screen, EndSynchronizedUpdate)?;
        self.screen.flush()?;
        self.codes_changed = false;
        self.drawn = blocks;
        Ok(())
    }

    fn result(&self) -> AppResult {
        let code = self.session.exit_code();
        let error = self.session.error().map(str::to_string).or_else(|| self.camera.error.clone());
        let exit_code = if code == 0 && error.is_some() { 1 } else { code };
        AppResult {
            ok: exit_code == 0,
            state: if exit_code == 1 { State::Error } else { self.session.state() },
            error,
            folder: self.session.out().to_path_buf(),
            sent: self.session.sending().map(Transfer::of),
            received: self.session.receiving().map(Transfer::of),
            notes: self.session.notes().to_vec(),
            exit_code,
        }
    }
}

fn draw_block(out: &mut impl Write, block: &Block) -> Result<()> {
    let empty = Line::default();
    for row in 0..block.area.rows {
        let line = block.lines.get(row).unwrap_or(&empty);
        queue!(out, MoveTo(block.area.x as u16, (block.area.y + row) as u16))?;
        match line.tone {
            Tone::Plain => {}
            Tone::Title => queue!(out, SetAttribute(Attribute::Bold))?,
            Tone::Faint => queue!(out, SetAttribute(Attribute::Dim))?,
            Tone::Good => queue!(out, SetForegroundColor(Color::Green))?,
            Tone::Busy => queue!(out, SetForegroundColor(Color::Cyan))?,
            Tone::Bad => queue!(out, SetForegroundColor(Color::Red))?,
            Tone::Bar => queue!(out, SetAttribute(Attribute::Reverse))?,
            Tone::BarGood => queue!(out, SetForegroundColor(Color::Green), SetAttribute(Attribute::Reverse))?,
            Tone::BarBad => queue!(out, SetForegroundColor(Color::Red), SetAttribute(Attribute::Reverse))?,
        }
        out.write_all(line.text.as_bytes())?;
        queue!(out, SetAttribute(Attribute::Reset), ResetColor)?;
        write!(out, "{:1$}", "", block.area.cols.saturating_sub(text_width(&line.text)))?;
    }
    Ok(())
}
