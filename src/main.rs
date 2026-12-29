use anyhow::Result;
use clap::{Args, CommandFactory, Parser, Subcommand};
use qrcode::EcLevel;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use qrx::app::{self, AppOpts};
use qrx::protocol::MAX_BUNDLE_BYTES;
use qrx::recv::{self, RecvOpts};
use qrx::selftest::{self, SelfTestOpts};
use qrx::resend::ResendCode;
use qrx::send::{self, SendOpts};
use qrx::sim::{self, SimOpts};
use qrx::source::{self, SourceSpec};
use qrx::{guide, render, verify};

#[derive(Parser)]
#[command(name = "qrx", version, about = "Screen-to-screen file transfer over animated QR codes", after_help = "Run qrx on both laptops and let each camera see the other screen. qrx <paths> also offers these files. For a path that is also the name of a command, write ./send.", args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    link: LinkArgs,
}

#[derive(Args)]
struct LinkArgs {
    #[arg(help = "Files and folders to offer to the other laptop; more can be added later with the s key")]
    paths: Vec<PathBuf>,
    #[arg(short, long, default_value = "qrx-out", help = "Folder for the files that arrive")]
    out: PathBuf,
    #[arg(long, value_name = "N", conflicts_with = "source", help = "Camera that looks at the other laptop; `qrx recv --list-cameras` shows the numbers [default: the only one, or a menu]")]
    camera: Option<u32>,
    #[arg(long, help = "Choose the files that arrive; without it, all new files are saved and an existing file is never replaced")]
    ask: bool,
    #[arg(long, help = "Quit when both sides have nothing left to send")]
    once: bool,
    #[arg(long, requires = "once", help = "With --once: print the result as JSON")]
    json: bool,
    #[arg(long, value_name = "SECONDS", default_value_t = 600, help = "Close the app after this many seconds with nothing to do after a transfer; a key starts the time again. 0 keeps it open")]
    idle: u64,
    #[arg(long, default_value = "auto", value_parser = parse_fps, help = "Pictures per second, or `auto`: 5 to 30, by what the other side reads")]
    fps: Fps,
    #[arg(long, value_name = "N", default_value_t = 16, value_parser = clap::value_parser!(u8).range(1..), help = "Most data codes on the screen at once while this side sends")]
    codes: u8,
    #[arg(long, help = "Show black and white codes only. Without it, a side that sends shows three codes in one, in red, green and blue")]
    no_colour: bool,
    #[arg(long, value_name = "DIR", help = "Folder for the log file of this session, with file names, speeds and camera numbers. Default: QRX_LOG_DIR, or .qrx/logs in the home folder")]
    log_dir: Option<PathBuf>,
    #[arg(long, help = "Keep no log file")]
    no_log: bool,
    #[arg(long, default_value = "auto", value_parser = parse_qr_version, help = "QR version of the data code, 3..40, or `auto`: what gives the most data in this window, up to 20")]
    qr_version: QrVersion,
    #[arg(long, value_name = "SIZE", value_parser = parse_total, help = "Largest set of files to send or accept: bytes, or a number with K, M, G or T. Without it, there is no limit")]
    max_size: Option<u64>,
    #[arg(long, value_name = "FILE", help = "Keep one camera picture as this .png file, to see why no code is read; it shows everything in view")]
    save_picture: Option<PathBuf>,
    #[arg(long, hide = true)]
    source: Option<SourceSpec>,
    #[arg(long, hide = true)]
    test_screen: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Link two laptops and move files in both directions; the same as qrx with no command")]
    Start(LinkArgs),
    #[command(about = "Show files and folders as QR frames in this terminal")]
    Send(SendArgs),
    #[command(about = "Read QR frames from a camera, images or a video and write the files")]
    Recv(RecvArgs),
    #[command(about = "Degrade dumped frames the way a camera would, for testing")]
    Sim(SimArgs),
    #[command(about = "Compare two files or trees: paths, sizes, hashes, permissions")]
    Verify(VerifyArgs),
    #[command(about = "Send in this terminal and read the frames back from the screen, then compare")]
    Selftest(SelftestArgs),
}

