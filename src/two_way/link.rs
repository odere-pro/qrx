use anyhow::{Result, bail};
use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use crate::control::State;
use crate::fountain::{self, Assembler, PacketStream, Push};
use crate::offer::{Answer, List, Picks, expand, ranges};
use crate::protocol::{
    self, Code, DATA_OVERHEAD, DataFrame, Facts, Kind, MAX_NOTE_BYTES, MAX_OBJECT_BYTES, OTI_LEN, Object, PACKET_ID_LEN, Report,
    Sees, System, Verdict, classify,
};

pub const SILENCE: Duration = Duration::from_secs(3);
pub const LAST_ROUND: u8 = 4;
const MAX_OPEN: usize = 4;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub saved: Picks,
    pub same: Picks,
    pub refused: Picks,
    pub failed: Picks,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Linked,
    Offered(List),
    ListRefused(String),
    Pack(Picks),
    Save { object: Object, payload: Vec<u8> },
    Sent(Summary),
    Received(Summary),
    Interrupted,
    PeerLeft(State),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub data: u32,
    pub system: u32,
    pub own: u32,
    pub other_session: u32,
    pub other_version: u32,
    pub damaged: u32,
    pub foreign: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sight {
    pub reads_system: bool,
    pub reads_data: bool,
    pub is_seen: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flow {
    pub held: u32,
    pub needed: u32,
    pub files: u32,
    pub all_files: u32,
    pub bytes: u64,
    pub all_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub object: Object,
    pub shown: u32,
    pub held: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    Offered,
    Waiting,
    Moving,
    Done,
    Same,
    Refused,
    Changed,
    Failed,
    Unfinished,
}

struct Peer {
    session: u32,
    heard: Duration,
    read_data: Option<Duration>,
    system: System,
}

struct Showing {
    object: Object,
    stream: PacketStream,
    shown: u32,
    reported: bool,
}

struct Outgoing {
    list: List,
    note: Vec<u8>,
    id: u32,
    summary: Summary,
    round: u8,
    batches: VecDeque<Picks>,
    current: Picks,
    asked: Picks,
}

struct Incoming {
    list: List,
    id: u32,
    summary: Summary,
    want: Picks,
    round: u8,
    answered: bool,
    batches: VecDeque<Picks>,
    saving: Option<Object>,
}

struct Open {
    id: u32,
    oti: [u8; OTI_LEN],
    assembler: Assembler,
}

pub struct Link {
    own: u32,
    max_bytes: u64,
    symbol_size: u16,
    now: Duration,
    peer: Option<Peer>,
    counts: Counts,
    offers: u32,
    outgoing: Option<Outgoing>,
    incoming: Option<Incoming>,
    object: Option<Showing>,
    answer: Option<Showing>,
    open: VecDeque<Open>,
    verdicts: HashMap<Object, Verdict>,
    reading: Option<Object>,
    events: VecDeque<Event>,
    paused: bool,
    pause_turn: u16,
    leaving: Option<State>,
    peer_left: bool,
    did_something: bool,
    keeps_packets: bool,
    fresh: Vec<DataFrame>,
    facts: Facts,
}

impl Summary {
    fn status(&self, index: u32) -> Option<FileStatus> {
        [
            (&self.same, FileStatus::Same),
            (&self.refused, FileStatus::Refused),
            (&self.failed, FileStatus::Failed),
            (&self.saved, FileStatus::Done),
        ]
        .into_iter()
        .find_map(|(picks, status)| picks.contains(&index).then_some(status))
    }

    pub fn statuses(&self, entries: usize) -> Vec<FileStatus> {
        (0..entries as u32).map(|index| self.status(index).unwrap_or(FileStatus::Failed)).collect()
    }
}

impl Link {
    pub fn new(own: u32, symbol_size: u16, max_bytes: u64) -> Link {
        Link {
            own: own.max(1),
            max_bytes,
            symbol_size,
            now: Duration::ZERO,
            peer: None,
            counts: Counts::default(),
            offers: 0,
            outgoing: None,
            incoming: None,
            object: None,
            answer: None,
            open: VecDeque::new(),
            verdicts: HashMap::new(),
            reading: None,
            events: VecDeque::new(),
            paused: false,
            pause_turn: 0,
            leaving: None,
            peer_left: false,
            did_something: false,
            keeps_packets: false,
            fresh: Vec::new(),
            facts: Facts::default(),
        }
    }

    pub fn set_facts(&mut self, facts: Facts) {
        self.facts = facts;
    }

    pub fn peer_facts(&self) -> Option<Facts> {
        let system = self.peer.as_ref().filter(|_| self.is_heard()).map(|peer| peer.system)?;
        let sees = if system.to == self.own { system.facts.sees } else { Sees::default() };
        Some(Facts { shows: system.facts.shows, sees })
    }

    pub fn peer_data_codes_read(&self) -> Option<u32> {
        self.peer.as_ref().filter(|peer| self.is_heard() && peer.system.to == self.own).map(|peer| peer.system.data_codes_read)
    }

    pub fn keep_packets(&mut self) {
        self.keeps_packets = true;
    }

    pub fn take_fresh_packets(&mut self) -> Vec<DataFrame> {
        std::mem::take(&mut self.fresh)
    }

    pub fn restore(&mut self, frames: Vec<DataFrame>) -> Result<()> {
        for frame in frames {
            let object = frame.object;
            if self.unique_packets(&frame) > 0
                && let Some(payload) = self.assemble(&frame) {
                return self.take(object, payload);
            }
        }
        Ok(())
    }

    pub fn peer_is_busy(&self) -> bool {
        let state = self.peer.as_ref().filter(|_| self.is_heard()).map(|peer| peer.system.state);
        matches!(state, Some(State::InProgress | State::Paused))
    }

    pub fn outgoing_files(&self) -> Option<Vec<FileStatus>> {
        let outgoing = self.outgoing.as_ref()?;
        Some(statuses(&outgoing.list, &outgoing.summary, outgoing.round > 0, Some(&outgoing.current)))
    }

    pub fn incoming_files(&self) -> Option<Vec<FileStatus>> {
        let incoming = self.incoming.as_ref()?;
        let reads_batch = self.reading.is_some_and(|object| matches!(object.kind, Kind::Batch { .. }));
        let current = incoming.batches.front().filter(|_| reads_batch);
        Some(statuses(&incoming.list, &incoming.summary, incoming.answered, current))
    }

    pub fn next_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    pub fn counts(&self) -> Counts {
        self.counts
    }

    pub fn tick(&mut self, now: Duration) {
        self.now = self.now.max(now);
    }

    pub fn is_heard(&self) -> bool {
        !self.peer_left && self.peer.as_ref().is_some_and(|peer| self.now - peer.heard < SILENCE)
    }

    pub fn sight(&self) -> Sight {
        let heard = self.is_heard();
        let peer = self.peer.as_ref();
        Sight {
            reads_system: heard,
            reads_data: peer.and_then(|peer| peer.read_data).is_some_and(|at| self.now - at < SILENCE),
            is_seen: heard && peer.is_some_and(|peer| peer.system.to == self.own),
        }
    }

    pub fn is_busy(&self) -> bool {
        self.outgoing.is_some() || self.incoming.is_some() || self.answer.is_some()
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn state(&self) -> State {
        if let Some(state) = self.leaving {
            state
        } else if self.is_busy() {
            if self.paused { State::Paused } else { State::InProgress }
        } else if self.did_something {
            State::Finished
        } else {
            State::NotStarted
        }
    }

    pub fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        self.pause_turn = self.pause_turn.saturating_add(1);
    }

    pub fn leave(&mut self) {
        let state = if self.is_busy() { State::Stopped } else { State::Finished };
        self.leaving.get_or_insert(state);
    }

    pub fn is_leaving(&self) -> bool {
        self.leaving.is_some()
    }

    pub fn may_leave(&self) -> bool {
        self.leaving.is_some() && (!self.is_heard() || self.peer.as_ref().is_some_and(|peer| peer.system.saw_leaving))
    }

    pub fn offer(&mut self, list: &List) -> Result<()> {
        if self.outgoing.is_some() {
            bail!("an earlier transfer is not finished");
        }
        list.check(self.max_bytes)?;
        self.offers += 1;
        let list = List { number: self.offers, ..list.clone() };
        let note = protocol::seal_note(&list)?;
        self.outgoing = Some(Outgoing {
            id: protocol::transfer_id(&note),
            list,
            note,
            summary: Summary::default(),
            round: 0,
            batches: VecDeque::new(),
            current: Picks::new(),
            asked: Picks::new(),
        });
        self.show_list()
    }

    fn show_list(&mut self) -> Result<()> {
        let Some(outgoing) = &mut self.outgoing else { return Ok(()) };
        outgoing.round = 0;
        outgoing.batches.clear();
        outgoing.current.clear();
        outgoing.asked.clear();
        self.object = Some(Showing::new(Kind::List, &outgoing.note, self.symbol_size)?);
        Ok(())
    }

    pub fn packed(&mut self, payload: &[u8]) -> Result<()> {
        let Some(outgoing) = self.outgoing.as_ref().filter(|outgoing| !outgoing.current.is_empty()) else { return Ok(()) };
        let kind = Kind::Batch { round: outgoing.round, last: outgoing.batches.is_empty() };
        self.object = Some(Showing::new(kind, payload, self.symbol_size)?);
        Ok(())
    }

    pub fn accept(&mut self, want: Picks, same: Picks) -> Result<()> {
        let Some(incoming) = self.incoming.as_mut().filter(|incoming| !incoming.answered) else { return Ok(()) };
        let all = 0..incoming.list.entries.len() as u32;
        if want.iter().chain(&same).any(|index| !all.contains(index)) {
            bail!("the choice names files that are not in the list");
        }
        incoming.answered = true;
        incoming.summary.refused = all.filter(|index| !want.contains(index) && !same.contains(index)).collect();
        incoming.summary.same = same;
        incoming.want = want;
        self.send_answer()
    }

    fn send_answer(&mut self) -> Result<()> {
        let Some(incoming) = &mut self.incoming else { return Ok(()) };
        let left: Picks = incoming.want.difference(&incoming.summary.saved).copied().collect();
        let finished = left.is_empty() || incoming.round >= LAST_ROUND;
        incoming.round += 1;
        if finished {
            incoming.summary.failed = left.clone();
        }
        incoming.batches = if finished { VecDeque::new() } else { incoming.list.batches(&left).into() };
        let answer = Answer {
            list: incoming.id,
            round: incoming.round,
            want: if finished { Vec::new() } else { ranges(&left) },
            same: ranges(&incoming.summary.same),
            refused: ranges(&incoming.summary.refused),
            failed: ranges(&incoming.summary.failed),
        };
        self.answer = Some(Showing::new(Kind::Answer, &protocol::seal_note(&answer)?, self.symbol_size)?);
        if finished && let Some(incoming) = self.incoming.take() {
            self.did_something = true;
            self.events.push_back(Event::Received(incoming.summary));
        }
        Ok(())
    }

    pub fn saved(&mut self, object: Object, saved: Option<&Picks>) -> Result<()> {
        let Some(incoming) = self.incoming.as_mut().filter(|incoming| incoming.saving == Some(object)) else {
            return Ok(());
        };
        incoming.saving = None;
        incoming.batches.pop_front();
        let verdict = match saved {
            Some(saved) => {
                incoming.summary.saved.extend(saved.intersection(&incoming.want));
                Verdict::Saved
            }
            None => Verdict::Damaged,
        };
        self.verdicts.insert(object, verdict);
        if matches!(object.kind, Kind::Batch { last: true, .. }) {
            self.send_answer()?;
        }
        Ok(())
    }

    pub fn read(&mut self, bytes: &[u8], now: Duration) -> Result<()> {
        self.tick(now);
        match classify(bytes, self.own) {
            Code::System(system) => self.read_system(system)?,
            Code::Data(frame) => self.read_data(frame)?,
            Code::Own => self.counts.own += 1,
            Code::OtherVersion(_) => self.counts.other_version += 1,
            Code::Damaged => self.counts.damaged += 1,
            Code::Foreign => self.counts.foreign += 1,
        }
        Ok(())
    }

    fn read_system(&mut self, system: System) -> Result<()> {
        let known = self.peer.as_ref().is_some_and(|peer| peer.session == system.from);
        if !known {
            let free = !self.is_heard() && (system.to == 0 || system.to == self.own);
            if !free || system.leaving {
                self.counts.other_session += 1;
                return Ok(());
            }
            self.meet(system)?;
        }
        self.counts.system += 1;
        let Some(peer) = &mut self.peer else { return Ok(()) };
        peer.heard = self.now;
        peer.system = system;
        if system.leaving {
            self.peer_leaves(system.state);
            return Ok(());
        }
        if system.to != self.own {
            return Ok(());
        }
        if (system.pause_turn, system.paused) > (self.pause_turn, self.paused) {
            (self.pause_turn, self.paused) = (system.pause_turn, system.paused);
        }
        match system.report {
            Some(report) => self.act_on(report),
            None => Ok(()),
        }
    }

    fn meet(&mut self, system: System) -> Result<()> {
        let is_new_session = self.peer.is_some();
        self.peer = Some(Peer { session: system.from, heard: self.now, read_data: None, system });
        self.peer_left = false;
        self.verdicts.clear();
        self.reading = None;
        self.answer = None;
        if self.incoming.take().is_some() {
            self.events.push_back(Event::Interrupted);
        }
        if is_new_session {
            self.show_list()?;
        }
        self.events.push_back(Event::Linked);
        Ok(())
    }

    fn peer_leaves(&mut self, state: State) {
        if self.peer_left {
            return;
        }
        self.peer_left = true;
        if self.incoming.take().is_some() {
            self.events.push_back(Event::Interrupted);
        }
        if self.outgoing.is_some() || state == State::Stopped {
            self.leaving.get_or_insert(State::Stopped);
        }
        self.outgoing = None;
        self.object = None;
        self.answer = None;
        self.events.push_back(Event::PeerLeft(state));
    }

    fn act_on(&mut self, report: Report) -> Result<()> {
        for showing in [&mut self.answer, &mut self.object].into_iter().flatten() {
            showing.hear(&report);
        }
        let delivered = matches!(report.verdict, Verdict::Complete | Verdict::Saved | Verdict::Damaged | Verdict::Refused);
        if !delivered {
            return Ok(());
        }
        if self.answer.as_ref().is_some_and(|answer| answer.object == report.object) {
            self.answer = None;
            return Ok(());
        }
        if self.object.as_ref().is_none_or(|object| object.object != report.object) {
            return Ok(());
        }
        self.object = None;
        match report.object.kind {
            Kind::List if report.verdict == Verdict::Refused => {
                self.outgoing = None;
                self.events.push_back(Event::ListRefused("the other side cannot accept this list".into()));
            }
            Kind::Batch { .. } => {
                if let Some(outgoing) = &mut self.outgoing {
                    if report.verdict == Verdict::Saved {
                        outgoing.summary.saved.append(&mut outgoing.current);
                    }
                    outgoing.current.clear();
                }
                self.next_batch();
            }
            _ => {}
        }
        Ok(())
    }

    fn next_batch(&mut self) {
        let Some(outgoing) = &mut self.outgoing else { return };
        if let Some(batch) = outgoing.batches.pop_front() {
            outgoing.current = batch.clone();
            self.events.push_back(Event::Pack(batch));
        }
    }

    fn read_data(&mut self, frame: DataFrame) -> Result<()> {
        let Some(peer) = self.peer.as_mut().filter(|peer| peer.session == frame.from) else {
            self.counts.other_session += 1;
            return Ok(());
        };
        peer.read_data = Some(self.now);
        self.counts.data += 1;
        let object = frame.object;
        if object.kind == Kind::Probe || self.peer_left || self.leaving.is_some() {
            return Ok(());
        }
        self.reading = Some(object);
        if self.verdicts.contains_key(&object) || self.incoming.as_ref().is_some_and(|i| i.saving == Some(object)) {
            return Ok(());
        }
        if let Kind::Batch { round, .. } = object.kind
            && !self.incoming.as_ref().is_some_and(|incoming| incoming.answered && incoming.round == round)
        {
            return Ok(());
        }
        let held = self.unique_packets(&frame);
        if let Some(payload) = self.assemble(&frame) {
            return self.take(object, payload);
        }
        if self.keeps_packets && matches!(object.kind, Kind::Batch { .. }) && self.unique_packets(&frame) > held {
            self.fresh.push(frame);
        }
        Ok(())
    }

    fn unique_packets(&self, frame: &DataFrame) -> u64 {
        let open = self.open.iter().find(|open| open.id == frame.object.id && open.oti == frame.oti);
        open.map_or(0, |open| open.assembler.unique())
    }

    fn assemble(&mut self, frame: &DataFrame) -> Option<Vec<u8>> {
        let id = frame.object.id;
        let at = self.open.iter().position(|open| open.id == id && open.oti == frame.oti);
        let mut open = match at.and_then(|at| self.open.remove(at)) {
            Some(open) => open,
            None => {
                let limit = match frame.object.kind {
                    Kind::Batch { .. } => protocol::transfer_limit(self.max_bytes),
                    _ => MAX_NOTE_BYTES,
                };
                Open { id, oti: frame.oti, assembler: Assembler::new(frame.oti, limit).ok()? }
            }
        };
        let complete = matches!(open.assembler.push(&frame.packet), Ok(Push::Complete));
        if complete {
            return open.assembler.take_result().filter(|payload| protocol::transfer_id(payload) == id);
        }
        self.open.push_back(open);
        while self.open.len() > MAX_OPEN {
            self.open.pop_front();
        }
        None
    }

    fn take(&mut self, object: Object, payload: Vec<u8>) -> Result<()> {
        match object.kind {
            Kind::List => {
                let list = protocol::open_note::<List>(&payload).and_then(|list| list.check(self.max_bytes).map(|()| list));
                let verdict = match list {
                    Ok(list) => {
                        self.verdicts.retain(|object, _| !matches!(object.kind, Kind::Batch { .. } | Kind::List));
                        if self.incoming.take().is_some() {
                            self.events.push_back(Event::Interrupted);
                        }
                        self.incoming = Some(Incoming {
                            list: list.clone(),
                            id: object.id,
                            summary: Summary::default(),
                            want: Picks::new(),
                            round: 0,
                            answered: false,
                            batches: VecDeque::new(),
                            saving: None,
                        });
                        self.events.push_back(Event::Offered(list));
                        Verdict::Complete
                    }
                    Err(error) => {
                        self.events.push_back(Event::ListRefused(format!("{error:#}")));
                        Verdict::Refused
                    }
                };
                self.verdicts.insert(object, verdict);
            }
            Kind::Answer => {
                let verdict = match protocol::open_note::<Answer>(&payload).and_then(|answer| self.take_answer(answer)) {
                    Ok(()) => Verdict::Complete,
                    Err(_) => Verdict::Refused,
                };
                self.verdicts.insert(object, verdict);
            }
            Kind::Batch { .. } => {
                if let Some(incoming) = &mut self.incoming {
                    incoming.saving = Some(object);
                    self.events.push_back(Event::Save { object, payload });
                }
            }
            Kind::Probe => {}
        }
        Ok(())
    }

    fn take_answer(&mut self, answer: Answer) -> Result<()> {
        let Some(outgoing) = self.outgoing.as_mut().filter(|outgoing| outgoing.id == answer.list) else {
            bail!("the answer is not about this list");
        };
        if answer.round != outgoing.round + 1 || !outgoing.batches.is_empty() {
            bail!("the answer comes out of turn");
        }
        let entries = outgoing.list.entries.len();
        let want = expand(&answer.want, entries)?;
        let (same, refused) = (expand(&answer.same, entries)?, expand(&answer.refused, entries)?);
        let failed = expand(&answer.failed, entries)?;
        if !want.is_empty() && answer.round > LAST_ROUND {
            bail!("the answer asks too often");
        }
        self.object = None;
        outgoing.current.clear();
        outgoing.round = answer.round;
        outgoing.summary.same = same;
        outgoing.summary.refused = refused;
        outgoing.asked.extend(&want);
        if want.is_empty() {
            outgoing.summary.saved = outgoing.asked.difference(&failed).copied().collect();
            outgoing.summary.failed = failed;
            let summary = std::mem::take(&mut outgoing.summary);
            self.outgoing = None;
            self.did_something = true;
            self.events.push_back(Event::Sent(summary));
            return Ok(());
        }
        outgoing.summary.saved = outgoing.asked.difference(&want).copied().collect();
        outgoing.batches = outgoing.list.batches(&want).into();
        self.next_batch();
        Ok(())
    }

    fn report(&self) -> Option<Report> {
        let object = self.reading?;
        let open = self.open.iter().rev().find(|open| open.id == object.id).map(|open| &open.assembler);
        let verdict = self.verdicts.get(&object).copied().unwrap_or(Verdict::Receiving);
        Some(Report {
            object,
            verdict,
            held: open.map_or(0, |open| open.have() as u32),
            needed: open.map_or(0, |open| open.needed() as u32),
            gap: open.map_or(0, Assembler::most_missing),
            next_repair: open.map_or(0, Assembler::next_repair),
        })
    }

    pub fn system_code(&self) -> Vec<u8> {
        System {
            from: self.own,
            to: self.peer.as_ref().filter(|_| self.is_heard()).map_or(0, |peer| peer.session),
            state: self.state(),
            paused: self.paused,
            leaving: self.leaving.is_some(),
            saw_leaving: self.peer_left,
            pause_turn: self.pause_turn,
            data_codes_read: self.counts.data,
            report: self.report(),
            facts: self.facts,
        }
        .encode()
    }

    pub fn data_code(&mut self) -> Option<Vec<u8>> {
        self.data_codes(1).pop()
    }

    pub fn data_codes(&mut self, most: usize) -> Vec<Vec<u8>> {
        if self.paused || self.leaving.is_some() {
            return Vec::new();
        }
        let ready = self.sight().is_seen;
        let showing = [&mut self.answer, &mut self.object].into_iter().flatten().next().filter(|_| ready);
        match showing {
            Some(showing) => (0..most).map(|_| showing.next_frame(self.own).encode()).collect(),
            None => vec![self.idle_frame().encode(); most.max(1)],
        }
    }

    fn idle_frame(&self) -> DataFrame {
        DataFrame {
            from: self.own,
            object: Object { id: 0, kind: Kind::Probe },
            oti: [0; OTI_LEN],
            packet: vec![0xA5; PACKET_ID_LEN + self.symbol_size as usize],
        }
    }

    pub fn sending(&self) -> Option<Flow> {
        let outgoing = self.outgoing.as_ref()?;
        let report = self.peer.as_ref().and_then(|peer| peer.system.report);
        let current = report.filter(|report| self.object.as_ref().is_some_and(|object| object.object == report.object));
        Some(Flow {
            held: current.map_or(0, |report| report.held),
            needed: current.map_or(0, |report| report.needed),
            files: outgoing.summary.saved.len() as u32,
            all_files: outgoing.asked.len() as u32,
            bytes: outgoing.list.bytes(&outgoing.summary.saved),
            all_bytes: outgoing.list.bytes(&outgoing.asked),
        })
    }

    pub fn progress(&self) -> Option<Progress> {
        let showing = self.object.as_ref().filter(|_| self.answer.is_none() && !self.paused && self.sight().is_seen)?;
        let report = self.peer.as_ref()?.system.report.filter(|report| report.object == showing.object);
        Some(Progress { object: showing.object, shown: showing.shown, held: report.map_or(0, |report| report.held) })
    }

    pub fn list_out(&self) -> Option<Flow> {
        let outgoing = self.outgoing.as_ref()?;
        self.object.as_ref().filter(|showing| showing.object.kind == Kind::List)?;
        let Flow { held, needed, .. } = self.sending()?;
        let all_bytes = outgoing.note.len() as u64;
        Some(Flow { held, needed, bytes: part_of(all_bytes, held, needed), all_bytes, ..Flow::default() })
    }

    pub fn list_in(&self) -> Option<Flow> {
        let object = self.reading.filter(|object| object.kind == Kind::List && !self.verdicts.contains_key(object))?;
        let open = self.open.iter().rev().find(|open| open.id == object.id)?;
        let (held, needed) = (open.assembler.have() as u32, open.assembler.needed() as u32);
        let all_bytes = fountain::transfer_len(&open.oti);
        Some(Flow { held, needed, bytes: part_of(all_bytes, held, needed), all_bytes, ..Flow::default() })
    }

    pub fn receiving(&self) -> Option<Flow> {
        let incoming = self.incoming.as_ref()?;
        let report = self.report();
        Some(Flow {
            held: report.map_or(0, |report| report.held),
            needed: report.map_or(0, |report| report.needed),
            files: incoming.summary.saved.len() as u32,
            all_files: incoming.want.len() as u32,
            bytes: incoming.list.bytes(&incoming.summary.saved),
            all_bytes: incoming.list.bytes(&incoming.want),
        })
    }
}

pub fn part_of(bytes: u64, held: u32, needed: u32) -> u64 {
    (bytes * held.min(needed) as u64).checked_div(needed as u64).unwrap_or(0)
}

fn statuses(list: &List, summary: &Summary, answered: bool, current: Option<&Picks>) -> Vec<FileStatus> {
    (0..list.entries.len() as u32)
        .map(|index| match summary.status(index) {
            _ if !answered => FileStatus::Offered,
            Some(status) => status,
            None if current.is_some_and(|current| current.contains(&index)) => FileStatus::Moving,
            None => FileStatus::Waiting,
        })
        .collect()
}

impl Showing {
    fn new(kind: Kind, payload: &[u8], symbol_size: u16) -> Result<Showing> {
        if payload.len() as u64 > MAX_OBJECT_BYTES {
            bail!("{} bytes are too many for one object; the limit is {MAX_OBJECT_BYTES}", payload.len());
        }
        let stream = PacketStream::new(payload, symbol_size)?;
        Ok(Showing { object: Object { id: protocol::transfer_id(payload), kind }, stream, shown: 0, reported: false })
    }

    fn hear(&mut self, report: &Report) {
        if self.reported || report.object != self.object || report.verdict != Verdict::Receiving || report.needed == 0 {
            return;
        }
        self.reported = true;
        if report.held > self.shown {
            self.stream.only_repairs(report.gap, report.next_repair);
        }
    }

    fn next_frame(&mut self, from: u32) -> DataFrame {
        self.shown += 1;
        DataFrame { from, object: self.object, oti: self.stream.oti(), packet: self.stream.next_packet() }
    }
}

pub fn symbol_size_for(code_bytes: usize) -> Result<u16> {
    match code_bytes.saturating_sub(DATA_OVERHEAD) {
        0 => bail!("the code is too small for data"),
        room => Ok(room.min(u16::MAX as usize) as u16),
    }
}
