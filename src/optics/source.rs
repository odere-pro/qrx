use anyhow::{Context, Result, bail};
use image::{GrayImage, RgbImage, imageops};
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};

use crate::bundle::printable;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceSpec {
    Camera(u32),
    Iphone,
    Images(PathBuf),
    Video(PathBuf),
    Watch(PathBuf),
}

impl FromStr for SourceSpec {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        if s == "camera" {
            return Ok(SourceSpec::Camera(0));
        }
        if s == "iphone" {
            return Ok(SourceSpec::Iphone);
        }
        if let Some(index) = s.strip_prefix("camera:") {
            return index.parse().map(SourceSpec::Camera).map_err(|_| format!("bad camera index {index:?}"));
        }
        if let Some(dir) = s.strip_prefix("images:") {
            return Ok(SourceSpec::Images(PathBuf::from(dir)));
        }
        if let Some(file) = s.strip_prefix("video:") {
            return Ok(SourceSpec::Video(PathBuf::from(file)));
        }
        if let Some(file) = s.strip_prefix("watch:") {
            return Ok(SourceSpec::Watch(PathBuf::from(file)));
        }
        Err(format!("source must be camera[:N], iphone, images:<dir> or video:<file>, got {s:?}"))
    }
}

impl std::fmt::Display for SourceSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceSpec::Camera(index) => write!(f, "camera:{index}"),
            SourceSpec::Iphone => write!(f, "iphone"),
            SourceSpec::Images(dir) => write!(f, "images:{}", dir.display()),
            SourceSpec::Video(file) => write!(f, "video:{}", file.display()),
            SourceSpec::Watch(file) => write!(f, "watch:{}", file.display()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picture {
    Gray(GrayImage),
    Colour(RgbImage),
}

impl Picture {
    pub fn size(&self) -> (u32, u32) {
        match self {
            Picture::Gray(image) => image.dimensions(),
            Picture::Colour(image) => image.dimensions(),
        }
    }

    pub fn into_gray(self) -> GrayImage {
        match self {
            Picture::Gray(image) => image,
            Picture::Colour(image) => imageops::grayscale(&image),
        }
    }

    fn save(&self, path: &Path) -> image::ImageResult<()> {
        match self {
            Picture::Gray(image) => image.save(path),
            Picture::Colour(image) => image.save(path),
        }
    }
}

pub trait FrameSource: Send {
    fn next_frame(&mut self) -> Result<Option<GrayImage>>;

    fn next_picture(&mut self) -> Result<Option<Picture>> {
        Ok(self.next_frame()?.map(Picture::Gray))
    }
    fn label(&self) -> String;
    fn is_live(&self) -> bool;

    fn stopper(&self) -> Option<Box<dyn Fn() + Send>> {
        None
    }
}

const PICTURE_EVERY: Duration = Duration::from_secs(2);
const WATCH_EVERY: Duration = Duration::from_millis(2);

pub struct KeepingPicture {
    inner: Box<dyn FrameSource>,
    path: PathBuf,
    saved: Option<Instant>,
}

impl KeepingPicture {
    pub fn new(inner: Box<dyn FrameSource>, path: &Path) -> Self {
        KeepingPicture { inner, path: path.to_path_buf(), saved: None }
    }
}

pub fn check_picture_path(path: &Path) -> Result<()> {
    if path.extension().is_none_or(|kind| !kind.eq_ignore_ascii_case("png")) {
        bail!("the picture must be a .png file, got {}", path.display());
    }
    if std::fs::symlink_metadata(path).is_ok() {
        bail!("{} already exists; choose another name for the picture", path.display());
    }
    Ok(())
}

impl FrameSource for KeepingPicture {
    fn next_frame(&mut self) -> Result<Option<GrayImage>> {
        Ok(self.next_picture()?.map(Picture::into_gray))
    }

    fn next_picture(&mut self) -> Result<Option<Picture>> {
        let picture = self.inner.next_picture()?;
        if let Some(image) = picture.as_ref().filter(|_| self.saved.is_none_or(|at| at.elapsed() >= PICTURE_EVERY)) {
            image.save(&self.path).with_context(|| format!("cannot write {}", self.path.display()))?;
            self.saved = Some(Instant::now());
        }
        Ok(picture)
    }

    fn label(&self) -> String {
        self.inner.label()
    }

    fn is_live(&self) -> bool {
        self.inner.is_live()
    }

    fn stopper(&self) -> Option<Box<dyn Fn() + Send>> {
        self.inner.stopper()
    }
}

fn first_that_opens<T>(
    cameras: &[(u32, String)],
    say: &dyn Fn(&str),
    open: &mut dyn FnMut(u32) -> Result<T>,
) -> Result<T> {
    let mut last_error = None;
    for (index, name) in cameras {
        let name = printable(name);
        say(&format!("using camera {index}, {name}"));
        match open(*index) {
            Ok(opened) => return Ok(opened),
            Err(error) => {
                say(&format!("camera {index}, {name}, gave no picture"));
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("no camera to open")))
}

fn open_iphone(deadline: Option<Instant>, say: &dyn Fn(&str), colour: bool) -> Result<FfmpegSource> {
    let listing = camera::list()?;
    let cameras = camera::find_iphones(&listing);
    if cameras.is_empty() {
        bail!(
            "no iPhone camera found. Unlock the iPhone, keep it near this Mac, and turn on Continuity Camera under \
             Settings > General > AirPlay & Continuity. These devices are available:\n{}",
            listing.lines().map(printable).collect::<Vec<_>>().join("\n")
        );
    }
    first_that_opens(&cameras, say, &mut |index| {
        if deadline.is_some_and(|at| Instant::now() >= at) {
            bail!("no time left to open camera {index}");
        }
        FfmpegSource::camera(index, deadline, colour)
    })
}

pub fn open(spec: &SourceSpec, deadline: Option<Instant>, say: &dyn Fn(&str)) -> Result<Box<dyn FrameSource>> {
    open_as(spec, deadline, say, false)
}

pub fn open_in_colour(spec: &SourceSpec, deadline: Option<Instant>, say: &dyn Fn(&str)) -> Result<Box<dyn FrameSource>> {
    open_as(spec, deadline, say, true)
}

fn open_as(spec: &SourceSpec, deadline: Option<Instant>, say: &dyn Fn(&str), colour: bool) -> Result<Box<dyn FrameSource>> {
    Ok(match spec {
        SourceSpec::Images(dir) => Box::new(ImageDirSource::open(dir)?),
        SourceSpec::Video(file) => Box::new(FfmpegSource::video(file)?),
        SourceSpec::Watch(file) => Box::new(WatchedFile::new(file)),
        SourceSpec::Camera(index) => Box::new(FfmpegSource::camera(*index, deadline, colour)?),
        SourceSpec::Iphone => Box::new(open_iphone(deadline, say, colour)?),
    })
}

pub fn image_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let known = |ext: &str| ["png", "jpg", "jpeg", "gif"].iter().any(|k| ext.eq_ignore_ascii_case(k));
    let hidden = |path: &Path| path.file_name().is_some_and(|name| name.as_encoded_bytes().starts_with(b"."));
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| !hidden(path) && path.extension().and_then(|ext| ext.to_str()).is_some_and(known))
        .collect();
    files.sort();
    Ok(files)
}

