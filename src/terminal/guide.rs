use anyhow::{Result, bail};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::fs;
use std::io::{self, IsTerminal, stderr};
use std::path::{Path, PathBuf};

use crate::bundle;

pub const DEFAULT_FOLDER: &str = "qrx-out";
const MOST_MATCHES: usize = 8;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wanted {
    Files,
    Folder,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Typed {
    Editing,
    Back,
    Files(Vec<PathBuf>),
    Folder(PathBuf),
}

pub struct Prompt {
    wanted: Wanted,
    line: String,
    hint: Option<String>,
}

impl Prompt {
    pub fn new(wanted: Wanted) -> Self {
        Prompt { wanted, line: String::new(), hint: None }
    }

    pub fn title(&self) -> &'static str {
        match self.wanted {
            Wanted::Files => "Which files or folders? Type the paths, or drag them into this window.",
            Wanted::Folder => "Save received files into which folder? Enter alone takes qrx-out.",
        }
    }

    pub fn line(&self) -> &str {
        &self.line
    }

    pub fn hint(&self) -> Option<&str> {
        self.hint.as_deref()
    }

    pub fn key(&mut self, key: &KeyEvent) -> Typed {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => return Typed::Back,
            KeyCode::Char('u') if control => self.line.clear(),
            KeyCode::Char('w') if control => {
                let end = self.line.trim_end().len();
                self.line.truncate(last_word(&self.line[..end]));
            }
            KeyCode::Char(c) if !control => self.line.push(c),
            KeyCode::Backspace => drop(self.line.pop()),
            KeyCode::Tab => {
                let (longer, matches) = complete(&self.line);
                self.line = longer;
                let more = if matches.len() > MOST_MATCHES { "  ..." } else { "" };
                self.hint = (!matches.is_empty())
                    .then(|| format!("{}{more}", matches[..matches.len().min(MOST_MATCHES)].join("  ")));
            }
            KeyCode::Enter => {
                let taken = match self.wanted {
                    Wanted::Files => paths_to_send(&self.line).map(Typed::Files),
                    Wanted::Folder => folder_to_fill(&self.line).map(Typed::Folder),
                };
                match taken {
                    Ok(typed) => return typed,
                    Err(error) => self.hint = Some(format!("{error:#}")),
                }
            }
            _ => {}
        }
        Typed::Editing
    }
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
        let both = format!("{} {}/b.txt", escaped(spaced.to_str().unwrap()), dir.path().display());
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

    fn type_into(prompt: &mut Prompt, text: &str) {
        for c in text.chars() {
            assert_eq!(prompt.key(&KeyEvent::from(KeyCode::Char(c))), Typed::Editing);
        }
    }

    #[test]
    fn the_prompt_completes_reports_and_accepts() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("note.txt"), "x").unwrap();
        let mut prompt = Prompt::new(Wanted::Files);
        assert_eq!(prompt.key(&KeyEvent::from(KeyCode::Enter)), Typed::Editing);
        assert_eq!(prompt.hint(), Some("type the path of a file or folder"));
        type_into(&mut prompt, "wrong");
        prompt.key(&KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        type_into(&mut prompt, &format!("{}/no", dir.path().display()));
        prompt.key(&KeyEvent::from(KeyCode::Tab));
        assert!(prompt.line().ends_with("/note.txt "), "{}", prompt.line());
        assert_eq!(prompt.key(&KeyEvent::from(KeyCode::Enter)), Typed::Files(vec![dir.path().join("note.txt")]));
        assert_eq!(prompt.key(&KeyEvent::from(KeyCode::Esc)), Typed::Back);

        let mut prompt = Prompt::new(Wanted::Folder);
        type_into(&mut prompt, &format!("{}/in", dir.path().display()));
        assert_eq!(prompt.key(&KeyEvent::from(KeyCode::Enter)), Typed::Folder(dir.path().join("in")));
        let mut prompt = Prompt::new(Wanted::Folder);
        type_into(&mut prompt, &format!("{}/note.txt/in", dir.path().display()));
        assert_eq!(prompt.key(&KeyEvent::from(KeyCode::Enter)), Typed::Editing);
        assert!(prompt.hint().unwrap().contains("is not a folder"), "{:?}", prompt.hint());
    }
}
