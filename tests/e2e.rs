use serde_json::Value;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

fn qrx() -> Command {
    Command::new(env!("CARGO_BIN_EXE_qrx"))
}

fn samples() -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
    assert!(dir.join("README.md").is_file(), "samples/ is missing; run `make samples` first");
    fs::create_dir_all(dir.join("project/assets/empty")).unwrap();
    dir
}

fn run(command: &mut Command) -> Output {
    let output = command.output().expect("failed to start command");
    assert!(
        output.status.success(),
        "{:?} failed ({})\nstdout: {}\nstderr: {}",
        command,
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&output.stdout)))
}

struct Profile {
    name: &'static str,
    px: &'static str,
    overhead: &'static str,
}

const CLEAN: Profile = Profile { name: "clean", px: "3", overhead: "1.05" };
const LOSSY: Profile = Profile { name: "lossy", px: "3", overhead: "2.0" };
const CAMERA: Profile = Profile { name: "camera", px: "8", overhead: "1.6" };

fn transfer(inputs: &[&str], profile: &Profile, version: &str, extra_send: &[&str]) -> (TempDir, Value) {
    let samples = samples();
    let work = TempDir::new().unwrap();
    let (frames, seen, out) = (work.path().join("frames"), work.path().join("seen"), work.path().join("out"));
    let sources: Vec<PathBuf> = inputs.iter().map(|i| if *i == "." { samples.clone() } else { samples.join(i) }).collect();

    run(qrx()
        .arg("send")
        .args(&sources)
        .arg("--frames-out")
        .arg(&frames)
        .args(["--qr-version", version, "--px", profile.px, "--overhead", profile.overhead])
        .args(extra_send));
    run(qrx().arg("sim").arg(&frames).arg(&seen).args(["--profile", profile.name, "--seed", "7"]));
    let received = run(qrx()
        .arg("recv")
        .arg("-o")
        .arg(&out)
        .arg("--source")
        .arg(format!("images:{}", seen.display()))
        .args(["--json", "--timeout", "300"]));
    let report = json(&received);
    assert_eq!(report["ok"], true, "{report}");

    let expected_roots: Vec<String> =
        sources.iter().map(|s| s.file_name().unwrap().to_string_lossy().into_owned()).collect();
    let roots: Vec<String> = report["roots"].as_array().unwrap().iter().map(|r| r.as_str().unwrap().to_string()).collect();
    assert_eq!(roots, expected_roots);

    for (source, root) in sources.iter().zip(&expected_roots) {
        let verdict = qrx().arg("verify").arg(source).arg(out.join(root)).arg("--json").output().unwrap();
        let verdict_json = json(&verdict);
        assert!(
            verdict.status.success() && verdict_json["ok"] == true,
            "{} differs after transfer: {verdict_json}",
            source.display()
        );
        assert!(verdict_json["entries"].as_u64().unwrap() >= 1);
    }
    (work, report)
}

macro_rules! scenario {
    ($name:ident, $inputs:expr) => {
        scenario!($name, $inputs, "20");
    };
    ($name:ident, $inputs:expr, $version:expr) => {
        mod $name {
            use super::*;

            #[test]
            fn clean() {
                transfer(&$inputs, &CLEAN, $version, &[]);
            }

            #[test]
            fn lossy() {
                transfer(&$inputs, &LOSSY, $version, &[]);
            }

            #[test]
            fn camera() {
                transfer(&$inputs, &CAMERA, $version, &[]);
            }
        }
    };
}

scenario!(image_png, ["images/logo.png"]);
scenario!(image_jpg, ["images/photo.jpg"]);
scenario!(image_svg_and_gif, ["images/diagram.svg", "images/spinner.gif"]);
scenario!(pdf_one_page, ["pdfs/invoice.pdf"]);
scenario!(pdf_multi_page, ["pdfs/spec.pdf"]);
scenario!(archive_zip, ["archives/release.zip"]);
scenario!(archive_tar_gz, ["archives/backup.tar.gz"]);
scenario!(doc_docx, ["docs/report.docx"]);
scenario!(multiple_files, ["images/logo.png", "pdfs/invoice.pdf", "archives/release.zip", "docs/data.csv"]);
scenario!(folder_of_docs, ["docs"]);
scenario!(folder_of_images, ["images"]);
scenario!(project_with_dot_entries, ["project"]);
scenario!(dot_folder_alone, ["project/.claude"]);
scenario!(dot_files_alone, ["project/.env", "project/.gitignore", "project/.editorconfig"]);
scenario!(edge_files, ["edge/empty.txt", "edge/one-byte.bin", "edge/zeros-1m.bin"]);
scenario!(incompressible, ["edge/random-256k.bin"], "30");
scenario!(everything, ["."], "30");

#[test]
fn dot_entries_arrive_by_name() {
    let (work, report) = transfer(&["project"], &CAMERA, "20", &[]);
    let got = work.path().join("out/project");
    let expected = samples().join("project");
    for rel in [
        ".claude/settings.json",
        ".claude/commands/review.md",
        ".github/workflows/ci.yml",
        ".vscode/settings.json",
        ".gitignore",
        ".editorconfig",
        ".env",
        "docs/design notes.md",
        "docs/\u{fc}berblick.md",
        "Makefile",
    ] {
        assert_eq!(fs::read(got.join(rel)).unwrap(), fs::read(expected.join(rel)).unwrap(), "{rel}");
    }
    assert!(got.join("assets/empty").is_dir(), "empty folder lost");
    assert_eq!(fs::read_dir(got.join("assets/empty")).unwrap().count(), 0);
    let mode = fs::metadata(got.join("scripts/build.sh")).unwrap().permissions().mode();
    assert_ne!(mode & 0o111, 0, "executable bit lost");
    assert!(report["entries"].as_u64().unwrap() >= 25);
}

#[test]
fn other_qr_settings() {
    transfer(&["docs/notes.txt"], &CLEAN, "5", &[]);
    transfer(&["docs/notes.txt"], &CAMERA, "12", &["--ec", "M"]);
    transfer(&["docs/data.csv"], &LOSSY, "40", &["--ec", "Q"]);
    transfer(&["docs/data.csv"], &CLEAN, "20", &["--no-compress"]);
}

#[test]
fn stdin_pipe() {
    let work = TempDir::new().unwrap();
    let frames = work.path().join("frames");
    let data: Vec<u8> = (0..20_000u32).flat_map(|i| i.to_le_bytes()).collect();

    let mut child = qrx()
        .args(["send", "-", "--name", "numbers.bin", "--frames-out"])
        .arg(&frames)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&data).unwrap();
    assert!(child.wait().unwrap().success());

    let out = work.path().join("out");
    let report = json(&run(qrx()
        .arg("recv")
        .arg("-o")
        .arg(&out)
        .arg("--source")
        .arg(format!("images:{}", frames.display()))
        .arg("--json")));
    assert_eq!(report["ok"], true);
    assert_eq!(fs::read(out.join("numbers.bin")).unwrap(), data);
}

#[test]
fn too_few_frames_fails_cleanly() {
    let work = TempDir::new().unwrap();
    let (frames, seen, out) = (work.path().join("frames"), work.path().join("seen"), work.path().join("out"));
    run(qrx().arg("send").arg(samples().join("pdfs/spec.pdf")).arg("--frames-out").arg(&frames).args(["--overhead", "1.0"]));
    run(qrx().arg("sim").arg(&frames).arg(&seen).args(["--drop", "0.5"]));

    let received = qrx()
        .arg("recv")
        .arg("-o")
        .arg(&out)
        .arg("--source")
        .arg(format!("images:{}", seen.display()))
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(received.status.code(), Some(2), "incomplete transfers exit with 2");
    let report = json(&received);
    assert_eq!(report["ok"], false);
    assert!(report["error"].as_str().unwrap().starts_with("incomplete"), "{report}");
    assert!(report["packets_unique"].as_u64().unwrap() < report["packets_needed"].as_u64().unwrap());
    assert!(names_in(&out).iter().all(|name| name.starts_with(".qrx-resume-")), "only kept packets may be there");
}

#[test]
fn timeout_exits_with_3() {
    let work = TempDir::new().unwrap();
    let frames = work.path().join("frames");
    run(qrx().arg("send").arg(samples().join("docs/notes.txt")).arg("--frames-out").arg(&frames));
    let received = qrx()
        .arg("recv")
        .arg("-o")
        .arg(work.path().join("out"))
        .arg("--source")
        .arg(format!("images:{}", frames.display()))
        .args(["--json", "--timeout", "0"])
        .output()
        .unwrap();
    assert_eq!(received.status.code(), Some(3));
    let report = json(&received);
    assert_eq!(report["ok"], false);
    assert!(report["error"].as_str().unwrap().starts_with("timeout"), "{report}");
    assert!(!work.path().join("out").exists());
}

