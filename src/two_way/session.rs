use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::bundle::{self, printable};
use crate::control::State;
use crate::inbox::Inbox;
use crate::link::{Counts, Event, FileStatus, Flow, Link, Progress, SILENCE, Sight, Summary, part_of};
use crate::log::{Log, Mark, Pace, Speed};
use crate::offer::{List, Listed, Offer, Picks, Standing, compare, standing};
use crate::protocol::{self, Code, DATA_OVERHEAD, DataFrame, Facts, LINK_VERSION, MAGIC, OTI_LEN, Object, classify};
use crate::resume::{self, PacketFile};
use crate::send::human_bytes;

const SPARE_RECORDS: u64 = 1024;
const MOST_NOTES: usize = 50;
const PROGRESS_EVERY: Duration = Duration::from_secs(5);
const STALLED_AFTER: Duration = Duration::from_secs(10);
const MOST_NAMES: usize = 3;
const KEPT_PREFIX: &str = ".qrx-resume-";

pub struct Settings {
    pub own: u32,
    pub out: PathBuf,
    pub symbol_size: u16,
    pub max_bytes: u64,
    pub accept_new: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Pane {
    pub entries: Vec<Listed>,
    pub statuses: Vec<FileStatus>,
    pub flow: Flow,
    pub is_over: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub done: usize,
    pub same: usize,
    pub refused: usize,
    pub changed: usize,
    pub failed: usize,
    pub unfinished: usize,
}

impl Totals {
    pub fn is_complete(&self) -> bool {
        self.changed + self.failed + self.unfinished == 0
    }
}

impl Pane {
    fn new(entries: &[Listed]) -> Pane {
        Pane {
            entries: entries.to_vec(),
            statuses: vec![FileStatus::Offered; entries.len()],
            flow: Flow::default(),
            is_over: false,
        }
    }

    pub fn count(&self, status: FileStatus) -> usize {
        self.statuses.iter().filter(|&&found| found == status).count()
    }

    fn bytes(&self, wanted: &[FileStatus]) -> u64 {
        self.entries.iter().zip(&self.statuses).filter(|(_, status)| wanted.contains(status)).map(|(listed, _)| listed.size()).sum()
    }

    pub fn moved_bytes(&self) -> u64 {
        self.bytes(&[FileStatus::Done]) + part_of(self.bytes(&[FileStatus::Moving]), self.flow.held, self.flow.needed)
    }

    pub fn wanted_bytes(&self) -> u64 {
        let skipped = self.bytes(&[FileStatus::Same, FileStatus::Refused]);
        self.entries.iter().map(Listed::size).sum::<u64>() - skipped
    }

    pub fn wanted_files(&self) -> usize {
        self.entries.len() - self.count(FileStatus::Same) - self.count(FileStatus::Refused)
    }

    pub fn percent(&self) -> u64 {
        if self.is_over && self.totals().is_complete() {
            return 100;
        }
        let (part, whole) = match self.wanted_bytes() {
            0 => (self.count(FileStatus::Done) as u64, self.wanted_files() as u64),
            whole => (self.moved_bytes(), whole),
        };
        (100 * part).checked_div(whole).unwrap_or(0)
    }

    pub fn totals(&self) -> Totals {
        Totals {
            done: self.count(FileStatus::Done),
            same: self.count(FileStatus::Same),
            refused: self.count(FileStatus::Refused),
            changed: self.count(FileStatus::Changed),
            failed: self.count(FileStatus::Failed),
            unfinished: self.count(FileStatus::Unfinished),
        }
    }

    pub fn names(&self, status: FileStatus) -> Vec<String> {
        let found = self.entries.iter().zip(&self.statuses).filter(|(_, other)| **other == status);
        found.map(|(listed, _)| listed.path.clone()).collect()
    }

    pub fn waits_for_choice(&self) -> bool {
        !self.is_over && !self.statuses.is_empty() && self.count(FileStatus::Offered) == self.statuses.len()
    }

    pub fn entry_count(&self) -> String {
        entry_count(self.entries.len())
    }

