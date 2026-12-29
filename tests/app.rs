use serde_json::Value;
use std::cell::RefCell;
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const COLS: usize = 150;
const ROWS: usize = 46;
const PATIENCE: Duration = Duration::from_secs(60);

fn samples() -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
    fs::create_dir_all(dir.join("project/assets/empty")).unwrap();
    dir
}

const FRAME_END: &[u8] = b"\x1b[?2026l";
const SCREEN_END: &[u8] = b"\x1b[?1049l";

struct Screen {
    cells: Vec<Vec<char>>,
    read: usize,
    is_over: bool,
}

fn find_last(bytes: &[u8], wanted: &[u8]) -> Option<usize> {
    bytes.windows(wanted.len()).rposition(|part| part == wanted)
}

impl Screen {
    fn new((cols, rows): (usize, usize)) -> Screen {
        Screen { cells: vec![vec![' '; cols]; rows], read: 0, is_over: false }
    }

    fn follow(&mut self, recording: &Path) {
        let mut fresh = Vec::new();
        let opened = fs::File::open(recording).and_then(|mut file| {
            file.seek(SeekFrom::Start(self.read as u64))?;
            file.read_to_end(&mut fresh)
        });
        if opened.is_err() || self.is_over {
            return;
        }
        let end = fresh.windows(SCREEN_END.len()).position(|part| part == SCREEN_END);
        self.is_over = end.is_some();
        let Some(whole) = end.or_else(|| find_last(&fresh, FRAME_END).map(|at| at + FRAME_END.len())) else { return };
        self.read += whole;
        self.draw(&String::from_utf8_lossy(&fresh[..whole]));
    }

    fn draw(&mut self, drawn: &str) {
        let cells = &mut self.cells;
        let (mut x, mut y) = (0, 0);
        let mut chars = drawn.chars();
        while let Some(c) = chars.next() {
            match c {
                '\x1b' if chars.next() == Some('[') => {
                    let mut given = String::new();
                    let end = chars.by_ref().find(|c| {
                        given.push(*c);
                        c.is_ascii_alphabetic()
                    });
                    let numbers: Vec<usize> = given.trim_end_matches(char::is_alphabetic).split(';').filter_map(|n| n.parse().ok()).collect();
                    match end {
                        Some('H') => (y, x) = (numbers.first().map_or(0, |n| n - 1), numbers.get(1).map_or(0, |n| n - 1)),
                        Some('J') => cells.iter_mut().for_each(|row| row.fill(' ')),
                        _ => {}
                    }
                }
                '\n' => y += 1,
                '\r' => x = 0,
                _ => {
                    if let Some(cell) = cells.get_mut(y).and_then(|row| row.get_mut(x)) {
                        *cell = c;
                    }
                    x += 1;
                }
            }
        }
    }

    fn text(&self) -> String {
        self.cells.iter().map(|row| row.iter().collect::<String>().trim_end().to_string() + "\n").collect()
    }
}

fn app_that_shows(picture: &Path) -> String {
    format!("^{} .*--test-screen {}$", env!("CARGO_BIN_EXE_qrx"), picture.display())
}

fn is_running(picture: &Path) -> bool {
    Command::new("pgrep").args(["-f", &app_that_shows(picture)]).stdout(Stdio::null()).status().unwrap().success()
}