pub fn prepare_frame_folder(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let files = image_files(dir).with_context(|| format!("cannot list {}", dir.display()))?;
    if !files.is_empty() {
        bail!(
            "{} already holds {} images, which would be mixed up with the new frames; use another folder or delete it first",
            dir.display(),
            files.len()
        );
    }
    Ok(())
}

pub struct ImageDirSource {
    dir: PathBuf,
    files: Vec<PathBuf>,
    next: usize,
    readable: usize,
}

impl ImageDirSource {
    pub fn open(dir: &Path) -> Result<Self> {
        let files = image_files(dir).with_context(|| format!("cannot list {}", dir.display()))?;
        if files.is_empty() {
            bail!("no image files in {}", dir.display());
        }
        Ok(ImageDirSource { dir: dir.to_path_buf(), files, next: 0, readable: 0 })
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

impl FrameSource for ImageDirSource {
    fn next_frame(&mut self) -> Result<Option<GrayImage>> {
        while let Some(path) = self.files.get(self.next) {
            self.next += 1;
            match image::open(path) {
                Ok(image) => {
                    self.readable += 1;
                    return Ok(Some(image.into_luma8()));
                }
                Err(error) => eprintln!("qrx: skipping {}: {error}", path.display()),
            }
        }
        if self.readable == 0 {
            bail!("none of the {} images in {} could be read", self.files.len(), self.dir.display());
        }
        Ok(None)
    }

    fn label(&self) -> String {
        format!("images:{} ({} files)", self.dir.display(), self.files.len())
    }

    fn is_live(&self) -> bool {
        false
    }
}

pub struct WatchedFile {
    file: PathBuf,
    last: Option<(u64, SystemTime)>,
    stopped: Arc<AtomicBool>,
}

impl WatchedFile {
    pub fn new(file: &Path) -> Self {
        WatchedFile { file: file.to_path_buf(), last: None, stopped: Arc::default() }
    }

    fn read_if_new(&mut self) -> Result<Option<Picture>> {
        let Ok(file) = File::open(&self.file) else {
            return Ok(None);
        };
        let meta = file.metadata()?;
        let now = (meta.ino(), meta.modified()?);
        if self.last == Some(now) {
            return Ok(None);
        }
        self.last = Some(now);
        read_pnm(&mut BufReader::new(file))
    }
}

impl FrameSource for WatchedFile {
    fn next_frame(&mut self) -> Result<Option<GrayImage>> {
        Ok(self.next_picture()?.map(Picture::into_gray))
    }

    fn next_picture(&mut self) -> Result<Option<Picture>> {
        while !self.stopped.load(Ordering::SeqCst) {
            if let Some(picture) = self.read_if_new()? {
                return Ok(Some(picture));
            }
            std::thread::sleep(WATCH_EVERY);
        }
        Ok(None)
    }

    fn label(&self) -> String {
        format!("watch:{}", self.file.display())
    }

    fn is_live(&self) -> bool {
        true
    }

    fn stopper(&self) -> Option<Box<dyn Fn() + Send>> {
        let stopped = self.stopped.clone();
        Some(Box::new(move || stopped.store(true, Ordering::SeqCst)))
    }
}

pub struct FfmpegSource {
    child: Arc<Mutex<Child>>,
    reader: BufReader<ChildStdout>,
    label: String,
    live: bool,
    pending: Option<Picture>,
    frames_read: u64,
    errors: Arc<Mutex<String>>,
}

fn passthrough_flag(version: &str) -> &'static str {
    let number = version.split_whitespace().nth(2).unwrap_or_default();
    let mut parts = number.trim_start_matches('n').split(|c: char| !c.is_ascii_digit()).map(|part| part.parse().ok());
    let (major, minor): (Option<u32>, Option<u32>) = (parts.next().flatten(), parts.next().flatten());
    if major.is_some_and(|major| (major, minor.unwrap_or(0)) < (5, 1)) { "-vsync" } else { "-fps_mode" }
}

fn installed_passthrough_flag() -> &'static str {
    static FLAG: OnceLock<&'static str> = OnceLock::new();
    FLAG.get_or_init(|| {
        let output = Command::new("ffmpeg").arg("-version").stdin(Stdio::null()).output();
        passthrough_flag(&output.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default())
    })
}

