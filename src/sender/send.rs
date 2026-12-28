use anyhow::{Context, Result, bail};
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, Event};
use crossterm::terminal::{
    self, BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate, EnterAlternateScreen,
    LeaveAlternateScreen,
};
use crossterm::{execute, queue};
use qrcode::EcLevel;
use std::io::{self, BufWriter, IsTerminal, Read, StdoutLock, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::bundle;
use crate::control::{self, Command, State};
use crate::fountain::PacketStream;
use crate::progress::{self, FileProgress, Showing};
use crate::protocol::{self, FRAME_OVERHEAD, Frame, MAX_BUNDLE_BYTES, OTI_LEN};
use crate::render::{self, QUIET, QrMatrix};
use crate::resend::ResendCode;
use crate::source;

pub const DEFAULT_DUMP_VERSION: u8 = 20;
pub const DEFAULT_FPS: f64 = 10.0;
pub const AUTO_VERSION_MAX: u8 = 15;
const MIN_SYMBOL: usize = 16;
const TIP_SECS: f64 = 10.0;
const PAUSE_TICK: Duration = Duration::from_millis(200);

pub struct SendOpts {
    pub inputs: Vec<PathBuf>,
    pub stdin_name: String,
    pub fps: f64,
    pub qr_version: Option<u8>,
    pub ec: EcLevel,
    pub compress: bool,
    pub frames_out: Option<PathBuf>,
    pub overhead: f64,
    pub px: u32,
    pub max_frames: Option<u64>,
    pub resend: Option<ResendCode>,
}

pub struct Prepared {
    pub payload: Vec<u8>,
    pub bundle_bytes: u64,
    pub entries: u64,
    pub roots: Vec<String>,
}

pub fn prepare(opts: &SendOpts) -> Result<Prepared> {
    let from_stdin = opts.inputs.iter().any(|p| p.as_os_str() == "-");
    let bundle = if from_stdin {
        if opts.inputs.len() != 1 {
            bail!("`-` (stdin) cannot be mixed with other inputs");
        }
        let mut data = Vec::new();
        io::stdin().lock().take(MAX_BUNDLE_BYTES + 1).read_to_end(&mut data).context("cannot read stdin")?;
        bundle::pack_bytes(&opts.stdin_name, &data)?
    } else {
        bundle::pack(&opts.inputs)?
    };
    let payload = protocol::wrap_listed(&bundle.tar, bundle.entries, &bundle.roots, &bundle.files, opts.compress)?;
    Ok(Prepared { payload, bundle_bytes: bundle.tar.len() as u64, entries: bundle.entries, roots: bundle.roots })
}

pub fn symbol_size_for(version: u8, ec: EcLevel) -> Result<u16> {
    let capacity = render::capacity(version, ec)?;
    let symbol = capacity.saturating_sub(FRAME_OVERHEAD);
    if symbol < MIN_SYMBOL {
        bail!(
            "QR version {version} at level {} holds {capacity} bytes, too few for a frame; use a larger version",
            render::ec_name(ec)
        );
    }
    let symbol = if symbol >= 64 { symbol - symbol % 8 } else { symbol };
    Ok(symbol as u16)
}

fn version_for(code: &ResendCode, requested: Option<u8>, ec: EcLevel) -> Result<u8> {
    let matching = |&version: &u8| symbol_size_for(version, ec).is_ok_and(|size| size == code.symbol_size);
    let version = (3..=40).find(matching).with_context(|| {
        format!(
            "no QR version at level {} has packets of {} bytes; use the --ec of the first run",
            render::ec_name(ec),
            code.symbol_size
        )
    })?;
    match requested {
        Some(other) if other != version => {
            bail!("the resend code belongs to QR version {version}, not {other}; leave --qr-version out")
        }
        _ => Ok(version),
    }
}

pub struct FrameMaker {
    stream: PacketStream,
    transfer_id: u32,
    oti: [u8; OTI_LEN],
    version: u8,
    ec: EcLevel,
}

impl FrameMaker {
    pub fn new(payload: &[u8], version: u8, ec: EcLevel) -> Result<Self> {
        Self::with_transfer_id(payload, version, ec, protocol::transfer_id(payload))
    }

    pub fn with_transfer_id(payload: &[u8], version: u8, ec: EcLevel, transfer_id: u32) -> Result<Self> {
        let stream = PacketStream::new(payload, symbol_size_for(version, ec)?)?;
        let oti = stream.oti();
        Ok(FrameMaker { stream, transfer_id, oti, version, ec })
    }

    fn for_opts(opts: &SendOpts, payload: &[u8], version: u8) -> Result<Self> {
        let mut maker = Self::new(payload, version, opts.ec)?;
        if let Some(code) = &opts.resend {
            if code.transfer_id != maker.transfer_id {
                bail!(
                    "the resend code belongs to another transfer: a file, the order of the paths or an option changed; \
                     send everything again without --resend"
                );
            }
            if code.missing as u64 > maker.frames_needed() {
                bail!("the resend code asks for more packets than the transfer has; copy it again from the receiver");
            }
            maker.stream.only_repairs(code.missing, code.next_repair);
        }
        Ok(maker)
    }

    pub fn frames_needed(&self) -> u64 {
        self.stream.planned()
    }

    fn files(&self, meta: &protocol::Meta, body: u64, payload_len: u64) -> Vec<FileProgress> {
        progress::per_file(meta, body, payload_len, &|bytes| self.stream.shown_in(bytes))
    }

    pub fn frames_for(&self, overhead: f64) -> u64 {
        self.stream.frames_for(overhead)
    }

    pub fn symbol_size(&self) -> u16 {
        self.stream.symbol_size()
    }

    pub fn version(&self) -> u8 {
        self.version
    }

    pub fn next_frame_bytes(&mut self) -> Vec<u8> {
        Frame { transfer_id: self.transfer_id, oti: self.oti, packet: self.stream.next_packet() }.encode()
    }

    pub fn next_qr(&mut self) -> Result<QrMatrix> {
        let bytes = self.next_frame_bytes();
        render::encode_qr(&bytes, self.version, self.ec)
    }
}

pub fn human_bytes(n: u64) -> String {
    if n >= 1024 * 1024 {
        format!("{:.2} MB", n as f64 / (1024.0 * 1024.0))
    } else if n >= 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

pub fn check_fps(fps: f64) -> Result<()> {
    if !(0.1..=240.0).contains(&fps) {
        bail!("--fps must be between 0.1 and 240");
    }
    Ok(())
}

pub fn run(opts: &SendOpts) -> Result<String> {
    check_fps(opts.fps)?;
    if let Some(code) = &opts.resend {
        version_for(code, opts.qr_version, opts.ec)?;
    }
    match &opts.frames_out {
        Some(dir) => {
            if !(1.0..=100.0).contains(&opts.overhead) {
                bail!("--overhead must be between 1 and 100");
            }
            if !(1..=64).contains(&opts.px) {
                bail!("--px must be between 1 and 64");
            }
            source::prepare_frame_folder(dir)?;
            dump_frames(opts, &prepare(opts)?, dir)
        }
        None => {
            show(opts)?;
            Ok(String::new())
        }
    }
}

pub fn show(opts: &SendOpts) -> Result<State> {
    live_version(opts)?;
    if io::stderr().is_terminal() {
        eprintln!("{}: packing the files", State::NotStarted.label());
    }
    live(opts, &prepare(opts)?)
}

fn dump_frames(opts: &SendOpts, prepared: &Prepared, dir: &Path) -> Result<String> {
    let version = match &opts.resend {
        Some(code) => version_for(code, opts.qr_version, opts.ec)?,
        None => opts.qr_version.unwrap_or(DEFAULT_DUMP_VERSION),
    };
    let mut maker = FrameMaker::for_opts(opts, &prepared.payload, version)?;
    let needed = maker.frames_needed();
    let count = opts.max_frames.unwrap_or_else(|| maker.frames_for(opts.overhead));

    for i in 0..count {
        let image = render::to_image(&maker.next_qr()?, opts.px, QUIET);
        let path = dir.join(format!("frame-{:06}.png", i + 1));
        image.save(&path).with_context(|| format!("cannot write {}", path.display()))?;
    }

    Ok(format!(
        "wrote {count} frames to {} (v{version}-{}, {} bytes/frame, {needed} needed; {} in {} entries -> {} payload)\n",
        dir.display(),
        render::ec_name(opts.ec),
        maker.symbol_size(),
        human_bytes(prepared.bundle_bytes),
        prepared.entries,
        human_bytes(prepared.payload.len() as u64),
    ))
}

static TERMINAL_TAKEN: AtomicBool = AtomicBool::new(false);

pub fn restore_terminal() {
    if TERMINAL_TAKEN.swap(false, Ordering::SeqCst) {
        let _ = execute!(io::stdout(), Show, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

pub(crate) fn release_terminal() -> Option<StdoutLock<'static>> {
    let screen = TERMINAL_TAKEN.load(Ordering::SeqCst).then(|| io::stdout().lock());
    restore_terminal();
    screen
}

fn read_keys_from_the_screen() -> Result<()> {
    if !io::stdin().is_terminal() {
        rustix::stdio::dup2_stdin(io::stdout()).context("cannot read keys from the terminal")?;
    }
    Ok(())
}

pub(crate) struct TerminalGuard;

impl TerminalGuard {
    pub(crate) fn enter() -> Result<Self> {
        source::handle_interrupts();
        read_keys_from_the_screen()?;
        terminal::enable_raw_mode().context("cannot switch the terminal to raw mode")?;
        TERMINAL_TAKEN.store(true, Ordering::SeqCst);
        let guard = TerminalGuard;
        execute!(io::stdout(), EnterAlternateScreen, Hide, Clear(ClearType::All))?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

fn largest_version(ec: EcLevel, cols: usize, rows: usize, max: u8) -> Option<u8> {
    render::pick_version(cols, rows, 1, QUIET, max).filter(|&version| symbol_size_for(version, ec).is_ok())
}

fn window_tip(version: u8, ec: EcLevel) -> Option<String> {
    if version >= AUTO_VERSION_MAX {
        return None;
    }
    let gain = symbol_size_for(AUTO_VERSION_MAX, ec).ok()? as f64 / symbol_size_for(version, ec).ok()? as f64;
    let (cols, rows) = (render::terminal_cols(AUTO_VERSION_MAX, QUIET), render::terminal_rows(AUTO_VERSION_MAX, QUIET) + 1);
    Some(format!("tip: an {cols}x{rows} window sends {gain:.1}x more per frame; press q, enlarge, rerun"))
}

fn remark<'a>(note: Option<&'a str>, tip: Option<&'a str>, sent: u64, fps: f64) -> Option<&'a str> {
    note.or(tip.filter(|_| sent as f64 <= TIP_SECS * fps))
}

fn choose_live_version(requested: Option<u8>, ec: EcLevel, cols: usize, rows: usize) -> Result<u8> {
    match requested {
        Some(version) => {
            let (need_cols, need_rows) =
                (render::terminal_cols(version, QUIET), render::terminal_rows(version, QUIET) + 1);
            if need_cols > cols || need_rows > rows {
                let fits = match largest_version(ec, cols, rows, 40) {
                    Some(best) => {
                        let auto = if best <= AUTO_VERSION_MAX { " or `auto`" } else { "" };
                        format!("the largest version that fits here is {best} (`--qr-version {best}`{auto})")
                    }
                    None => "no version fits here".to_string(),
                };
                bail!(
                    "QR version {version} needs a {need_cols}x{need_rows} terminal, this one is {cols}x{rows}; \
                     {fits}. To use version {version}, enlarge the window or shrink the font"
                );
            }
            Ok(version)
        }
        None => largest_version(ec, cols, rows, AUTO_VERSION_MAX)
            .with_context(|| format!("terminal is too small ({cols}x{rows}) to show a QR code")),
    }
}

#[derive(Default)]
pub struct Tick {
    pub stop: bool,
    pub note: Option<String>,
}

pub struct LiveSummary {
    pub version: u8,
    pub symbol_size: usize,
    pub frames_needed: u64,
    pub frames_shown: u64,
    pub seconds: f64,
    pub quit: bool,
    pub showing: Showing,
}

pub fn live_version(opts: &SendOpts) -> Result<(u8, u16, u16)> {
    if !io::stdout().is_terminal() {
        bail!("stdout is not a terminal; use --frames-out <dir> to write frames as images");
    }
    let (cols, rows) = terminal::size().context("cannot read the terminal size")?;
    let (width, height) = (cols as usize, rows as usize);
    let version = match &opts.resend {
        Some(code) => choose_live_version(Some(version_for(code, opts.qr_version, opts.ec)?), opts.ec, width, height)
            .context("a resend needs the QR version of the first run")?,
        None => choose_live_version(opts.qr_version, opts.ec, width, height)?,
    };
    Ok((version, cols, rows))
}

fn live(opts: &SendOpts, prepared: &Prepared) -> Result<State> {
    let done = live_loop(opts, prepared, &mut |_| Tick::default())?;
    let (sent, needed, secs) = (done.frames_shown as f64, done.frames_needed, done.seconds.max(1e-9));
    eprintln!(
        "sent {} frames in {:.1} s ({:.1} fps, {:.1} KB/s on screen, {:.1}x the {needed} frames needed)",
        done.frames_shown,
        done.seconds,
        sent / secs,
        sent * done.symbol_size as f64 / 1024.0 / secs,
        sent / needed as f64,
    );
    eprintln!("{}", done.showing.verdict());
    Ok(done.showing.state)
}

pub fn live_loop(
    opts: &SendOpts,
    prepared: &Prepared,
    after_frame: &mut dyn FnMut(u64) -> Tick,
) -> Result<LiveSummary> {
    let (version, cols, rows) = live_version(opts)?;
    let mut maker = FrameMaker::for_opts(opts, &prepared.payload, version)?;
    let needed = maker.frames_needed();
    let symbol = maker.symbol_size() as f64;
    let body = protocol::body_start(&prepared.payload).unwrap_or(0) as u64;
    let meta = protocol::peek(&prepared.payload).filter(|_| opts.resend.is_none());
    let showing = |maker: &FrameMaker, frames: u64, state: State| Showing {
        state,
        shown: maker.stream.shown(),
        planned: needed,
        frames,
        fps: opts.fps,
        resend: opts.resend.is_some(),
        files: meta.as_ref().map(|meta| maker.files(meta, body, prepared.payload.len() as u64)).unwrap_or_default(),
    };

    let qr_cols = render::terminal_cols(version, QUIET) as u16;
    let qr_rows = render::terminal_rows(version, QUIET) as u16;
    let static_status = format!(
        "v{version}-{} {} B/frame x {} fps = {:.1} KB/s | {} in {needed} frames (~{:.0} s)",
        render::ec_name(opts.ec),
        maker.symbol_size(),
        opts.fps,
        symbol * opts.fps / 1024.0,
        human_bytes(prepared.payload.len() as u64),
        needed as f64 / opts.fps,
    );

    let automatic = opts.qr_version.is_none() && opts.resend.is_none();
    let tip = window_tip(version, opts.ec).filter(|_| automatic);

    let frame_time = Duration::from_secs_f64(1.0 / opts.fps);
    let started = Instant::now();
    let mut sent = 0u64;
    let mut quit = false;
    let mut paused = false;
    let mut idle = Duration::ZERO;
    let mut current: Option<QrMatrix> = None;
    let mut note: Option<String> = None;
    {
        let _guard = TerminalGuard::enter()?;
        let mut out = BufWriter::with_capacity(1 << 17, io::stdout());
        let mut next_at = Instant::now();
        let (mut cols, mut rows) = (cols, rows);

        'frames: loop {
            while event::poll(Duration::ZERO)? {
                match event::read()? {
                    Event::Resize(c, r) => {
                        cols = c;
                        rows = r;
                        queue!(out, Clear(ClearType::All))?;
                    }
                    event => match control::command(&event) {
                        Some(Command::Stop) => {
                            quit = true;
                            break 'frames;
                        }
                        Some(Command::Pause) => paused = !paused,
                        None => {}
                    },
                }
            }

            let qr = match current.take().filter(|_| paused) {
                Some(shown) => shown,
                None => {
                    sent += 1;
                    maker.next_qr()?
                }
            };
            let left = cols.saturating_sub(qr_cols) / 2;
            queue!(out, BeginSynchronizedUpdate)?;
            if qr_cols > cols || qr_rows + 1 > rows {
                queue!(out, Clear(ClearType::All), MoveTo(0, 0))?;
                write!(out, "terminal too small for v{version}: need {}x{}", qr_cols, qr_rows + 1)?;
            } else {
                for (row, line) in render::ansi_lines(&qr, QUIET).iter().enumerate() {
                    queue!(out, MoveTo(left, row as u16))?;
                    out.write_all(line.as_bytes())?;
                }
                let details = format!("{static_status} | frame {sent}");
                let state = if paused { State::Paused } else { State::InProgress };
                let first = remark(note.as_deref(), tip.as_deref(), sent, opts.fps);
                let lines = showing(&maker, sent, state).lines(first, &details, cols as usize, (rows - qr_rows) as usize);
                queue!(out, MoveTo(0, qr_rows), Clear(ClearType::FromCursorDown))?;
                for (row, line) in lines.iter().enumerate() {
                    queue!(out, MoveTo(0, qr_rows + row as u16))?;
                    out.write_all(line.as_bytes())?;
                }
            }
            queue!(out, EndSynchronizedUpdate)?;
            out.flush()?;

            let tick = after_frame(sent);
            note = tick.note;
            if tick.stop || opts.max_frames.is_some_and(|max| sent >= max) {
                break;
            }
            current = Some(qr);
            if paused {
                let waiting = Instant::now();
                event::poll(PAUSE_TICK)?;
                idle += waiting.elapsed();
                next_at = Instant::now();
                continue;
            }
            next_at += frame_time;
            let now = Instant::now();
            if next_at > now {
                std::thread::sleep(next_at - now);
            } else {
                next_at = now;
            }
        }
    }

    let complete = maker.stream.shown() >= needed;
    Ok(LiveSummary {
        version,
        symbol_size: maker.symbol_size() as usize,
        frames_needed: needed,
        frames_shown: sent,
        seconds: started.elapsed().saturating_sub(idle).as_secs_f64(),
        quit,
        showing: showing(&maker, sent, if complete { State::Finished } else { State::Stopped }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_size_leaves_room_for_the_header() {
        assert_eq!(symbol_size_for(20, EcLevel::L).unwrap(), 832);
        assert_eq!(symbol_size_for(40, EcLevel::L).unwrap(), 2928);
        assert_eq!(symbol_size_for(3, EcLevel::L).unwrap(), 28);
        assert!(symbol_size_for(1, EcLevel::L).is_err());
        assert!(symbol_size_for(2, EcLevel::L).is_err());
    }

    #[test]
    fn every_frame_fits_its_qr_version() {
        let payload = vec![7u8; 5000];
        for version in [3u8, 10, 20, 40] {
            let mut maker = FrameMaker::with_transfer_id(&payload, version, EcLevel::L, 1).unwrap();
            let capacity = render::capacity(version, EcLevel::L).unwrap();
            for _ in 0..maker.frames_needed() + 20 {
                let bytes = maker.next_frame_bytes();
                assert!(bytes.len() <= capacity, "v{version}: {} > {capacity}", bytes.len());
                assert_eq!(bytes.len(), maker.symbol_size() as usize + FRAME_OVERHEAD);
            }
            maker.next_qr().unwrap();
        }
    }

    #[test]
    fn a_restarted_sender_shows_the_same_transfer() {
        let first = FrameMaker::new(&[7u8; 5000], 20, EcLevel::L).unwrap().next_frame_bytes();
        assert_eq!(FrameMaker::new(&[7u8; 5000], 20, EcLevel::L).unwrap().next_frame_bytes(), first);
        assert_ne!(FrameMaker::new(&[8u8; 5000], 20, EcLevel::L).unwrap().next_frame_bytes()[1..5], first[1..5]);
        assert_ne!(FrameMaker::new(&[7u8; 5000], 15, EcLevel::L).unwrap().next_frame_bytes()[5..17], first[5..17]);
    }

    #[test]
    fn requested_version_must_fit_the_terminal() {
        assert_eq!(choose_live_version(Some(20), EcLevel::L, 101, 52).unwrap(), 20);
        let err = choose_live_version(Some(20), EcLevel::L, 80, 24).unwrap_err().to_string();
        assert!(err.contains("101x52"), "{err}");
        assert!(err.contains("largest version that fits here is 6"), "{err}");
        assert!(choose_live_version(Some(20), EcLevel::L, 20, 8).unwrap_err().to_string().contains("no version fits"));
        assert_eq!(choose_live_version(None, EcLevel::L, 80, 24).unwrap(), 6);
        assert!(choose_live_version(None, EcLevel::L, 20, 8).is_err());
        assert!(choose_live_version(None, EcLevel::L, 33, 18).is_ok());
        let err = choose_live_version(None, EcLevel::H, 33, 18).unwrap_err().to_string();
        assert!(err.contains("terminal is too small"), "{err}");
    }

    #[test]
    fn auto_stays_at_a_version_that_a_camera_can_read() {
        for (cols, rows) in [(81, 42), (101, 52), (500, 500)] {
            assert_eq!(choose_live_version(None, EcLevel::L, cols, rows).unwrap(), 15, "{cols}x{rows}");
        }
        assert_eq!(choose_live_version(None, EcLevel::L, 80, 42).unwrap(), 14);
        assert_eq!(choose_live_version(Some(40), EcLevel::L, 500, 500).unwrap(), 40);
        let error = choose_live_version(Some(40), EcLevel::L, 101, 52).unwrap_err().to_string();
        assert!(error.contains("fits here is 20 (`--qr-version 20`)"), "{error}");
    }

    #[test]
    fn a_small_window_gets_a_tip_that_fits_it() {
        let tip = window_tip(6, EcLevel::L).unwrap();
        assert!(tip.contains("81x42") && tip.contains("4.7x"), "{tip}");
        assert!(tip.len() <= 80, "{tip}");
        assert_eq!(window_tip(15, EcLevel::L), None);
        assert_eq!(window_tip(20, EcLevel::L), None);
        assert_eq!(remark(None, Some("tip"), 100, 10.0), Some("tip"));
        assert_eq!(remark(None, Some("tip"), 101, 10.0), None, "the progress must come back");
        assert_eq!(remark(Some("note"), Some("tip"), 1, 10.0), Some("note"));
    }

    #[test]
    fn numbers_that_make_no_sense_are_refused() {
        for fps in [0.0, -1.0, 1e-300, f64::NAN, f64::INFINITY, 241.0] {
            assert!(check_fps(fps).is_err(), "{fps}");
        }
        assert!(check_fps(0.1).is_ok() && check_fps(240.0).is_ok());
    }

    #[test]
    fn human_sizes() {
        assert_eq!(human_bytes(12), "12 B");
        assert_eq!(human_bytes(2048), "2.0 KB");
        assert_eq!(human_bytes(3 * 1024 * 1024), "3.00 MB");
    }

    #[test]
    fn a_resend_uses_the_version_of_the_first_run() {
        let code: ResendCode = "00f321c4-832-45-16".parse().unwrap();
        assert_eq!(version_for(&code, None, EcLevel::L).unwrap(), 20);
        assert_eq!(version_for(&code, Some(20), EcLevel::L).unwrap(), 20);
        let error = version_for(&code, Some(15), EcLevel::L).unwrap_err().to_string();
        assert!(error.contains("version 20, not 15"), "{error}");
        let error = version_for(&ResendCode { symbol_size: 833, ..code }, None, EcLevel::L).unwrap_err().to_string();
        assert!(error.contains("--ec"), "{error}");
    }
}