#[test]
fn frames_with_no_codes_fail_cleanly() {
    let work = TempDir::new().unwrap();
    let blank = work.path().join("blank");
    fs::create_dir_all(&blank).unwrap();
    for i in 0..3 {
        image::GrayImage::from_pixel(64, 64, image::Luma([200])).save(blank.join(format!("f{i}.png"))).unwrap();
    }
    let received = qrx()
        .arg("recv")
        .arg("-o")
        .arg(work.path().join("out"))
        .arg("--source")
        .arg(format!("images:{}", blank.display()))
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(received.status.code(), Some(2));
    assert_eq!(json(&received)["frames_decoded"], 0);
}

#[test]
fn verify_command_catches_damage() {
    let (work, _) = transfer(&["project"], &CLEAN, "20", &[]);
    let got = work.path().join("out/project");
    let expected = samples().join("project");

    fs::write(got.join(".env"), "DEBUG=false\n").unwrap();
    fs::remove_file(got.join(".claude/settings.json")).unwrap();
    fs::write(got.join("stray.txt"), "x").unwrap();
    fs::set_permissions(got.join("scripts/build.sh"), fs::Permissions::from_mode(0o644)).unwrap();

    let verdict = qrx().arg("verify").arg(&expected).arg(&got).arg("--json").output().unwrap();
    assert_eq!(verdict.status.code(), Some(1));
    let report = json(&verdict);
    assert_eq!(report["ok"], false);
    assert_eq!(report["missing"], serde_json::json!([".claude/settings.json"]));
    assert_eq!(report["extra"], serde_json::json!(["stray.txt"]));
    let changed: Vec<&str> = report["changed"].as_array().unwrap().iter().map(|c| c["path"].as_str().unwrap()).collect();
    assert_eq!(changed, vec![".env", "scripts/build.sh"]);

    let text = qrx().arg("verify").arg(&expected).arg(&got).output().unwrap();
    let text = String::from_utf8_lossy(&text.stdout).into_owned();
    assert!(text.contains("missing  .claude/settings.json") && text.contains("FAIL"), "{text}");
}

#[test]
fn bad_usage_is_reported() {
    let work = TempDir::new().unwrap();
    let missing = qrx().args(["send", "/no/such/file", "--frames-out"]).arg(work.path().join("f")).output().unwrap();
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("cannot read"));

    let no_tty = qrx().arg("send").arg(samples().join("docs/notes.txt")).stdout(Stdio::piped()).output().unwrap();
    assert_eq!(no_tty.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&no_tty.stderr).contains("--frames-out"));
    assert!(no_tty.stdout.is_empty());

    let clash = qrx()
        .arg("send")
        .arg(samples().join("docs/README.md"))
        .arg(samples().join("README.md"))
        .arg("--frames-out")
        .arg(work.path().join("g"))
        .output()
        .unwrap();
    assert_eq!(clash.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&clash.stderr).contains("both named"));
}

