use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::bundle::{self, printable};
use crate::control::State;
use crate::inbox::Inbox;
use crate::link::{Counts, Event, FileStatus, Flow, Link, SILENCE, Sight, Summary};
use crate::offer::{List, Listed, Offer, Picks, Standing, compare, standing};
use crate::protocol::{self, Code, DATA_CODE, DATA_OVERHEAD, DataFrame, OTI_LEN, Object, classify};
use crate::resume::{self, PacketFile};

const SPARE_RECORDS: u64 = 1024;
const MOST_NOTES: usize = 50;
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
        let moving = self.bytes(&[FileStatus::Moving]);
        let part = (moving * self.flow.held.min(self.flow.needed) as u64).checked_div(self.flow.needed as u64).unwrap_or(0);
        self.bytes(&[FileStatus::Done]) + part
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

    fn end(&mut self) {
        for open in self.statuses.iter_mut().filter(|status| is_open(**status)) {
            *open = FileStatus::Unfinished;
        }
        self.is_over = true;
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
    shown: Option<Vec<u8>>,
    has_ended_one: bool,
    stopped_here: bool,
    left_early: bool,
    peer_is_gone: bool,
    was_linked: bool,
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
            shown: None,
            has_ended_one: false,
            stopped_here: false,
            left_early: false,
            peer_is_gone: false,
            was_linked: false,
        }
    }

    pub fn offer(&mut self, offer: Offer) -> Result<()> {
        self.link.offer(&offer.list)?;
        self.error = None;
        self.changed.clear();
        self.sending = Some(Pane::new(&offer.list.entries));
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
                self.error = Some(format!("the list was refused: {}", printable(&reason)));
            }
            Event::PeerLeft(_) => {
                self.peer_is_gone = true;
                self.left_early |= self.link.state() == State::Stopped && !self.stopped_here;
            }
        }
        Ok(())
    }

    fn consider(&mut self, list: List) -> Result<()> {
        self.receiving = Some(Pane::new(&list.entries));
        self.error = None;
        if let Err(error) = bundle::check_writable(&self.out) {
            self.error = Some(format!("{error:#}"));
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
                self.note(format!("{} different files are here already and were kept", different.len()));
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
                && file.starts_with(DATA_CODE)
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

    pub fn note(&mut self, text: String) {
        if self.notes.len() < MOST_NOTES && self.notes.last() != Some(&text) {
            self.notes.push(text);
        }
    }

    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    pub fn fail(&mut self, error: String) {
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
        if let Some(code) = self.link.data_code() {
            self.shown = Some(code);
        }
        (self.shown.clone(), self.link.system_code())
    }
}

fn finish(pane: &mut Pane, summary: &Summary) {
    pane.statuses = summary.statuses(pane.entries.len());
    pane.is_over = true;
}