    fn end(&mut self) {
        for open in self.statuses.iter_mut().filter(|status| is_open(**status)) {
            *open = FileStatus::Unfinished;
        }
        self.is_over = true;
    }
}

fn entry_count(count: usize) -> String {
    if count == 1 { "1 entry".to_string() } else { format!("{count} entries") }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Idle,
    List,
    Choice,
    Files,
}

struct Way {
    arrow: &'static str,
    words: [&'static str; 3],
    stage: Stage,
    is_over: bool,
    told: Picks,
    pace: Pace,
    speed: Option<Speed>,
    moved: u64,
    moved_at: Duration,
    is_stalled: bool,
    next_line: Duration,
}

impl Way {
    fn new(arrow: &'static str, words: [&'static str; 3]) -> Way {
        Way {
            arrow,
            words,
            stage: Stage::Idle,
            is_over: true,
            told: Picks::new(),
            pace: Pace::default(),
            speed: None,
            moved: 0,
            moved_at: Duration::ZERO,
            is_stalled: false,
            next_line: Duration::ZERO,
        }
    }

    fn begin(&mut self) {
        self.is_over = false;
        self.told.clear();
    }

    fn tell_files(&mut self, pane: &Pane, now: Duration, log: &mut Log) {
        let done = (0u32..).zip(&pane.statuses).filter(|(_, status)| **status == FileStatus::Done).map(|(index, _)| index);
        let new: Vec<&Listed> = done.filter(|&index| self.told.insert(index)).map(|index| &pane.entries[index as usize]).collect();
        let (arrow, word) = (self.arrow, self.words[0]);
        if new.len() > MOST_NAMES {
            let bytes = new.iter().map(|listed| listed.size()).sum();
            log.tell(now, Mark::Good, format!("{arrow} {word} {}, {}", entry_count(new.len()), human_bytes(bytes)));
            return;
        }
        for listed in new {
            log.tell(now, Mark::Good, format!("{arrow} {word} {} ({})", printable(&listed.path), human_bytes(listed.size())));
        }
    }

    fn tell_end(&mut self, pane: &Pane, now: Duration, log: &mut Log) {
        if std::mem::replace(&mut self.is_over, pane.is_over) || !pane.is_over {
            return;
        }
        let totals = pane.totals();
        let mut text = format!("{} finished: {} {}", self.arrow, self.words[0], totals.done);
        let left = totals.changed + totals.failed + totals.unfinished;
        for (count, word) in [(totals.same, self.words[1]), (totals.refused, self.words[2]), (left, "not finished")] {
            if count > 0 {
                text += &format!(", {word} {count}");
            }
        }
        log.tell(now, if totals.is_complete() { Mark::Good } else { Mark::Bad }, text);
    }

