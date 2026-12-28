use anyhow::{Result, bail};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use qrcode::EcLevel;
use std::fs;
use std::io::{self, IsTerminal, Write, stderr};
use std::path::{Path, PathBuf};

use crate::bundle::{self, printable};
use crate::control::{Keys, State};
use crate::picker::{self, Choice};
use crate::progress::{keep_end, keep_start, terminal_size};
use crate::protocol::DEFAULT_MAX_BYTES;
use crate::recv::{self, RecvOpts};
use crate::send::{self, SendOpts};

const DEFAULT_FOLDER: &str = "qrx-out";
const MOST_MATCHES: usize = 8;
const QUIT: u8 = 0;

pub fn possible() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal() && stderr().is_terminal()
}

fn words(text: &str) -> Result<Vec<String>> {
    let mut found = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(open), _) if c == open => quote = None,
            (None | Some('"'), '\\') => word.get_or_insert_default().extend(chars.next()),
            (Some(_), _) => word.get_or_insert_default().push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, _) if c.is_whitespace() => found.extend(word.take()),
            (None, _) => word.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        bail!("a quote is not closed");
    }
    found.extend(word);
    Ok(found)
}

fn from_home(text: &str, home: Option<&Path>) -> PathBuf {
    match (text.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home.to_path_buf(),
        (Some(rest), Some(home)) if rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(text),
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").filter(|home| !home.is_empty()).map(PathBuf::from)
}

fn paths_to_send(text: &str) -> Result<Vec<PathBuf>> {
    let home = home();
    let whole = from_home(text.trim(), home.as_deref());
    if !text.trim().is_empty() && whole.exists() {
        return Ok(vec![whole]);
    }
    let paths: Vec<PathBuf> = words(text)?.iter().map(|word| from_home(word, home.as_deref())).collect();
    if paths.is_empty() {
        bail!("type the path of a file or folder");
    }
    for path in &paths {
        if let Err(error) = fs::metadata(path) {
            bail!("cannot read {}: {error}", path.display());
        }
    }
    Ok(paths)
}

fn folder_to_fill(text: &str) -> Result<PathBuf> {
    let words = words(text)?;
    let name = match &words[..] {
        [] => DEFAULT_FOLDER,
        [one] => one,
        _ => text.trim(),
    };
    let folder = from_home(name, home().as_deref());
    bundle::check_writable(&folder)?;
    Ok(folder)
}

fn escaped(text: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "/._-~+,:@%=".contains(c);
    text.chars().flat_map(|c| (!plain(c)).then_some('\\').into_iter().chain([c])).collect()
}

fn quoted(path: &Path) -> String {
    let text = path.to_string_lossy();
    if text.chars().any(char::is_control) { printable(&text) } else { escaped(&text) }
}

fn last_word(text: &str) -> usize {
    let mut start = 0;
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c.is_whitespace() {
            start = at + c.len_utf8();
        }
    }
    start
}

fn complete(text: &str) -> (String, Vec<String>) {
    let unchanged = (text.to_string(), Vec::new());
    if text.contains(['\'', '"']) {
        return unchanged;
    }
    let start = last_word(text);
    let typed = words(&text[start..]).ok().and_then(|words| words.into_iter().next()).unwrap_or_default();
    let (folder, prefix) = typed.rsplit_once('/').map_or(("", typed.as_str()), |(folder, prefix)| (folder, prefix));
    let base = if typed.contains('/') { format!("{folder}/") } else { String::new() };
    let place = if base.is_empty() { PathBuf::from(".") } else { from_home(&base, home().as_deref()) };
    let Ok(children) = bundle::children(&place) else { return unchanged };
    let mut matches: Vec<String> = children
        .iter()
        .filter_map(|child| {
            let name = child.file_name()?.to_str()?;
            let hidden = name.starts_with('.') && !prefix.starts_with('.');
            (name.starts_with(prefix) && !hidden).then(|| format!("{name}{}", if child.is_dir() { "/" } else { "" }))
        })
        .collect();
    matches.sort();
    let Some(first) = matches.first() else { return unchanged };
    let common = matches.iter().fold(first.as_str(), |common, name| {
        let same = common.chars().zip(name.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
        &common[..same]
    });
    let end = if matches.len() == 1 && !common.ends_with('/') { " " } else { "" };
    let line = format!("{}{}{end}", &text[..start], escaped(&format!("{base}{common}")));
    if matches.len() == 1 {
        matches.clear();
    }
    (line, matches)
}

fn draw_prompt(title: &str, line: &str, hint: &str) -> io::Result<()> {
    let cols = (terminal_size().0.saturating_sub(1).max(1)) as usize;
    let shown = keep_end(&printable(line), cols.saturating_sub(2));
    let text = format!(
        "\r\x1b[1A\x1b[J{}\r\n\r\n{}\x1b[1A\r> {shown}",
        keep_start(title, cols),
        keep_start(&printable(hint), cols)
    );
    stderr().write_all(text.as_bytes())
}

fn ask<T>(title: &str, check: &dyn Fn(&str) -> Result<T>) -> io::Result<Option<T>> {
    let Some(_keys) = Keys::listen() else { return Ok(None) };
    let (mut line, mut hint) = (String::new(), "tab completes | enter accepts | esc goes back".to_string());
    write!(stderr(), "\r\n")?;
    loop {
        draw_prompt(title, &line, &hint)?;
        let Event::Key(key) = event::read()? else { continue };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                write!(stderr(), "\r\n\x1b[J")?;
                return Ok(None);
            }
            KeyCode::Char('u') if control => line.clear(),
            KeyCode::Char('w') if control => {
                let end = line.trim_end().len();
                line.truncate(last_word(&line[..end]));
            }
            KeyCode::Char(c) if !control => line.push(c),
            KeyCode::Backspace => drop(line.pop()),
            KeyCode::Tab => {
                let (longer, matches) = complete(&line);
                line = longer;
                if !matches.is_empty() {
                    let more = if matches.len() > MOST_MATCHES { "  ..." } else { "" };
                    hint = format!("{}{more}", matches[..matches.len().min(MOST_MATCHES)].join("  "));
                }
            }
            KeyCode::Enter => match check(&line) {
                Ok(value) => {
                    write!(stderr(), "\r\n\x1b[J")?;
                    return Ok(Some(value));
                }
                Err(error) => hint = format!("{error:#}"),
            },
            _ => {}
        }
    }
}