impl FfmpegSource {
    fn spawn(input_args: &[String], label: String, live: bool, colour: bool) -> Result<Self> {
        let (codec, pixels) = if colour { ("ppm", "rgb24") } else { ("pgm", "gray") };
        let mut child = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
            .args(input_args)
            .args([installed_passthrough_flag(), "passthrough"])
            .args(["-f", "image2pipe", "-c:v", codec, "-pix_fmt", pixels, "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| match e.kind() {
                ErrorKind::NotFound => anyhow::anyhow!("ffmpeg is not installed or not on PATH; it is needed for {label}"),
                _ => anyhow::Error::new(e).context("cannot start ffmpeg"),
            })?;
        let stdout = child.stdout.take().context("ffmpeg has no output pipe")?;

        let errors = Arc::new(Mutex::new(String::new()));
        if let Some(mut stderr) = child.stderr.take() {
            let sink = Arc::clone(&errors);
            std::thread::spawn(move || {
                let mut chunk = [0u8; 4096];
                while let Ok(n) = stderr.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    let mut text = sink.lock().unwrap();
                    if text.len() < 16 * 1024 {
                        text.push_str(&String::from_utf8_lossy(&chunk[..n]));
                    }
                }
            });
        }
        let child = Arc::new(Mutex::new(child));
        handle_interrupts();
        kill_on_interrupt(&child);
        Ok(FfmpegSource {
            child,
            reader: BufReader::with_capacity(1 << 20, stdout),
            label,
            live,
            pending: None,
            frames_read: 0,
            errors,
        })
    }

    fn failure_text(&mut self) -> String {
        self.stop();
        std::thread::sleep(std::time::Duration::from_millis(50));
        self.errors.lock().unwrap().trim().to_string()
    }

    pub fn video(file: &Path) -> Result<Self> {
        if !file.exists() || file.is_dir() {
            bail!("video file {} not found", file.display());
        }
        let args = vec!["-i".to_string(), file.to_string_lossy().into_owned()];
        Self::spawn(&args, format!("video:{}", file.display()), false, false)
    }

    fn camera_args(index: u32, size: Option<&str>, fps: Option<&str>) -> Result<Vec<String>> {
        let (format, device) = if cfg!(target_os = "macos") {
            ("avfoundation", format!("{index}:none"))
        } else if cfg!(target_os = "linux") {
            ("v4l2", format!("/dev/video{index}"))
        } else {
            bail!("camera capture through ffmpeg is only set up for macOS and Linux");
        };
        let mut args = vec!["-f".to_string(), format.to_string()];
        if let Some(fps) = fps {
            args.extend(["-framerate".to_string(), fps.to_string()]);
        }
        if let Some(size) = size {
            args.extend(["-video_size".to_string(), size.to_string()]);
        }
        args.extend(["-i".to_string(), device]);
        Ok(args)
    }

    fn stop(&mut self) {
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }

    fn first_frame(&mut self, timeout: Duration) -> FirstFrame {
        let finished = Arc::new(AtomicBool::new(false));
        let timed_out = Arc::new(AtomicBool::new(false));
        let watchdog = {
            let (finished, timed_out, child) = (finished.clone(), timed_out.clone(), self.child.clone());
            std::thread::spawn(move || {
                let deadline = Instant::now() + timeout;
                while Instant::now() < deadline {
                    if finished.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                if !finished.load(Ordering::SeqCst) {
                    timed_out.store(true, Ordering::SeqCst);
                    let _ = child.lock().unwrap().kill();
                }
            })
        };
        let result = read_pnm(&mut self.reader);
        finished.store(true, Ordering::SeqCst);
        let _ = watchdog.join();
        if timed_out.load(Ordering::SeqCst) {
            return FirstFrame::TimedOut;
        }
        match result {
            Ok(Some(frame)) => FirstFrame::Got(frame),
            Ok(None) => FirstFrame::Ended,
            Err(e) => FirstFrame::Failed(e),
        }
    }

    pub fn camera(index: u32, deadline: Option<Instant>, colour: bool) -> Result<Self> {
        let modes = [(Some("1920x1080"), Some("30")), (Some("1280x720"), Some("30")), (None, Some("30")), (None, None)];
        let mut last_error = String::new();
        for (size, fps) in modes {
            let args = Self::camera_args(index, size, fps)?;
            let mut source = Self::spawn(&args, format!("camera:{index}"), true, colour)?;
            let left = deadline.map(|at| at.saturating_duration_since(Instant::now()));
            let timeout = left.map_or(FIRST_FRAME_TIMEOUT, |left| left.min(FIRST_FRAME_TIMEOUT));
            match source.first_frame(timeout) {
                FirstFrame::Got(frame) => {
                    source.label = format!("camera:{index} ({}x{})", frame.size().0, frame.size().1);
                    source.pending = Some(frame);
                    return Ok(source);
                }
                FirstFrame::Ended => last_error = source.failure_text(),
                FirstFrame::Failed(e) => last_error = format!("{e:#}; {}", source.failure_text()),
                FirstFrame::TimedOut => {
                    source.stop();
                    bail!(
                        "camera {index} gave no picture within {:.0} s.{}",
                        timeout.as_secs_f64(),
                        permission_hint()
                    )
                }
            }
        }
        bail!(
            "cannot open camera {index}; see `qrx recv --list-cameras`\nffmpeg said: {last_error}{}",
            permission_hint()
        )
    }
}