    fn tell_progress(&mut self, moved: Option<(u64, u64)>, files: Option<(usize, usize)>, now: Duration, log: &mut Log) {
        let Some((moved, whole)) = moved else {
            self.pace.stop();
            (self.speed, self.moved_at, self.is_stalled, self.next_line) = (None, now, false, now + PROGRESS_EVERY);
            return;
        };
        self.speed = self.pace.speed(now, moved, whole);
        if moved != self.moved {
            (self.moved, self.moved_at, self.is_stalled) = (moved, now, false);
        }
        if !self.is_stalled && now - self.moved_at >= STALLED_AFTER {
            self.is_stalled = true;
            let text = format!("{} nothing new for {} s: move the laptops, or change the brightness", self.arrow, STALLED_AFTER.as_secs());
            log.tell(now, Mark::Warn, text);
        }
        if now < self.next_line || self.is_stalled {
            return;
        }
        self.next_line = now + PROGRESS_EVERY;
        let percent = (100 * moved).checked_div(whole).unwrap_or(0);
        let what = if files.is_some() { "" } else { "list " };
        let mut text = format!("{} {what}{percent}%  {}/{}", self.arrow, human_bytes(moved), human_bytes(whole));
        if let Some((done, wanted)) = files {
            text += &format!("  {done}/{wanted} entries");
        }
        if let Some(speed) = self.speed {
            text += &format!("  {}/s  {} left", human_bytes(speed.bytes_per_second as u64), speed.left());
        }
        log.tell(now, Mark::Busy, text);
    }
}

fn is_open(status: FileStatus) -> bool {
    matches!(status, FileStatus::Offered | FileStatus::Waiting | FileStatus::Moving)
}

pub struct Asking {
    pub list: List,
    pub standings: Vec<Standing>,
}

struct Choice {
    entries: Vec<Listed>,
    want: Picks,
    replace: Picks,
}

struct Kept {
    object: u32,
    oti: [u8; OTI_LEN],
    file: Option<PacketFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Linked,
    NotSeen,
    OnlySystem,
    OnlyData,
    Unclear,
    OtherVersion,
    Mirror,
    Foreign,
    Nothing,
}

#[derive(Default)]
struct Recent {
    counts: Counts,
    other_session: Option<Duration>,
    other_version: Option<Duration>,
    unclear: Option<Duration>,
    own: Option<Duration>,
    foreign: Option<Duration>,
}

impl Recent {
    fn note(&mut self, now: Duration, counts: Counts, is_unclear: bool) {
        let before = std::mem::replace(&mut self.counts, counts);
        for (last, grew) in [
            (&mut self.other_session, counts.other_session > before.other_session),
            (&mut self.other_version, counts.other_version > before.other_version),
            (&mut self.unclear, is_unclear || counts.damaged > before.damaged),
            (&mut self.own, counts.own > before.own),
            (&mut self.foreign, counts.foreign > before.foreign),
        ] {
            if grew {
                *last = Some(now);
            }
        }
    }
}

pub struct Session {
    link: Link,
    out: PathBuf,
    max_bytes: u64,
    accept_new: bool,
    now: Duration,
    offer: Option<Offer>,
    changed: Picks,
    inbox: Option<Inbox>,
    asking: Option<Asking>,
    choice: Option<Choice>,
    kept: Option<Kept>,
    sending: Option<Pane>,
    receiving: Option<Pane>,
    notes: Vec<String>,
    error: Option<String>,
    recent: Recent,
    shown: Vec<Vec<u8>>,
    has_ended_one: bool,
    stopped_here: bool,
    left_early: bool,
    peer_is_gone: bool,
    was_linked: bool,
    log: Log,
    outward: Way,
    inward: Way,
    told_link: bool,
    told_pause: bool,
}

impl Session {
    pub fn new(settings: Settings) -> Session {
        let mut link = Link::new(settings.own, settings.symbol_size, settings.max_bytes);
        link.keep_packets();
        Session {
            link,
            out: settings.out,
            max_bytes: settings.max_bytes,
            accept_new: settings.accept_new,
            now: Duration::ZERO,
            offer: None,
            changed: Picks::new(),
            inbox: None,
            asking: None,
            choice: None,
            kept: None,
            sending: None,
            receiving: None,
            notes: Vec::new(),
            error: None,
            recent: Recent::default(),
            shown: Vec::new(),
            has_ended_one: false,
            stopped_here: false,
            left_early: false,
            peer_is_gone: false,
            was_linked: false,
            log: Log::default(),
            outward: Way::new("↑", ["sent", "already there", "not wanted"]),
            inward: Way::new("↓", ["saved", "already here", "not chosen"]),
            told_link: false,
            told_pause: false,
        }
    }

    pub fn offer(&mut self, offer: Offer) -> Result<()> {
        self.link.offer(&offer.list)?;
        self.error = None;
        self.changed.clear();
        self.sending = Some(Pane::new(&offer.list.entries));
        self.outward.begin();
        for path in &offer.skipped {
            self.note(format!("{path} is not a file, folder or link, so it is not sent"));
        }
        self.offer = Some(offer);
        Ok(())
    }

    pub fn can_offer(&self) -> bool {
        self.link.outgoing_files().is_none()
    }

    pub fn out(&self) -> &Path {
        &self.out
    }

    pub fn save_into(&mut self, out: PathBuf) -> Result<()> {
        if self.link.incoming_files().is_some() {
            bail!("a transfer into {} is not finished", self.out.display());
        }
        self.out = out;
        Ok(())
    }

    pub fn tick(&mut self, now: Duration) {
        self.now = self.now.max(now);
        self.link.tick(now);
    }

    pub fn read(&mut self, codes: &[Vec<u8>], is_unclear: bool, now: Duration) -> Result<()> {
        self.tick(now);
        for code in codes {
            self.link.read(code, now)?;
            self.keep_packets()?;
        }
        self.recent.note(self.now, self.link.counts(), is_unclear);
        self.work()
    }