fn choose(title: &str, items: &[&str]) -> io::Result<Option<usize>> {
    let items: Vec<String> = items.iter().map(|item| item.to_string()).collect();
    Ok(match picker::choose(title, &items, None)? {
        Some(Choice::Item(place)) => Some(place),
        _ => None,
    })
}

enum Job {
    Send(Vec<PathBuf>),
    Receive(PathBuf),
}

struct Outcome {
    state: State,
    code: u8,
    in_the_way: bool,
}

impl Job {
    fn command(&self, force: bool) -> String {
        match self {
            Job::Send(paths) => {
                let paths: Vec<String> = paths.iter().map(|path| quoted(path)).collect();
                format!("qrx send {}", paths.join(" "))
            }
            Job::Receive(out) => format!("qrx recv -o {}{}", quoted(out), if force { " --force" } else { "" }),
        }
    }

    fn start(&self, force: bool) -> Result<Outcome> {
        match self {
            Job::Send(paths) => {
                let state = send::show(&SendOpts {
                    inputs: paths.clone(),
                    stdin_name: String::new(),
                    fps: send::DEFAULT_FPS,
                    qr_version: None,
                    ec: EcLevel::L,
                    compress: true,
                    frames_out: None,
                    overhead: 1.0,
                    px: 1,
                    max_frames: None,
                    resend: None,
                })?;
                Ok(Outcome { state, code: 0, in_the_way: false })
            }
            Job::Receive(out) => {
                let result = recv::run(&RecvOpts {
                    out: out.clone(),
                    source: None,
                    timeout: None,
                    json: false,
                    max_bytes: DEFAULT_MAX_BYTES,
                    force,
                    resume: true,
                    picture: None,
                })?;
                stderr().write_all(result.render().as_bytes())?;
                Ok(Outcome { state: result.state, code: result.exit_code, in_the_way: result.in_the_way })
            }
        }
    }