#[test]
fn interrupting_the_receiver_stops_ffmpeg() {
    if !have("ffmpeg") {
        eprintln!("SKIPPED interrupting_the_receiver_stops_ffmpeg: ffmpeg not installed");
        return;
    }
    let work = TempDir::new().unwrap();
    let fifo = work.path().join("never.mkv");
    assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success());
    let pattern = format!("ffmpeg.*{}", fifo.display());
    let ffmpeg_running =
        || Command::new("pgrep").args(["-f", &pattern]).output().map(|o| o.status.success()).unwrap_or(false);
    let wait_until = |want: bool| {
        for _ in 0..100 {
            if ffmpeg_running() == want {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        false
    };

    let mut receiver = qrx()
        .arg("recv")
        .arg("-o")
        .arg(work.path().join("out"))
        .arg("--source")
        .arg(format!("video:{}", fifo.display()))
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert!(wait_until(true), "ffmpeg did not start");

    assert!(Command::new("kill").args(["-INT", &receiver.id().to_string()]).status().unwrap().success());
    let mut code = None;
    for _ in 0..100 {
        if let Some(status) = receiver.try_wait().unwrap() {
            code = Some(status.code());
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let stopped = wait_until(false);
    let _ = receiver.kill();
    let _ = Command::new("pkill").args(["-f", &pattern]).status();
    assert_eq!(code, Some(Some(130)), "receiver should exit with 130 when interrupted");
    assert!(stopped, "ffmpeg was left running");
    assert!(!work.path().join("out").exists());
}

fn in_terminal(command: &str, cols: u32, rows: u32) -> Option<(i32, String)> {
    let work = TempDir::new().unwrap();
    let typescript = work.path().join("typescript");
    let sized = format!("stty rows {rows} cols {cols}; exec {command}");
    let mut script = Command::new("script");
    if cfg!(target_os = "macos") {
        script.arg("-q").arg(&typescript).args(["sh", "-c", &sized]);
    } else {
        script.args(["-q", "-e", "-c", &sized]).arg(&typescript);
    }
    let status = script.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().ok()?;
    let drawn = String::from_utf8_lossy(&fs::read(&typescript).ok()?).replace('\r', "");
    Some((status.code()?, drawn))
}

fn json_after_screen(drawn: &str) -> Value {
    let after = drawn.rsplit("\x1b[?1049l").next().unwrap();
    let start = after.find('{').unwrap_or_else(|| panic!("no JSON in {after:?}"));
    let end = after.rfind('}').unwrap();
    serde_json::from_str(&after[start..=end]).unwrap_or_else(|e| panic!("{e}: {after}"))
}

fn selftest_command(inputs: &[PathBuf], frames: &Path, extra: &str) -> String {
    let inputs: Vec<String> = inputs.iter().map(|p| format!("'{}'", p.display())).collect();
    format!(
        "'{}' selftest {} --source 'images:{}' --fps 120 --json {extra}",
        env!("CARGO_BIN_EXE_qrx"),
        inputs.join(" "),
        frames.display()
    )
}

#[test]
fn selftest_shows_reads_back_and_compares() {
    let samples = samples();
    let inputs = vec![samples.join("project"), samples.join("docs/notes.txt")];
    let work = TempDir::new().unwrap();
    let frames = work.path().join("frames");
    run(qrx().arg("send").args(&inputs).args(["--qr-version", "6", "--frames-out"]).arg(&frames));
    let kept = work.path().join("kept");

    let command = selftest_command(&inputs, &frames, &format!("--keep '{}'", kept.display()));
    let Some((code, drawn)) = in_terminal(&command, 80, 24) else {
        eprintln!("SKIPPED selftest_shows_reads_back_and_compares: no usable `script` command for a pseudo-terminal");
        return;
    };
    assert!(drawn.contains("\x1b[?1049h") && drawn.contains("\x1b[?1049l"), "alternate screen not entered and left");
    assert!(drawn.contains("\x1b[?25h"), "cursor not restored");
    let report = json_after_screen(&drawn);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(report["qr_version"], 6, "an 80x24 terminal fits version 6: {report}");
    assert_eq!(report["roots"], serde_json::json!(["project", "notes.txt"]));
    assert_eq!(report["packets_unique"], report["frames_needed"]);
    assert!(report["identical"].as_u64().unwrap() >= 20, "{report}");
    assert_eq!(report["differences"], serde_json::json!([]));
    assert!(kept.join("project/.claude/settings.json").is_file());
    assert!(kept.join("notes.txt").is_file());
}

#[test]
fn selftest_fails_when_too_little_is_read() {
    let samples = samples();
    let inputs = vec![samples.join("docs")];
    let work = TempDir::new().unwrap();
    let frames = work.path().join("frames");
    run(qrx().arg("send").args(&inputs).args(["--qr-version", "6", "--max-frames", "20", "--frames-out"]).arg(&frames));
    let Some((code, drawn)) = in_terminal(&selftest_command(&inputs, &frames, ""), 80, 24) else {
        eprintln!("SKIPPED selftest_fails_when_too_little_is_read: no usable `script` command for a pseudo-terminal");
        return;
    };
    let report = json_after_screen(&drawn);
    assert_eq!(code, 2, "{report}");
    assert_eq!(report["ok"], false);
    assert!(report["error"].as_str().unwrap().starts_with("incomplete: source ended with 20 of"), "{report}");
    assert!(drawn.contains("\x1b[?1049l"), "alternate screen not left");
}

#[test]
fn selftest_notices_when_something_else_is_read() {
    let samples = samples();
    let work = TempDir::new().unwrap();
    let frames = work.path().join("frames");
    run(qrx().arg("send").arg(samples.join("docs/data.csv")).args(["--qr-version", "6", "--frames-out"]).arg(&frames));
    let inputs = vec![samples.join("docs/notes.txt")];
    let Some((code, drawn)) = in_terminal(&selftest_command(&inputs, &frames, ""), 80, 24) else {
        eprintln!("SKIPPED selftest_notices_when_something_else_is_read: no usable `script` command for a pseudo-terminal");
        return;
    };
    let report = json_after_screen(&drawn);
    assert_eq!(code, 1, "{report}");
    assert_eq!(report["ok"], false, "{report}");
}

#[test]
fn selftest_needs_a_terminal_and_enough_room() {
    let samples = samples();
    let work = TempDir::new().unwrap();
    let frames = work.path().join("frames");
    run(qrx().arg("send").arg(samples.join("docs/notes.txt")).args(["--qr-version", "6", "--frames-out"]).arg(&frames));
    let source = format!("images:{}", frames.display());

    let output = qrx().arg("selftest").arg(samples.join("docs/notes.txt")).args(["--source", &source]).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("not a terminal"));

    let inputs = vec![samples.join("docs/notes.txt")];
    let Some((code, drawn)) = in_terminal(&selftest_command(&inputs, &frames, "--qr-version 20"), 80, 24) else {
        eprintln!("SKIPPED selftest_needs_a_terminal_and_enough_room: no usable `script` command for a pseudo-terminal");
        return;
    };
    assert_eq!(code, 1);
    assert!(drawn.contains("largest version that fits here is 6"), "{drawn}");
    assert!(!drawn.contains("\x1b[?1049h"), "should fail before taking over the terminal");
}

fn have(tool: &str) -> bool {
    Command::new(tool).arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

#[test]
fn video_round_trip() {
    if !have("ffmpeg") {
        eprintln!("SKIPPED video_round_trip: ffmpeg not installed");
        return;
    }
    let samples = samples();
    let work = TempDir::new().unwrap();
    let (frames, out, video) = (work.path().join("frames"), work.path().join("out"), work.path().join("capture.mp4"));
    run(qrx()
        .arg("send")
        .arg(samples.join("project"))
        .arg(samples.join("pdfs/invoice.pdf"))
        .arg("--frames-out")
        .arg(&frames)
        .args(["--qr-version", "20", "--px", "6", "--overhead", "1.2"]));

    let encode = |codec: &[&str]| {
        Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-framerate", "10", "-i"])
            .arg(frames.join("frame-%06d.png"))
            .args(codec)
            .args(["-pix_fmt", "yuv420p"])
            .arg(&video)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    if !encode(&["-c:v", "libx264", "-crf", "26"]) && !encode(&["-c:v", "mpeg4", "-q:v", "5"]) {
        eprintln!("SKIPPED video_round_trip: ffmpeg has no usable encoder");
        return;
    }

    let report = json(&run(qrx()
        .arg("recv")
        .arg("-o")
        .arg(&out)
        .arg("--source")
        .arg(format!("video:{}", video.display()))
        .args(["--json", "--timeout", "120"])));
    assert_eq!(report["ok"], true, "{report}");
    run(qrx().arg("verify").arg(samples.join("project")).arg(out.join("project")));
    run(qrx().arg("verify").arg(samples.join("pdfs/invoice.pdf")).arg(out.join("invoice.pdf")));
}

#[test]
fn live_terminal_output_decodes() {
    use qrx::decode::{QrDecoder, ZxingDecoder};
    use qrx::recv::Receiver;
    use qrx::render::parse_ansi_lines;

    let samples = samples();
    let work = TempDir::new().unwrap();
    let typescript = work.path().join("typescript");
    let send = format!(
        "stty rows 56 cols 120; exec '{}' send '{}' '{}' --qr-version 20 --fps 120 --max-frames 40",
        env!("CARGO_BIN_EXE_qrx"),
        samples.join("project").display(),
        samples.join("docs/notes.txt").display(),
    );
    let mut script = Command::new("script");
    if cfg!(target_os = "macos") {
        script.arg("-q").arg(&typescript).args(["sh", "-c", &send]);
    } else {
        script.args(["-q", "-c", &send]).arg(&typescript);
    }
    let status = script.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    if !matches!(status, Ok(s) if s.success()) || !typescript.is_file() {
        eprintln!("SKIPPED live_terminal_output_decodes: no usable `script` command for a pseudo-terminal");
        return;
    }

    let screen = String::from_utf8_lossy(&fs::read(&typescript).unwrap()).into_owned();
    assert!(screen.contains("\x1b[?1049h") && screen.contains("\x1b[?1049l"), "alternate screen not entered and left");
    assert!(screen.contains("\x1b[?25h"), "cursor not restored");

    const ROW_START: &str = "\x1b[38;5;16;48;5;231m";
    let mut receiver = Receiver::new();
    let mut payload = None;
    let mut frames = 0;
    for update in screen.split("\x1b[?2026h").skip(1) {
        let rows: Vec<String> = update
            .split(ROW_START)
            .skip(1)
            .map(|rest| format!("{ROW_START}{}\x1b[0m", rest.split("\x1b[0m").next().unwrap()))
            .collect();
        if rows.is_empty() {
            continue;
        }
        frames += 1;
        assert_eq!(rows.len(), 51, "a v20 code is 51 terminal rows");
        let grid = parse_ansi_lines(&rows).unwrap();
        assert!(grid.iter().all(|row| row.len() == 101), "a v20 code is 101 columns");
        let px = 4u32;
        let image = image::GrayImage::from_fn(101 * px, grid.len() as u32 * px, |x, y| {
            image::Luma([if grid[(y / px) as usize][(x / px) as usize] { 0 } else { 255 }])
        });
        let codes = ZxingDecoder.decode(&image);
        assert_eq!(codes.len(), 1, "frame {frames} did not decode");
        if let (true, Some(done)) = receiver.feed_bytes(&codes[0]) {
            payload = Some(done);
            break;
        }
    }
    let payload = payload.unwrap_or_else(|| panic!("transfer incomplete after {frames} terminal frames"));

    let (_, tar) = qrx::protocol::unwrap(&payload, qrx::protocol::MAX_BUNDLE_BYTES).unwrap();
    let out = work.path().join("out");
    qrx::bundle::unpack(&tar, &out).unwrap();
    for (source, name) in [(samples.join("project"), "project"), (samples.join("docs/notes.txt"), "notes.txt")] {
        let report = qrx::verify::verify(&source, &out.join(name)).unwrap();
        assert!(report.ok, "{}", report.render());
    }
}

fn recv_images(frames: &Path, out: &Path, extra: &[&str]) -> Output {
    qrx()
        .arg("recv")
        .arg("-o")
        .arg(out)
        .arg("--source")
        .arg(format!("images:{}", frames.display()))
        .arg("--json")
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn receiver_keeps_existing_files_unless_forced() {
    let work = TempDir::new().unwrap();
    let (frames, out) = (work.path().join("frames"), work.path().join("out"));
    let sample = samples().join("docs/notes.txt");
    run(qrx().arg("send").arg(&sample).arg("--frames-out").arg(&frames));
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("notes.txt"), "mine").unwrap();
    fs::write(out.join("other.txt"), "untouched").unwrap();

    let refused = recv_images(&frames, &out, &[]);
    assert_eq!(refused.status.code(), Some(1));
    let report = json(&refused);
    assert!(report["error"].as_str().unwrap().contains("notes.txt already exists"), "{report}");
    assert!(report["error"].as_str().unwrap().contains("--force"), "{report}");
    assert_eq!(fs::read_to_string(out.join("notes.txt")).unwrap(), "mine");

    let forced = recv_images(&frames, &out, &["--force"]);
    assert_eq!(forced.status.code(), Some(0), "{}", String::from_utf8_lossy(&forced.stdout));
    assert_eq!(fs::read(out.join("notes.txt")).unwrap(), fs::read(&sample).unwrap());
    assert_eq!(fs::read_to_string(out.join("other.txt")).unwrap(), "untouched");
    let mut names: Vec<_> = fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name()).collect();
    names.sort();
    assert_eq!(names, ["notes.txt", "other.txt"]);
}

#[test]
fn transfers_over_the_size_limit_are_refused() {
    let work = TempDir::new().unwrap();
    let zeros = work.path().join("zeros.bin");
    fs::write(&zeros, vec![0u8; 2 * 1024 * 1024]).unwrap();
    let (frames, out) = (work.path().join("frames"), work.path().join("out"));
    run(qrx().arg("send").arg(&zeros).arg("--frames-out").arg(&frames));

    let refused = recv_images(&frames, &out, &["--max-size", "1M"]);
    assert_eq!(refused.status.code(), Some(1));
    let report = json(&refused);
    assert!(report["error"].as_str().unwrap().contains("over the 1048576-byte limit"), "{report}");
    assert!(!out.exists(), "nothing may be written for a refused transfer");

    let accepted = recv_images(&frames, &out, &["--max-size", "4M"]);
    assert_eq!(accepted.status.code(), Some(0), "{}", String::from_utf8_lossy(&accepted.stdout));
    assert_eq!(fs::metadata(out.join("zeros.bin")).unwrap().len(), 2 * 1024 * 1024);

    let noise = samples().join("edge/random-256k.bin");
    let (frames, out) = (work.path().join("noise-frames"), work.path().join("noise-out"));
    run(qrx().arg("send").arg(&noise).arg("--frames-out").arg(&frames));
    let refused = recv_images(&frames, &out, &["--max-size", "100K"]);
    assert_eq!(refused.status.code(), Some(2));
    let report = json(&refused);
    assert_eq!(report["packets_needed"], 0);
    assert!(report["error"].as_str().unwrap().contains("byte limit"), "{report}");
    assert!(report["refused"].as_str().unwrap().contains("byte limit"), "{report}");
    assert!(!out.exists());
}

#[test]
fn max_size_must_be_a_sensible_size() {
    for bad in ["0", "5T", "1.5G", "lots", "9G", ""] {
        let output = qrx().args(["recv", "--source", "images:nowhere", "--max-size", bad]).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "--max-size {bad:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("size must be"), "--max-size {bad:?}");
    }
}

#[test]
fn private_files_stay_private_and_link_inputs_are_followed() {
    let work = TempDir::new().unwrap();
    let keys = work.path().join("src/keys");
    fs::create_dir_all(&keys).unwrap();
    fs::write(keys.join("id_key"), "secret").unwrap();
    fs::set_permissions(keys.join("id_key"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&keys, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir_all(work.path().join("src/release-1.2/bin")).unwrap();
    fs::write(work.path().join("src/release-1.2/bin/app"), "binary").unwrap();
    let latest = work.path().join("src/latest");
    std::os::unix::fs::symlink("release-1.2", &latest).unwrap();

    let (frames, out) = (work.path().join("frames"), work.path().join("out"));
    run(qrx().arg("send").arg(&keys).arg(&latest).arg("--frames-out").arg(&frames));
    let received = recv_images(&frames, &out, &[]);
    assert_eq!(received.status.code(), Some(0), "{}", String::from_utf8_lossy(&received.stdout));

    let mode = |path: PathBuf| fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(out.join("keys")), 0o700);
    assert_eq!(mode(out.join("keys/id_key")), 0o600);
    assert!(fs::symlink_metadata(out.join("latest")).unwrap().file_type().is_dir());
    assert_eq!(fs::read_to_string(out.join("latest/bin/app")).unwrap(), "binary");
    run(qrx().arg("verify").arg(&keys).arg(out.join("keys")));
    run(qrx().arg("verify").arg(&latest).arg(out.join("latest")));

    fs::set_permissions(out.join("keys/id_key"), fs::Permissions::from_mode(0o644)).unwrap();
    let widened = qrx().arg("verify").arg(&keys).arg(out.join("keys")).output().unwrap();
    assert_eq!(widened.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&widened.stdout).contains("permissions widened 600 -> 644"));
}

#[test]
fn timeout_fires_while_the_source_is_silent() {
    if !have("ffmpeg") {
        eprintln!("SKIPPED timeout_fires_while_the_source_is_silent: ffmpeg not installed");
        return;
    }
    let work = TempDir::new().unwrap();
    let fifo = work.path().join("silent.mkv");
    assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success());
    let started = std::time::Instant::now();
    let mut receiver = qrx()
        .arg("recv")
        .arg("-o")
        .arg(work.path().join("out"))
        .arg("--source")
        .arg(format!("video:{}", fifo.display()))
        .args(["--json", "--timeout", "1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut finished = false;
    for _ in 0..200 {
        if receiver.try_wait().unwrap().is_some() {
            finished = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if !finished {
        let _ = receiver.kill();
    }
    let took = started.elapsed();
    let output = receiver.wait_with_output().unwrap();
    let _ = Command::new("pkill").args(["-f", &format!("ffmpeg.*{}", fifo.display())]).status();
    assert!(finished, "the receiver ignored --timeout while its source was silent");
    assert_eq!(output.status.code(), Some(3));
    assert!(json(&output)["error"].as_str().unwrap().starts_with("timeout"));
    assert!(took < std::time::Duration::from_secs(8), "took {took:?}");
    assert!(!work.path().join("out").exists());
}

fn on_path(tool: &str, script: &str, dir: &Path) -> String {
    let file = dir.join(tool);
    fs::write(&file, script).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    format!("{}:{}", dir.display(), std::env::var("PATH").unwrap())
}

const SILENT_FFMPEG: &str = "#!/bin/sh\n[ \"$1\" = -version ] && echo 'ffmpeg version 9.1' && exit\nexec sleep 60\n";

#[test]
fn timeout_covers_a_camera_that_never_opens() {
    if !cfg!(any(target_os = "macos", target_os = "linux")) {
        return;
    }
    let work = TempDir::new().unwrap();
    let path = on_path("ffmpeg", SILENT_FFMPEG, work.path());
    let started = std::time::Instant::now();
    let output = qrx()
        .env("PATH", &path)
        .args(["recv", "--source", "camera:0", "--json", "--timeout", "1", "-o"])
        .arg(work.path().join("out"))
        .output()
        .unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(8), "took {:?}", started.elapsed());
    assert_eq!(output.status.code(), Some(3), "{}", String::from_utf8_lossy(&output.stderr));
    let report = json(&output);
    assert!(report["error"].as_str().unwrap().starts_with("timeout after 1 s"), "{report}");
    assert_eq!(report["source"], "camera:0");

    let command = format!(
        "env PATH='{path}' '{}' selftest '{}' --source camera:0 --json --timeout 1",
        env!("CARGO_BIN_EXE_qrx"),
        samples().join("docs/notes.txt").display()
    );
    let Some((code, drawn)) = in_terminal(&command, 80, 24) else {
        eprintln!("SKIPPED timeout_covers_a_camera_that_never_opens: no usable `script` command for a pseudo-terminal");
        return;
    };
    assert_eq!(code, 3, "{drawn}");
    assert!(json_after_screen(&drawn)["error"].as_str().unwrap().starts_with("timeout after 1 s"), "{drawn}");
}

#[test]
fn errors_are_json_when_json_is_asked_for() {
    let work = TempDir::new().unwrap();
    let missing = work.path().join("missing");
    let source = format!("images:{}", missing.display());
    let commands: [Vec<&str>; 3] = [
        vec!["recv", "--source", &source, "--json"],
        vec!["verify", missing.to_str().unwrap(), missing.to_str().unwrap(), "--json"],
        vec!["sim", missing.to_str().unwrap(), "elsewhere", "--json"],
    ];
    for command in commands {
        let output = qrx().args(&command).current_dir(work.path()).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{command:?}");
        let report = json(&output);
        assert_eq!(report["ok"], false, "{report}");
        assert!(report["error"].as_str().unwrap().contains("missing"), "{report}");
    }
}

#[test]
fn unwanted_transfers_stop_early() {
    let work = TempDir::new().unwrap();
    let (frames, out) = (work.path().join("frames"), work.path().join("out"));
    run(qrx().arg("send").arg(samples().join("images")).arg("--frames-out").arg(&frames).args(["--qr-version", "10"]));
    let total = fs::read_dir(&frames).unwrap().count() as u64;
    fs::create_dir_all(out.join("images")).unwrap();

    let report = json(&recv_images(&frames, &out, &[]));
    assert!(report["error"].as_str().unwrap().contains("images already exists"), "{report}");
    assert!(report["error"].as_str().unwrap().contains("--force"), "{report}");
    assert!(report["frames_seen"].as_u64().unwrap() < 10 && total > 100, "{report} of {total}");

    let report = json(&recv_images(&frames, &work.path().join("other"), &["--max-size", "10K"]));
    assert!(report["error"].as_str().is_some(), "{report}");
    assert!(!work.path().join("other").exists());

    fs::write(work.path().join("file"), "").unwrap();
    let refused = recv_images(&frames, &work.path().join("file/below"), &[]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(json(&refused)["error"].as_str().unwrap().contains("is not a folder"));
}

#[test]
fn the_smallest_overhead_is_enough_when_no_frame_is_lost() {
    let work = TempDir::new().unwrap();
    let (frames, out) = (work.path().join("frames"), work.path().join("out"));
    run(qrx().arg("send").arg(samples().join("edge/random-256k.bin")).args(["--overhead", "1.0", "--px", "2", "--frames-out"]).arg(&frames));
    let received = recv_images(&frames, &out, &[]);
    assert_eq!(received.status.code(), Some(0), "{}", String::from_utf8_lossy(&received.stderr));
}

#[test]
fn deep_folders_need_few_open_files() {
    let work = TempDir::new().unwrap();
    let deep = work.path().join("deep");
    fs::create_dir_all(deep.join("d/".repeat(120))).unwrap();
    fs::write(deep.join("d/".repeat(120)).join("end.txt"), "end").unwrap();
    let limited = |rest: &str| {
        let shell = format!("ulimit -n 48; '{}' {rest}", env!("CARGO_BIN_EXE_qrx"));
        run(Command::new("sh").current_dir(work.path()).args(["-c", &shell]));
    };
    limited("send deep --frames-out frames --px 2");
    limited("recv -o out --source images:frames");
    limited("recv -o out --source images:frames --force");
    limited("verify deep out/deep");
    let left: Vec<_> = fs::read_dir(work.path().join("out")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["deep"]);
}

#[test]
fn used_frame_folders_are_refused() {
    let work = TempDir::new().unwrap();
    let frames = work.path().join("frames");
    let sample = samples().join("docs/notes.txt");
    run(qrx().arg("send").arg(&sample).arg("--frames-out").arg(&frames));
    let before = fs::read(frames.join("frame-000001.png")).unwrap();

    let again = qrx().arg("send").arg(&sample).arg("--frames-out").arg(&frames).output().unwrap();
    assert_eq!(again.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&again.stderr).contains("already holds"));
    let onto_itself = qrx().current_dir(work.path()).args(["sim", "frames", "./frames"]).output().unwrap();
    assert_eq!(onto_itself.status.code(), Some(1));
    assert_eq!(fs::read(frames.join("frame-000001.png")).unwrap(), before);
}

#[test]
fn selftest_keeps_what_is_already_there() {
    let work = TempDir::new().unwrap();
    let original = work.path().join("notes.txt");
    fs::write(&original, "the only copy").unwrap();
    let frames = work.path().join("frames");
    run(qrx().arg("send").arg(&original).args(["--qr-version", "6", "--frames-out"]).arg(&frames));
    let keep = format!("--keep '{}'", work.path().display());
    let Some((code, drawn)) = in_terminal(&selftest_command(std::slice::from_ref(&original), &frames, &keep), 80, 24) else {
        eprintln!("SKIPPED selftest_keeps_what_is_already_there: no usable `script` command for a pseudo-terminal");
        return;
    };
    assert_eq!(code, 1, "{drawn}");
    assert!(drawn.contains("notes.txt already exists"), "{drawn}");
    assert!(!drawn.contains("\x1b[?1049h"), "should fail before drawing");
    assert_eq!(fs::read_to_string(&original).unwrap(), "the only copy");
}

#[test]
fn piped_input_can_be_shown_live() {
    let shell = format!("sh -c \"printf hello | '{}' send - --name a.txt --fps 60 --max-frames 3\"", env!("CARGO_BIN_EXE_qrx"));
    let Some((code, drawn)) = in_terminal(&shell, 130, 60) else {
        eprintln!("SKIPPED piped_input_can_be_shown_live: no usable `script` command for a pseudo-terminal");
        return;
    };
    assert_eq!(code, 0, "{drawn}");
    assert!(drawn.contains("sent 3 frames"), "{drawn}");
}

#[test]
fn a_stopped_sender_gives_the_terminal_back() {
    let work = TempDir::new().unwrap();
    let input = work.path().join("unique-name.txt");
    fs::write(&input, "hello").unwrap();
    let pattern = format!("^{} send {}", env!("CARGO_BIN_EXE_qrx"), input.display());
    let stopper = {
        let pattern = pattern.clone();
        std::thread::spawn(move || {
            for _ in 0..200 {
                std::thread::sleep(std::time::Duration::from_millis(50));
                if Command::new("pgrep").args(["-f", &pattern]).stdout(Stdio::null()).status().is_ok_and(|s| s.success()) {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    let _ = Command::new("pkill").args(["-TERM", "-f", &pattern]).status();
                    return;
                }
            }
        })
    };
    let shell = format!("sh -c \"'{}' send '{}'; echo code=\\$?; stty -a\"", env!("CARGO_BIN_EXE_qrx"), input.display());
    let result = in_terminal(&shell, 130, 60);
    stopper.join().unwrap();
    let Some((_, drawn)) = result else {
        eprintln!("SKIPPED a_stopped_sender_gives_the_terminal_back: no usable `script` command for a pseudo-terminal");
        return;
    };
    let after = drawn.rsplit("\x1b[?1049l").next().unwrap();
    assert!(drawn.contains("\x1b[?1049l") && drawn.contains("\x1b[?25h"), "screen not restored: {drawn:?}");
    assert!(after.contains("code=130"), "{after}");
    assert!(after.contains(" icanon") && !after.contains("-icanon"), "still in raw mode: {after}");
}

#[test]
fn a_closed_pipe_is_not_a_crash() {
    let work = TempDir::new().unwrap();
    let errors = work.path().join("errors");
    let sample = samples().join("docs");
    let frames = work.path().join("frames");
    for command in [
        format!("verify '{0}' '{0}'", sample.display()),
        format!("send '{}' --frames-out '{}'", sample.display(), frames.display()),
    ] {
        let shell = format!("'{}' {command} 2>'{}' | true", env!("CARGO_BIN_EXE_qrx"), errors.display());
        assert!(Command::new("sh").args(["-c", &shell]).status().unwrap().success());
        assert_eq!(fs::read_to_string(&errors).unwrap(), "", "{command}");
    }
}

struct FakeCamera {
    work: TempDir,
    path: String,
}

impl FakeCamera {
    const SCRIPT: &str = r#"#!/bin/sh
here=$(dirname "$0")
case "$*" in
  -version*) echo 'ffmpeg version 9.1' ;;
  *list_devices*) cat "$here/listing" >&2; exit 1 ;;
  *'-i 2:none'*) cat "$here/pictures"; [ -e "$here/hold" ] && exec sleep 60; exit 0 ;;
  *) echo 'device is busy' >&2; exit 1 ;;
esac
"#;

    fn new(cameras: &[&str]) -> Option<Self> {
        if !cfg!(target_os = "macos") {
            eprintln!("SKIPPED: camera names are read on macOS only");
            return None;
        }
        let work = TempDir::new().unwrap();
        let path = on_path("ffmpeg", Self::SCRIPT, work.path());
        let mut listing = "[AVFoundation indev @ 0x1] AVFoundation video devices:\n".to_string();
        for (index, name) in cameras.iter().enumerate() {
            listing += &format!("[AVFoundation indev @ 0x1] [{index}] {name}\n");
        }
        listing += "[AVFoundation indev @ 0x1] AVFoundation audio devices:\n[AVFoundation indev @ 0x1] [0] iPhone Microphone\n";
        fs::write(work.path().join("listing"), listing).unwrap();
        Some(FakeCamera { work, path })
    }

    fn films(&self, pictures: &[image::GrayImage], then_hold: bool) {
        let mut stream = Vec::new();
        for picture in pictures {
            stream.extend(format!("P5\n{} {}\n255\n", picture.width(), picture.height()).into_bytes());
            stream.extend_from_slice(picture.as_raw());
        }
        fs::write(self.work.path().join("pictures"), stream).unwrap();
        let hold = self.work.path().join("hold");
        if then_hold { fs::write(hold, "").unwrap() } else { drop(fs::remove_file(hold)) }
    }

    fn recv(&self, out: &Path, source: &str, extra: &[&str]) -> Command {
        let mut command = qrx();
        command.env("PATH", &self.path).args(["recv", "--source", source, "-o"]).arg(out).args(extra);
        command
    }
}

const IPHONES: [&str; 5] =
    ["FaceTime HD Camera", "iPhone Camera", "iPhone (Test) Camera", "iPhone Desk View Camera", "Capture screen 0"];

fn payload_of(input: &Path) -> Vec<u8> {
    let bundle = qrx::bundle::pack(&[input.to_path_buf()]).unwrap();
    qrx::protocol::wrap_listed(&bundle.tar, bundle.entries, &bundle.roots, &bundle.files, true).unwrap()
}

fn pictures_of(payload: &[u8], frames: std::ops::Range<u64>) -> Vec<image::GrayImage> {
    let mut maker = qrx::send::FrameMaker::new(payload, 20, qrcode::EcLevel::L).unwrap();
    (0..frames.end)
        .map(|_| maker.next_qr().unwrap())
        .skip(frames.start as usize)
        .map(|qr| qrx::render::to_image(&qr, 3, qrx::render::QUIET))
        .collect()
}

fn names_in(folder: &Path) -> Vec<String> {
    fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect()
}

#[test]
fn the_iphone_is_found_by_name() {
    let Some(camera) = FakeCamera::new(&IPHONES) else { return };
    let sample = samples().join("docs/notes.txt");
    camera.films(&pictures_of(&payload_of(&sample), 0..5), false);
    let out = camera.work.path().join("out");
    let output = run(&mut camera.recv(&out, "iphone", &[]));
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("using camera 1, iPhone Camera\n"), "{said}");
    assert!(said.contains("camera 1, iPhone Camera, gave no picture"), "{said}");
    assert!(said.contains("using camera 2, iPhone (Test) Camera\n") && !said.contains("Desk View"), "{said}");
    assert_eq!(fs::read(out.join("notes.txt")).unwrap(), fs::read(&sample).unwrap());
}

