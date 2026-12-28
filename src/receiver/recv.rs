use anyhow::{Context, Error, Result};
use image::GrayImage;
use serde::Serialize;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use crate::bundle::{self, AlreadyExists};
use crate::control::{Controls, Keyboard, State};
use crate::decode::{QrDecoder, Sight, ZxingDecoder};
use crate::fountain::{Assembler, Push};
use crate::picker::{self, Choice};
use crate::progress::{self, FileProgress, Progress, Snapshot};
use crate::protocol::{self, DEFAULT_MAX_BYTES, Damaged, FRAME_OVERHEAD, Frame, FrameError, Meta, OTI_LEN};
use crate::resend::ResendCode;
use crate::resume::{self, PacketFile};
use crate::source::{self, FrameSource, KeepingPicture, SourceSpec};

const SWITCH_AFTER: u32 = 15;
const MAX_SESSIONS: usize = 4;
const LONGEST_SECS: f64 = 1e9;
const KEPT_ROOM: u64 = 1024;
const MOST_UNSAVED: usize = 64;
const MOST_DAMAGED: u32 = 3;
const PAUSE_TICK: Duration = Duration::from_millis(50);
const STOPPED: u8 = 130;

pub struct RecvOpts {
    pub out: PathBuf,
    pub source: Option<SourceSpec>,
    pub timeout: Option<f64>,
    pub json: bool,
    pub max_bytes: u64,
    pub force: bool,
    pub resume: bool,
    pub picture: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct RecvStats {
    pub frames_seen: u64,
    pub frames_decoded: u64,
    pub codes_rejected: u64,
    pub codes_damaged: u64,
    pub packets_unique: u64,
    pub packets_needed: u64,
    pub packets_resumed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

struct Session {
    transfer_id: u32,
    oti: [u8; OTI_LEN],
    assembler: Assembler,
    gained: u32,
    last_seen: u64,
    meta: Option<Meta>,
    resumed: u64,
    kept: Option<PacketFile>,
    unsaved: Vec<Vec<u8>>,
}

impl Session {
    fn is(&self, frame: &Frame) -> bool {
        self.transfer_id == frame.transfer_id && self.oti == frame.oti
    }

    fn most_frames(&self) -> u64 {
        KEPT_ROOM + 2 * self.assembler.needed()
    }

    fn load(&mut self, folder: &Path) -> Result<()> {
        let path = folder.join(resume::file_name(self.transfer_id, &self.oti));
        let frame_len = FRAME_OVERHEAD + self.assembler.symbol_size();
        let Some(mut kept) = PacketFile::open(&path, frame_len, self.most_frames())? else { return Ok(()) };
        kept.read_frames(&mut |bytes| {
            if let Ok(frame) = Frame::parse(bytes)
                && self.is(&frame)
            {
                let _ = self.assembler.push(&frame.packet);
            }
        })
        .with_context(|| format!("cannot read the kept packets in {}", path.display()))?;
        self.resumed = self.assembler.have();
        self.kept = Some(kept);
        Ok(())
    }

    fn save(&mut self, folder: &Path) -> Result<()> {
        if self.assembler.unique() < 2 {
            return Ok(());
        }
        if self.kept.is_none() {
            let path = folder.join(resume::file_name(self.transfer_id, &self.oti));
            let frame_len = FRAME_OVERHEAD + self.assembler.symbol_size();
            self.kept = Some(PacketFile::create(&path, frame_len, self.most_frames())?);
        }
        if let Some(kept) = &mut self.kept {
            for bytes in self.unsaved.drain(..) {
                kept.append(&bytes).with_context(|| format!("cannot keep packets in {}", kept.path().display()))?;
            }
        }
        Ok(())
    }
}

pub struct Receiver {
    sessions: Vec<Session>,
    max_transfer: u64,
    frames: u64,
    keep_in: Option<PathBuf>,
    notes: Vec<String>,
    pub sight: Sight,
    best_sight: Sight,
    pub stats: RecvStats,
    pub restarts: u32,
}

impl Default for Receiver {
    fn default() -> Self {
        Self::with_limit(DEFAULT_MAX_BYTES)
    }
}

impl Receiver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limit(max_bytes: u64) -> Self {
        Receiver {
            sessions: Vec::new(),
            max_transfer: protocol::transfer_limit(max_bytes),
            frames: 0,
            keep_in: None,
            notes: Vec::new(),
            sight: Sight::default(),
            best_sight: Sight::default(),
            stats: RecvStats::default(),
            restarts: 0,
        }
    }

    pub fn keeping_packets_in(mut self, folder: Option<PathBuf>) -> Self {
        self.keep_in = folder;
        self
    }

    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    fn stop_keeping(&mut self, error: &Error) {
        self.notes.push(format!("{}; going on without keeping packets", bundle::printable(&format!("{error:#}"))));
        self.keep_in = None;
    }

    fn find_or_start(&mut self, frame: &Frame) -> Option<usize> {
        if let Some(index) = self.sessions.iter().position(|session| session.is(frame)) {
            return Some(index);
        }
        let assembler = match Assembler::new(frame.oti, self.max_transfer) {
            Ok(assembler) => assembler,
            Err(error) => {
                self.stats.refused = Some(error.to_string());
                return None;
            }
        };
        if self.sessions.len() >= MAX_SESSIONS {
            let others = 1..self.sessions.len();
            let furthest = others.clone().max_by_key(|&i| self.sessions[i].assembler.unique());
            let stalest = others.filter(|&i| Some(i) != furthest).min_by_key(|&i| self.sessions[i].last_seen)?;
            self.sessions.remove(stalest);
        }
        let mut session = Session {
            transfer_id: frame.transfer_id,
            oti: frame.oti,
            assembler,
            gained: 0,
            last_seen: 0,
            meta: None,
            resumed: 0,
            kept: None,
            unsaved: Vec::new(),
        };
        if let Some(folder) = &self.keep_in {
            match session.load(folder) {
                Err(error) => self.stop_keeping(&error),
                Ok(()) if session.resumed > 0 => self.notes.push(format!(
                    "continuing an earlier transfer with {} of {} packets",
                    session.resumed,
                    session.assembler.needed()
                )),
                Ok(()) => {}
            }
        }
        self.sessions.push(session);
        Some(self.sessions.len() - 1)
    }

    fn follow(&mut self, index: usize) -> bool {
        if index == 0 {
            self.sessions.iter_mut().for_each(|session| session.gained = 0);
            self.stats.refused = None;
            return true;
        }
        self.sessions[index].gained += 1;
        if self.sessions[index].gained < SWITCH_AFTER {
            return false;
        }
        self.switch_to(index);
        true
    }

    fn switch_to(&mut self, index: usize) {
        self.sessions.swap(0, index);
        self.sessions.iter_mut().for_each(|session| session.gained = 0);
        self.restarts += 1;
    }

    fn keep(&mut self, index: usize, bytes: &[u8]) {
        if self.keep_in.is_some() && self.sessions[index].unsaved.len() < MOST_UNSAVED {
            self.sessions[index].unsaved.push(bytes.to_vec());
        }
    }

    fn save_followed(&mut self) {
        let (Some(folder), Some(session)) = (&self.keep_in, self.sessions.first_mut()) else { return };
        if session.unsaved.is_empty() {
            return;
        }
        if let Err(error) = session.save(folder) {
            self.stop_keeping(&error);
        }
    }

    fn report_progress(&mut self) -> Option<Vec<u8>> {
        let session = self.sessions.first_mut()?;
        self.stats.packets_needed = session.assembler.needed();
        self.stats.packets_unique = session.assembler.have();
        self.stats.packets_resumed = session.resumed;
        if session.meta.is_none() {
            session.meta = protocol::peek(&session.assembler.head());
        }
        session.assembler.take_result()
    }

    fn finished_elsewhere(&mut self) -> Option<Vec<u8>> {
        let followed = self.sessions.first()?.assembler.unique();
        let index = (1..self.sessions.len())
            .filter(|&i| self.sessions[i].assembler.is_complete() && self.sessions[i].assembler.unique() > followed)
            .max_by_key(|&i| self.sessions[i].last_seen)?;
        self.switch_to(index);
        self.save_followed();
        self.report_progress()
    }

    pub fn feed_bytes(&mut self, bytes: &[u8]) -> (bool, Option<Vec<u8>>) {
        let parsed = Frame::parse(bytes);
        self.stats.codes_damaged += u64::from(parsed == Err(FrameError::BadChecksum));
        let accepted = parsed.ok().and_then(|frame| {
            let index = self.find_or_start(&frame)?;
            self.frames += 1;
            self.sessions[index].last_seen = self.frames;
            let wanted = self.sessions[index].assembler.wants(&frame.packet);
            let outcome = self.sessions[index].assembler.push(&frame.packet).ok()?;
            if outcome != Push::Duplicate && wanted {
                self.keep(index, bytes);
            }
            let followed = if outcome == Push::Duplicate { index == 0 } else { self.follow(index) };
            followed.then_some(())
        });
        if accepted.is_none() {
            self.stats.codes_rejected += 1;
            return (false, None);
        }
        self.save_followed();
        (true, self.report_progress())
    }

    pub fn preview(&self) -> Option<(u32, &Meta)> {
        let session = self.sessions.first().filter(|session| session.assembler.unique() > 1)?;
        Some((session.transfer_id, session.meta.as_ref()?))
    }

    fn files(&self) -> Vec<FileProgress> {
        let Some((assembler, meta)) = self.sessions.first().and_then(|s| Some((&s.assembler, s.meta.as_ref()?))) else {
            return Vec::new();
        };
        let Some(body) = protocol::body_start(&assembler.head()).map(|start| start as u64) else { return Vec::new() };
        progress::per_file(meta, body, assembler.transfer_len(), &|bytes| assembler.held_in(bytes))
    }

    pub fn resend_code(&self) -> Option<ResendCode> {
        let session = self.sessions.first().filter(|session| session.kept.is_some() && !session.assembler.is_complete())?;
        Some(ResendCode {
            transfer_id: session.transfer_id,
            symbol_size: session.assembler.symbol_size() as u16,
            missing: session.assembler.most_missing(),
            next_repair: session.assembler.next_repair(),
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        let followed = self.sessions.first();
        Snapshot {
            stats: self.stats.clone(),
            transfer: followed.map(|session| (session.transfer_id, session.oti)),
            symbol_size: followed.map_or(0, |session| session.assembler.symbol_size()),
            complete: followed.is_some_and(|session| session.assembler.is_complete()),
            files: self.files(),
        }
    }

    pub fn kept_file(&self) -> Option<&Path> {
        self.sessions.first()?.kept.as_ref().map(PacketFile::path)
    }

    fn forget_kept(&mut self) {
        if let Some(kept) = self.sessions.first_mut().and_then(|session| session.kept.take()) {
            let path = kept.path().to_path_buf();
            if let Err(error) = kept.remove() {
                self.notes.push(format!("could not remove {}: {error}", path.display()));
            }
        }
    }

    fn forget_kept_if_new(&mut self) {
        if self.sessions.first().and_then(|session| session.kept.as_ref()).is_some_and(PacketFile::is_new) {
            self.forget_kept();
        }
    }

    fn start_over(&mut self) {
        self.forget_kept();
        self.sessions.clear();
        self.stats.packets_unique = 0;
        self.stats.packets_resumed = 0;
    }

    pub fn feed_image(&mut self, image: &GrayImage, decoder: &dyn QrDecoder) -> Option<Vec<u8>> {
        self.stats.frames_seen += 1;
        let mut any_valid = false;
        let mut payload = None;
        let reading = decoder.read(image);
        self.sight = reading.sight;
        self.best_sight = self.best_sight.max(reading.sight);
        for bytes in reading.codes {
            let (valid, done) = self.feed_bytes(&bytes);
            any_valid |= valid;
            if done.is_some() {
                payload = done;
            }
        }
        if any_valid {
            self.stats.frames_decoded += 1;
        }
        payload
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FileState {
    Received,
    Partial,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileReport {
    pub name: String,
    pub size: u64,
    pub state: FileState,
    pub packets: u64,
    pub packets_needed: u64,
}

impl From<&FileProgress> for FileReport {
    fn from(file: &FileProgress) -> Self {
        let state = match file.held {
            _ if file.is_complete() => FileState::Received,
            0 => FileState::Missing,
            _ => FileState::Partial,
        };
        FileReport { name: file.name.clone(), size: file.size, state, packets: file.held, packets_needed: file.total }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RecvResult {
    pub ok: bool,
    pub state: State,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub out: String,
    pub roots: Vec<String>,
    pub entries: u64,
    pub bytes: u64,
    pub payload_bytes: u64,
    pub sha256: String,
    #[serde(flatten)]
    pub stats: RecvStats,
    pub seconds: f64,
    pub kb_per_s: f64,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kept: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resend: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileReport>,
    #[serde(skip)]
    pub progress: Vec<FileProgress>,
    #[serde(skip)]
    pub exit_code: u8,
    #[serde(skip)]
    pub in_the_way: bool,
}

impl RecvResult {
    fn failed(opts: &RecvOpts, label: String, stats: RecvStats, error: String, exit_code: u8) -> Self {
        RecvResult {
            ok: false,
            state: if exit_code == STOPPED { State::Stopped } else { State::Error },
            error: Some(error),
            out: opts.out.display().to_string(),
            roots: vec![],
            entries: 0,
            bytes: 0,
            payload_bytes: 0,
            sha256: String::new(),
            stats,
            seconds: 0.0,
            kb_per_s: 0.0,
            source: label,
            kept: None,
            resend: None,
            files: vec![],
            progress: vec![],
            exit_code,
            in_the_way: false,
        }
    }

    fn refused(opts: &RecvOpts, label: String, stats: RecvStats, error: &Error, receiver: &Receiver) -> Self {
        let in_the_way = error.downcast_ref::<AlreadyExists>().is_some();
        RecvResult { in_the_way, ..Self::failed(opts, label, stats, explain(error), 1) }.keeping(receiver.kept_file())
    }

    fn unfinished(self, receiver: &Receiver) -> Self {
        let resend = receiver.resend_code().map(|code| code.to_string());
        RecvResult { resend, ..self }.keeping(receiver.kept_file()).listing(receiver.files())
    }

    fn listing(self, progress: Vec<FileProgress>) -> Self {
        RecvResult { files: progress.iter().map(FileReport::from).collect(), progress, ..self }
    }

    fn file_check(&self) -> String {
        let open: Vec<FileProgress> = self.progress.iter().filter(|file| !file.is_complete()).cloned().collect();
        let count = self.progress.len();
        match count {
            0 => return String::new(),
            1 if open.is_empty() => return "1 file complete and checked\n".to_string(),
            _ if open.is_empty() => return format!("{count} files complete and checked\n"),
            _ => {}
        }
        let mut lines = vec![format!("{} of {count} files complete; still missing or in part:", count - open.len())];
        lines.extend(progress::list_files(&open, progress::LINE_COLS, open.len(), "received"));
        lines.join("\n") + "\n"
    }

    fn keeping(self, file: Option<&Path>) -> Self {
        RecvResult { kept: file.map(|file| file.display().to_string()), ..self }
    }

    pub fn render(&self) -> String {
        let s = &self.stats;
        let damaged = if s.codes_damaged > 0 { format!(", {} damaged and dropped", s.codes_damaged) } else { String::new() };
        let frames = format!(
            "{} of {} frames decoded{damaged}, {} of {} packets",
            s.frames_decoded, s.frames_seen, s.packets_unique, s.packets_needed
        );
        match &self.error {
            None => format!(
                "received {} ({} entries, {} bytes) into {}\n{frames}; {:.1} s, {:.1} KB/s\n{}sha256 {}\n",
                bundle::printable(&self.roots.join(", ")),
                self.entries,
                self.bytes,
                self.out,
                self.seconds,
                self.kb_per_s,
                self.file_check(),
                self.sha256
            ),
            Some(error) => {
                let written = match &self.kept {
                    Some(file) => format!("no files written; packets kept in {file}"),
                    None => "nothing written".to_string(),
                };
                let resend = match &self.resend {
                    Some(code) => format!("to send only the missing part, add this to the same send command: --resend {code}\n"),
                    None => String::new(),
                };
                let failed = if self.state == State::Stopped { "STOPPED" } else { "FAILED" };
                format!("{failed}: {}\n{frames}; {written}\n{}{resend}", bundle::printable(error), self.file_check())
            }
        }
    }
}

pub enum Ended {
    Complete(Vec<u8>),
    Refused(Error),
    SourceEnded,
    Timeout,
    Stopped,
}

pub struct Collected {
    pub ended: Ended,
    pub stats: RecvStats,
    pub seconds: f64,
}

pub fn deadline_after(started: Instant, secs: f64) -> Instant {
    let secs = if secs.is_nan() { 0.0 } else { secs.clamp(0.0, LONGEST_SECS) };
    started + Duration::from_secs_f64(secs)
}

fn stop_at(deadline: Instant, stop: Box<dyn Fn() + Send>) -> mpsc::Sender<()> {
    let (cancel, cancelled) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        let left = deadline.saturating_duration_since(Instant::now());
        if cancelled.recv_timeout(left) == Err(mpsc::RecvTimeoutError::Timeout) {
            stop();
        }
    });
    cancel
}

pub fn collect(
    frames: &mut dyn FrameSource,
    deadline: Option<Instant>,
    max_bytes: u64,
    accept: &dyn Fn(&Meta) -> Result<()>,
    after_frame: &mut dyn FnMut(&mut Receiver) -> bool,
) -> Result<Collected> {
    collect_into(&mut Receiver::with_limit(max_bytes), frames, deadline, &Controls::default(), accept, after_frame)
}

fn collect_into(
    receiver: &mut Receiver,
    frames: &mut dyn FrameSource,
    deadline: Option<Instant>,
    controls: &Controls,
    accept: &dyn Fn(&Meta) -> Result<()>,
    after_frame: &mut dyn FnMut(&mut Receiver) -> bool,
) -> Result<Collected> {
    let decoder = ZxingDecoder;
    let decoded_before = receiver.stats.frames_decoded;
    let mut first_valid: Option<Instant> = None;
    let mut previewed: Option<u32> = None;
    let overdue = || deadline.is_some_and(|d| Instant::now() >= d);
    let _watchdog = deadline.and_then(|d| frames.stopper().map(|stop| stop_at(d, stop)));
    controls.reading_from(frames.stopper());
    let mut ended = loop {
        if controls.stopped() {
            break Ended::Stopped;
        }
        if overdue() {
            break Ended::Timeout;
        }
        if controls.paused() && !frames.is_live() {
            std::thread::sleep(PAUSE_TICK);
            continue;
        }
        let began = Instant::now();
        let image = match frames.next_frame() {
            Ok(_) | Err(_) if controls.stopped() => break Ended::Stopped,
            Ok(Some(_)) if controls.paused() => continue,
            Ok(Some(image)) => image,
            Ok(None) | Err(_) if overdue() => break Ended::Timeout,
            Ok(None) => break Ended::SourceEnded,
            Err(error) => return Err(error),
        };
        let done = receiver.feed_image(&image, &decoder);
        if first_valid.is_none() && receiver.stats.frames_decoded > decoded_before {
            first_valid = Some(began);
        }
        let go_on = after_frame(receiver);
        if let Some(payload) = done {
            break Ended::Complete(payload);
        }
        if let Some((transfer_id, meta)) = receiver.preview().filter(|(id, _)| previewed != Some(*id)) {
            previewed = Some(transfer_id);
            if let Err(error) = accept(meta) {
                break Ended::Refused(error);
            }
        }
        if !go_on {
            break Ended::Stopped;
        }
    };
    if matches!(ended, Ended::SourceEnded | Ended::Timeout)
        && let Some(payload) = receiver.finished_elsewhere()
    {
        ended = Ended::Complete(payload);
    }
    Ok(Collected {
        ended,
        stats: receiver.stats.clone(),
        seconds: first_valid.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0),
    })
}

fn explain(error: &Error) -> String {
    let hint = if error.downcast_ref::<AlreadyExists>().is_some() { "; pass --force to replace it" } else { "" };
    format!("{error:#}{hint}")
}

fn what_next(receiver: &Receiver, resume: bool) -> String {
    if receiver.kept_file().is_some() {
        "; run the same command again to continue".to_string()
    } else if receiver.stats.packets_unique > 0 && !resume {
        "; without --no-resume, an unfinished transfer continues on the next run".to_string()
    } else if receiver.stats.frames_decoded == 0 && receiver.stats.frames_seen > 0 && receiver.stats.refused.is_none() {
        format!("; {}", receiver.best_sight.describe())
    } else {
        String::new()
    }
}

const STOPPED_EARLY: &str = "stopped, nothing written";

fn what_if_stopped(receiver: &Receiver, resume: bool) -> String {
    let resend = receiver.resend_code().map(|code| format!("; to send only the missing part, add --resend {code} to the send command"));
    match receiver.kept_file() {
        Some(_) => format!(
            "stopped, no files written; run the same command again to continue{}",
            resend.unwrap_or_default()
        ),
        None if receiver.stats.packets_unique > 0 && !resume => {
            "stopped, nothing written; without --no-resume, an unfinished transfer continues on the next run".to_string()
        }
        None => STOPPED_EARLY.to_string(),
    }
}

fn announce(spec: &SourceSpec) -> Option<String> {
    match spec {
        SourceSpec::Camera(index) => {
            Some(format!("opening camera {index}; if macOS asks for camera or screen recording access, allow it"))
        }
        SourceSpec::Iphone => Some("looking for an iPhone camera; if macOS asks for camera access, allow it".to_string()),
        SourceSpec::Images(_) | SourceSpec::Video(_) | SourceSpec::Watch(_) => None,
    }
}

enum Chosen {
    Source(SourceSpec),
    Stopped,
    TimedOut,
}

fn choose_source(opts: &RecvOpts, deadline: Option<Instant>, interactive: bool) -> Result<Chosen> {
    if let Some(source) = &opts.source {
        return Ok(Chosen::Source(source.clone()));
    }
    let cameras = if interactive { source::camera::list().map(|listing| source::camera::choices(&listing)) } else { Ok(vec![]) };
    let cameras = cameras.unwrap_or_default();
    let names: Vec<String> = cameras.iter().map(|(index, name)| format!("{name} (camera:{index})")).collect();
    let title = format!("{} | choose a camera", State::NotStarted.label());
    let picked = if cameras.len() > 1 { picker::choose(&title, &names, deadline)? } else { None };
    let index = match picked {
        Some(Choice::Stopped) => return Ok(Chosen::Stopped),
        Some(Choice::TimedOut) => return Ok(Chosen::TimedOut),
        Some(Choice::Item(place)) => cameras[place].0,
        None => cameras.first().map_or(0, |(index, _)| *index),
    };
    if let Some((_, name)) = cameras.iter().find(|(camera, _)| *camera == index) {
        eprintln!("using camera {index}, {}", bundle::printable(name));
    }
    Ok(Chosen::Source(SourceSpec::Camera(index)))
}

pub fn run(opts: &RecvOpts) -> Result<RecvResult> {
    let started = Instant::now();
    let deadline = opts.timeout.map(|secs| deadline_after(started, secs));
    source::handle_interrupts();
    source::say_when_interrupted(Some(STOPPED_EARLY.to_string()));
    bundle::check_writable(&opts.out)?;
    opts.picture.as_deref().map_or(Ok(()), source::check_picture_path)?;
    let timeout = |detail: String| format!("timeout after {} s{detail}", opts.timeout.unwrap_or(0.0));
    let interactive = !opts.json && std::io::stderr().is_terminal();
    let without_source = |error: String, exit_code: u8| {
        Ok(RecvResult::failed(opts, "camera".to_string(), RecvStats::default(), error, exit_code))
    };
    let source = match choose_source(opts, deadline, interactive)? {
        Chosen::Source(source) => source,
        Chosen::Stopped => return without_source("stopped before a camera was chosen".to_string(), STOPPED),
        Chosen::TimedOut => return without_source(timeout(": no camera was chosen".to_string()), 3),
    };
    if let Some(line) = announce(&source).filter(|_| !opts.json) {
        eprintln!("{line}");
    }
    let controls = Arc::new(Controls::default());
    let mut progress = interactive.then(|| Progress::start(started));
    let keyboard = progress.as_ref().and_then(|progress| Keyboard::start(Arc::clone(&controls), progress.on_pause()));
    if let Some(progress) = progress.as_ref().filter(|_| keyboard.is_some()) {
        progress.show_keys();
    }
    let mut receiver =
        Receiver::with_limit(opts.max_bytes).keeping_packets_in(opts.resume.then(|| opts.out.clone()));
    let result = open_and_receive(opts, &source, deadline, &controls, &mut receiver, &mut progress, &timeout);
    if let Some(progress) = &progress {
        progress.finish(result.as_ref().map_or(State::Error, |result| result.state));
    }
    drop(keyboard);
    drop(progress);
    receiver.take_notes().iter().for_each(|note| eprintln!("{note}"));
    source::say_when_interrupted(None);
    result
}

fn open_and_receive(
    opts: &RecvOpts,
    source: &SourceSpec,
    deadline: Option<Instant>,
    controls: &Controls,
    receiver: &mut Receiver,
    progress: &mut Option<Progress>,
    timeout: &dyn Fn(String) -> String,
) -> Result<RecvResult> {
    let say = |line: &str| match &*progress {
        Some(progress) => progress.say(line),
        None if !opts.json => eprintln!("{line}"),
        None => {}
    };
    let mut frames = match source::open(source, deadline, &say) {
        Ok(frames) => frames,
        Err(error) if deadline.is_some_and(|d| Instant::now() >= d) => {
            let (label, why) = (source.to_string(), timeout(format!(": {error:#}")));
            return Ok(RecvResult::failed(opts, label, RecvStats::default(), why, 3));
        }
        Err(error) => return Err(error),
    };
    if let Some(path) = &opts.picture {
        frames = Box::new(KeepingPicture::new(frames, path));
        say(&format!("keeping one camera picture in {}", path.display()));
    }
    if let Some(progress) = &*progress {
        progress.say(&format!("receiving from {}", frames.label()));
        progress.opened();
    }
    receive(opts, frames.as_mut(), deadline, controls, receiver, progress, timeout)
}

fn receive(
    opts: &RecvOpts,
    frames: &mut dyn FrameSource,
    deadline: Option<Instant>,
    controls: &Controls,
    receiver: &mut Receiver,
    progress: &mut Option<Progress>,
    timeout: &dyn Fn(String) -> String,
) -> Result<RecvResult> {
    let label = frames.label();
    let accept = |meta: &Meta| {
        protocol::check_size(meta, opts.max_bytes)?;
        bundle::check_room(&opts.out, meta.size)?;
        if opts.force { Ok(()) } else { bundle::refuse_existing(&opts.out, &meta.roots) }
    };
    let say = |progress: &Option<Progress>, line: &str| match progress {
        Some(progress) => progress.say(line),
        None => eprintln!("{line}"),
    };
    let mut damaged = 0;
    let mut warned = String::new();
    loop {
        let Collected { ended, stats, seconds } = collect_into(receiver, frames, deadline, controls, &accept, &mut |receiver| {
            receiver.take_notes().iter().for_each(|note| say(progress, note));
            let stopped = what_if_stopped(receiver, opts.resume);
            if warned != stopped {
                source::say_when_interrupted(Some(stopped.clone()));
                warned = stopped;
            }
            if let Some(progress) = progress.as_mut().filter(|progress| progress.is_due()) {
                progress.show(receiver.snapshot(), receiver.sight);
            }
            true
        })?;
        if let Some(progress) = progress.as_mut() {
            progress.show(receiver.snapshot(), receiver.sight);
        }
        let refused = stats.refused.as_ref().map(|why| format!("; refused: {why}")).unwrap_or_default();
        let next = what_next(receiver, opts.resume);
        let payload = match ended {
            Ended::Complete(payload) => payload,
            Ended::Refused(error) => {
                receiver.forget_kept_if_new();
                return Ok(RecvResult::refused(opts, label, stats, &error, receiver));
            }
            Ended::Timeout => {
                let failed = RecvResult::failed(opts, label, stats, timeout(format!("{refused}{next}")), 3);
                return Ok(failed.unfinished(receiver));
            }
            Ended::Stopped => {
                let error = format!("stopped with {} of {} packets{refused}{next}", stats.packets_unique, stats.packets_needed);
                return Ok(RecvResult::failed(opts, label, stats, error, STOPPED).unfinished(receiver));
            }
            Ended::SourceEnded => {
                let error = format!(
                    "incomplete: source ended with {} of {} packets{refused}{next}",
                    stats.packets_unique, stats.packets_needed
                );
                return Ok(RecvResult::failed(opts, label, stats, error, 2).unfinished(receiver));
            }
        };

        let (meta, tar) = match protocol::unwrap(&payload, opts.max_bytes) {
            Ok(unwrapped) => unwrapped,
            Err(error) if error.is::<Damaged>() => {
                damaged += 1;
                receiver.start_over();
                if frames.is_live() && damaged < MOST_DAMAGED {
                    let why = bundle::printable(&format!("{error:#}"));
                    say(progress, &format!("the transfer arrived damaged ({why}); collecting it again"));
                    continue;
                }
                return Ok(RecvResult::failed(opts, label, stats, explain(&error), 1));
            }
            Err(error) => {
                receiver.forget_kept_if_new();
                return Ok(RecvResult::refused(opts, label, stats, &error, receiver));
            }
        };
        let roots = match bundle::unpack_into(&tar, &opts.out, opts.force) {
            Ok(roots) => roots,
            Err(error) => {
                return Ok(RecvResult::refused(opts, label, stats, &error, receiver));
            }
        };
        let files = receiver.files();
        receiver.forget_kept();
        let fresh = stats.packets_needed.saturating_sub(stats.packets_resumed) as f64 / stats.packets_needed.max(1) as f64;
        return Ok(RecvResult {
            ok: true,
            state: State::Finished,
            error: None,
            out: opts.out.display().to_string(),
            roots,
            entries: meta.entries,
            bytes: meta.size,
            payload_bytes: payload.len() as u64,
            sha256: meta.sha256,
            stats,
            seconds,
            kb_per_s: if seconds > 0.0 { fresh * payload.len() as f64 / 1024.0 / seconds } else { 0.0 },
            source: label,
            kept: None,
            resend: None,
            files: vec![],
            progress: vec![],
            exit_code: 0,
            in_the_way: false,
        }
        .listing(files));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{QUIET, QrMatrix, to_image};
    use crate::send::FrameMaker;
    use qrcode::EcLevel;

    fn payload(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 % 251) as u8).collect()
    }

    #[test]
    fn frames_in_payload_out() {
        let data = payload(20_000);
        let mut maker = FrameMaker::with_transfer_id(&data, 20, EcLevel::L, 77).unwrap();
        let mut receiver = Receiver::new();
        let mut result = None;
        for _ in 0..maker.frames_needed() + 5 {
            let (valid, done) = receiver.feed_bytes(&maker.next_frame_bytes());
            assert!(valid);
            if done.is_some() {
                result = done;
                break;
            }
        }
        assert_eq!(result.unwrap(), data);
        assert_eq!(receiver.stats.packets_needed, maker.frames_needed());
        assert_eq!(receiver.stats.codes_rejected, 0);
    }

    #[test]
    fn through_real_qr_images() {
        let data = payload(3000);
        let mut maker = FrameMaker::with_transfer_id(&data, 10, EcLevel::L, 5).unwrap();
        let mut receiver = Receiver::new();
        let mut result = None;
        for _ in 0..maker.frames_needed() + 5 {
            let image = to_image(&maker.next_qr().unwrap(), 3, QUIET);
            if let Some(done) = receiver.feed_image(&image, &ZxingDecoder) {
                result = Some(done);
                break;
            }
        }
        assert_eq!(result.unwrap(), data);
        assert_eq!(receiver.stats.frames_seen, receiver.stats.frames_decoded);
    }

    #[test]
    fn other_qr_codes_and_garbage_are_ignored() {
        let data = payload(5000);
        let mut maker = FrameMaker::with_transfer_id(&data, 20, EcLevel::L, 9).unwrap();
        let mut receiver = Receiver::new();
        assert_eq!(receiver.feed_bytes(b"https://example.com/menu"), (false, None));
        assert_eq!(receiver.feed_bytes(&[]), (false, None));

        let good = maker.next_frame_bytes();
        let mut damaged = good.clone();
        damaged[40] ^= 0xFF;
        assert_eq!(receiver.feed_bytes(&damaged), (false, None));
        assert!(receiver.feed_bytes(&good).0);
        assert_eq!((receiver.stats.codes_rejected, receiver.stats.codes_damaged), (3, 1));
        assert_eq!(receiver.stats.packets_unique, 1);
    }

    #[test]
    fn stray_frames_from_another_transfer_do_not_derail() {
        let data = payload(8000);
        let mut ours = FrameMaker::with_transfer_id(&data, 20, EcLevel::L, 1).unwrap();
        let mut other = FrameMaker::with_transfer_id(&payload(9000), 20, EcLevel::L, 2).unwrap();
        let mut receiver = Receiver::new();
        let mut result = None;
        for i in 0..200 {
            if i % 3 == 2 {
                assert!(!receiver.feed_bytes(&other.next_frame_bytes()).0);
                continue;
            }
            if let (_, Some(done)) = receiver.feed_bytes(&ours.next_frame_bytes()) {
                result = Some(done);
                break;
            }
        }
        assert_eq!(result.unwrap(), data);
        assert_eq!(receiver.restarts, 0);
    }

    #[test]
    fn follows_a_restarted_sender() {
        let first = payload(8000);
        let second = payload(6000);
        let mut old = FrameMaker::with_transfer_id(&first, 20, EcLevel::L, 1).unwrap();
        let mut new = FrameMaker::with_transfer_id(&second, 15, EcLevel::L, 2).unwrap();
        let mut receiver = Receiver::new();
        for _ in 0..4 {
            receiver.feed_bytes(&old.next_frame_bytes());
        }
        let mut result = None;
        for _ in 0..new.frames_needed() + SWITCH_AFTER as u64 + 5 {
            if let (_, Some(done)) = receiver.feed_bytes(&new.next_frame_bytes()) {
                result = Some(done);
                break;
            }
        }
        assert_eq!(result.unwrap(), second);
        assert_eq!(receiver.restarts, 1);
    }

    #[test]
    fn a_still_picture_of_another_transfer_changes_nothing() {
        let data = payload(20_000);
        let mut ours = FrameMaker::with_transfer_id(&data, 20, EcLevel::L, 1).unwrap();
        let still = FrameMaker::with_transfer_id(&payload(9000), 20, EcLevel::L, 2).unwrap().next_frame_bytes();
        let tiny = FrameMaker::with_transfer_id(b"one frame is enough", 20, EcLevel::L, 3).unwrap().next_frame_bytes();
        let mut receiver = Receiver::new();
        for _ in 0..ours.frames_needed() - 1 {
            assert!(receiver.feed_bytes(&ours.next_frame_bytes()).0);
        }
        for _ in 0..SWITCH_AFTER * 4 {
            assert_eq!(receiver.feed_bytes(&still), (false, None));
            assert_eq!(receiver.feed_bytes(&tiny), (false, None));
        }
        assert_eq!(receiver.stats.packets_unique, ours.frames_needed() - 1);
        assert_eq!(receiver.feed_bytes(&ours.next_frame_bytes()), (true, Some(data)));
        assert_eq!(receiver.restarts, 0);
    }

    #[test]
    fn a_still_picture_seen_first_does_not_block_the_transfer() {
        let still = FrameMaker::with_transfer_id(&payload(9000), 20, EcLevel::L, 2).unwrap().next_frame_bytes();
        for data in [payload(20_000), b"small".to_vec()] {
            let mut ours = FrameMaker::with_transfer_id(&data, 20, EcLevel::L, 1).unwrap();
            let mut receiver = Receiver::new();
            let mut result = None;
            for _ in 0..ours.frames_needed() + SWITCH_AFTER as u64 + 5 {
                receiver.feed_bytes(&still);
                if let (_, Some(done)) = receiver.feed_bytes(&ours.next_frame_bytes()) {
                    result = Some(done);
                    break;
                }
            }
            assert_eq!(result.unwrap(), data);
        }
    }

    #[test]
    fn progress_survives_a_detour_to_another_transfer() {
        let data = payload(60_000);
        let mut ours = FrameMaker::with_transfer_id(&data, 20, EcLevel::L, 1).unwrap();
        let mut receiver = Receiver::new();
        for _ in 0..50 {
            receiver.feed_bytes(&ours.next_frame_bytes());
        }
        for id in 10..20 {
            let mut other = FrameMaker::with_transfer_id(&payload(90_000), 20, EcLevel::L, id).unwrap();
            for _ in 0..SWITCH_AFTER + 5 {
                receiver.feed_bytes(&other.next_frame_bytes());
            }
        }
        assert!(receiver.sessions.len() <= MAX_SESSIONS);
        let mut result = None;
        for _ in 0..ours.frames_needed() - 50 + 5 {
            if let (_, Some(done)) = receiver.feed_bytes(&ours.next_frame_bytes()) {
                result = Some(done);
                break;
            }
        }
        assert_eq!(result.unwrap(), data);
    }

    #[test]
    fn frames_that_are_too_large_leave_a_healthy_transfer_alone() {
        let mut ours = FrameMaker::with_transfer_id(&payload(50_000), 20, EcLevel::L, 1).unwrap();
        let mut huge = FrameMaker::with_transfer_id(&payload(300_000), 20, EcLevel::L, 2).unwrap();
        let mut receiver = Receiver::with_limit(100_000);
        receiver.feed_bytes(&ours.next_frame_bytes());
        for _ in 0..SWITCH_AFTER * 2 {
            receiver.feed_bytes(&huge.next_frame_bytes());
        }
        assert!(receiver.feed_bytes(&ours.next_frame_bytes()).0);
        assert_eq!((receiver.restarts, &receiver.stats.refused, receiver.stats.packets_unique), (0, &None, 2));
    }

    struct Frames(FrameMaker, u64);

    impl FrameSource for Frames {
        fn next_frame(&mut self) -> Result<Option<GrayImage>> {
            self.1 += 1;
            Ok(Some(to_image(&self.0.next_qr()?, 3, QUIET)))
        }

        fn label(&self) -> String {
            "frames".into()
        }

        fn is_live(&self) -> bool {
            true
        }
    }

    #[test]
    fn unwanted_transfers_are_refused_long_before_they_finish() {
        let names = ["docs".to_string()];
        let data = protocol::wrap_named(&payload(200_000), 1, &names, false).unwrap();
        let maker = FrameMaker::with_transfer_id(&data, 20, EcLevel::L, 1).unwrap();
        let needed = maker.frames_needed();
        let mut source = Frames(maker, 0);
        for _ in 0..100 {
            source.0.next_frame_bytes();
        }
        let accept = |meta: &Meta| {
            assert_eq!(meta.roots, names);
            protocol::check_size(meta, 100_000)
        };
        let collected = collect(&mut source, None, DEFAULT_MAX_BYTES, &accept, &mut |_| true).unwrap();
        assert!(matches!(collected.ended, Ended::Refused(_)));
        assert!(source.1 < 70 && source.1 < needed, "{} of {needed}", source.1);
    }

    #[test]
    fn a_single_frame_is_timed_from_before_it_was_read() {
        struct Slow(Frames);
        impl FrameSource for Slow {
            fn next_frame(&mut self) -> Result<Option<GrayImage>> {
                std::thread::sleep(Duration::from_millis(40));
                self.0.next_frame()
            }
            fn label(&self) -> String {
                "slow".into()
            }
            fn is_live(&self) -> bool {
                true
            }
        }
        let maker = FrameMaker::new(b"tiny", 10, EcLevel::L).unwrap();
        let mut source = Slow(Frames(maker, 0));
        let collected = collect(&mut source, None, DEFAULT_MAX_BYTES, &|_| Ok(()), &mut |_| true).unwrap();
        assert!(matches!(collected.ended, Ended::Complete(_)));
        assert!(collected.seconds >= 0.04, "{}", collected.seconds);
    }

    #[test]
    fn odd_time_limits_do_not_panic() {
        let now = Instant::now();
        for secs in [f64::INFINITY, f64::NAN, -1.0, 1e300, 0.0] {
            assert!(deadline_after(now, secs) >= now);
        }
    }

    struct Reel(std::vec::IntoIter<QrMatrix>);

    impl FrameSource for Reel {
        fn next_frame(&mut self) -> Result<Option<GrayImage>> {
            Ok(self.0.next().map(|qr| to_image(&qr, 3, QUIET)))
        }

        fn label(&self) -> String {
            "reel".into()
        }

        fn is_live(&self) -> bool {
            false
        }
    }

    fn play(reel: Vec<QrMatrix>) -> Collected {
        collect(&mut Reel(reel.into_iter()), None, DEFAULT_MAX_BYTES, &|_| Ok(()), &mut |_| true).unwrap()
    }

    #[test]
    fn a_finished_transfer_counts_even_when_another_code_came_first() {
        let data = payload(4000);
        let mut other = FrameMaker::with_transfer_id(&payload(9000), 20, EcLevel::L, 2).unwrap();
        let mut ours = FrameMaker::with_transfer_id(&data, 20, EcLevel::L, 1).unwrap();
        let mut reel = vec![other.next_qr().unwrap()];
        reel.extend((0..ours.frames_needed() + 1).map(|_| ours.next_qr().unwrap()));
        assert!(reel.len() < SWITCH_AFTER as usize);
        let collected = play(reel);
        assert!(matches!(&collected.ended, Ended::Complete(got) if *got == data));
        assert_eq!(collected.stats.packets_unique, ours.frames_needed());
        assert_eq!(collected.stats.packets_needed, ours.frames_needed());
    }

    #[test]
    fn a_tiny_foreign_code_does_not_stand_in_for_an_unfinished_transfer() {
        let mut ours = FrameMaker::with_transfer_id(&payload(9000), 20, EcLevel::L, 1).unwrap();
        let mut tiny = FrameMaker::with_transfer_id(b"one frame is enough", 20, EcLevel::L, 2).unwrap();
        let reel = vec![ours.next_qr().unwrap(), ours.next_qr().unwrap(), tiny.next_qr().unwrap()];
        let collected = play(reel);
        assert!(matches!(collected.ended, Ended::SourceEnded));
        assert_eq!(collected.stats.packets_unique, 2);
    }

    #[test]
    fn leftovers_of_restarts_and_a_still_picture_do_not_block_the_live_code() {
        let data = payload(20_000);
        let mut receiver = Receiver::new();
        for id in 10..14 {
            let mut stale = FrameMaker::with_transfer_id(&payload(9000), 20, EcLevel::L, id).unwrap();
            for _ in 0..3 {
                receiver.feed_bytes(&stale.next_frame_bytes());
            }
        }
        let still = FrameMaker::with_transfer_id(&payload(9000), 20, EcLevel::L, 2).unwrap().next_frame_bytes();
        let mut ours = FrameMaker::with_transfer_id(&data, 20, EcLevel::L, 1).unwrap();
        let mut result = None;
        for _ in 0..ours.frames_needed() + SWITCH_AFTER as u64 + 5 {
            receiver.feed_bytes(&still);
            if let (_, Some(done)) = receiver.feed_bytes(&ours.next_frame_bytes()) {
                result = Some(done);
                break;
            }
        }
        assert_eq!(result.expect("the live transfer never finished"), data);
    }

    struct Stalls(Duration);

    impl FrameSource for Stalls {
        fn next_frame(&mut self) -> Result<Option<GrayImage>> {
            std::thread::sleep(self.0);
            anyhow::bail!("stream closed")
        }

        fn label(&self) -> String {
            "stalls".into()
        }

        fn is_live(&self) -> bool {
            true
        }
    }

    #[test]
    fn source_that_fails_after_the_deadline_is_a_timeout() {
        let mut slow = Stalls(Duration::from_millis(120));
        let deadline = Instant::now() + Duration::from_millis(30);
        let collected = collect(&mut slow, Some(deadline), DEFAULT_MAX_BYTES, &|_| Ok(()), &mut |_| true).unwrap();
        assert!(matches!(collected.ended, Ended::Timeout));

        let mut broken = Stalls(Duration::ZERO);
        assert!(collect(&mut broken, None, DEFAULT_MAX_BYTES, &|_| Ok(()), &mut |_| true).is_err());
        let later = Instant::now() + Duration::from_secs(60);
        assert!(collect(&mut broken, Some(later), DEFAULT_MAX_BYTES, &|_| Ok(()), &mut |_| true).is_err());
    }

    #[test]
    fn deadline_stops_a_source_that_blocks() {
        use std::sync::mpsc::{Receiver as Inbox, Sender, channel};

        struct Blocks {
            gate: Inbox<()>,
            open: std::sync::Arc<std::sync::Mutex<Option<Sender<()>>>>,
        }

        impl FrameSource for Blocks {
            fn next_frame(&mut self) -> Result<Option<GrayImage>> {
                let _ = self.gate.recv();
                Ok(None)
            }

            fn label(&self) -> String {
                "blocks".into()
            }

            fn is_live(&self) -> bool {
                true
            }

            fn stopper(&self) -> Option<Box<dyn Fn() + Send>> {
                let open = self.open.clone();
                Some(Box::new(move || drop(open.lock().unwrap().take())))
            }
        }

        let (hold, gate) = channel();
        let mut source = Blocks { gate, open: std::sync::Arc::new(std::sync::Mutex::new(Some(hold))) };
        let started = Instant::now();
        let deadline = started + Duration::from_millis(100);
        let collected = collect(&mut source, Some(deadline), DEFAULT_MAX_BYTES, &|_| Ok(()), &mut |_| true).unwrap();
        assert!(matches!(collected.ended, Ended::Timeout));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn transfer_over_the_limit_is_refused_with_a_reason() {
        let data = payload(300_000);
        let mut maker = FrameMaker::new(&data, 20, EcLevel::L).unwrap();
        let mut small = Receiver::with_limit(100_000);
        for _ in 0..5 {
            let (valid, done) = small.feed_bytes(&maker.next_frame_bytes());
            assert!(!valid && done.is_none());
        }
        assert_eq!(small.stats.packets_needed, 0);
        assert!(small.stats.refused.as_deref().unwrap().contains("byte limit"), "{:?}", small.stats.refused);

        let mut roomy = Receiver::with_limit(300_000);
        assert!(roomy.feed_bytes(&maker.next_frame_bytes()).0);
        assert_eq!(roomy.stats.refused, None);
    }

    #[test]
    fn result_line_escapes_names_from_the_sender() {
        let result = RecvResult {
            ok: true,
            state: State::Finished,
            error: None,
            out: "out".into(),
            roots: vec!["evil\x1b[2J\x1b[31mname".into()],
            entries: 1,
            bytes: 1,
            payload_bytes: 1,
            sha256: String::new(),
            stats: RecvStats::default(),
            seconds: 0.0,
            kb_per_s: 0.0,
            source: "test".into(),
            kept: None,
            resend: None,
            files: vec![],
            progress: vec![],
            exit_code: 0,
            in_the_way: false,
        };
        let text = result.render();
        assert!(!text.contains('\x1b'), "{text:?}");
        assert!(text.contains("evil\\u{1b}[2J"), "{text:?}");
    }

    fn listed(sizes: &[usize]) -> Vec<u8> {
        let tar = payload(sizes.iter().sum());
        let mut end = 0;
        let files: Vec<protocol::FileSpan> = sizes
            .iter()
            .enumerate()
            .map(|(index, &size)| {
                end += size as u64;
                protocol::FileSpan { name: format!("file-{index}"), size: size as u64, end }
            })
            .collect();
        protocol::wrap_listed(&tar, sizes.len() as u64, &["docs".to_string()], &files, false).unwrap()
    }

    fn states(receiver: &Receiver) -> Vec<(u64, u64)> {
        receiver.snapshot().files.iter().map(|file| (file.held, file.total)).collect()
    }

    #[test]
    fn each_file_has_its_own_progress() {
        let mut maker = FrameMaker::new(&listed(&[8320, 4160, 8320]), 20, EcLevel::L).unwrap();
        let mut receiver = Receiver::new();
        for _ in 0..13 {
            receiver.feed_bytes(&maker.next_frame_bytes());
        }
        let halfway = states(&receiver);
        assert_eq!(halfway[0].0, halfway[0].1);
        assert!(halfway[1].0 > 0 && halfway[1].0 < halfway[1].1, "{halfway:?}");
        assert_eq!(halfway[2].0, 0);
        while receiver.feed_bytes(&maker.next_frame_bytes()).1.is_none() {}
        assert!(states(&receiver).iter().all(|(held, total)| held == total));
        assert!(receiver.snapshot().complete);
    }

    #[test]
    fn offsets_from_the_sender_are_clamped() {
        let ends = [u64::MAX, 5, 0, u64::MAX - 1];
        let files: Vec<_> = ends.map(|end| protocol::FileSpan { name: "x".into(), size: u64::MAX, end }).to_vec();
        let mut sent = protocol::wrap_listed(b"abc", 1, &[], &files, false).unwrap();
        sent.extend(payload(5000));
        let mut maker = FrameMaker::new(&sent, 20, EcLevel::L).unwrap();
        let mut receiver = Receiver::new();
        receiver.feed_bytes(&maker.next_frame_bytes());
        let total = maker.frames_needed();
        assert!(states(&receiver).iter().all(|&(held, all)| held <= all && all <= total));
    }

    fn half_received(folder: &Path, maker: &mut FrameMaker) -> u64 {
        let mut receiver = Receiver::new().keeping_packets_in(Some(folder.to_path_buf()));
        for _ in 0..maker.frames_needed() / 2 {
            assert!(receiver.feed_bytes(&maker.next_frame_bytes()).0);
        }
        assert_eq!(receiver.take_notes(), Vec::<String>::new());
        receiver.stats.packets_unique
    }

    #[test]
    fn a_new_receiver_continues_where_the_last_one_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let data = payload(30_000);
        let mut maker = FrameMaker::new(&data, 20, EcLevel::L).unwrap();
        let had = half_received(dir.path(), &mut maker);
        let mut receiver = Receiver::new().keeping_packets_in(Some(dir.path().to_path_buf()));
        let mut result = None;
        for fed in 1..=maker.frames_needed() - had {
            if let (_, Some(done)) = receiver.feed_bytes(&maker.next_frame_bytes()) {
                assert_eq!(fed, maker.frames_needed() - had);
                result = Some(done);
            }
        }
        assert_eq!(result.unwrap(), data);
        assert_eq!(receiver.stats.packets_resumed, had);
        assert!(receiver.take_notes()[0].contains("continuing an earlier transfer"));
        receiver.forget_kept();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn damaged_kept_packets_are_collected_again() {
        let dir = tempfile::tempdir().unwrap();
        let data = payload(30_000);
        let mut maker = FrameMaker::new(&data, 20, EcLevel::L).unwrap();
        let had = half_received(dir.path(), &mut maker);
        let path = std::fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap().path();
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[100] ^= 1;
        std::fs::write(&path, bytes).unwrap();

        let mut fresh = FrameMaker::new(&data, 20, EcLevel::L).unwrap();
        let mut receiver = Receiver::new().keeping_packets_in(Some(dir.path().to_path_buf()));
        let result = (0..fresh.frames_needed() + 2).find_map(|_| receiver.feed_bytes(&fresh.next_frame_bytes()).1);
        assert_eq!(result.unwrap(), data);
        assert_eq!(receiver.stats.packets_resumed, had - 1);
    }

    #[test]
    fn the_resend_code_covers_exactly_what_is_missing() {
        let work = tempfile::TempDir::new().unwrap();
        let data = listed(&[20_000, 20_000, 20_000]);
        let mut maker = FrameMaker::new(&data, 20, EcLevel::L).unwrap();
        let mut receiver = Receiver::new();
        assert!(receiver.resend_code().is_none());
        receiver.feed_bytes(&maker.next_frame_bytes());
        receiver.feed_bytes(&maker.next_frame_bytes());
        assert!(receiver.resend_code().is_none(), "without kept packets a partial resend cannot finish");

        let mut receiver = Receiver::new().keeping_packets_in(Some(work.path().to_path_buf()));
        for _ in 0..10 {
            receiver.feed_bytes(&maker.next_frame_bytes());
        }
        let code = receiver.resend_code().unwrap();
        assert_eq!(code.transfer_id, protocol::transfer_id(&data));
        assert_eq!((code.symbol_size, code.next_repair), (832, 0));
        assert_eq!(code.missing as u64, maker.frames_needed() - 10);
    }

    #[test]
    fn a_single_stray_code_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut stray = FrameMaker::new(&payload(9000), 20, EcLevel::L).unwrap();
        let mut receiver = Receiver::new().keeping_packets_in(Some(dir.path().to_path_buf()));
        let still = stray.next_frame_bytes();
        (0..5).for_each(|_| drop(receiver.feed_bytes(&still)));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    struct Live(std::vec::IntoIter<QrMatrix>);

    impl FrameSource for Live {
        fn next_frame(&mut self) -> Result<Option<GrayImage>> {
            Ok(self.0.next().map(|qr| to_image(&qr, 3, QUIET)))
        }

        fn label(&self) -> String {
            "live".into()
        }

        fn is_live(&self) -> bool {
            true
        }
    }

    fn receive_live(out: &Path, resume: bool, transfers: &[&[u8]]) -> RecvResult {
        let mut reel = Vec::new();
        for data in transfers {
            let mut maker = FrameMaker::with_transfer_id(data, 20, EcLevel::L, 1).unwrap();
            reel.extend((0..maker.frames_needed()).map(|_| maker.next_qr().unwrap()));
        }
        let opts = RecvOpts {
            out: out.to_path_buf(),
            source: Some(SourceSpec::Camera(0)),
            timeout: None,
            json: true,
            max_bytes: DEFAULT_MAX_BYTES,
            force: false,
            resume,
            picture: None,
        };
        let mut receiver = Receiver::new().keeping_packets_in(resume.then(|| out.to_path_buf()));
        receive(&opts, &mut Live(reel.into_iter()), None, &Controls::default(), &mut receiver, &mut None, &|why| why).unwrap()
    }

    #[test]
    fn a_damaged_transfer_is_collected_again_up_to_a_limit() {
        let packed = bundle::pack_bytes("notes.bin", &payload(5000)).unwrap();
        let good = protocol::wrap_listed(&packed.tar, 1, &packed.roots, &packed.files, false).unwrap();
        let mut bad = good.clone();
        let middle = bad.len() / 2;
        bad[middle] ^= 1;

        for resume in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let out = dir.path().join("out");
            let result = receive_live(&out, resume, &[&bad, &bad, &good]);
            assert!(result.ok, "{:?}", result.error);
            assert_eq!(std::fs::read(out.join("notes.bin")).unwrap(), payload(5000));
            assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1);

            let out = dir.path().join("never");
            let result = receive_live(&out, resume, &[&bad, &bad, &bad, &good]);
            assert!(result.error.unwrap().contains("SHA-256 mismatch"));
            assert_eq!(result.exit_code, 1);
            assert!(!out.exists());
        }
    }

    #[test]
    fn a_paused_camera_is_ignored_and_a_stop_ends_the_transfer() {
        let data = payload(5000);
        let mut maker = FrameMaker::new(&data, 20, EcLevel::L).unwrap();
        let reel: Vec<QrMatrix> = (0..6).map(|_| maker.next_qr().unwrap()).collect();
        let controls = Controls::default();
        let mut receiver = Receiver::new();
        let ended = collect_into(&mut receiver, &mut Live(reel.into_iter()), None, &controls, &|_| Ok(()), &mut |receiver| {
            if receiver.stats.frames_seen == 2 {
                controls.toggle_pause();
            }
            true
        });
        assert!(matches!(ended.unwrap().ended, Ended::SourceEnded));
        assert_eq!(receiver.stats.frames_seen, 2, "frames that pass during a pause do not count");

        let controls = Controls::default();
        let mut receiver = Receiver::new();
        let mut frames = Frames(FrameMaker::new(&data, 20, EcLevel::L).unwrap(), 100);
        let ended = collect_into(&mut receiver, &mut frames, None, &controls, &|_| Ok(()), &mut |receiver| {
            if receiver.stats.frames_seen == 3 {
                controls.stop();
            }
            true
        });
        assert!(matches!(ended.unwrap().ended, Ended::Stopped));
        assert_eq!(receiver.stats.packets_unique, 3);
    }

    #[test]
    fn a_refused_transfer_is_not_collected_again() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.bin"), "mine").unwrap();
        let packed = bundle::pack_bytes("notes.bin", &payload(5000)).unwrap();
        let good = protocol::wrap_listed(&packed.tar, 1, &packed.roots, &packed.files, false).unwrap();
        let result = receive_live(dir.path(), true, &[&good, &good]);
        assert!(result.error.unwrap().contains("already exists"));
        assert_eq!(result.stats.packets_unique, 2);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