    fn run(&self, force: bool) -> Outcome {
        eprintln!("same as: {}", self.command(force));
        self.start(force).unwrap_or_else(|error| {
            eprintln!("{}: {}", State::Error.label(), printable(&format!("{error:#}")));
            Outcome { state: State::Error, code: 1, in_the_way: false }
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Again,
    Replace,
    Another,
    Quit,
}

fn next_steps(sending: bool, outcome: &Outcome) -> Vec<(Next, &'static str)> {
    let again = match (outcome.state, sending) {
        _ if outcome.in_the_way => (Next::Replace, "Receive again and replace the existing files"),
        (State::Finished, true) => (Next::Again, "Show the same files again"),
        (State::Error, _) => (Next::Again, "Try again"),
        (_, true) => (Next::Again, "Show the files again from the start"),
        _ => (Next::Again, "Continue this transfer"),
    };
    let another = (Next::Another, "Start another transfer");
    let quit = (Next::Quit, "Quit");
    match (outcome.state, sending) {
        (State::Finished, true) => vec![quit, another, again],
        (State::Finished, false) => vec![quit, another],
        _ => vec![again, another, quit],
    }
}

fn what_to_do() -> io::Result<Option<Job>> {
    loop {
        let job = match choose("What do you want to do?", &["Send files from this screen", "Receive files with a camera", "Quit"])? {
            Some(0) => ask("Which files or folders? Type the paths, or drag them into this window.", &paths_to_send)?.map(Job::Send),
            Some(1) => {
                let title = format!("Save into which folder? Press enter for {DEFAULT_FOLDER}.");
                ask(&title, &folder_to_fill)?.map(Job::Receive)
            }
            _ => return Ok(None),
        };
        if job.is_some() {
            return Ok(job);
        }
    }
}

pub fn run() -> Result<u8> {
    if !possible() {
        bail!("the guided mode needs a terminal; use `qrx send` or `qrx recv`");
    }
    let mut code = QUIT;
    while let Some(job) = what_to_do()? {
        let mut force = false;
        loop {
            let outcome = job.run(force);
            code = outcome.code;
            let steps = next_steps(matches!(job, Job::Send(_)), &outcome);
            let labels: Vec<&str> = steps.iter().map(|(_, label)| *label).collect();
            let title = format!("{} | what next?", outcome.state.label());
            match choose(&title, &labels)?.map_or(Next::Quit, |place| steps[place].0) {
                Next::Again => force = false,
                Next::Replace => force = true,
                Next::Another => break,
                Next::Quit => return Ok(code),
            }
        }
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragged_and_quoted_paths_are_split_like_a_shell_does() {
        for (text, expected) in [
            ("a.txt  b.txt ", &["a.txt", "b.txt"][..]),
            ("/My\\ Files/a\\(1\\).txt '/x y/z' \"q\\\"r\"", &["/My Files/a(1).txt", "/x y/z", "q\"r"]),
            ("''", &[""]),
            ("   ", &[]),
        ] {
            assert_eq!(words(text).unwrap(), expected, "{text}");
        }
        assert!(words("'open").is_err());
    }

    #[test]
    fn the_home_folder_can_be_a_tilde() {
        let home = Path::new("/home/me");
        assert_eq!(from_home("~", Some(home)), home);
        assert_eq!(from_home("~/docs", Some(home)), home.join("docs"));
        assert_eq!(from_home("~docs", Some(home)), Path::new("~docs"));
        assert_eq!(from_home("~/docs", None), Path::new("~/docs"));
    }

    #[test]
    fn only_paths_that_exist_can_be_sent() {
        let dir = tempfile::tempdir().unwrap();
        let spaced = dir.path().join("two words.txt");
        fs::write(&spaced, "x").unwrap();
        fs::write(dir.path().join("b.txt"), "x").unwrap();
        assert_eq!(paths_to_send(spaced.to_str().unwrap()).unwrap(), std::slice::from_ref(&spaced));
        let both = format!("{} {}/b.txt", quoted(&spaced), dir.path().display());
        assert_eq!(paths_to_send(&both).unwrap(), [spaced, dir.path().join("b.txt")]);
        assert!(paths_to_send("  ").unwrap_err().to_string().contains("type the path"));
        assert!(paths_to_send("/no/such/file").unwrap_err().to_string().contains("cannot read /no/such/file"));
    }

    #[test]
    fn tab_completes_names() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().to_str().unwrap();
        fs::create_dir(dir.path().join("my docs")).unwrap();
        for name in ["report-a.txt", "report-b.txt", ".hidden"] {
            fs::write(dir.path().join(name), "").unwrap();
        }
        assert_eq!(complete(&format!("x {base}/my")), (format!("x {base}/my\\ docs/"), vec![]));
        let (line, matches) = complete(&format!("{base}/re"));
        assert_eq!((line, matches.len()), (format!("{base}/report-"), 2));
        assert_eq!(complete(&format!("{base}/report-a")).0, format!("{base}/report-a.txt "));
        assert_eq!(complete(&format!("{base}/.h")).0, format!("{base}/.hidden "));
        assert_eq!(complete(&format!("{base}/none")).0, format!("{base}/none"));
        assert_eq!(complete(&format!("{base}/")).1.len(), 3, "hidden files stay out");
    }

    #[test]
    fn the_next_steps_fit_the_outcome() {
        let first = |state, sending, in_the_way| next_steps(sending, &Outcome { state, code: 0, in_the_way })[0].1;
        assert_eq!(first(State::Finished, false, false), "Quit");
        assert_eq!(first(State::Stopped, false, false), "Continue this transfer");
        assert_eq!(first(State::Error, false, true), "Receive again and replace the existing files");
        assert_eq!(first(State::Error, true, false), "Try again");
        let steps = next_steps(false, &Outcome { state: State::Finished, code: 0, in_the_way: false });
        assert!(steps.iter().all(|(next, _)| *next != Next::Replace));
    }

    #[test]
    fn the_same_command_can_be_pasted() {
        let send = Job::Send(vec!["my docs/a.txt".into(), "b.txt".into()]);
        assert_eq!(send.command(false), "qrx send my\\ docs/a.txt b.txt");
        assert_eq!(Job::Receive("in box".into()).command(true), "qrx recv -o in\\ box --force");
    }
}