#[test]
fn a_camera_picture_is_kept_even_if_no_code_is_read() {
    let Some(camera) = FakeCamera::new(&IPHONES) else { return };
    camera.films(&[image::GrayImage::from_pixel(64, 48, image::Luma([77]))], false);
    let (out, kept) = (camera.work.path().join("out"), camera.work.path().join("kept.png"));
    let run = || camera.recv(&out, "camera:2", &["--json", "--save-picture"]).arg(&kept).output().unwrap();
    assert_ne!(run().status.code(), Some(0));
    let picture = image::open(&kept).unwrap().into_luma8();
    assert_eq!((picture.dimensions(), picture.get_pixel(0, 0).0[0]), ((64, 48), 77));
    let again = run();
    assert_eq!(again.status.code(), Some(1));
    assert!(json(&again)["error"].as_str().unwrap().contains("already exists"));
}

#[test]
fn a_missing_iphone_is_explained() {
    let Some(camera) = FakeCamera::new(&["FaceTime HD Camera", "iPhone Desk View Camera"]) else { return };
    let output = camera.recv(&camera.work.path().join("out"), "iphone", &["--json"]).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let error = json(&output)["error"].as_str().unwrap().to_string();
    assert!(error.contains("no iPhone camera found") && error.contains("[0] FaceTime HD Camera"), "{error}");
}