fn ends_within(picture: &Path, limit: Duration) -> bool {
    let started = Instant::now();
    while is_running(picture) {
        if started.elapsed() > limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

struct Laptop {
    shows: PathBuf,
    work: TempDir,
    child: Child,
    keyboard: Option<ChildStdin>,
    screen: RefCell<Screen>,
}

impl Laptop {
    fn start(work: TempDir, screen: &Path, source: &str, size: (usize, usize), arguments: &[String]) -> Laptop {
        let mut quoted: Vec<String> = arguments.iter().map(|text| format!("'{text}'")).collect();
        for (option, value) in [("--qr-version", "10"), ("--fps", "60")] {
            if !arguments.iter().any(|text| text == option) {
                quoted.extend([option.to_string(), value.to_string()]);
            }
        }
        let run = format!(
            "'{}' {} --source '{source}' --test-screen '{}'",
            env!("CARGO_BIN_EXE_qrx"),
            quoted.join(" "),
            screen.display(),
        );
        Laptop::open(work, screen, size, size, "", &run)
    }

    fn open(work: TempDir, shows: &Path, size: (usize, usize), largest: (usize, usize), before: &str, run: &str) -> Laptop {
        let command = format!(
            "(while kill -0 {} 2>/dev/null; do sleep 1; done; kill -KILL 0) & guard=$!; \
             stty rows {} cols {}; cd '{}'; {before} {run}; code=$?; \
             {{ kill $guard; wait $guard; }} 2>/dev/null; stty -a | tr ' ' '\\n' | grep icanon; exit $code",
            std::process::id(),
            size.1,
            size.0,
            work.path().display(),
        );
        let mut script = Command::new("script");
        script.env("QRX_LOG_DIR", work.path().join("logs"));
        script.args(["-q", "-t", "0"]).arg(work.path().join("typescript")).args(["sh", "-c", &command]);
        let mut child = script.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let keyboard = child.stdin.take();
        Laptop { shows: shows.to_path_buf(), work, child, keyboard, screen: RefCell::new(Screen::new(largest)) }
    }

    fn journal(&self) -> Vec<Value> {
        let folder = self.work.path().join("logs");
        let files: Vec<PathBuf> = fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().path()).collect();
        assert_eq!(files.len(), 1, "one log file for one session in {}", folder.display());
        fs::read_to_string(&files[0]).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    fn drawn(&self) -> String {
        String::from_utf8_lossy(&fs::read(self.work.path().join("typescript")).unwrap_or_default()).into_owned()
    }

    fn screen(&self) -> String {
        let mut screen = self.screen.borrow_mut();
        screen.follow(&self.work.path().join("typescript"));
        screen.text()
    }

    fn sees(&self, text: &str) {
        let started = Instant::now();
        while !self.screen().contains(text) {
            assert!(started.elapsed() < PATIENCE, "never saw {text:?} in\n{}", self.screen());
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn press(&mut self, keys: &str) {
        let keyboard = self.keyboard.as_mut().unwrap();
        keyboard.write_all(keys.as_bytes()).unwrap();
        keyboard.flush().unwrap();
    }

    fn signal(&self, name: &str) {
        let app = app_that_shows(&self.shows);
        let sent = Command::new("pkill").args([&format!("-{name}"), "-f", &app]).status().unwrap();
        assert!(sent.success(), "no process matches {app}");
    }

    fn close_the_window(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    fn end(&mut self) -> (i32, String) {
        let started = Instant::now();
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            if started.elapsed() > PATIENCE {
                let screen = self.screen();
                let _ = self.child.kill();
                panic!("did not end:\n{screen}");
            }
            std::thread::sleep(Duration::from_millis(30));
        };
        let drawn = self.drawn().replace('\r', "");
        let after = drawn.rsplit("\x1b[?1049l").next().unwrap().to_string();
        let modes = after.trim_end().rsplit('\n').next().unwrap();
        assert!(modes.ends_with("icanon") && !modes.ends_with("-icanon"), "the terminal was not given back: {after}");
        (status.code().unwrap(), after)
    }

    fn out(&self) -> PathBuf {
        self.work.path().join("qrx-out")
    }
}

impl Drop for Laptop {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = Command::new("pkill").args(["-KILL", "-f", &app_that_shows(&self.shows)]).status();
        ends_within(&self.shows, PATIENCE);
    }
}

struct Desk {
    room: TempDir,
}

impl Desk {
    fn new() -> Option<Desk> {
        if !cfg!(target_os = "macos") {
            eprintln!("SKIPPED: keys are typed through the macOS `script` command only");
            return None;
        }
        Some(Desk { room: TempDir::new().unwrap() })
    }

    fn laptop(&self, is_left: bool, size: (usize, usize), arguments: &[&str]) -> Laptop {
        self.laptop_in(TempDir::new().unwrap(), is_left, size, arguments)
    }

    fn laptop_in(&self, work: TempDir, is_left: bool, size: (usize, usize), arguments: &[&str]) -> Laptop {
        let (left, right) = (self.room.path().join("left.pgm"), self.room.path().join("right.pgm"));
        let (own, other) = if is_left { (left, right) } else { (right, left) };
        let arguments: Vec<String> = arguments.iter().map(|text| text.to_string()).collect();
        Laptop::start(work, &own, &format!("watch:{}", other.display()), size, &arguments)
    }
}

fn report(text: &str) -> Value {
    let (start, end) = (text.find('{').unwrap_or_else(|| panic!("no JSON in {text}")), text.rfind('}').unwrap());
    serde_json::from_str(&text[start..=end]).unwrap_or_else(|error| panic!("{error}: {text}"))
}

fn assert_same(source: &Path, received: &Path) {
    let output = Command::new(env!("CARGO_BIN_EXE_qrx")).arg("verify").args([source, received]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
}

#[test]
fn two_laptops_exchange_folders_and_a_second_run_sends_nothing() {
    let Some(desk) = Desk::new() else { return };
    let (docs, project) = (samples().join("docs"), samples().join("project"));
    let options = ["--once", "--json"];
    let mut left = desk.laptop(true, (COLS, ROWS), &[&[docs.to_str().unwrap()][..], &options].concat());
    let mut right = desk.laptop(false, (104, 32), &[&["start", project.to_str().unwrap()][..], &options].concat());
    let ((left_code, left_text), (right_code, right_text)) = (left.end(), right.end());
    assert_eq!((left_code, right_code), (0, 0), "{left_text}{right_text}");
    assert_same(&docs, &right.out().join("docs"));
    assert_same(&project, &left.out().join("project"));
    let (left_report, right_report) = (report(&left_text), report(&right_text));
    assert_eq!(left_report["state"], "finished");
    assert_eq!(left_report["sent"]["done"], right_report["received"]["done"]);
    assert_eq!((&left_report["sent"]["same"], &left_report["sent"]["failed"]), (&0.into(), &Value::Array(vec![])));

    let (left_work, right_work) = (keep(&mut left), keep(&mut right));
    let mut left = desk.laptop_in(left_work, true, (COLS, ROWS), &[&[docs.to_str().unwrap()][..], &options].concat());
    let mut right = desk.laptop_in(right_work, false, (COLS, ROWS), &options);
    let ((left_code, left_text), (right_code, _)) = (left.end(), right.end());
    assert_eq!((left_code, right_code), (0, 0), "{left_text}");
    let sent = &report(&left_text)["sent"];
    assert_eq!(sent["done"], 0, "{sent}");
    assert_eq!(sent["same"], left_report["sent"]["done"], "{sent}");
}

fn keep(laptop: &mut Laptop) -> TempDir {
    std::mem::replace(&mut laptop.work, TempDir::new().unwrap())
}

#[test]
fn a_long_list_is_scrolled_before_the_link_and_a_lost_link_is_shown() {
    let Some(desk) = Desk::new() else { return };
    let work = TempDir::new().unwrap();
    fs::create_dir(work.path().join("many")).unwrap();
    for index in 1..200 {
        fs::write(work.path().join(format!("many/f{index:03}")), "text").unwrap();
    }
    let mut left = desk.laptop_in(work, true, (COLS, ROWS), &["many"]);
    left.sees("○ not connected  ✓ camera");
    left.sees("Ready to send 200 entries, 796 B");
    left.sees("active 0:0");
    left.sees("ready  many/f001 (4 B)");
    left.press("\x1b[F");
    left.sees("-200 of 200 | Ready to send 200 entries");
    left.sees("ready  many/f199 (4 B)");
    left.press("\x1b[H\x1b[B\x1b[B");
    left.sees("3-10 of 200 | Ready");
    left.press("\x1b[6~\x1b[6~");
    left.sees("19-26 of 200 | Ready");
    left.press("f");
    left.sees("1-8 of 200 | Ready");
    assert!(!left.screen().contains("in progress"), "{}", left.screen());

    let mut right = desk.laptop(false, (COLS, ROWS), &["--ask"]);
    right.sees("● choose files");
    right.sees("| line 1 of 200");
    left.sees("● other side chooses");
    left.sees("Press enter on the other laptop");
    left.sees("↑ the other side has the list");
    left.press("h");
    left.sees("h shows the files");
    left.sees("↑ sending the file list");
    assert!(!left.screen().contains("many/f001"), "{}", left.screen());
    left.press("h");
    left.sees("offered  many/f001 (4 B)");
    right.child.kill().unwrap();
    fs::remove_file(desk.room.path().join("right.pgm")).unwrap();
    left.sees("✗ connection lost");
    left.press("qq");
    assert_eq!(left.end().0, 130);
}

#[test]
fn a_person_links_sends_chooses_pauses_and_quits() {
    let Some(desk) = Desk::new() else { return };
    let work = TempDir::new().unwrap();
    fs::create_dir(work.path().join("my docs")).unwrap();
    let noise: Vec<u8> = (0u32..25_000).flat_map(|n| n.wrapping_mul(2_654_435_761).to_be_bytes()).collect();
    fs::write(work.path().join("my docs/large.bin"), &noise).unwrap();
    fs::write(work.path().join("my docs/note.txt"), "hello").unwrap();
    fs::write(work.path().join("my docs/secret.txt"), "not for you").unwrap();
    let mut left = desk.laptop_in(work, true, (COLS, ROWS), &[]);
    left.sees("Start qrx on the other laptop.");
    left.sees("○ not connected  ✓ camera");
    let waiting = left.screen();
    let mut right = desk.laptop(false, (COLS, ROWS), &["--ask"]);
    for side in [&left, &right] {
        side.sees("● connected");
        side.sees("s sends files");
        side.sees("q quits");
        side.sees("One square of the other screen is 4.0");
    }

    left.press("s");
    left.sees("Which files or folders?");
    left.press("nothing\r");
    left.sees("cannot read nothing");
    left.press("\x15my\t");
    left.sees("> my\\ docs/_");
    left.press("\r");
    left.sees("offered  my docs/note.txt (5 B)");

    right.sees("Save 4 of 4 (97.7 KB) into qrx-out?");
    right.sees("[x] new          my docs/secret.txt");
    right.press("\x1b[B\x1b[B\x1b[B ");
    right.sees("[ ] new          my docs/secret.txt");
    right.press("\r");
    right.sees("receiving  my docs/large.bin");
    left.sees("sending  my docs/large.bin");
    left.sees("not wanted  my docs/secret.txt");
    right.sees("↓ ━━");
    left.sees("↑ ━━");
    left.sees("% ");
    left.sees("↑ sending 3 entries, 97.7 KB");
    if std::env::var_os("QRX_SHOW").is_some() {
        fs::write(std::env::temp_dir().join("qrx-screens.txt"), format!("{waiting}\n{}\n{}", left.screen(), right.screen())).unwrap();
    }

    right.press(" ");
    for side in [&left, &right] {
        side.sees("paused");
        side.sees("space continues");
        side.sees("q stops both sides");
    }
    left.press(" ");
    right.sees("in progress");
    left.sees("sent  my docs/large.bin");
    right.sees("saved  my docs/large.bin");
    right.sees("not chosen  my docs/secret.txt");
    right.sees("✓ finished");
    right.press("q");
    let (code, text) = right.end();
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("finished\nreceived 3, not chosen 1\nfolder: qrx-out"), "{text}");
    left.sees("✓ finished  ○ other side left");
    left.press("q");
    let (code, text) = left.end();
    assert!(code == 0 && text.contains("sent 3, not wanted 1"), "{code} {text}");
    assert_eq!(fs::read(right.out().join("my docs/large.bin")).unwrap(), noise);
    assert!(!right.out().join("my docs/secret.txt").exists());
}

#[test]
fn an_app_with_nothing_to_do_after_a_transfer_closes_itself() {
    let Some(desk) = Desk::new() else { return };
    let work = TempDir::new().unwrap();
    fs::write(work.path().join("note.txt"), "hello").unwrap();
    let mut left = desk.laptop_in(work, true, (COLS, ROWS), &["note.txt", "--idle", "2"]);
    let mut right = desk.laptop(false, (COLS, ROWS), &["--idle", "2"]);
    let ((left_code, left_text), (right_code, right_text)) = (left.end(), right.end());
    assert_eq!((left_code, right_code), (0, 0), "{left_text}{right_text}");
    assert!(left_text.contains("finished\nsent 1\n"), "{left_text}");
    for text in [&left_text, &right_text] {
        assert!(text.contains("nothing to do for 2 s: the app closed"), "{text}");
    }
    assert_eq!(fs::read_to_string(right.out().join("note.txt")).unwrap(), "hello");
    let told = |laptop: &Laptop| laptop.journal().iter().any(|line| line["kind"] == "log" && line["text"].as_str().unwrap().contains("nothing to do"));
    assert!(told(&left) && told(&right));
}

#[test]
fn a_stop_signal_closes_the_app_as_the_q_key_does() {
    let Some(desk) = Desk::new() else { return };
    let work = TempDir::new().unwrap();
    let noise: Vec<u8> = (0u32..25_000).flat_map(|n| n.wrapping_mul(2_654_435_761).to_be_bytes()).collect();
    fs::write(work.path().join("large.bin"), &noise).unwrap();
    let mut left = desk.laptop_in(work, true, (COLS, ROWS), &["large.bin"]);
    let mut right = desk.laptop(false, (COLS, ROWS), &[]);
    right.sees("receiving  large.bin");
    right.sees("↓ ━");
    left.signal("TERM");
    let ((left_code, left_text), (right_code, right_text)) = (left.end(), right.end());
    assert_eq!((left_code, right_code), (130, 2), "{left_text}{right_text}");
    assert!(left_text.contains("stopped\nsent 0, not finished 1\n  not finished: large.bin"), "{left_text}");
    let journal = left.journal();
    assert!(journal.iter().any(|line| line["kind"] == "log" && line["text"] == "a stop signal arrived: the app closes"));
    assert_eq!(journal.last().unwrap()["kind"], "end", "the log has its last line");
    assert_eq!(fs::read_dir(right.out()).unwrap().count(), 1, "the packets are kept for the next run");
}

#[test]
fn an_app_ends_when_its_terminal_window_is_closed() {
    let desks: Vec<Desk> = (0..4).filter_map(|_| Desk::new()).collect();
    let mut laptops: Vec<Laptop> = desks.iter().map(|desk| desk.laptop(true, (COLS, ROWS), &["--fps", "5"])).collect();
    for laptop in &mut laptops {
        laptop.sees("q quits");
        laptop.close_the_window();
    }
    for laptop in &laptops {
        assert!(ends_within(&laptop.shows, Duration::from_secs(10)), "the app runs on without a terminal");
        assert_eq!(laptop.journal().last().unwrap()["kind"], "end", "the log has its last line");
    }
}

#[test]
fn a_test_that_fails_leaves_no_app_behind() {
    let Some(desk) = Desk::new() else { return };
    let laptop = desk.laptop(true, (COLS, ROWS), &["--fps", "5"]);
    laptop.sees("q quits");
    let shows = laptop.shows.clone();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _laptop = laptop;
        panic!("this panic is part of the test");
    }));
    assert!(failed.is_err() && !is_running(&shows), "the app outlives the test that started it");
}