impl FrameSource for FfmpegSource {
    fn next_frame(&mut self) -> Result<Option<GrayImage>> {
        Ok(self.next_picture()?.map(Picture::into_gray))
    }

    fn next_picture(&mut self) -> Result<Option<Picture>> {
        if let Some(frame) = self.pending.take() {
            self.frames_read += 1;
            return Ok(Some(frame));
        }
        match read_pnm(&mut self.reader)? {
            Some(frame) => {
                self.frames_read += 1;
                Ok(Some(frame))
            }
            None if self.frames_read == 0 => {
                let said = self.failure_text();
                bail!("{} produced no frames{}", self.label, if said.is_empty() { String::new() } else { format!(": {said}") })
            }
            None => Ok(None),
        }
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn is_live(&self) -> bool {
        self.live
    }

    fn stopper(&self) -> Option<Box<dyn Fn() + Send>> {
        let child = Arc::downgrade(&self.child);
        Some(Box::new(move || {
            if let Some(child) = child.upgrade()
                && let Ok(mut child) = child.try_lock()
            {
                let _ = child.kill();
            }
        }))
    }
}

impl Drop for FfmpegSource {
    fn drop(&mut self) {
        self.stop();
    }
}

static CHILDREN: Mutex<Vec<Weak<Mutex<Child>>>> = Mutex::new(Vec::new());
static INTERRUPT_HANDLER: Once = Once::new();
static INTERRUPT_NOTE: Mutex<Option<String>> = Mutex::new(None);
static STOPS_SOFTLY: AtomicBool = AtomicBool::new(false);
static STOP_IS_ASKED: AtomicBool = AtomicBool::new(false);

pub fn handle_interrupts() {
    INTERRUPT_HANDLER.call_once(|| {
        let _ = ctrlc::set_handler(|| {
            if STOPS_SOFTLY.load(Ordering::SeqCst) && !STOP_IS_ASKED.swap(true, Ordering::SeqCst) {
                return;
            }
            interrupt()
        });
    });
}

pub fn stop_softly(is_on: bool) {
    STOP_IS_ASKED.store(false, Ordering::SeqCst);
    STOPS_SOFTLY.store(is_on, Ordering::SeqCst);
}

pub fn stop_is_asked() -> bool {
    STOP_IS_ASKED.load(Ordering::SeqCst)
}

pub fn interrupt() -> ! {
    stop_all();
    let _unpacked = crate::bundle::stop_unpacking();
    let _screen = crate::send::release_terminal();
    crate::control::restore_keys();
    let mut errors = std::io::stderr().lock();
    let _ = writeln!(errors);
    if let Some(note) = INTERRUPT_NOTE.try_lock().ok().and_then(|note| note.clone()) {
        let _ = writeln!(errors, "{note}");
    }
    std::process::exit(130);
}

pub fn say_when_interrupted(note: Option<String>) {
    *INTERRUPT_NOTE.lock().unwrap_or_else(PoisonError::into_inner) = note;
}

fn kill_on_interrupt(child: &Arc<Mutex<Child>>) {
    let mut list = CHILDREN.lock().unwrap();
    list.retain(|c| c.strong_count() > 0);
    list.push(Arc::downgrade(child));
}

pub fn stop_all() {
    let children: Vec<_> = match CHILDREN.lock() {
        Ok(list) => list.iter().filter_map(Weak::upgrade).collect(),
        Err(_) => Vec::new(),
    };
    for child in children {
        if let Ok(mut child) = child.try_lock() {
            let _ = child.kill();
        }
    }
}

const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(15);

enum FirstFrame {
    Got(Picture),
    Ended,
    TimedOut,
    Failed(anyhow::Error),
}

fn permission_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "\nmacOS may be waiting for permission. In System Settings > Privacy & Security, allow Camera \
         (for a camera) or Screen & System Audio Recording (for a screen device) for the app this \
         terminal runs in, then quit and reopen that app."
    } else {
        ""
    }
}

