use anyhow::{Error, Result};
use image::GrayImage;
use serde::Serialize;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::bundle::{self, AlreadyExists};
use crate::decode::{QrDecoder, ZxingDecoder};
use crate::fountain::{Assembler, Push};
use crate::protocol::{self, DEFAULT_MAX_BYTES, Frame, Meta, OTI_LEN};
use crate::source::{self, FrameSource, SourceSpec};

const SWITCH_AFTER: u32 = 15;
const MAX_SESSIONS: usize = 4;
const LONGEST_SECS: f64 = 1e9;

pub struct RecvOpts {
    pub out: PathBuf,
    pub source: SourceSpec,
    pub timeout: Option<f64>,
    pub json: bool,
    pub max_bytes: u64,
    pub force: bool,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct RecvStats {
    pub frames_seen: u64,
    pub frames_decoded: u64,
    pub codes_rejected: u64,
    pub packets_unique: u64,
    pub packets_needed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

struct Session {
    transfer_id: u32,
    oti: [u8; OTI_LEN],
    assembler: Assembler,
    gained: u32,
    last_seen: u64,
}

pub struct Receiver {
    sessions: Vec<Session>,
    max_transfer: u64,
    frames: u64,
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
            stats: RecvStats::default(),
            restarts: 0,
        }
    }