    pub fn work(&mut self) -> Result<()> {
        while let Some(event) = self.link.next_event() {
            self.handle(event)?;
        }
        self.refresh();
        self.was_linked |= self.is_linked();
        self.follow();
        Ok(())
    }

    fn handle(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Linked => self.peer_is_gone = false,
            Event::Offered(list) => self.consider(list)?,
            Event::Pack(picks) => {
                let Some(offer) = &self.offer else { return Ok(()) };
                let batch = offer.pack(&picks)?;
                let changed: Vec<(u32, String)> = picks
                    .iter()
                    .filter_map(|&index| Some((index, offer.list.entries.get(index as usize)?.path.clone())))
                    .filter(|(_, path)| batch.changed.contains(path))
                    .collect();
                for (index, path) in changed {
                    if self.changed.insert(index) {
                        self.note(format!("{} changed after the list was made; send it again", printable(&path)));
                    }
                }
                self.link.packed(&batch.payload)?;
            }
            Event::Save { object, payload } => self.save(object, &payload)?,
            Event::Sent(summary) => {
                let changed = std::mem::take(&mut self.changed);
                if let Some(pane) = &mut self.sending {
                    finish(pane, &summary);
                    for index in changed.intersection(&summary.failed) {
                        pane.statuses[*index as usize] = FileStatus::Changed;
                    }
                }
                self.has_ended_one = true;
            }
            Event::Received(summary) => {
                if let Some(pane) = &mut self.receiving {
                    finish(pane, &summary);
                }
                self.close_inbox();
                self.asking = None;
                self.choice = None;
                if summary.failed.is_empty() {
                    self.forget_packets();
                }
                self.has_ended_one = true;
            }
            Event::Interrupted => {
                self.close_inbox();
                self.asking = None;
                self.kept = None;
                if let Some(pane) = &mut self.receiving {
                    pane.end();
                }
            }
            Event::ListRefused(reason) => {
                self.has_ended_one = true;
                self.fail(format!("the list was refused: {}", printable(&reason)));
            }
            Event::PeerLeft(_) => {
                self.peer_is_gone = true;
                self.tell(Mark::Warn, "the other side left");
                self.left_early |= self.link.state() == State::Stopped && !self.stopped_here;
            }
        }
        Ok(())
    }

    fn consider(&mut self, list: List) -> Result<()> {
        self.receiving = Some(Pane::new(&list.entries));
        self.inward.begin();
        self.error = None;
        if let Err(error) = bundle::check_writable(&self.out) {
            self.fail(format!("{error:#}"));
            self.asking = Some(Asking { standings: vec![Standing::Blocked; list.entries.len()], list });
            return self.answer(Picks::new(), Picks::new());
        }
        let standings = compare(&list, &self.out);
        let new = standing(&standings, Standing::New);
        let different = standing(&standings, Standing::Different);
        let before = self.choice.take().filter(|choice| choice.entries == list.entries);
        let is_known = standings.iter().all(|&standing| standing == Standing::Same);
        self.asking = Some(Asking { list, standings });
        if let Some(choice) = before {
            let replace: Picks = choice.replace.intersection(&different).copied().collect();
            let want = choice.want.intersection(&new).chain(&replace).copied().collect();
            return self.answer(want, replace);
        }
        if self.accept_new || is_known {
            if !different.is_empty() {
                self.note(format!("{} different files are here already and were kept; qrx --ask can replace them", different.len()));
            }
            return self.answer(new, Picks::new());
        }
        Ok(())
    }

    pub fn asking(&self) -> Option<&Asking> {
        self.asking.as_ref()
    }

    pub fn answer(&mut self, want: Picks, replace: Picks) -> Result<()> {
        let Some(Asking { list, standings }) = self.asking.take() else { return Ok(()) };
        self.choice = Some(Choice { entries: list.entries.clone(), want: want.clone(), replace: replace.clone() });
        self.inbox = Some(Inbox::new(&self.out, list, want.clone(), replace, self.max_bytes));
        self.link.accept(want, standing(&standings, Standing::Same))?;
        self.work()
    }