fn shell_line(command: &Command) -> String {
    let quote = |text: &std::ffi::OsStr| format!("'{}'", text.to_string_lossy());
    let variables = command.get_envs().map(|(key, value)| format!("{}={}", key.to_string_lossy(), quote(value.unwrap())));
    let words = std::iter::once(command.get_program()).chain(command.get_args()).map(quote);
    let line: Vec<String> = std::iter::once("env".to_string()).chain(variables).chain(words).collect();
    line.join(" ")
}

fn drawn_by(command: &Command) -> Option<(i32, String)> {
    in_terminal(&shell_line(command), 90, 30)
}

fn typed(command: &str, cols: u32, rows: u32, keys: &[(&str, &str)]) -> Option<(i32, String)> {
    if !cfg!(target_os = "macos") {
        eprintln!("SKIPPED: keys are typed through the macOS `script` command only");
        return None;
    }
    let work = TempDir::new().unwrap();
    let typescript = work.path().join("typescript");
    let sized = format!("stty rows {rows} cols {cols}; {command}; code=$?; stty -a | tr ' ' '\\n' | grep icanon; exit $code");
    let mut script = Command::new("script");
    script.args(["-q", "-t", "0"]).arg(&typescript).args(["sh", "-c", &sized]);
    let mut child = script.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let mut keyboard = child.stdin.take().unwrap();
    let drawn = || String::from_utf8_lossy(&fs::read(&typescript).unwrap_or_default()).replace('\r', "");
    let mut from = 0;
    for (awaited, key) in keys {
        let found = (0..400).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(25));
            drawn().get(from..).and_then(|new| new.find(awaited)).map(|at| from + at + awaited.len())
        });
        let Some(end) = found else {
            let _ = child.kill();
            panic!("never saw {awaited:?} in {}", drawn());
        };
        from = end;
        keyboard.write_all(key.as_bytes()).unwrap();
        keyboard.flush().unwrap();
    }
    let status = child.wait().unwrap();
    drop(keyboard);
    let drawn = drawn();
    let modes = drawn.trim_end().rsplit('\n').next().unwrap();
    assert!(modes.ends_with("icanon") && !modes.ends_with("-icanon"), "the terminal was not given back: {drawn}");
    Some((status.code()?, drawn))
}