fn read_pgm_number(reader: &mut impl BufRead) -> Result<usize> {
    let mut byte = [0u8; 1];
    loop {
        reader.read_exact(&mut byte).context("truncated PGM header")?;
        match byte[0] {
            b'#' => {
                let mut skipped = Vec::new();
                reader.read_until(b'\n', &mut skipped)?;
            }
            b if b.is_ascii_whitespace() => {}
            _ => break,
        }
    }
    let mut value = 0usize;
    loop {
        if !byte[0].is_ascii_digit() {
            bail!("malformed PGM header");
        }
        value = value.checked_mul(10).and_then(|v| v.checked_add((byte[0] - b'0') as usize)).context("PGM size overflow")?;
        reader.read_exact(&mut byte).context("truncated PGM header")?;
        if byte[0].is_ascii_whitespace() {
            return Ok(value);
        }
    }
}

pub fn read_pgm(reader: &mut impl BufRead) -> Result<Option<GrayImage>> {
    match read_pnm(reader)? {
        Some(Picture::Colour(_)) => bail!("frame stream is not PGM"),
        Some(Picture::Gray(image)) => Ok(Some(image)),
        None => Ok(None),
    }
}

pub fn read_pnm(reader: &mut impl BufRead) -> Result<Option<Picture>> {
    if reader.fill_buf().context("cannot read frame stream")?.is_empty() {
        return Ok(None);
    }
    let mut magic = [0u8; 2];
    reader.read_exact(&mut magic).context("truncated frame stream")?;
    let channels = match &magic {
        b"P5" => 1,
        b"P6" => 3,
        _ => bail!("frame stream is not PGM"),
    };
    let width = read_pgm_number(reader)?;
    let height = read_pgm_number(reader)?;
    let max = read_pgm_number(reader)?;
    if max != 255 {
        bail!("only 8-bit PGM frames are supported, got max value {max}");
    }
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        bail!("unreasonable frame size {width}x{height}");
    }
    let mut pixels = vec![0u8; width * height * channels];
    reader.read_exact(&mut pixels).context("truncated frame")?;
    let (width, height) = (width as u32, height as u32);
    Ok(match channels {
        1 => GrayImage::from_raw(width, height, pixels).map(Picture::Gray),
        _ => RgbImage::from_raw(width, height, pixels).map(Picture::Colour),
    })
}

pub mod camera {
    use anyhow::Result;
    use std::process::{Command, Stdio};

    fn devices(listing: &str) -> impl Iterator<Item = (u32, &str)> {
        listing.lines().filter_map(|line| {
            let (index, name) = line.trim().strip_prefix('[')?.split_once(']')?;
            Some((index.trim().parse().ok()?, name.trim()))
        })
    }

    pub fn find_screen(listing: &str) -> Option<u32> {
        devices(listing).find(|(_, name)| name.starts_with("Capture screen")).map(|(index, _)| index)
    }