#[derive(Args)]
struct SelftestArgs {
    #[arg(required = true, help = "Files and folders to send and read back")]
    paths: Vec<PathBuf>,
    #[arg(long, default_value_t = send::DEFAULT_FPS, help = "Frames per second")]
    fps: f64,
    #[arg(long, default_value = "auto", value_parser = parse_qr_version, help = "QR version 3..40, or `auto`: the largest that fits the terminal, up to 15")]
    qr_version: QrVersion,
    #[arg(long, default_value = "L", value_parser = render::parse_ec, help = "Error-correction level: L, M, Q or H")]
    ec: EcLevel,
    #[arg(long, help = "Send the bundle without zstd compression")]
    no_compress: bool,
    #[arg(long, help = "What reads the frames: camera:N, iphone, images:<dir> or video:<file> [default: the main screen]")]
    source: Option<SourceSpec>,
    #[arg(long, value_name = "SEC", help = "Give up after this many seconds [default: four passes plus 30]")]
    timeout: Option<f64>,
    #[arg(long, value_name = "DIR", help = "Keep the files read back in this folder; refuses names that already exist there")]
    keep: Option<PathBuf>,
    #[arg(long, help = "Print the result as JSON")]
    json: bool,
    #[arg(long, hide = true)]
    max_frames: Option<u64>,
}

#[derive(Args)]
struct SendArgs {
    #[arg(required = true, help = "Files and folders to send, or `-` for stdin")]
    paths: Vec<PathBuf>,
    #[arg(long, default_value_t = send::DEFAULT_FPS, help = "Frames per second")]
    fps: f64,
    #[arg(long, default_value = "auto", value_parser = parse_qr_version, help = "QR version 3..40, or `auto`: the largest that fits the terminal, up to 15")]
    qr_version: QrVersion,
    #[arg(long, default_value = "L", value_parser = render::parse_ec, help = "Error-correction level: L, M, Q or H")]
    ec: EcLevel,
    #[arg(long, help = "Send the bundle without zstd compression")]
    no_compress: bool,
    #[arg(long, value_name = "DIR", help = "Write frames as PNG files here instead of drawing them; the folder must hold no images yet")]
    frames_out: Option<PathBuf>,
    #[arg(long, default_value_t = 1.3, help = "With --frames-out: frames to write, as a multiple of the minimum")]
    overhead: f64,
    #[arg(long, default_value_t = 4, help = "With --frames-out: pixels per QR module")]
    px: u32,
    #[arg(long, default_value = "stdin.bin", help = "File name for stdin data on the receiving side")]
    name: String,
    #[arg(long, value_name = "CODE", help = "Send only the missing part of an unfinished transfer: the code that `recv` prints")]
    resend: Option<ResendCode>,
    #[arg(long, hide = true)]
    max_frames: Option<u64>,
}

#[derive(Args)]
struct RecvArgs {
    #[arg(short, long, default_value = "qrx-out", help = "Folder to unpack into")]
    out: PathBuf,
    #[arg(long, help = "camera[:N], iphone, images:<dir> or video:<file> [default: the camera, or a menu if there are several]")]
    source: Option<SourceSpec>,
    #[arg(long, help = "List cameras and exit")]
    list_cameras: bool,
    #[arg(long, value_name = "SEC", help = "Give up after this many seconds, counting the time to open the source")]
    timeout: Option<f64>,
    #[arg(long, value_name = "SIZE", default_value = "256M", value_parser = parse_size, help = "Largest transfer to accept, unpacked: bytes, or a number with K, M or G, up to 4G")]
    max_size: u64,
    #[arg(long, help = "Replace files and folders of the same name in the output folder")]
    force: bool,
    #[arg(long, hide = true, overrides_with = "no_resume")]
    resume: bool,
    #[arg(long, overrides_with = "resume", help = "Keep no packets of an unfinished transfer; without this, the next run continues from them")]
    no_resume: bool,
    #[arg(long, value_name = "FILE", help = "Keep one camera picture as this .png file, to see why no code is read; it shows everything in view")]
    save_picture: Option<PathBuf>,
    #[arg(long, help = "Print the result as JSON")]
    json: bool,
}