    fn save(&mut self, object: Object, payload: &[u8]) -> Result<()> {
        let Some(inbox) = &mut self.inbox else { return self.link.saved(object, None) };
        let saved = inbox.save(payload);
        if let Some(file) = self.kept.take().and_then(|kept| kept.file) {
            let _ = file.remove();
        }
        match saved {
            Ok(saved) => {
                for problem in saved.problems {
                    self.note(problem);
                }
                self.link.saved(object, Some(&saved.saved))
            }
            Err(error) => {
                self.note(format!("a batch was not saved: {error:#}"));
                self.link.saved(object, None)
            }
        }
    }

    fn close_inbox(&mut self) {
        for problem in self.inbox.take().map(Inbox::finish).unwrap_or_default() {
            self.note(problem);
        }
    }

    fn keep_packets(&mut self) -> Result<()> {
        for frame in self.link.take_fresh_packets() {
            if self.kept.as_ref().is_none_or(|kept| kept.object != frame.object.id || kept.oti != frame.oti) {
                self.open_kept(&frame)?;
            }
            let Some(Kept { file: Some(file), .. }) = &mut self.kept else { continue };
            if let Err(error) = file.append(&frame.encode()) {
                self.note(format!("going on without keeping packets: {error}"));
                self.kept = self.kept.take().map(|kept| Kept { file: None, ..kept });
            }
        }
        Ok(())
    }

    fn open_kept(&mut self, frame: &DataFrame) -> Result<()> {
        let path = self.out.join(resume::file_name(frame.object.id, &frame.oti));
        let frame_len = DATA_OVERHEAD - protocol::PACKET_ID_LEN + frame.packet.len();
        let most = SPARE_RECORDS + 2 * self.link.receiving().map_or(0, |flow| flow.needed as u64);
        let mut packets = Vec::new();
        let opened = PacketFile::open(&path, frame_len, most).and_then(|file| match file {
            Some(mut file) => {
                file.read_frames(&mut |bytes| {
                    if let Code::Data(old) = classify(bytes, 0)
                        && (old.object.id, old.oti) == (frame.object.id, frame.oti)
                    {
                        packets.push(DataFrame { object: frame.object, ..old });
                    }
                })
                .context("cannot read the kept packets")?;
                Ok(file)
            }
            None => PacketFile::create(&path, frame_len, most),
        });
        let file = match opened {
            Ok(file) => Some(file),
            Err(error) => {
                self.note(format!("going on without keeping packets: {error:#}"));
                None
            }
        };
        self.kept = Some(Kept { object: frame.object.id, oti: frame.oti, file });
        self.link.restore(packets)
    }