    pub fn find_iphones(listing: &str) -> Vec<(u32, String)> {
        devices(listing)
            .filter(|(_, name)| name.contains("iPhone") && !name.contains("Desk View"))
            .map(|(index, name)| (index, name.to_string()))
            .collect()
    }

    pub fn choices(listing: &str) -> Vec<(u32, String)> {
        devices(listing)
            .filter(|(_, name)| !name.starts_with("Capture screen") && !name.contains("Desk View"))
            .map(|(index, name)| (index, name.to_string()))
            .collect()
    }

    pub fn screen() -> Result<u32> {
        if !cfg!(target_os = "macos") {
            anyhow::bail!("screen capture is only set up for macOS; pass --source to read something else");
        }
        let listing = list()?;
        find_screen(&listing).ok_or_else(|| {
            anyhow::anyhow!("no screen-capture device found; `qrx recv --list-cameras` shows what there is:\n{listing}")
        })
    }

    pub fn list() -> Result<String> {
        let args: &[&str] = if cfg!(target_os = "macos") {
            &["-hide_banner", "-f", "avfoundation", "-list_devices", "true", "-i", ""]
        } else if cfg!(target_os = "linux") {
            &["-hide_banner", "-sources", "v4l2"]
        } else {
            anyhow::bail!("camera listing is only set up for macOS and Linux");
        };
        let output = Command::new("ffmpeg")
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|_| anyhow::anyhow!("ffmpeg is not installed or not on PATH"))?;
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        let mut devices = Vec::new();
        let mut in_video = !cfg!(target_os = "macos");
        for line in text.lines() {
            if line.contains("AVFoundation video devices") {
                in_video = true;
                continue;
            }
            if line.contains("AVFoundation audio devices") {
                in_video = false;
                continue;
            }
            if in_video {
                let entry = line.rsplit_once("] [").map(|(_, rest)| format!("[{rest}")).unwrap_or_else(|| line.trim().to_string());
                if !entry.is_empty() && !entry.contains("Error opening input") && !entry.contains("Input/output error") {
                    devices.push(entry);
                }
            }
        }
        if devices.is_empty() {
            anyhow::bail!("no cameras found");
        }
        Ok(devices.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Luma;
    use std::io::Cursor;
    use tempfile::tempdir;

    #[test]
    fn capture_that_never_starts_times_out() {
        let dir = tempdir().unwrap();
        let fifo = dir.path().join("never");
        let made = Command::new("mkfifo").arg(&fifo).status().map(|s| s.success()).unwrap_or(false);
        let args: Vec<String> = ["-f", "rawvideo", "-pixel_format", "gray", "-video_size", "4x4", "-i", fifo.to_str().unwrap()]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let Ok(mut source) = FfmpegSource::spawn(&args, "test".to_string(), true, false) else {
            eprintln!("SKIPPED capture_that_never_starts_times_out: ffmpeg not installed");
            return;
        };
        if !made {
            eprintln!("SKIPPED capture_that_never_starts_times_out: mkfifo not available");
            return;
        }
        let started = Instant::now();
        assert!(matches!(source.first_frame(Duration::from_millis(400)), FirstFrame::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(5), "took {:?}", started.elapsed());
    }

    #[test]
    fn first_frame_arrives_before_the_timeout() {
        let args: Vec<String> = ["-f", "lavfi", "-i", "color=c=gray:s=32x24:r=10"].iter().map(|s| s.to_string()).collect();
        let Ok(mut source) = FfmpegSource::spawn(&args, "test".to_string(), true, false) else {
            eprintln!("SKIPPED first_frame_arrives_before_the_timeout: ffmpeg not installed");
            return;
        };
        match source.first_frame(Duration::from_secs(20)) {
            FirstFrame::Got(frame) => assert_eq!(frame.size(), (32, 24)),
            _ => panic!("expected a frame from the test source"),
        }
        assert!(source.next_frame().unwrap().is_some());
    }

    #[test]
    fn finds_the_screen_device_in_a_listing() {
        let listing = "[0] MacBook Pro Camera\n[1] iPhone Camera\n[6] Capture screen 0\n[7] Capture screen 1";
        assert_eq!(camera::find_screen(listing), Some(6));
        assert_eq!(camera::find_screen("[0] FaceTime HD Camera"), None);
        assert_eq!(camera::find_screen(""), None);
    }

    #[test]
    fn finds_iphone_cameras_but_not_desk_views() {
        let listing = "[0] FaceTime HD Camera\n[1] iPhone Camera\n[2] iPhone (Test) Camera\n[3] iPhone Desk View Camera\n\
                       [4] iPhone (Test) Desk View Camera\n[5] Capture screen 0";
        assert_eq!(camera::find_iphones(listing), [(1, "iPhone Camera".into()), (2, "iPhone (Test) Camera".into())]);
        assert!(camera::find_iphones("[0] FaceTime HD Camera\n[x] iPhone Camera").is_empty());
        assert!(camera::find_iphones("").is_empty());
    }

    #[test]
    fn the_next_iphone_is_tried_when_one_gives_no_picture() {
        let cameras = [(1, "iPhone Camera".to_string()), (2, "iPhone (Test) Camera".to_string())];
        let said = std::cell::RefCell::new(Vec::new());
        let say = |line: &str| said.borrow_mut().push(line.to_string());
        let opened = first_that_opens(&cameras, &say, &mut |index| if index == 2 { Ok(index) } else { bail!("dark") });
        assert_eq!(opened.unwrap(), 2);
        assert_eq!(
            said.take(),
            ["using camera 1, iPhone Camera", "camera 1, iPhone Camera, gave no picture", "using camera 2, iPhone (Test) Camera"]
        );
        let none: Result<u32> = first_that_opens(&cameras, &say, &mut |index| bail!("camera {index} is dark"));
        assert_eq!(none.unwrap_err().to_string(), "camera 2 is dark");
    }

    #[test]
    fn source_spec_parses() {
        assert_eq!("iphone".parse::<SourceSpec>().unwrap(), SourceSpec::Iphone);
        assert_eq!("camera".parse::<SourceSpec>().unwrap(), SourceSpec::Camera(0));
        assert_eq!("camera:2".parse::<SourceSpec>().unwrap(), SourceSpec::Camera(2));
        assert_eq!("images:/tmp/f".parse::<SourceSpec>().unwrap(), SourceSpec::Images("/tmp/f".into()));
        assert_eq!("video:a b.mp4".parse::<SourceSpec>().unwrap(), SourceSpec::Video("a b.mp4".into()));
        assert!("camera:x".parse::<SourceSpec>().is_err());
        assert!("webcam".parse::<SourceSpec>().is_err());
    }

    #[test]
    fn pgm_stream_of_frames() {
        let mut stream = Vec::new();
        stream.extend_from_slice(b"P5\n3 2\n255\n");
        stream.extend_from_slice(&[1, 2, 3, 4, 5, 6]);
        stream.extend_from_slice(b"P5\n# a comment\n2 1\n255\n");
        stream.extend_from_slice(b"\n ");
        let mut reader = Cursor::new(stream);

        let first = read_pgm(&mut reader).unwrap().unwrap();
        assert_eq!((first.width(), first.height()), (3, 2));
        assert_eq!(first.as_raw(), &[1, 2, 3, 4, 5, 6]);
        let second = read_pgm(&mut reader).unwrap().unwrap();
        assert_eq!(second.as_raw(), b"\n ");
        assert!(read_pgm(&mut reader).unwrap().is_none());
    }

    #[test]
    fn a_colour_picture_keeps_its_three_channels() {
        let mut reader = Cursor::new(b"P6\n2 1\n255\n\xff\x00\x00\x00\x00\xff".to_vec());
        let Some(Picture::Colour(picture)) = read_pnm(&mut reader).unwrap() else { panic!("not a colour picture") };
        assert_eq!((picture.get_pixel(0, 0).0, picture.get_pixel(1, 0).0), ([255, 0, 0], [0, 0, 255]));
        assert!(read_pnm(&mut reader).unwrap().is_none());
        let gray = Picture::Colour(picture).into_gray();
        assert!(gray.get_pixel(0, 0).0[0] > gray.get_pixel(1, 0).0[0], "red is lighter than blue");
        assert!(read_pnm(&mut Cursor::new(b"P6\n2 1\n255\n\xff\x00".to_vec())).is_err());
    }

    #[test]
    fn one_picture_is_kept_and_no_file_is_replaced() {
        let dir = tempdir().unwrap();
        for (name, shade) in [("a.png", 10u8), ("b.png", 20)] {
            GrayImage::from_pixel(4, 4, Luma([shade])).save(dir.path().join(name)).unwrap();
        }
        let kept = dir.path().join("kept.png");
        check_picture_path(&kept).unwrap();
        let mut source = KeepingPicture::new(Box::new(ImageDirSource::open(dir.path()).unwrap()), &kept);
        while source.next_frame().unwrap().is_some() {}
        assert_eq!(image::open(&kept).unwrap().into_luma8().get_pixel(0, 0).0[0], 10);
        assert!(check_picture_path(&kept).unwrap_err().to_string().contains("already exists"));
        assert!(check_picture_path(&dir.path().join("kept.txt")).is_err());
    }

    #[test]
    fn the_menu_offers_cameras_only() {
        let listing = "[0] FaceTime HD Camera\n[1] iPhone Camera\n[2] iPhone Desk View Camera\n[3] Capture screen 0";
        assert_eq!(camera::choices(listing), [(0, "FaceTime HD Camera".to_string()), (1, "iPhone Camera".to_string())]);
    }

    #[test]
    fn bad_pgm_is_an_error() {
        assert!(read_pgm(&mut Cursor::new(b"P6\n1 1\n255\nabc".to_vec())).is_err());
        assert!(read_pgm(&mut Cursor::new(b"P5\n4 4\n255\nab".to_vec())).is_err());
        assert!(read_pgm(&mut Cursor::new(b"P5\n1 1\n65535\nab".to_vec())).is_err());
    }

    #[test]
    fn image_dir_reads_in_name_order_and_skips_other_files() {
        let dir = tempdir().unwrap();
        for (name, shade) in [("frame-000002.png", 20u8), ("frame-000001.png", 10), ("frame-000010.png", 30)] {
            GrayImage::from_pixel(4, 4, Luma([shade])).save(dir.path().join(name)).unwrap();
        }
        std::fs::write(dir.path().join("notes.txt"), "not an image").unwrap();

        let mut source = ImageDirSource::open(dir.path()).unwrap();
        assert_eq!(source.len(), 3);
        assert!(!source.is_live());
        let mut shades = Vec::new();
        while let Some(frame) = source.next_frame().unwrap() {
            shades.push(frame.get_pixel(0, 0).0[0]);
        }
        assert_eq!(shades, vec![10, 20, 30]);
    }

    #[test]
    fn unreadable_images_are_skipped_not_fatal() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("._frame-000001.png"), "finder leftovers").unwrap();
        std::fs::write(dir.path().join("frame-000001.png"), "cut short").unwrap();
        let mut broken = ImageDirSource::open(dir.path()).unwrap();
        assert_eq!(broken.len(), 1);
        assert!(broken.next_frame().unwrap_err().to_string().contains("could be read"));

        GrayImage::from_pixel(4, 4, Luma([7])).save(dir.path().join("frame-000002.png")).unwrap();
        let mut source = ImageDirSource::open(dir.path()).unwrap();
        assert_eq!(source.next_frame().unwrap().unwrap().get_pixel(0, 0).0[0], 7);
        assert!(source.next_frame().unwrap().is_none());
    }