#[derive(Args)]
struct SimArgs {
    #[arg(help = "Folder of PNG frames from `send --frames-out`")]
    input: PathBuf,
    #[arg(help = "Folder to write the degraded frames to")]
    output: PathBuf,
    #[arg(long, default_value = "clean", help = "Starting point: clean, lossy or camera")]
    profile: String,
    #[arg(long, help = "Chance a frame is lost, 0..1")]
    drop: Option<f64>,
    #[arg(long, help = "Chance a frame is seen twice, 0..1")]
    dup: Option<f64>,
    #[arg(long, help = "Deliver frames in random order")]
    shuffle: bool,
    #[arg(long, help = "Gaussian blur sigma in pixels")]
    blur: Option<f32>,
    #[arg(long, help = "Noise amplitude, 0..1")]
    noise: Option<f64>,
    #[arg(long, help = "Resize factor")]
    scale: Option<f32>,
    #[arg(long, help = "Rotation in degrees")]
    rotate: Option<f32>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long, help = "Print the result as JSON")]
    json: bool,
}

#[derive(Args)]
struct VerifyArgs {
    #[arg(help = "What was sent")]
    expected: PathBuf,
    #[arg(help = "What arrived")]
    actual: PathBuf,
    #[arg(long, help = "Print the result as JSON")]
    json: bool,
}

#[derive(Clone, Copy)]
struct QrVersion(Option<u8>);

#[derive(Clone, Copy)]
struct Fps(Option<f64>);

fn parse_qr_version(s: &str) -> Result<QrVersion, String> {
    if s.eq_ignore_ascii_case("auto") {
        return Ok(QrVersion(None));
    }
    match s.parse::<u8>() {
        Ok(v) if (3..=40).contains(&v) => Ok(QrVersion(Some(v))),
        _ => Err(format!("QR version must be `auto` or 3..40, got {s:?}")),
    }
}

fn log_dir(given: Option<PathBuf>, no_log: bool) -> Option<PathBuf> {
    let from_home = || std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".qrx/logs"));
    let chosen = given.or_else(|| std::env::var_os("QRX_LOG_DIR").map(PathBuf::from)).or_else(from_home);
    chosen.filter(|dir| !no_log && !dir.as_os_str().is_empty())
}

fn parse_fps(s: &str) -> Result<Fps, String> {
    if s.eq_ignore_ascii_case("auto") {
        return Ok(Fps(None));
    }
    s.parse().map(|fps| Fps(Some(fps))).map_err(|_| format!("pictures per second must be `auto` or a number, got {s:?}"))
}

fn parse_bytes(s: &str) -> Option<u64> {
    let text = s.trim();
    let split = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let (digits, unit) = text.split_at(split);
    let scale: u64 = match unit.to_ascii_uppercase().as_str() {
        "" | "B" => 1,
        "K" | "KB" => 1 << 10,
        "M" | "MB" => 1 << 20,
        "G" | "GB" => 1 << 30,
        "T" | "TB" => 1 << 40,
        _ => return None,
    };
    digits.parse::<u64>().ok()?.checked_mul(scale).filter(|bytes| *bytes > 0)
}

fn parse_size(s: &str) -> Result<u64, String> {
    parse_bytes(s)
        .filter(|bytes| *bytes <= MAX_BUNDLE_BYTES)
        .ok_or_else(|| format!("size must be 1 byte to 4G, written like 500K, 64M or 1G, got {s:?}"))
}

fn parse_total(s: &str) -> Result<u64, String> {
    parse_bytes(s).ok_or_else(|| format!("size must be at least 1 byte, written like 500K, 64M, 8G or 1T, got {s:?}"))
}

fn emit(text: &str) -> Result<()> {
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(error) if error.kind() != ErrorKind::BrokenPipe => Err(error.into()),
        _ => Ok(()),
    }
}

fn report(json: bool, value: &impl serde::Serialize, text: impl FnOnce() -> String) -> Result<()> {
    emit(&if json { serde_json::to_string_pretty(value)? + "\n" } else { text() })
}

fn wants_json(command: &Command) -> bool {
    match command {
        Command::Send(_) => false,
        Command::Start(args) => args.json,
        Command::Recv(args) => args.json,
        Command::Sim(args) => args.json,
        Command::Verify(args) => args.json,
        Command::Selftest(args) => args.json,
    }
}