fn typed_to(command: &Command, keys: &[(&str, &str)]) -> Option<(i32, String)> {
    typed(&shell_line(command), 90, 30, keys)
}

#[test]
fn the_sender_pauses_continues_and_stops() {
    let sample = samples().join("archives");
    let command = format!("'{}' send '{}' --qr-version 10 --fps 20", env!("CARGO_BIN_EXE_qrx"), sample.display());
    let keys = [("in progress | [", " "), ("paused | [", " "), ("in progress | [", "q")];
    let Some((code, drawn)) = typed(&command, 100, 45, &keys) else { return };
    assert_eq!(code, 0, "{drawn}");
    assert!(drawn.contains("not started: packing the files"), "{drawn}");
    assert!(drawn.contains("space continues | q stops"), "{drawn}");
    assert!(drawn.rsplit("\x1b[?1049l").next().unwrap().contains("stopped: 0 of 2 files shown in full"), "{drawn}");
}

#[test]
fn a_paused_sender_shows_the_same_frame() {
    let sample = samples().join("archives");
    let command = format!("'{}' send '{}' --qr-version 10 --fps 20", env!("CARGO_BIN_EXE_qrx"), sample.display());
    let keys = [("| frame 3", "p"), ("paused | [", ""), ("paused | [", ""), ("paused | [", "q")];
    let Some((_, drawn)) = typed(&command, 100, 45, &keys) else { return };
    let paused = &drawn[drawn.find("paused | [").unwrap()..];
    let mut numbers: Vec<&str> = paused.split("| frame ").skip(1).map(|rest| rest.split('\x1b').next().unwrap()).collect();
    assert!(numbers.len() >= 3, "{paused}");
    numbers.dedup();
    assert_eq!(numbers.len(), 1, "{numbers:?}");
}

#[test]
fn the_receiver_pauses_continues_and_stops() {
    let Some(camera) = FakeCamera::new(&IPHONES) else { return };
    let sample = samples().join("archives");
    let payload = payload_of(&sample);
    let out = camera.work.path().join("out");
    camera.films(&pictures_of(&payload, 0..30), true);
    let keys = [("no new p", " "), ("paused | [", " "), ("in progress | [", "q")];
    let Some((code, drawn)) = typed_to(&camera.recv(&out, "camera:2", &[]), &keys) else { return };
    assert_eq!(code, 130, "{drawn}");
    assert!(drawn.contains("not started | [") && drawn.contains("space continues | q stops"), "{drawn}");
    let end = &drawn[drawn.rfind("stopped | [").unwrap()..];
    assert!(end.contains("STOPPED: stopped with 30 of 57 packets; run the same command again to continue"), "{end}");
    assert!(end.contains("52%  archives/release.zip") && end.contains("--resend "), "{end}");

    camera.films(&pictures_of(&payload, 0..60), false);
    let report = json(&run(&mut camera.recv(&out, "camera:2", &["--json"])));
    assert_eq!((&report["packets_resumed"], &report["state"]), (&30.into(), &"finished".into()), "{report}");
}

#[test]
fn the_guide_sends_and_says_what_comes_next() {
    let work = TempDir::new().unwrap();
    fs::create_dir(work.path().join("my docs")).unwrap();
    fs::write(work.path().join("my docs/note.txt"), "hello").unwrap();
    let command = format!("cd '{}' && '{}'", work.path().display(), env!("CARGO_BIN_EXE_qrx"));
    let keys = [
        ("q quits", "\n"),
        ("esc goes back", "nothing\n"),
        ("cannot read nothing", "\x15my\t"),
        ("> my\\ docs/", "\t"),
        ("note.txt", "\n"),
        ("repair frames follow", "q"),
        ("what next?", "2"),
        ("What do you want to do?", "3"),
    ];
    let Some((code, drawn)) = typed(&command, 100, 45, &keys) else { return };
    assert_eq!(code, 0, "{drawn}");
    assert!(drawn.contains("same as: qrx send my\\ docs/note.txt"), "{drawn}");
    assert!(drawn.contains("finished: 1 file shown in full"), "{drawn}");
    assert!(drawn.contains("finished | what next?") && drawn.contains("Start another transfer"), "{drawn}");
}

#[test]
fn the_guide_receives_and_offers_to_replace_files() {
    let Some(camera) = FakeCamera::new(&["FaceTime HD Camera", "iPhone Camera", "iPhone (Test) Camera"]) else { return };
    let sample = samples().join("docs/notes.txt");
    camera.films(&pictures_of(&payload_of(&sample), 0..5), false);
    let out = camera.work.path().join("in box");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("notes.txt"), "old").unwrap();
    let folder = format!("{}\n", out.display().to_string().replace(' ', "\\ "));
    let mut command = qrx();
    command.env("PATH", &camera.path).arg("start");
    let keys = [
        ("q quits", "2"),
        ("Press enter for qrx-out", &folder),
        ("choose a camera", "3"),
        ("error | what next?", "1"),
        ("choose a camera", "3"),
        ("finished | what next?", "1"),
    ];
    let Some((code, drawn)) = typed_to(&command, &keys) else { return };
    assert_eq!(code, 0, "{drawn}");
    assert!(drawn.contains("Receive again and replace the existing files") && drawn.contains("received notes.txt"), "{drawn}");
    assert_eq!(fs::read(out.join("notes.txt")).unwrap(), fs::read(&sample).unwrap());
}

#[test]
fn a_script_gets_help_and_not_a_menu() {
    for (arguments, words) in [(&[][..], "Usage: qrx"), (&["start"], "needs a terminal")] {
        let output = qrx().args(arguments).stdin(Stdio::null()).output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&output.stderr).contains(words));
    }
}

#[test]
fn the_camera_can_be_chosen_from_a_menu() {
    let Some(camera) = FakeCamera::new(&IPHONES) else { return };
    let sample = samples().join("docs/notes.txt");
    camera.films(&pictures_of(&payload_of(&sample), 0..5), false);
    let receive = |out: &str| {
        let mut command = qrx();
        command.env("PATH", &camera.path).args(["recv", "-o"]).arg(camera.work.path().join(out));
        command
    };
    for (out, keys) in [("arrows", &[("choose a camera", "\x1b[B"), ("> 2  ", "\x1b[B"), ("> 3  ", "\n")][..]), ("number", &[("q quits", "3")])] {
        let Some((code, drawn)) = typed_to(&receive(out), keys) else { return };
        assert_eq!(code, 0, "{drawn}");
        assert!(drawn.contains("> 1  FaceTime HD Camera (camera:0)") && !drawn.contains("Desk View"), "{drawn}");
        assert!(drawn.contains("using camera 2, iPhone (Test) Camera") && drawn.contains("finished | ["), "{drawn}");
        assert_eq!(fs::read(camera.work.path().join(out).join("notes.txt")).unwrap(), fs::read(&sample).unwrap());
    }
    let (code, drawn) = typed_to(&receive("none"), &[("q quits", "q")]).unwrap();
    assert_eq!(code, 130, "{drawn}");
    assert!(drawn.contains("STOPPED: stopped before a camera was chosen"), "{drawn}");
    let (code, drawn) = drawn_by(receive("late").args(["--timeout", "1"])).unwrap();
    assert_eq!(code, 3, "{drawn}");
    let piped = receive("piped").output().unwrap();
    assert!(String::from_utf8_lossy(&piped.stderr).contains("opening camera 0;"), "a script gets no menu");
}