    #[test]
    fn frame_folders_are_not_mixed() {
        let dir = tempdir().unwrap();
        prepare_frame_folder(&dir.path().join("new/frames")).unwrap();
        std::fs::write(dir.path().join("notes.txt"), "").unwrap();
        prepare_frame_folder(dir.path()).unwrap();
        std::fs::write(dir.path().join("frame-000001.PNG"), "").unwrap();
        assert!(prepare_frame_folder(dir.path()).unwrap_err().to_string().contains("already holds 1 images"));
    }

    #[test]
    fn old_and_new_ffmpeg_get_the_flag_they_know() {
        for (version, flag) in [
            ("ffmpeg version 4.4.2-0ubuntu0.22.04.1 Copyright (c) 2000-2021", "-vsync"),
            ("ffmpeg version 5.0 Copyright", "-vsync"),
            ("ffmpeg version n5.0.3 Copyright", "-vsync"),
            ("ffmpeg version 5.1.6-0+deb12u1 Copyright", "-fps_mode"),
            ("ffmpeg version 9.1 Copyright", "-fps_mode"),
            ("ffmpeg version N-118000-gabcdef Copyright", "-fps_mode"),
            ("", "-fps_mode"),
        ] {
            assert_eq!(passthrough_flag(version), flag, "{version}");
        }
    }

    #[test]
    fn deep_colour_and_odd_timing_come_through_as_plain_pictures() {
        let input = "testsrc=s=32x24:r=30:d=0.5,format=yuv420p10le,settb=1/1000000,setpts=N*33333";
        let args: Vec<String> = ["-f", "lavfi", "-i", input].iter().map(|s| s.to_string()).collect();
        let Ok(mut source) = FfmpegSource::spawn(&args, "test".to_string(), false, true) else {
            eprintln!("SKIPPED deep_colour_and_odd_timing_come_through_as_plain_pictures: ffmpeg not installed");
            return;
        };
        let mut pictures = 0;
        while let Some(picture) = source.next_frame().unwrap() {
            assert_eq!((picture.width(), picture.height()), (32, 24));
            pictures += 1;
            assert!(pictures <= 15, "pictures were repeated");
        }
        assert_eq!(pictures, 15);
    }

    #[test]
    fn empty_or_missing_dir_is_an_error() {
        let dir = tempdir().unwrap();
        assert!(ImageDirSource::open(dir.path()).is_err());
        assert!(ImageDirSource::open(&dir.path().join("nope")).is_err());
    }
}