    fn find_or_start(&mut self, frame: &Frame) -> Option<usize> {
        if let Some(index) = self.sessions.iter().position(|s| s.transfer_id == frame.transfer_id && s.oti == frame.oti) {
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
        self.sessions.push(Session { transfer_id: frame.transfer_id, oti: frame.oti, assembler, gained: 0, last_seen: 0 });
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

    fn report_progress(&mut self) -> Option<Vec<u8>> {
        let assembler = &mut self.sessions.first_mut()?.assembler;
        self.stats.packets_needed = assembler.needed();
        self.stats.packets_unique = assembler.have();
        assembler.take_result()
    }

    fn finished_elsewhere(&mut self) -> Option<Vec<u8>> {
        let followed = self.sessions.first()?.assembler.unique();
        let index = (1..self.sessions.len())
            .filter(|&i| self.sessions[i].assembler.is_complete() && self.sessions[i].assembler.unique() > followed)
            .max_by_key(|&i| self.sessions[i].last_seen)?;
        self.switch_to(index);
        self.report_progress()
    }

    pub fn feed_bytes(&mut self, bytes: &[u8]) -> (bool, Option<Vec<u8>>) {
        let accepted = Frame::parse(bytes).ok().and_then(|frame| {
            let index = self.find_or_start(&frame)?;
            self.frames += 1;
            self.sessions[index].last_seen = self.frames;
            let outcome = self.sessions[index].assembler.push(&frame.packet).ok()?;
            let followed = if outcome == Push::Duplicate { index == 0 } else { self.follow(index) };
            followed.then_some(())
        });
        if accepted.is_none() {
            self.stats.codes_rejected += 1;
            return (false, None);
        }
        (true, self.report_progress())
    }

    pub fn preview(&self) -> Option<(u32, Meta)> {
        let session = self.sessions.first().filter(|session| session.assembler.unique() > 1)?;
        Some((session.transfer_id, protocol::peek(&session.assembler.head())?))
    }

    pub fn feed_image(&mut self, image: &GrayImage, decoder: &dyn QrDecoder) -> Option<Vec<u8>> {
        self.stats.frames_seen += 1;
        let mut any_valid = false;
        let mut payload = None;
        for bytes in decoder.decode(image) {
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

#[derive(Debug, Clone, Serialize)]
pub struct RecvResult {
    pub ok: bool,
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
    #[serde(skip)]
    pub exit_code: u8,
}

impl RecvResult {
    fn failed(opts: &RecvOpts, label: String, stats: RecvStats, error: String, exit_code: u8) -> Self {
        RecvResult {
            ok: false,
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
            exit_code,
        }
    }

    pub fn render(&self) -> String {
        let s = &self.stats;
        let frames = format!(
            "{} of {} frames decoded, {} of {} packets",
            s.frames_decoded, s.frames_seen, s.packets_unique, s.packets_needed
        );
        match &self.error {
            None => format!(
                "received {} ({} entries, {} bytes) into {}\n{frames}; {:.1} s, {:.1} KB/s\nsha256 {}\n",
                bundle::printable(&self.roots.join(", ")),
                self.entries,
                self.bytes,
                self.out,
                self.seconds,
                self.kb_per_s,
                self.sha256
            ),
            Some(error) => format!("FAILED: {}\n{frames}; nothing written\n", bundle::printable(error)),
        }
    }
}

fn show_progress(stats: &RecvStats, started: Instant) {
    let percent = if stats.packets_needed > 0 { 100 * stats.packets_unique / stats.packets_needed } else { 0 };
    let refused = stats.refused.as_ref().map(|why| format!(" | refused: {why}")).unwrap_or_default();
    eprint!(
        "\r\x1b[2Kframes {} | decoded {} | packets {}/{} ({percent}%) | {:.0} s{refused}",
        stats.frames_seen,
        stats.frames_decoded,
        stats.packets_unique,
        stats.packets_needed,
        started.elapsed().as_secs_f64()
    );
    let _ = std::io::stderr().flush();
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
    after_frame: &mut dyn FnMut(&RecvStats) -> bool,
) -> Result<Collected> {
    let decoder = ZxingDecoder;
    let mut receiver = Receiver::with_limit(max_bytes);
    let mut first_valid: Option<Instant> = None;
    let mut previewed: Option<u32> = None;
    let overdue = || deadline.is_some_and(|d| Instant::now() >= d);
    let _watchdog = deadline.and_then(|d| frames.stopper().map(|stop| stop_at(d, stop)));
    let mut ended = loop {
        if overdue() {
            break Ended::Timeout;
        }
        let began = Instant::now();
        let image = match frames.next_frame() {
            Ok(Some(image)) => image,
            Ok(None) | Err(_) if overdue() => break Ended::Timeout,
            Ok(None) => break Ended::SourceEnded,
            Err(error) => return Err(error),
        };
        let done = receiver.feed_image(&image, &decoder);
        if first_valid.is_none() && receiver.stats.frames_decoded > 0 {
            first_valid = Some(began);
        }
        let go_on = after_frame(&receiver.stats);
        if let Some(payload) = done {
            break Ended::Complete(payload);
        }
        if let Some((transfer_id, meta)) = receiver.preview().filter(|(id, _)| previewed != Some(*id)) {
            previewed = Some(transfer_id);
            if let Err(error) = accept(&meta) {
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
        stats: receiver.stats,
        seconds: first_valid.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0),
    })
}

fn explain(error: &Error) -> String {
    let hint = if error.downcast_ref::<AlreadyExists>().is_some() { "; pass --force to replace it" } else { "" };
    format!("{error:#}{hint}")
}

pub fn run(opts: &RecvOpts) -> Result<RecvResult> {
    let started = Instant::now();
    let deadline = opts.timeout.map(|secs| deadline_after(started, secs));
    source::handle_interrupts();
    bundle::check_writable(&opts.out)?;
    if let SourceSpec::Camera(index) = &opts.source
        && !opts.json
    {
        eprintln!("opening camera {index}; if macOS asks for camera or screen recording access, allow it");
    }
    let timeout = |detail: String| format!("timeout after {} s{detail}", opts.timeout.unwrap_or(0.0));
    let mut frames = match source::open(&opts.source, deadline) {
        Ok(frames) => frames,
        Err(error) if deadline.is_some_and(|d| Instant::now() >= d) => {
            let (label, why) = (opts.source.to_string(), timeout(format!(": {error:#}")));
            return Ok(RecvResult::failed(opts, label, RecvStats::default(), why, 3));
        }
        Err(error) => return Err(error),
    };
    let label = frames.label();

    let progress = !opts.json && std::io::stderr().is_terminal();
    if progress {
        eprintln!("receiving from {label}; Ctrl-C to stop");
    }
    let accept = |meta: &Meta| {
        protocol::check_size(meta, opts.max_bytes)?;
        bundle::check_room(&opts.out, meta.size)?;
        if opts.force { Ok(()) } else { bundle::refuse_existing(&opts.out, &meta.roots) }
    };
    let mut last_progress = Instant::now();
    let collected = collect(frames.as_mut(), deadline, opts.max_bytes, &accept, &mut |stats| {
        if progress && last_progress.elapsed() >= Duration::from_millis(100) {
            show_progress(stats, started);
            last_progress = Instant::now();
        }
        true
    })?;
    let Collected { ended, stats, seconds } = collected;
    if progress {
        if matches!(ended, Ended::Complete(_)) {
            show_progress(&stats, started);
        }
        eprintln!();
    }
    let refused = stats.refused.as_ref().map(|why| format!("; refused: {why}")).unwrap_or_default();
    let payload = match ended {
        Ended::Complete(payload) => payload,
        Ended::Refused(error) => return Ok(RecvResult::failed(opts, label, stats, explain(&error), 1)),
        Ended::Timeout => return Ok(RecvResult::failed(opts, label, stats, timeout(refused), 3)),
        Ended::SourceEnded | Ended::Stopped => {
            let error = format!(
                "incomplete: source ended with {} of {} packets{refused}",
                stats.packets_unique, stats.packets_needed
            );
            return Ok(RecvResult::failed(opts, label, stats, error, 2));
        }
    };

    let unpacked = protocol::unwrap(&payload, opts.max_bytes).and_then(|(meta, tar)| {
        let roots = bundle::unpack_into(&tar, &opts.out, opts.force)?;
        Ok((meta, roots))
    });
    let (meta, roots) = match unpacked {
        Ok(v) => v,
        Err(error) => return Ok(RecvResult::failed(opts, label, stats, explain(&error), 1)),
    };

    Ok(RecvResult {
        ok: true,
        error: None,
        out: opts.out.display().to_string(),
        roots,
        entries: meta.entries,
        bytes: meta.size,
        payload_bytes: payload.len() as u64,
        sha256: meta.sha256,
        stats,
        seconds,
        kb_per_s: if seconds > 0.0 { payload.len() as f64 / 1024.0 / seconds } else { 0.0 },
        source: label,
        exit_code: 0,
    })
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
        assert_eq!(receiver.stats.codes_rejected, 3);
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
            exit_code: 0,
        };
        let text = result.render();
        assert!(!text.contains('\x1b'), "{text:?}");
        assert!(text.contains("evil\\u{1b}[2J"), "{text:?}");
    }
}