#[test]
fn progress_shows_the_bar_and_every_file() {
    let work = TempDir::new().unwrap();
    let (frames, out) = (work.path().join("frames"), work.path().join("out"));
    run(qrx().arg("send").arg(samples().join("docs")).arg("--frames-out").arg(&frames));
    let mut command = qrx();
    command.args(["recv", "--source"]).arg(format!("images:{}", frames.display())).arg("-o").arg(&out);
    let Some((code, drawn)) = drawn_by(&command) else {
        eprintln!("SKIPPED progress_shows_the_bar_and_every_file: no usable `script` command for a pseudo-terminal");
        return;
    };
    assert_eq!(code, 0, "{drawn}");
    for expected in ["[##############################] 100%", "KB/s", "6 of 6 files received", "received  docs/notes.txt (", "received docs ("] {
        assert!(drawn.contains(expected), "no {expected:?} in {drawn}");
    }
}

#[test]
fn a_transfer_without_a_file_list_still_arrives() {
    let work = TempDir::new().unwrap();
    let sample = samples().join("docs");
    let bundle = qrx::bundle::pack(std::slice::from_ref(&sample)).unwrap();
    let older = qrx::protocol::wrap_named(&bundle.tar, bundle.entries, &bundle.roots, true).unwrap();
    let (frames, out) = (work.path().join("frames"), work.path().join("out"));
    fs::create_dir(&frames).unwrap();
    for (index, picture) in pictures_of(&older, 0..20).iter().enumerate() {
        picture.save(frames.join(format!("frame-{index:06}.png"))).unwrap();
    }
    let mut command = qrx();
    command.args(["recv", "--source"]).arg(format!("images:{}", frames.display())).arg("-o").arg(&out);
    match drawn_by(&command) {
        Some((code, drawn)) => {
            assert_eq!(code, 0, "{drawn}");
            assert!(drawn.contains("100%") && !drawn.contains("files received"), "{drawn}");
        }
        None => drop(run(&mut command)),
    }
    run(qrx().arg("verify").arg(&sample).arg(out.join("docs")));
}

#[test]
fn says_what_the_camera_sees_when_nothing_decodes() {
    let Some(camera) = FakeCamera::new(&IPHONES) else { return };
    let blank = image::GrayImage::from_pixel(300, 300, image::Luma([200]));
    let menu = qrx::render::encode_qr(b"https://example.com/menu", 10, qrcode::EcLevel::L).unwrap();
    let menu = qrx::render::to_image(&menu, 4, qrx::render::QUIET);
    let out = camera.work.path().join("out");
    for (picture, words) in [(blank, "no QR code in view"), (menu, "it is not from qrx")] {
        camera.films(&[picture.clone(), picture], true);
        let output = camera.recv(&out, "camera:2", &["--json", "--timeout", "1"]).output().unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert!(json(&output)["error"].as_str().unwrap().contains(words), "{}", json(&output));
        if let Some((code, drawn)) = drawn_by(&camera.recv(&out, "camera:2", &["--timeout", "1"])) {
            assert_eq!(code, 3, "{drawn}");
            assert!(drawn.contains("waiting for the first frame") && drawn.contains(words), "{drawn}");
        }
    }
}

fn stop_after(camera: &FakeCamera, out: &Path, extra: &[&str], ready: &dyn Fn() -> bool) -> (Option<i32>, String) {
    let receiver = camera.recv(out, "camera:2", extra).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
    let mut waited = 0;
    while !ready() && waited < 200 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        waited += 1;
    }
    assert!(Command::new("kill").args(["-INT", &receiver.id().to_string()]).status().unwrap().success());
    let output = receiver.wait_with_output();
    let output = output.unwrap();
    assert!(waited < 200, "never got that far: {}", String::from_utf8_lossy(&output.stderr));
    (output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned())
}

