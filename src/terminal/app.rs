use anyhow::{Context, Result, anyhow, bail};
use crossterm::cursor::MoveTo;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::queue;
use crossterm::style::{Attribute, Color, ResetColor, SetAttribute, SetForegroundColor};
use crossterm::terminal::{BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate};
use qrcode::EcLevel;
use serde::Serialize;
use serde_json::json;
use std::io::{self, BufWriter, Stdout, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crate::board::{self, Asked, Block, Camera, Grid, Layout, Line, Rate, SYSTEM_VERSION, Scene, Scroll, Step, Tone};
use crate::bundle::{self, printable};
use crate::checklist::Checklist;
use crate::control::{self, Command, Events, State};
use crate::decode;
use crate::eyes::{Eyes, Seen};
use crate::guide::{self, Prompt, Typed, Wanted};
use crate::journal::{Gauge, Journal, LAYER_NAMES, facts_json, modules_of, sees_json};
use crate::link::{FileStatus, SILENCE, symbol_size_for};
use crate::log::Mark;
use crate::offer::Offer;
use crate::picker::{self, Choice};
use crate::protocol::{Facts, Shows};
use crate::progress::{terminal_size, text_width};
use crate::render::{self, QUIET, QrMatrix};
use crate::send::{self, TerminalGuard};
use crate::session::{Pane, Session, Settings, Totals};
use crate::source::{self, SourceSpec};
use crate::tempo::{Change, Phase, Steady, Tempo};

pub const AUTO_VERSION_MAX: u8 = 20;
const AUTO_VERSION_MIN: u8 = 5;
const COMFORTABLE_VERSION: u8 = 10;
const DATA_EC: EcLevel = EcLevel::L;
const SYSTEM_EC: EcLevel = EcLevel::M;
const LONGEST_WAIT: Duration = Duration::from_millis(20);
const REDRAW_EVERY: Duration = Duration::from_millis(200);
const GOODBYE: Duration = Duration::from_millis(1500);
const SETTLE: Duration = Duration::from_secs(1);
const TEST_PX: u32 = 4;
const WHEEL_SENDS_ARROWS: &[u8] = b"\x1b[?1007h";

pub struct AppOpts {
    pub paths: Vec<PathBuf>,
    pub out: PathBuf,
    pub source: Option<SourceSpec>,
    pub accept_new: bool,
    pub once: bool,
    pub idle: Option<Duration>,
    pub fps: Option<f64>,
    pub qr_version: Option<u8>,
    pub most_codes: usize,
    pub colour: bool,
    pub log_dir: Option<PathBuf>,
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
    pub log: Option<PathBuf>,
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
        let log = self.log.iter().map(|log| format!("log: {}\n", printable(&log.display().to_string()))).collect::<String>();
        if self.ok && self.sent.is_none() && self.received.is_none() {
            return format!("nothing was sent or received\n{log}");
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
        text + &log
    }
}

enum Mode {
    Board,
    Path(Prompt),
    Files(Checklist),
}

struct Codes {
    data: Vec<QrMatrix>,
    layers: usize,
    system: QrMatrix,
}

struct App<'a> {
    opts: &'a AppOpts,
    session: Session,
    spec: SourceSpec,
    camera: Camera,
    eyes: Option<Eyes>,
    mode: Mode,
    building: Option<Receiver<Result<Offer>>>,
    best: Grid,
    grid: Grid,
    layers: usize,
    tempo: Tempo,
    steady: Steady,
    phase: Phase,
    journal: Journal,
    gauge: Gauge,
    codes: Option<Codes>,
    codes_changed: bool,
    size: (u16, u16),
    drawn: Vec<Block>,
    hides_files: bool,
    scroll: Scroll,
    started: Instant,
    settled_at: Option<Instant>,
    leaving_at: Option<Instant>,
    seen_at: Instant,
    stop_is_seen: bool,
    closes_itself: bool,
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

fn grid_that_fits(requested: Option<u8>, most_codes: usize, cols: usize, rows: usize) -> Option<Grid> {
    let versions = requested.map_or(AUTO_VERSION_MIN..=AUTO_VERSION_MAX, |version| version..=version);
    Grid::best(cols, rows, versions, most_codes)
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

fn wait_for_room(requested: Option<u8>, most_codes: usize) -> Result<Option<Grid>> {
    let mut out = io::stdout();
    loop {
        let (cols, rows) = terminal_size();
        if let Some(grid) = grid_that_fits(requested, most_codes, cols as usize, rows as usize) {
            return Ok(Some(grid));
        }
        ask_for_room(&mut out, requested.unwrap_or(COMFORTABLE_VERSION), (cols, rows))?;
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
        log: None,
        exit_code: 130,
    }
}

pub fn run(opts: &AppOpts) -> Result<AppResult> {
    if !guide::possible() {
        bail!("qrx needs a terminal to show its codes; run it in a terminal window");
    }
    opts.fps.map_or(Ok(()), send::check_fps)?;
    bundle::check_writable(&opts.out)?;
    opts.picture.as_deref().map_or(Ok(()), source::check_picture_path)?;
    if !opts.paths.is_empty() {
        bundle::sources(&opts.paths)?;
    }
    let Some(spec) = choose_camera(opts)? else { return Ok(stopped_before_start(opts)) };
    let _guard = TerminalGuard::enter()?;
    let Some(best) = wait_for_room(opts.qr_version, opts.most_codes)? else {
        return Ok(stopped_before_start(opts));
    };
    let mut app = App::new(opts, spec, best)?;
    source::stop_softly(true);
    let ended = app.live();
    let ended = if source::stop_is_asked() || control::terminal_is_gone() { Ok(()) } else { ended };
    source::stop_softly(false);
    app.session.close();
    app.eyes = None;
    let result = ended.map(|()| app.result());
    let end = match &result {
        Ok(result) => serde_json::to_value(result).unwrap_or_default(),
        Err(error) => json!({ "error": format!("{error:#}") }),
    };
    app.journal.tell(app.session.log());
    app.keep_sample(app.started.elapsed());
    app.journal.note(app.started.elapsed(), "end", end);
    result
}

impl<'a> App<'a> {
    fn new(opts: &'a AppOpts, spec: SourceSpec, best: Grid) -> Result<App<'a>> {
        let mut session = Session::new(Settings {
            own: rand::random::<u32>().max(1),
            out: opts.out.clone(),
            symbol_size: symbol_size_for(render::capacity(best.version, DATA_EC)?)?,
            max_bytes: opts.max_bytes,
            accept_new: opts.accept_new,
        });
        let mut journal = match opts.log_dir.as_deref().map(Journal::open) {
            Some(Ok(journal)) => journal,
            Some(Err(error)) => {
                session.tell(Mark::Warn, format!("no log file is kept: {error}"));
                Journal::default()
            }
            None => Journal::default(),
        };
        let (cols, rows) = terminal_size();
        let start = json!({
            "qrx": env!("CARGO_PKG_VERSION"),
            "unix": unix_now(),
            "window": [cols, rows],
            "grid": { "version": best.version, "across": best.across, "down": best.down, "seat": best.system.label() },
            "fps": opts.fps,
            "colour": opts.colour,
            "most_codes": opts.most_codes,
            "paths": opts.paths.len(),
            "accept_new": opts.accept_new,
        });
        journal.note(Duration::ZERO, "start", start);
        Ok(App {
            opts,
            session,
            eyes: Some(Eyes::open(spec.clone(), opts.picture.clone())),
            spec,
            camera: Camera::default(),
            mode: Mode::Board,
            building: (!opts.paths.is_empty()).then(|| build(opts.paths.clone())),
            best,
            grid: Grid::one(best.version),
            layers: 1,
            tempo: Tempo::new(opts.fps, opts.colour),
            steady: Steady::default(),
            phase: Phase::default(),
            journal,
            gauge: Gauge::default(),
            codes: None,
            codes_changed: false,
            size: terminal_size(),
            drawn: Vec::new(),
            hides_files: false,
            scroll: Scroll::default(),
            started: Instant::now(),
            settled_at: None,
            leaving_at: None,
            seen_at: Instant::now(),
            stop_is_seen: false,
            closes_itself: false,
            quits_now: false,
            screen: BufWriter::with_capacity(1 << 17, io::stdout()),
        })
    }

    fn live(&mut self) -> Result<()> {
        let started = self.started;
        self.screen.write_all(WHEEL_SENDS_ARROWS)?;
        let mut next_code = started;
        let mut next_draw = started;
        let events = Events::listen();
        while !self.quits_now {
            self.look(started)?;
            if source::stop_is_asked() && !std::mem::replace(&mut self.stop_is_seen, true) {
                self.session.tell(Mark::Warn, "a stop signal arrived: the app closes");
                self.closes_itself = true;
                self.quit();
            }
            self.follow_the_transfer(started.elapsed());
            self.take_offer()?;
            self.follow_the_question();
            if let Some(shift) = self.phase.follow(started.elapsed(), self.session.progress(), self.tempo.fps()) {
                next_code += shift;
            }
            self.keep_journal(started.elapsed());
            let now = Instant::now();
            if now >= next_code && self.layout().is_some() {
                self.next_codes()?;
                next_code = (next_code + Duration::from_secs_f64(1.0 / self.tempo.fps())).max(now);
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
            if let Some(event) = events.next(wait)? {
                self.take(event)?;
                while !self.quits_now
                    && let Some(event) = events.next(Duration::ZERO)?
                {
                    self.take(event)?;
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
                Seen::Opened(label) => {
                    self.session.tell(Mark::Good, format!("{} works", printable(&label)));
                    self.camera.label = Some(label);
                }
                Seen::Picture(reading) => {
                    let system_bytes = render::capacity(SYSTEM_VERSION, SYSTEM_EC)?;
                    let modules = |bytes| modules_of(bytes, system_bytes, DATA_EC);
                    self.gauge.add(started.elapsed(), &reading.sizes, reading.span, reading.size, modules);
                    self.journal.picture(&reading);
                    let is_unclear = reading.codes.is_empty() && reading.sight == decode::Sight::Unreadable;
                    let before = self.session.counts().data;
                    self.session.read(&reading.codes, is_unclear, started.elapsed())?;
                    let shown_places = self.session.peer_facts().and_then(|facts| facts.shows.places);
                    self.gauge.count(self.session.counts().data - before, shown_places, &reading.read);
                    let sees = self.session.peer_facts().map(|facts| facts.sees).unwrap_or_default();
                    self.tempo.hear(sees);
                    self.phase.hear(sees);
                }
                Seen::Failed(error) => {
                    self.session.tell(Mark::Bad, "the camera does not work");
                    self.camera = Camera { error: Some(error), ..Camera::default() };
                    self.eyes = None;
                }
            }
        }
        self.session.tick(started.elapsed());
        self.session.set_facts(self.facts(started.elapsed()));
        self.session.work()
    }

    fn facts(&self, now: Duration) -> Facts {
        let shows = Shows::of(self.tempo.fps(), self.grid.codes(), self.layers, self.grid.version, self.phase.shifts());
        Facts { shows, sees: self.gauge.sees(now) }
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

    fn follow_the_transfer(&mut self, now: Duration) {
        let has_files = self.session.has_files_to_send() || self.building.is_some();
        let fills_the_window = has_files && matches!(self.mode, Mode::Board);
        let grid = if fills_the_window { self.best } else { Grid::one(self.best.version) };
        let text = match self.tempo.follow(now, self.session.progress()) {
            Some(Change::Speed { fps, read_percent }) => Some(format!("↑ {read_percent} % of the codes are read, now {fps} pictures/s")),
            Some(Change::Colour { is_on: false, read_percent }) => {
                Some(format!("↑ {read_percent} % of the colour codes are read, now black and white"))
            }
            Some(Change::Colour { is_on: true, .. }) | None => None,
        };
        text.into_iter().for_each(|text| self.session.tell(Mark::Info, text));
        let layers = if fills_the_window && self.tempo.is_in_colour() { render::LAYERS } else { 1 };
        if (grid, layers) != (self.grid, self.layers) {
            (self.grid, self.layers) = (grid, layers);
            self.codes = None;
            self.drawn.clear();
            if grid.codes() * layers > 1 {
                let (codes, bytes) = (board::codes_text(grid.codes(), layers > 1), send::human_bytes((grid.bytes() * layers) as u64));
                self.session.tell(Mark::Info, format!("↑ {codes} on the screen, {bytes} in each picture"));
            }
        }
    }

    fn keep_journal(&mut self, now: Duration) {
        self.journal.tell(self.session.log());
        if self.journal.is_due(now) {
            self.keep_sample(now);
        }
    }

    fn keep_sample(&mut self, now: Duration) {
        let (progress, size, sight, link) = (self.session.progress(), self.gauge.size(), self.session.sight(), self.session.counts());
        let flow = |pane: Option<&Pane>| {
            pane.map(|pane| json!({ "bytes": pane.moved_bytes(), "of": pane.wanted_bytes(), "files": pane.flow.files, "of_files": pane.flow.all_files }))
        };
        let mut camera = json!(self.journal.counts());
        camera["module_px"] = json!(size.map(|size| size.module_px));
        camera["fill"] = json!(size.map(|size| size.fill));
        let sample = json!({
            "unix": unix_now(),
            "state": self.session.state().label(),
            "look": format!("{:?}", self.session.look()),
            "window": [self.size.0, self.size.1],
            "show": {
                "version": self.grid.version,
                "places": self.grid.codes(),
                "seat": self.grid.system.label(),
                "colour": self.layers > 1,
                "fps": self.tempo.fps(),
                "shifts": self.phase.shifts(),
                "shown": progress.map(|progress| progress.shown),
                "held": progress.map(|progress| progress.held),
                "read_percent": self.tempo.read_percent(),
            },
            "sending": flow(self.session.sending()),
            "receiving": flow(self.session.receiving()),
            "link": {
                "data": link.data,
                "system": link.system,
                "own": link.own,
                "other_session": link.other_session,
                "other_version": link.other_version,
                "damaged": link.damaged,
                "foreign": link.foreign,
            },
            "sight": { "reads_system": sight.reads_system, "reads_data": sight.reads_data, "is_seen": sight.is_seen },
            "camera": camera,
            "layers": LAYER_NAMES,
            "sees": sees_json(&self.gauge.sees(now)),
            "peer": facts_json(self.session.peer_facts(), self.session.peer_data_codes_read()),
        });
        self.journal.note(now, "sample", sample);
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
        let (data, system) = self.session.many_codes(self.grid.codes() * self.layers);
        let system = self.steady.show(self.started.elapsed(), system);
        let codes = Codes {
            layers: if data.len() == self.grid.codes() * self.layers { self.layers } else { 1 },
            data: data.iter().map(|data| render::encode_qr(data, self.grid.version, DATA_EC)).collect::<Result<_>>()?,
            system: render::encode_qr(&system, SYSTEM_VERSION, SYSTEM_EC)?,
        };
        if let Some(file) = &self.opts.test_screen {
            let (across, seat) = (self.grid.across, self.grid.system);
            render::write_picture(&render::one_screen(&codes.data, codes.layers, across, seat, &codes.system, TEST_PX), file)?;
        }
        self.codes = Some(codes);
        self.codes_changed = true;
        Ok(())
    }

    fn is_over(&mut self, now: Instant) -> bool {
        if self.opts.once && self.camera.error.is_some() {
            return true;
        }
        let limit = if self.opts.once { Some(SETTLE) } else { self.opts.idle };
        match limit.filter(|_| self.session.is_settled() && self.building.is_none()) {
            Some(limit) if now - *self.settled_at.get_or_insert(now) >= limit => {
                if !self.opts.once && !self.session.is_leaving() {
                    self.session.note(format!("nothing to do for {}: the app closed", board::time_text(limit)));
                    self.closes_itself = true;
                }
                self.session.leave();
            }
            Some(_) => {}
            None => self.settled_at = None,
        }
        if self.session.sight().reads_system || !self.session.was_linked() {
            self.seen_at = now;
        }
        if let Some(limit) = self.opts.idle.filter(|limit| !self.opts.once && now - self.seen_at >= *limit)
            && !self.session.is_leaving()
        {
            self.session.note(format!("the other side is not seen for {}: the app closed", board::time_text(limit)));
            self.closes_itself = true;
            self.session.lose_peer();
        }
        if !self.session.is_leaving() {
            return false;
        }
        let waited = now - *self.leaving_at.get_or_insert(now);
        if self.session.peer_is_gone() {
            return waited >= GOODBYE;
        }
        self.session.may_leave() || ((self.opts.once || self.closes_itself) && waited >= 2 * SILENCE)
    }

    fn take(&mut self, event: Event) -> Result<()> {
        if let Event::Resize(cols, rows) = event {
            self.size = (cols, rows);
            self.drawn.clear();
            self.fit();
        }
        let Event::Key(key) = &event else { return Ok(()) };
        if key.kind == KeyEventKind::Release {
            return Ok(());
        }
        (self.settled_at, self.seen_at) = (None, Instant::now());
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
            KeyCode::Char('h') => self.hides_files = !self.hides_files,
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

    fn fit(&mut self) {
        let version = self.best.version;
        let (cols, rows) = (self.size.0 as usize, self.size.1 as usize);
        self.best = Grid::best(cols, rows, version..=version, self.opts.most_codes).unwrap_or(Grid::one(version));
    }

    fn layout(&self) -> Option<Layout> {
        board::layout(self.size.0 as usize, self.size.1 as usize, self.grid)
    }

    fn scene(&self, now: Instant) -> Scene<'_> {
        let asked = match &self.mode {
            Mode::Board => Asked::Nothing,
            Mode::Path(prompt) => Asked::Path(prompt),
            Mode::Files(list) => Asked::Files(list),
        };
        let tip = self.building.is_some().then_some("Reading the files to send.");
        let (session, camera, scroll) = (&self.session, &self.camera, self.scroll);
        let rate = session.progress().map(|_| Rate {
            fps: self.tempo.fps(),
            codes: self.grid.codes(),
            is_in_colour: self.layers > 1,
            read_percent: self.tempo.read_percent(),
        });
        Scene {
            session,
            camera,
            asked,
            tip,
            speed: session.speed(),
            elapsed: now - self.started,
            scroll,
            hides_files: self.hides_files,
            rate,
            module_px: self.gauge.size().map(|size| size.module_px),
            peer_module_px: session.peer_facts().and_then(|facts| facts.sees.module_px()).map(|px| px as f32),
        }
    }

    fn scroll(&mut self, step: Step) {
        if let Some(layout) = self.layout() {
            self.scroll = board::scroll(&self.scene(Instant::now()), &layout, step);
        }
    }

    fn draw(&mut self, now: Instant) -> Result<()> {
        let Some(layout) = self.layout() else {
            self.drawn.clear();
            return ask_for_room(&mut self.screen, self.grid.version, self.size);
        };
        let blocks = board::blocks(&self.scene(now), &layout);
        let is_new = self.drawn.is_empty();
        queue!(self.screen, BeginSynchronizedUpdate)?;
        if is_new {
            queue!(self.screen, Clear(ClearType::All))?;
        }
        if let Some(codes) = self.codes.as_ref().filter(|_| is_new || self.codes_changed) {
            let places = (0..self.grid.codes()).map(|index| self.grid.place(index)).map(|(x, y)| (layout.data.0 + x, layout.data.1 + y));
            let system = [(std::slice::from_ref(&codes.system), layout.system)];
            for (code, (x, y)) in codes.data.chunks(codes.layers).zip(places).chain(system) {
                let lines = match code {
                    [code] => render::ansi_lines(code, QUIET),
                    layers => render::ansi_lines_in_colour(layers, QUIET),
                };
                for (row, line) in lines.iter().enumerate() {
                    queue!(self.screen, MoveTo(x as u16, (y + row) as u16))?;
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
            log: self.journal.path().map(Path::to_path_buf),
            exit_code,
        }
    }
}

fn unix_now() -> f64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    (now.as_secs_f64() * 1000.0).round() / 1000.0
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
            Tone::Warn => queue!(out, SetForegroundColor(Color::Yellow))?,
        }
        out.write_all(line.text.as_bytes())?;
        queue!(out, SetAttribute(Attribute::Reset), ResetColor)?;
        write!(out, "{:1$}", "", block.area.cols.saturating_sub(text_width(&line.text)))?;
    }
    Ok(())
}