fn run(command: Command) -> Result<u8> {
    match command {
        Command::Start(args) => {
            let result = app::run(&AppOpts {
                paths: args.paths,
                out: args.out,
                source: args.source.or(args.camera.map(SourceSpec::Camera)),
                accept_new: !args.ask,
                once: args.once,
                idle: (args.idle > 0).then(|| Duration::from_secs(args.idle)),
                fps: args.fps.0,
                qr_version: args.qr_version.0,
                most_codes: args.codes.into(),
                colour: !args.no_colour,
                log_dir: log_dir(args.log_dir, args.no_log),
                max_bytes: args.max_size.unwrap_or(u64::MAX),
                picture: args.save_picture,
                test_screen: args.test_screen,
            })?;
            report(args.json, &result, || result.render())?;
            Ok(result.exit_code)
        }
        Command::Send(args) => {
            let done = send::run(&SendOpts {
                inputs: args.paths,
                stdin_name: args.name,
                fps: args.fps,
                qr_version: args.qr_version.0,
                ec: args.ec,
                compress: !args.no_compress,
                frames_out: args.frames_out,
                overhead: args.overhead,
                px: args.px,
                max_frames: args.max_frames,
                resend: args.resend,
            })?;
            emit(&done)?;
            Ok(0)
        }
        Command::Selftest(args) => {
            let result = selftest::run(&SelfTestOpts {
                send: SendOpts {
                    inputs: args.paths,
                    stdin_name: "stdin.bin".to_string(),
                    fps: args.fps,
                    qr_version: args.qr_version.0,
                    ec: args.ec,
                    compress: !args.no_compress,
                    frames_out: None,
                    overhead: 1.0,
                    px: 4,
                    max_frames: args.max_frames,
                    resend: None,
                },
                source: args.source,
                timeout: args.timeout,
                keep: args.keep,
                json: args.json,
            })?;
            report(args.json, &result, || result.render())?;
            Ok(result.exit_code)
        }
        Command::Recv(args) => {
            if args.list_cameras {
                emit(&format!("{}\n", source::camera::list()?))?;
                return Ok(0);
            }
            let result = recv::run(&RecvOpts {
                out: args.out,
                source: args.source,
                timeout: args.timeout,
                json: args.json,
                max_bytes: args.max_size,
                force: args.force,
                resume: args.resume || !args.no_resume,
                picture: args.save_picture,
            })?;
            report(args.json, &result, || result.render())?;
            Ok(result.exit_code)
        }
        Command::Sim(args) => {
            let mut opts = SimOpts::profile(&args.profile)?;
            opts.seed = args.seed;
            opts.shuffle |= args.shuffle;
            if let Some(v) = args.drop {
                opts.drop = v;
            }
            if let Some(v) = args.dup {
                opts.dup = v;
            }
            if let Some(v) = args.blur {
                opts.blur = v;
            }
            if let Some(v) = args.noise {
                opts.noise = v;
            }
            if let Some(v) = args.scale {
                opts.scale = v;
            }
            if let Some(v) = args.rotate {
                opts.rotate = v;
            }
            let done = sim::run(&args.input, &args.output, &opts)?;
            report(args.json, &done, || {
                format!(
                    "{} frames in, {} out ({} dropped, {} duplicated) -> {}\n",
                    done.input,
                    done.output,
                    done.dropped,
                    done.duplicated,
                    args.output.display()
                )
            })?;
            Ok(0)
        }
        Command::Verify(args) => {
            let found = verify::verify(&args.expected, &args.actual)?;
            report(args.json, &found, || found.render())?;
            Ok(if found.ok { 0 } else { 1 })
        }
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            return ExitCode::from(u8::from(error.use_stderr()));
        }
    };
    let is_bare = cli.command.is_none() && cli.link.paths.is_empty();
    if is_bare && !guide::possible() {
        let _ = write!(std::io::stderr(), "{}", Cli::command().render_help());
        return ExitCode::from(1);
    }
    let command = cli.command.unwrap_or(Command::Start(cli.link));
    let json = wants_json(&command);
    match run(command) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            let error = format!("{error:#}");
            if json {
                let _ = emit(&format!("{:#}\n", serde_json::json!({ "ok": false, "error": error })));
            }
            let _ = writeln!(std::io::stderr(), "qrx: {error}");
            ExitCode::from(1)
        }
    }
}