    fn forget_packets(&mut self) {
        self.kept = None;
        let Ok(children) = fs::read_dir(&self.out) else { return };
        for path in children.filter_map(|child| child.ok().map(|child| child.path())) {
            let is_kept = path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(KEPT_PREFIX));
            if is_kept
                && let Ok(Some(mut file)) = PacketFile::open(&path, 1, 0)
                && (protocol::FIRST_LINK_VERSION..=LINK_VERSION).any(|version| file.starts_with(MAGIC | version))
            {
                let _ = file.remove();
            }
        }
    }

    fn refresh(&mut self) {
        if let Some(pane) = self.sending.as_mut().filter(|pane| !pane.is_over) {
            match self.link.outgoing_files() {
                Some(statuses) => {
                    pane.statuses = statuses;
                    pane.flow = self.link.sending().unwrap_or_default();
                }
                None => pane.end(),
            }
        }
        if let (Some(pane), Some(statuses)) = (&mut self.receiving, self.link.incoming_files()) {
            pane.statuses = statuses;
            pane.flow = self.link.receiving().unwrap_or_default();
        }
    }

    pub fn tell(&mut self, mark: Mark, text: impl Into<String>) {
        self.log.tell(self.now, mark, text);
    }

    pub fn log(&self) -> &Log {
        &self.log
    }

    pub fn list_out(&self) -> Option<Flow> {
        self.link.list_out().filter(|_| self.is_linked())
    }

    pub fn list_in(&self) -> Option<Flow> {
        self.link.list_in().filter(|_| self.is_linked())
    }

    pub fn waits_for_the_other_choice(&self) -> bool {
        self.outward.stage == Stage::Choice
    }

    pub fn speed(&self) -> Option<Speed> {
        let speeds = || [self.outward.speed, self.inward.speed].into_iter().flatten();
        speeds().reduce(|a, b| Speed {
            bytes_per_second: a.bytes_per_second + b.bytes_per_second,
            seconds_left: a.seconds_left.max(b.seconds_left),
        })
    }

    fn outward_stage(&self) -> Stage {
        match self.sending.as_ref().filter(|pane| !pane.is_over) {
            Some(pane) if !pane.waits_for_choice() => Stage::Files,
            Some(_) if self.was_linked => if self.link.list_out().is_some() { Stage::List } else { Stage::Choice },
            _ => Stage::Idle,
        }
    }

    fn inward_stage(&self) -> Stage {
        match self.receiving.as_ref().filter(|pane| !pane.is_over) {
            _ if self.link.list_in().is_some() => Stage::List,
            Some(_) if self.asking.is_some() => Stage::Choice,
            Some(_) => Stage::Files,
            None => Stage::Idle,
        }
    }

    fn follow(&mut self) {
        let (now, is_linked) = (self.now, self.is_linked());
        if std::mem::replace(&mut self.told_link, is_linked) != is_linked && !self.peer_is_gone {
            match is_linked {
                true => self.tell(Mark::Good, "connected"),
                false => self.tell(Mark::Bad, "connection lost, trying again"),
            }
        }
        let is_paused = self.link.is_paused();
        if std::mem::replace(&mut self.told_pause, is_paused) != is_paused {
            self.tell(Mark::Warn, if is_paused { "paused" } else { "continues" });
        }
        self.tell_outward_stage();
        self.tell_inward_stage();
        let lists = [self.link.list_out(), self.link.list_in()];
        let ways = [(&mut self.outward, &self.sending), (&mut self.inward, &self.receiving)];
        for ((way, pane), list) in ways.into_iter().zip(lists) {
            let open = pane.as_ref().filter(|_| way.stage == Stage::Files);
            let moved = match way.stage {
                Stage::List => list.map(|flow| (flow.bytes, flow.all_bytes)),
                Stage::Files => open.map(|pane| (pane.moved_bytes(), pane.wanted_bytes())),
                Stage::Idle | Stage::Choice => None,
            };
            let files = open.map(|pane| (pane.count(FileStatus::Done), pane.wanted_files()));
            way.tell_progress(moved.filter(|_| is_linked && !is_paused), files, now, &mut self.log);
            if let Some(pane) = pane {
                way.tell_files(pane, now, &mut self.log);
                way.tell_end(pane, now, &mut self.log);
            }
        }
    }

    fn tell_outward_stage(&mut self) {
        let stage = self.outward_stage();
        let before = std::mem::replace(&mut self.outward.stage, stage);
        if before == stage {
            return;
        }
        match stage {
            Stage::List => {
                let size = self.link.list_out().map_or(0, |flow| flow.all_bytes);
                self.tell(Mark::Info, format!("↑ sending the file list, {}", human_bytes(size)));
            }
            Stage::Choice => self.tell(Mark::Info, "↑ the other side has the list"),
            Stage::Files => self.tell_start("↑ sending", self.sending.as_ref().map(start_text)),
            Stage::Idle => {}
        }
    }

    fn tell_inward_stage(&mut self) {
        let stage = self.inward_stage();
        let before = std::mem::replace(&mut self.inward.stage, stage);
        if before == stage {
            return;
        }
        match stage {
            Stage::List => self.tell(Mark::Info, "↓ reading the file list"),
            Stage::Choice => self.tell(Mark::Warn, "↓ choose the files, then press enter"),
            Stage::Files => self.tell_start("↓ receiving", self.receiving.as_ref().map(start_text)),
            Stage::Idle => {}
        }
    }

    fn tell_start(&mut self, verb: &str, what: Option<String>) {
        self.tell(Mark::Info, format!("{verb} {}", what.unwrap_or_default()));
    }

    pub fn note(&mut self, text: String) {
        if self.notes.len() < MOST_NOTES && self.notes.last() != Some(&text) {
            self.tell(Mark::Warn, text.clone());
            self.notes.push(text);
        }
    }

    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    pub fn fail(&mut self, error: String) {
        self.tell(Mark::Bad, error.clone());
        self.error = Some(error);
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn sending(&self) -> Option<&Pane> {
        self.sending.as_ref()
    }

    pub fn receiving(&self) -> Option<&Pane> {
        self.receiving.as_ref()
    }

    pub fn sight(&self) -> Sight {
        self.link.sight()
    }

    pub fn is_linked(&self) -> bool {
        let sight = self.sight();
        sight.reads_system && sight.is_seen
    }

    pub fn was_linked(&self) -> bool {
        self.was_linked
    }

    pub fn counts(&self) -> Counts {
        self.link.counts()
    }

    pub fn set_facts(&mut self, facts: Facts) {
        self.link.set_facts(facts);
    }

    pub fn peer_facts(&self) -> Option<Facts> {
        self.link.peer_facts()
    }

    pub fn peer_data_codes_read(&self) -> Option<u32> {
        self.link.peer_data_codes_read()
    }

    pub fn is_busy(&self) -> bool {
        self.link.is_busy()
    }

    pub fn peer_is_gone(&self) -> bool {
        self.peer_is_gone
    }

    pub fn look(&self) -> Look {
        let is_recent = |at: Option<Duration>| at.is_some_and(|at| self.now - at < SILENCE);
        let (sight, recent) = (self.sight(), &self.recent);
        match sight {
            Sight { reads_system: true, is_seen: false, .. } => Look::NotSeen,
            Sight { reads_system: true, reads_data: true, .. } => Look::Linked,
            Sight { reads_system: true, .. } => Look::OnlySystem,
            _ if is_recent(recent.other_session) => Look::OnlyData,
            _ if is_recent(recent.unclear) => Look::Unclear,
            _ if is_recent(recent.other_version) => Look::OtherVersion,
            _ if is_recent(recent.own) => Look::Mirror,
            _ if is_recent(recent.foreign) => Look::Foreign,
            _ => Look::Nothing,
        }
    }

    pub fn has_failed(&self) -> bool {
        let lost = |pane: &Option<Pane>| pane.as_ref().is_some_and(|pane| pane.is_over && !pane.totals().is_complete());
        self.error.is_some() || lost(&self.sending) || lost(&self.receiving)
    }

    pub fn state(&self) -> State {
        match self.link.state() {
            State::NotStarted | State::Finished if self.has_failed() => State::Error,
            state => state,
        }
    }

    pub fn is_settled(&self) -> bool {
        self.has_ended_one && !self.link.is_busy() && !self.link.peer_is_busy()
    }

    pub fn toggle_pause(&mut self) {
        self.link.toggle_pause();
    }

    pub fn leave(&mut self) {
        self.stopped_here |= self.link.is_busy();
        self.link.leave();
    }

    pub fn lose_peer(&mut self) {
        self.left_early |= self.link.is_busy();
        self.link.leave();
        for pane in [&mut self.sending, &mut self.receiving].into_iter().flatten() {
            pane.end();
        }
    }

    pub fn is_leaving(&self) -> bool {
        self.link.is_leaving()
    }

    pub fn may_leave(&self) -> bool {
        self.link.may_leave()
    }

    pub fn close(&mut self) {
        self.close_inbox();
        self.kept = None;
    }

    pub fn exit_code(&self) -> u8 {
        if self.stopped_here {
            130
        } else if self.left_early {
            2
        } else {
            u8::from(self.has_failed())
        }
    }

    pub fn codes(&mut self) -> (Option<Vec<u8>>, Vec<u8>) {
        let (mut data, system) = self.many_codes(1);
        (data.pop(), system)
    }

    pub fn many_codes(&mut self, most: usize) -> (Vec<Vec<u8>>, Vec<u8>) {
        let codes = self.link.data_codes(most);
        if !codes.is_empty() {
            self.shown = codes;
        }
        (self.shown.clone(), self.link.system_code())
    }

    pub fn progress(&self) -> Option<Progress> {
        self.link.progress()
    }

    pub fn has_files_to_send(&self) -> bool {
        self.sending.as_ref().is_some_and(|pane| !pane.is_over)
    }
}

fn start_text(pane: &Pane) -> String {
    let same = pane.count(FileStatus::Same);
    let known = if same > 0 { format!(", {same} are there already") } else { String::new() };
    format!("{}, {}{known}", entry_count(pane.wanted_files()), human_bytes(pane.wanted_bytes()))
}

fn finish(pane: &mut Pane, summary: &Summary) {
    pane.statuses = summary.statuses(pane.entries.len());
    pane.is_over = true;
}