#[test]
#[ignore = "the test of a killed test run starts it"]
fn a_test_run_that_waits_to_be_killed() {
    let Some(desk) = Desk::new() else { return };
    let laptop = desk.laptop(true, (COLS, ROWS), &["--fps", "5"]);
    laptop.sees("q quits");
    println!("\nshows {}", laptop.shows.display());
    std::thread::sleep(PATIENCE);
}

#[test]
fn a_test_run_that_is_killed_leaves_no_app_behind() {
    let Some(desk) = Desk::new() else { return };
    let mut run = Command::new(std::env::current_exe().unwrap());
    run.env("TMPDIR", desk.room.path());
    run.args(["--exact", "a_test_run_that_waits_to_be_killed", "--ignored", "--nocapture"]);
    let mut run = run.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut lines = BufReader::new(run.stdout.take().unwrap()).lines().map_while(Result::ok);
    let shows = lines.find_map(|line| line.strip_prefix("shows ").map(PathBuf::from));
    run.kill().unwrap();
    run.wait().unwrap();
    let shows = shows.expect("the inner test run started an app");
    let has_ended = ends_within(&shows, Duration::from_secs(10));
    let _ = Command::new("pkill").args(["-KILL", "-f", &app_that_shows(&shows)]).status();
    assert!(has_ended, "the app outlives the test run that started it");
}