#[test]
fn a_stopped_transfer_continues_on_the_next_run() {
    let Some(camera) = FakeCamera::new(&IPHONES) else { return };
    let sample = samples().join("archives");
    let payload = payload_of(&sample);
    let needed = (payload.len() as u64).div_ceil(832);
    let out = camera.work.path().join("out");
    camera.films(&pictures_of(&payload, 0..30), true);

    let record = 2 + 832 + qrx::protocol::FRAME_OVERHEAD as u64;
    let kept = || fs::read_dir(&out).ok()?.next()?.ok()?.metadata().ok();
    let ready = || kept().is_some_and(|meta| meta.len() == 30 * record);
    let (code, said) = stop_after(&camera, &out, &[], &ready);
    assert_eq!(code, Some(130), "{said}");
    assert!(said.contains("run the same command again to continue"), "{said}");
    assert!(said.contains(&format!("add --resend {:08x}-832-", qrx::protocol::transfer_id(&payload))), "{said}");
    assert_eq!(kept().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(names_in(&out).len(), 1, "only the kept packets may be there");

    camera.films(&pictures_of(&payload, 30..needed + 1), false);
    let report = json(&run(&mut camera.recv(&out, "camera:2", &["--json"])));
    assert_eq!(report["packets_resumed"], 30, "{report}");
    assert!(report["frames_seen"].as_u64().unwrap() <= needed + 1 - 30, "{report}");
    assert_eq!(names_in(&out), ["archives"]);
    run(qrx().arg("verify").arg(&sample).arg(out.join("archives")));
}

#[test]
fn a_stopped_transfer_leaves_nothing_with_no_resume() {
    let Some(camera) = FakeCamera::new(&IPHONES) else { return };
    let out = camera.work.path().join("out");
    camera.films(&pictures_of(&payload_of(&samples().join("archives")), 0..30), false);
    let output = camera.recv(&out, "camera:2", &["--no-resume"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(said.contains("30 of 57 packets; without --no-resume,") && said.contains("nothing written"), "{said}");
    assert!(!out.exists());

    let kept = camera.recv(&out, "camera:2", &[]).output().unwrap();
    assert_eq!(kept.status.code(), Some(2));
    let said = String::from_utf8_lossy(&kept.stdout);
    assert!(said.contains("run the same command again") && said.contains("no files written; packets kept in"), "{said}");
    assert_eq!(names_in(&out).len(), 1);
}

#[test]
fn a_link_at_the_resume_path_is_not_followed() {
    let Some(camera) = FakeCamera::new(&IPHONES) else { return };
    let sample = samples().join("docs");
    let payload = payload_of(&sample);
    let oti = qrx::send::FrameMaker::new(&payload, 20, qrcode::EcLevel::L).unwrap().next_frame_bytes()[5..17].try_into().unwrap();
    let name = qrx::resume::file_name(qrx::protocol::transfer_id(&payload), &oti);
    let out = camera.work.path().join("out");
    let victim = camera.work.path().join("victim");
    fs::create_dir(&out).unwrap();
    fs::write(&victim, "precious").unwrap();
    fs::set_permissions(&victim, fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(&victim, out.join(&name)).unwrap();

    camera.films(&pictures_of(&payload, 0..5), false);
    let stopped = camera.recv(&out, "camera:2", &[]).output().unwrap();
    assert_eq!(stopped.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&stopped.stderr).contains("going on without keeping packets"));
    camera.films(&pictures_of(&payload, 0..20), false);
    run(&mut camera.recv(&out, "camera:2", &[]));
    assert_eq!(fs::read_to_string(&victim).unwrap(), "precious");
    assert!(fs::symlink_metadata(out.join(&name)).unwrap().file_type().is_symlink());
    run(qrx().arg("verify").arg(&sample).arg(out.join("docs")));
}

#[test]
fn a_damaged_resume_file_costs_only_the_damaged_packets() {
    let Some(camera) = FakeCamera::new(&IPHONES) else { return };
    let sample = samples().join("archives");
    let payload = payload_of(&sample);
    let out = camera.work.path().join("out");
    camera.films(&pictures_of(&payload, 0..30), false);
    assert_eq!(camera.recv(&out, "camera:2", &[]).output().unwrap().status.code(), Some(2));
    let kept = out.join(&names_in(&out)[0]);
    let mut bytes = fs::read(&kept).unwrap();
    bytes[500] ^= 0xFF;
    bytes.truncate(bytes.len() - 7);
    fs::write(&kept, bytes).unwrap();

    camera.films(&pictures_of(&payload, 0..60), false);
    let report = json(&run(&mut camera.recv(&out, "camera:2", &["--json"])));
    assert_eq!(report["packets_resumed"], 28, "{report}");
    assert_eq!(names_in(&out), ["archives"]);
    run(qrx().arg("verify").arg(&sample).arg(out.join("archives")));
}

fn dump(input: &Path, frames: &Path, extra: &[&str]) -> Output {
    qrx().arg("send").arg(input).arg("--frames-out").arg(frames).args(["--px", "3"]).args(extra).output().unwrap()
}

#[test]
fn only_the_missing_part_is_sent_again() {
    let sample = samples().join("archives");
    let work = TempDir::new().unwrap();
    let folder = |name: &str| work.path().join(name);
    let out = folder("out");
    assert!(dump(&sample, &folder("first"), &["--overhead", "1.2"]).status.success());
    run(qrx().arg("sim").arg(folder("first")).arg(folder("seen")).args(["--drop", "0.4"]));

    let stopped = recv_images(&folder("seen"), &out, &[]);
    assert_eq!(stopped.status.code(), Some(2));
    let report = json(&stopped);
    let files = report["files"].as_array().unwrap();
    assert!(files.iter().any(|file| file["state"] == "partial" || file["state"] == "missing"), "{report}");
    let missing = report["packets_needed"].as_u64().unwrap() - report["packets_unique"].as_u64().unwrap();
    let code = report["resend"].as_str().unwrap().to_string();

    assert!(dump(&sample, &folder("again"), &["--resend", &code, "--overhead", "1.0"]).status.success());
    let sent = names_in(&folder("again")).len() as u64;
    assert!((missing..=missing + 3).contains(&sent), "{sent} frames for {missing} missing packets");
    let done = json(&recv_images(&folder("again"), &out, &[]));
    assert_eq!(done["ok"], true, "{done}");
    assert_eq!(done["files"].as_array().unwrap().len(), files.len());
    assert!(done["files"].as_array().unwrap().iter().all(|file| file["state"] == "received"), "{done}");
    assert!(done["resend"].is_null());
    assert_eq!(names_in(&out), ["archives"]);
    run(qrx().arg("verify").arg(&sample).arg(out.join("archives")));
}

#[test]
fn an_unfinished_transfer_names_its_files_and_the_way_on() {
    let sample = samples().join("archives");
    let work = TempDir::new().unwrap();
    let (frames, out) = (work.path().join("frames"), work.path().join("out"));
    assert!(dump(&sample, &frames, &["--max-frames", "30"]).status.success());
    let receive = |extra: &[&str]| {
        let output = qrx().args(["recv", "--source"]).arg(format!("images:{}", frames.display())).arg("-o").arg(&out).args(extra).output();
        let output = output.unwrap();
        assert_eq!(output.status.code(), Some(2));
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let said = receive(&["--no-resume"]);
    assert!(said.contains("files complete; still missing or in part:\n") && said.contains("  archives/"), "{said}");
    assert!(!said.contains("--resend"), "a partial resend needs the kept packets: {said}");
    assert!(!out.exists());
    assert!(receive(&[]).contains("add this to the same send command: --resend "));
    assert!(receive(&["--resume"]).contains("run the same command again to continue"), "the old option still works");
}

#[test]
fn a_small_window_gets_a_tip_and_a_large_one_a_readable_code() {
    let send = |extra: &str, cols: u32, rows: u32| {
        let sample = samples().join("docs");
        let command = format!("'{}' send '{}' --fps 120 --max-frames 2 {extra}", env!("CARGO_BIN_EXE_qrx"), sample.display());
        in_terminal(&command, cols, rows)
    };
    let Some((code, small)) = send("", 80, 24) else {
        eprintln!("SKIPPED a_small_window_gets_a_tip_and_a_large_one_a_readable_code: no usable `script` command");
        return;
    };
    assert_eq!(code, 0, "{small}");
    assert!(small.contains("tip: an 81x42 window sends 4.7x more per frame; press q, enlarge, rerun"), "{small}");
    let (_, chosen) = send("--qr-version 6", 80, 24).unwrap();
    assert!(!chosen.contains("tip: "), "{chosen}");
    let (_, large) = send("", 200, 100).unwrap();
    assert!(large.contains("v15-L 488 B/frame") && !large.contains("tip: "), "{large}");
}

#[test]
fn make_install_puts_the_binary_in_place() {
    if !have("make") {
        eprintln!("SKIPPED make_install_puts_the_binary_in_place: no make");
        return;
    }
    let work = TempDir::new().unwrap();
    let prefix = work.path().join("my tools");
    let install = |path: &str| {
        let mut make = Command::new("make");
        make.current_dir(env!("CARGO_MANIFEST_DIR")).args(["install", "CARGO=true"]).env("PATH", path);
        make.arg(format!("QRX={}", env!("CARGO_BIN_EXE_qrx"))).arg(format!("PREFIX={}", prefix.display()));
        String::from_utf8_lossy(&run(&mut make).stdout).into_owned()
    };
    let path = std::env::var("PATH").unwrap();
    assert!(install(&path).contains("is not on your PATH"));
    assert!(!install(&format!("{}/bin:{path}", prefix.display())).contains("is not on your PATH"));
    let version = run(Command::new(prefix.join("bin/qrx")).arg("--version"));
    assert!(String::from_utf8_lossy(&version.stdout).starts_with("qrx "));
}

#[test]
fn a_resend_code_of_another_transfer_is_refused() {
    let work = TempDir::new().unwrap();
    let frames = work.path().join("frames");
    let sample = samples().join("archives");
    let id = qrx::protocol::transfer_id(&payload_of(&sample));
    for (input, code, extra, reason) in [
        ("docs", format!("{id:08x}-832-5-0"), &[][..], "belongs to another transfer"),
        ("archives", format!("{id:08x}-832-500-0"), &[], "more packets than the transfer has"),
        ("archives", format!("{id:08x}-832-5-0"), &["--qr-version", "10"], "version 20, not 10"),
        ("archives", format!("{id:08x}-832-5"), &[], "four parts"),
    ] {
        let output = dump(&samples().join(input), &frames, &[&["--resend", &code], extra].concat());
        assert_eq!(output.status.code(), Some(1));
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains(reason), "{said}");
        assert!(!frames.exists() || names_in(&frames).is_empty());
    }
}

#[test]
fn the_sender_says_which_files_it_has_shown() {
    let send = |extra: &str| {
        let sample = samples().join("archives");
        in_terminal(&format!("'{}' send '{}' --qr-version 20 --fps 120 {extra}", env!("CARGO_BIN_EXE_qrx"), sample.display()), 120, 60)
    };
    let (Some((0, short)), Some((0, full))) = (send("--max-frames 30"), send("--max-frames 70")) else {
        eprintln!("SKIPPED the_sender_says_which_files_it_has_shown: no usable `script` command for a pseudo-terminal");
        return;
    };
    assert!(short.contains("% | 0 of ") && short.contains(" s left") && short.contains("space pauses | q stops"), "{short}");
    let after = short.rsplit("\x1b[?1049l").next().unwrap();
    assert!(after.contains("stopped: 0 of ") && after.contains("  archives/"), "{after}");
    assert!(full.contains("files shown | repair frames follow (1."), "{full}");
    assert!(full.rsplit("\x1b[?1049l").next().unwrap().contains("finished: 2 files shown in full"), "{full}");
}

#[test]
fn corrupted_frames_are_dropped_and_a_resend_repairs_them() {
    let sample = samples().join("archives");
    let work = TempDir::new().unwrap();
    let folder = |name: &str| work.path().join(name);
    let (seen, out) = (folder("seen"), folder("out"));
    let payload = payload_of(&sample);
    let mut maker = qrx::send::FrameMaker::new(&payload, 20, qrcode::EcLevel::L).unwrap();
    fs::create_dir(&seen).unwrap();
    let needed = maker.frames_needed();
    for number in 0..needed {
        let mut bytes = maker.next_frame_bytes();
        if number % 6 == 5 {
            bytes[100] ^= 0xFF;
        }
        let code = qrx::render::encode_qr(&bytes, 20, qrcode::EcLevel::L).unwrap();
        qrx::render::to_image(&code, 3, qrx::render::QUIET).save(seen.join(format!("frame-{number:06}.png"))).unwrap();
    }
    let damaged = needed / 6;

    let stopped = recv_images(&seen, &out, &[]);
    assert_eq!(stopped.status.code(), Some(2));
    let report = json(&stopped);
    assert_eq!(report["codes_damaged"], damaged, "{report}");
    assert_eq!(report["packets_unique"], needed - damaged, "{report}");
    assert!(report["files"].as_array().unwrap().iter().any(|file| file["state"] == "partial"), "{report}");
    assert!(names_in(&out).iter().all(|name| name.starts_with(".qrx-resume-")), "nothing damaged may be written");

    let code = report["resend"].as_str().unwrap();
    assert!(dump(&sample, &folder("again"), &["--resend", code, "--overhead", "1.0"]).status.success());
    assert!((names_in(&folder("again")).len() as u64) < needed / 2);
    let done = json(&recv_images(&folder("again"), &out, &[]));
    let (meta, _) = qrx::protocol::unwrap(&payload, qrx::protocol::MAX_BUNDLE_BYTES).unwrap();
    assert_eq!(done["sha256"], meta.sha256, "{done}");
    run(qrx().arg("verify").arg(&sample).arg(out.join("archives")));
}