#[test]
fn an_app_closes_when_the_other_side_is_gone_without_a_goodbye() {
    let Some(desk) = Desk::new() else { return };
    let work = TempDir::new().unwrap();
    let noise: Vec<u8> = (0u32..25_000).flat_map(|n| n.wrapping_mul(2_654_435_761).to_be_bytes()).collect();
    fs::write(work.path().join("large.bin"), &noise).unwrap();
    let mut left = desk.laptop_in(work, true, (COLS, ROWS), &["large.bin", "--idle", "2"]);
    let right = desk.laptop(false, (COLS, ROWS), &[]);
    right.sees("receiving  large.bin");
    right.sees("↓ ━");
    right.signal("KILL");
    let (code, text) = left.end();
    assert_eq!(code, 2, "{text}");
    assert!(text.contains("the other side is not seen for 2 s: the app closed"), "{text}");
    assert!(text.contains("not finished: large.bin"), "{text}");
}

#[test]
fn a_stop_ends_both_sides_and_the_next_run_continues() {
    let Some(desk) = Desk::new() else { return };
    let work = TempDir::new().unwrap();
    let noise: Vec<u8> = (0u32..25_000).flat_map(|n| n.wrapping_mul(2_654_435_761).to_be_bytes()).collect();
    fs::write(work.path().join("large.bin"), &noise).unwrap();
    let mut left = desk.laptop_in(work, true, (COLS, ROWS), &["large.bin"]);
    let mut right = desk.laptop(false, (COLS, ROWS), &[]);
    right.sees("receiving  large.bin");
    right.sees("↓ ━");
    left.press("q");
    let ((left_code, left_text), (right_code, right_text)) = (left.end(), right.end());
    assert_eq!((left_code, right_code), (130, 2), "{left_text}{right_text}");
    assert!(left_text.contains("stopped\nsent 0, not finished 1\n  not finished: large.bin"), "{left_text}");
    assert!(!right.out().join("large.bin").exists());
    let kept: Vec<_> = fs::read_dir(right.out()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(kept.len(), 1, "{kept:?}");

    let (left_work, right_work) = (keep(&mut left), keep(&mut right));
    let mut left = desk.laptop_in(left_work, true, (COLS, ROWS), &["large.bin", "--once"]);
    let mut right = desk.laptop_in(right_work, false, (COLS, ROWS), &["--once"]);
    let ((left_code, left_text), (right_code, right_text)) = (left.end(), right.end());
    assert_eq!((left_code, right_code), (0, 0), "{left_text}{right_text}");
    assert_eq!(fs::read(right.out().join("large.bin")).unwrap(), noise);
    assert_eq!(fs::read_dir(right.out()).unwrap().count(), 1, "the kept packets are removed");
}

#[test]
fn a_large_window_sends_with_several_codes_at_once() {
    let Some(desk) = Desk::new() else { return };
    let work = TempDir::new().unwrap();
    let noise: Vec<u8> = (0u32..40_000).flat_map(|n| n.wrapping_mul(2_654_435_761).to_be_bytes()).collect();
    fs::write(work.path().join("large.bin"), &noise).unwrap();
    let mut left = desk.laptop_in(work, true, (240, 52), &["large.bin", "--qr-version", "auto", "--once"]);
    let mut right = desk.laptop(false, (104, 32), &["--once"]);
    left.sees("↑ 2 colour codes on the screen,");
    left.sees("↑ sending 1 entry, 156.2 KB");
    left.sees("60 pictures/s, each with 2 colour codes.");
    let ((left_code, left_text), (right_code, right_text)) = (left.end(), right.end());
    assert_eq!((left_code, right_code), (0, 0), "{left_text}{right_text}");
    assert_eq!(fs::read(right.out().join("large.bin")).unwrap(), noise);
    let (sent, received) = (left.journal(), right.journal());
    let kinds: Vec<&str> = sent.iter().map(|line| line["kind"].as_str().unwrap()).collect();
    assert_eq!((kinds.first(), kinds.last()), (Some(&"start"), Some(&"end")));
    let at = |line: &Value| line["at"].as_f64().unwrap();
    let (last_sample, end_line) = (&sent[sent.len() - 2], &sent[sent.len() - 1]);
    let is_at_the_end = last_sample["kind"] == "sample" && at(end_line) - at(last_sample) < 0.25;
    assert!(is_at_the_end, "the last sample is written when the app ends: {last_sample}");
    assert_eq!((&sent[0]["grid"]["across"], &sent[0]["window"]), (&serde_json::json!(2), &serde_json::json!([240, 52])));
    let told = |text: &str| sent.iter().any(|line| line["kind"] == "log" && line["text"] == text);
    assert!(told("↑ sent large.bin (156.2 KB)") && told("↑ 2 colour codes on the screen, 4.5 KB in each picture"), "{sent:?}");
    assert_eq!((&sent[0]["grid"]["version"], &sent[0]["grid"]["seat"]), (&serde_json::json!(19), &serde_json::json!("own column")));
    assert!(sent.iter().any(|line| line["kind"] == "sample" && line["show"]["colour"] == true && line["show"]["places"] == 2), "{sent:?}");
    let end = sent.last().unwrap();
    assert_eq!((&end["exit_code"], &end["sent"]["done"]), (&serde_json::json!(0), &serde_json::json!(1)));
    let camera = &received.iter().rfind(|line| line["kind"] == "sample").unwrap()["camera"];
    let read = |layer: usize| camera["read"][layer].as_u64().unwrap();
    assert!(read(1) > 0 && read(2) > 0 && read(3) > 0 && camera["pictures"].as_u64().unwrap() > 0, "each colour layer is read: {camera}");
    assert!(left_text.contains("log: ") && left_text.contains(".jsonl"), "{left_text}");
    let last = |lines: &[Value]| lines.iter().rfind(|line| line["kind"] == "sample").unwrap().clone();
    let keys = |value: &Value| value.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    let (ours, theirs) = (last(&sent), last(&received));
    assert_eq!(keys(&ours), keys(&theirs), "both sides write the same lines");
    for part in ["show", "link", "sight", "camera"] {
        assert_eq!(keys(&ours[part]), keys(&theirs[part]), "{part}");
    }
    assert_eq!((&ours["sending"]["of"], &ours["sending"]["bytes"], &ours["receiving"]), (&serde_json::json!(160_000), &serde_json::json!(160_000), &Value::Null));
    assert_eq!((&theirs["receiving"]["bytes"], &theirs["receiving"]["of_files"], &theirs["sending"]), (&serde_json::json!(160_000), &serde_json::json!(1), &Value::Null));
    assert!(theirs["link"]["data"].as_u64() > Some(0) && theirs["link"]["system"].as_u64() > Some(0) && ours["unix"].as_f64() > Some(1.0e9), "{theirs}");
    for (name, lines) in [("sender", &sent), ("receiver", &received)] {
        let (before, end) = (&lines[lines.len() - 2], &lines[lines.len() - 1]);
        let age = end["at"].as_f64().unwrap() - before["at"].as_f64().unwrap();
        assert!(before["kind"] == "sample" && (0.0..0.25).contains(&age), "{name}: the last sample is written at the end: {before}");
    }
}

#[test]
fn black_and_white_codes_are_shown_on_request() {
    let Some(desk) = Desk::new() else { return };
    let work = TempDir::new().unwrap();
    let noise: Vec<u8> = (0u32..6_000).flat_map(|n| n.wrapping_mul(2_246_822_519).to_be_bytes()).collect();
    fs::write(work.path().join("plain.bin"), &noise).unwrap();
    let mut left = desk.laptop_in(work, true, (240, 52), &["plain.bin", "--qr-version", "auto", "--no-colour", "--once"]);
    let mut right = desk.laptop(false, (104, 32), &["--once"]);
    left.sees("↑ 2 codes on the screen, 1.5 KB");
    let ((left_code, left_text), (right_code, right_text)) = (left.end(), right.end());
    assert_eq!((left_code, right_code), (0, 0), "{left_text}{right_text}");
    assert!(!left_text.contains("colour code"), "{left_text}");
    assert!(left.journal().iter().all(|line| line["kind"] != "sample" || line["show"]["colour"] == false));
    assert_eq!(fs::read(right.out().join("plain.bin")).unwrap(), noise);
}

#[test]
fn a_size_limit_refuses_a_larger_set_of_files() {
    let Some(desk) = Desk::new() else { return };
    let work = TempDir::new().unwrap();
    fs::write(work.path().join("big.bin"), vec![7u8; 3000]).unwrap();
    let mut laptop = desk.laptop_in(work, true, (240, 52), &["big.bin", "--max-size", "1K", "--qr-version", "auto", "--no-log"]);
    laptop.sees("↑ 2 colour codes on the screen,");
    laptop.sees("nothing is sent: the files hold 2.9 KB");
    laptop.sees("over the limit of 1.0 KB");
    laptop.press("q");
    let (code, text) = laptop.end();
    assert_eq!(code, 1, "{text}");
    assert!(!laptop.work.path().join("logs").exists() && !text.contains("log: "), "--no-log keeps no file: {text}");
}

#[test]
fn a_window_that_is_too_small_says_what_it_needs() {
    let Some(desk) = Desk::new() else { return };
    let mut laptop = desk.laptop(true, (80, 24), &[]);
    laptop.sees("This window is 80 x 24. The two codes need 104 x 32.");
    laptop.press("q");
    let (code, text) = laptop.end();
    assert!(code == 130 && text.contains("stopped"), "{code} {text}");
}

#[test]
fn a_camera_that_fails_is_shown_and_can_be_tried_again() {
    let Some(desk) = Desk::new() else { return };
    let folder = desk.room.path().join("camera");
    let own = desk.room.path().join("own.pgm");
    let source = format!("images:{}", folder.display());
    let start = |arguments: &[&str]| {
        let arguments: Vec<String> = arguments.iter().map(|text| text.to_string()).collect();
        Laptop::start(TempDir::new().unwrap(), &own, &source, (COLS, ROWS), &arguments)
    };
    let mut laptop = start(&[]);
    laptop.sees("✗ error  ✗ camera");
    laptop.sees("cannot list");
    laptop.sees("error");
    fs::create_dir(&folder).unwrap();
    image::GrayImage::new(40, 40).save(folder.join("one.png")).unwrap();
    laptop.press("r");
    laptop.sees("gives no more pictures");
    laptop.sees("r tries the camera again");
    laptop.press("q");
    let (code, text) = laptop.end();
    assert!(code == 1 && text.starts_with("error\n"), "{code} {text}");

    fs::remove_dir_all(&folder).unwrap();
    let (code, text) = start(&["--once", "--json"]).end();
    let result = report(&text);
    assert_eq!((code, &result["ok"], &result["state"]), (1, &false.into(), &"error".into()));
    assert!(result["error"].as_str().unwrap().contains("cannot list"), "{result}");
}

#[test]
fn the_sender_sees_the_size_of_its_squares_there_and_each_log_has_the_facts_of_both_sides() {
    let Some(desk) = Desk::new() else { return };
    let work = TempDir::new().unwrap();
    let noise: Vec<u8> = (0u32..250_000).flat_map(|n| n.wrapping_mul(2_654_435_761).to_be_bytes()).collect();
    fs::write(work.path().join("long.bin"), &noise).unwrap();
    let mut left = desk.laptop_in(work, true, (104, 32), &["long.bin", "--no-colour"]);
    let mut right = desk.laptop(false, (104, 32), &[]);
    left.sees("60 pictures/s, each with 1 code.");
    left.sees("One square of this screen is 4.");
    left.sees("pixels wide there.");
    let with_peer = |laptop: &Laptop| {
        let started = Instant::now();
        loop {
            let found = laptop.journal().into_iter().rfind(|line| line["kind"] == "sample" && line["peer"]["sees"]["fps"].as_u64() > Some(0));
            if let Some(sample) = found {
                return sample;
            }
            assert!(started.elapsed() < PATIENCE, "no sample with the facts of the other side: {:?}", laptop.journal().last());
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let (sent, received) = (with_peer(&left), with_peer(&right));
    left.press("q");
    let ((left_code, left_text), (right_code, right_text)) = (left.end(), right.end());
    assert_eq!((left_code, right_code), (130, 2), "{left_text}{right_text}");
    for (name, sample) in [("sender", &sent), ("receiver", &received)] {
        let show = &sample["peer"]["show"];
        assert_eq!((&show["version"], &show["places"], &show["layers"], &show["fps"]), (&10.into(), &1.into(), &1.into(), &60.0.into()), "{name}: {show}");
        assert!(show["shifts"].is_u64() && show.as_object().unwrap().len() == 5, "{name}: {show}");
    }
    for (name, sample) in [("sender", &sent), ("receiver", &received)] {
        let (own, peer) = (&sample["sees"], &sample["peer"]["sees"]);
        let keys = |value: &Value| value.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(own), ["codes", "fps", "full_percent", "layers", "module_px"], "{name}");
        assert_eq!(keys(own), keys(peer), "{name}");
        assert!(own["fps"].is_u64() && (3.8..=4.2).contains(&peer["module_px"].as_f64().unwrap()), "{name}: {sample}");
        assert!(peer["full_percent"].as_u64() > Some(50) && peer["codes"].as_f64() > Some(0.5), "{name}: {sample}");
        assert!(sample["peer"]["data_codes_read"].as_u64() > Some(0), "{name}: {sample}");
    }
}

#[test]
fn a_window_with_room_for_one_more_column_puts_the_small_code_in_the_first_cell() {
    let Some(desk) = Desk::new() else { return };
    let work = TempDir::new().unwrap();
    let noise: Vec<u8> = (0u32..20_000).flat_map(|n| n.wrapping_mul(2_246_822_519).to_be_bytes()).collect();
    fs::write(work.path().join("large.bin"), &noise).unwrap();
    let mut left = desk.laptop_in(work, true, (266, 74), &["large.bin", "--qr-version", "11", "--no-colour", "--once"]);
    let mut right = desk.laptop(false, (104, 32), &["--once"]);
    left.sees("↑ 7 codes on the screen");
    left.sees("60 pictures/s, each with 7 codes.");
    let screen = left.screen();
    let lines: Vec<&str> = screen.lines().collect();
    let cell = |row: usize, column: usize| lines[row].chars().nth(column).unwrap_or(' ');
    let hint = lines.iter().position(|line| line.contains("pictures/s, each with 7 codes.")).unwrap();
    let is_in_the_cell = (21..33).contains(&hint) && lines[hint].starts_with("60 pictures/s");
    assert!(is_in_the_cell, "the hints are under the small code, in its cell:\n{screen}");
    let is_code = |sign: char| [' ', '▀', '▄', '█'].contains(&sign);
    assert!([2, 69, 136, 203].iter().all(|&column| cell(2, column) == '█'), "four corner marks in the first row of codes:\n{screen}");
    assert!([69, 136, 203].iter().all(|&column| cell(36, column) == '█') && is_code(cell(36, 2)), "and in the second row:\n{screen}");
    assert!(lines[67].contains("Sending 1 entry") || lines[67].contains("Log"), "the files and the log are below the codes:\n{screen}");
    let ((left_code, left_text), (right_code, right_text)) = (left.end(), right.end());
    assert_eq!((left_code, right_code), (0, 0), "{left_text}{right_text}");
    assert_eq!(fs::read(right.out().join("large.bin")).unwrap(), noise);
    let sent = left.journal();
    assert_eq!((&sent[0]["grid"]["across"], &sent[0]["grid"]["down"]), (&serde_json::json!(4), &serde_json::json!(2)));
    assert!(sent.iter().any(|line| line["kind"] == "sample" && line["show"]["places"] == 7 && line["show"]["version"] == 11), "{sent:?}");
    let received = right.journal();
    let full_grid = |line: &&Value| line["kind"] == "sample" && line["camera"]["size"] == serde_json::json!([1120, 568]);
    let camera = &received.iter().rfind(full_grid).unwrap_or_else(|| panic!("no sample with the full grid: {received:?}"))["camera"];
    let (codes, pictures) = (camera["codes"].as_u64().unwrap(), camera["pictures"].as_u64().unwrap());
    assert!(pictures > 0 && 2 * codes >= 15 * pictures, "a picture gives the small code and the 7 data codes: {camera}");
}

fn laptop_that_resizes(desk: &Desk, work: TempDir, size: (usize, usize), later: (usize, usize), arguments: &[&str]) -> Laptop {
    let (own, other) = (desk.room.path().join("left.pgm"), desk.room.path().join("right.pgm"));
    let before = format!("(until [ -e resize ]; do sleep 0.1; done; stty rows {} cols {} < /dev/tty) &", later.1, later.0);
    let run = format!(
        "'{}' {} --fps 60 --source 'watch:{}' --test-screen '{}'",
        env!("CARGO_BIN_EXE_qrx"),
        arguments.join(" "),
        other.display(),
        own.display(),
    );
    Laptop::open(work, &own, size, (size.0.max(later.0), size.1.max(later.1)), &before, &run)
}

#[test]
fn a_wider_window_moves_the_small_code_into_the_first_cell_while_the_app_runs() {
    let Some(desk) = Desk::new() else { return };
    let work = TempDir::new().unwrap();
    let noise: Vec<u8> = (0u32..20_000).flat_map(|n| n.wrapping_mul(2_246_822_519).to_be_bytes()).collect();
    fs::write(work.path().join("large.bin"), &noise).unwrap();
    let trigger = work.path().join("resize");
    let mut left = laptop_that_resizes(&desk, work, (264, 74), (266, 74), &["large.bin", "--qr-version", "11", "--no-colour", "--once"]);
    left.sees("↑ 6 codes on the screen");
    let corner_marks = |screen: &str, columns: &[usize]| {
        let row: Vec<char> = screen.lines().nth(2).unwrap().chars().collect();
        columns.iter().all(|&column| row.get(column) == Some(&'█'))
    };
    assert!(corner_marks(&left.screen(), &[2, 45, 112, 179]), "the small code has its own column:\n{}", left.screen());
    fs::write(&trigger, "").unwrap();
    left.sees("↑ 7 codes on the screen");
    let mut right = desk.laptop(false, (104, 32), &["--once"]);
    left.sees("60 pictures/s, each with 7 codes.");
    assert!(corner_marks(&left.screen(), &[2, 69, 136, 203]), "the small code is in the first cell:\n{}", left.screen());
    let ((left_code, left_text), (right_code, right_text)) = (left.end(), right.end());
    assert_eq!((left_code, right_code), (0, 0), "{left_text}{right_text}");
    assert_eq!(fs::read(right.out().join("large.bin")).unwrap(), noise);
    let sent = left.journal();
    assert_eq!((&sent[0]["grid"]["seat"], &sent[0]["window"]), (&serde_json::json!("own column"), &serde_json::json!([264, 74])));
    let after = |line: &&Value| line["kind"] == "sample" && line["window"] == serde_json::json!([266, 74]) && line["show"]["places"] == 7;
    let sample = sent.iter().find(after).unwrap_or_else(|| panic!("no sample after the resize: {sent:?}"));
    assert_eq!(sample["show"]["seat"], "first cell");
}

#[test]
fn colour_codes_are_read_with_the_small_code_in_the_first_cell() {
    let Some(desk) = Desk::new() else { return };
    let work = TempDir::new().unwrap();
    let noise: Vec<u8> = (0u32..40_000).flat_map(|n| n.wrapping_mul(2_654_435_761).to_be_bytes()).collect();
    fs::write(work.path().join("large.bin"), &noise).unwrap();
    let mut left = desk.laptop_in(work, true, (266, 74), &["large.bin", "--qr-version", "11", "--once"]);
    let mut right = desk.laptop(false, (104, 32), &["--once"]);
    left.sees("↑ 7 colour codes on the screen");
    let ((left_code, left_text), (right_code, right_text)) = (left.end(), right.end());
    assert_eq!((left_code, right_code), (0, 0), "{left_text}{right_text}");
    assert_eq!(fs::read(right.out().join("large.bin")).unwrap(), noise);
    let (sent, received) = (left.journal(), right.journal());
    let in_colour = |line: &&Value| line["kind"] == "sample" && line["show"]["colour"] == true && line["show"]["places"] == 7;
    assert_eq!(sent.iter().find(in_colour).map(|line| &line["show"]["seat"]), Some(&serde_json::json!("first cell")), "{sent:?}");
    let camera = &received.iter().rfind(|line| line["kind"] == "sample").unwrap()["camera"];
    let read = |layer: usize| camera["read"][layer].as_u64().unwrap();
    assert!(read(1) > 0 && read(2) > 0 && read(3) > 0, "each colour layer is read: {camera}");
}
