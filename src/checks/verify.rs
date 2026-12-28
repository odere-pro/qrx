use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::bundle::{children, mode_of, printable};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    File { size: u64, sha256: String, mode: u32 },
    Dir { mode: u32 },
    Link { target: String },
    Special,
}

impl Entry {
    fn kind(&self) -> &'static str {
        match self {
            Entry::File { .. } => "file",
            Entry::Dir { .. } => "folder",
            Entry::Link { .. } => "link",
            Entry::Special => "special file",
        }
    }
}

pub type Manifest = BTreeMap<String, Entry>;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Report {
    pub ok: bool,
    pub entries: usize,
    pub identical: usize,
    pub missing: Vec<String>,
    pub extra: Vec<String>,
    pub changed: Vec<Change>,
}

fn hash_file(path: &Path) -> Result<(u64, String)> {
    let mut file = fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    Ok((size, hex::encode(hasher.finalize())))
}

fn widened(expected: u32, actual: u32) -> Option<String> {
    (actual & !expected & 0o777 != 0).then(|| format!("permissions widened {expected:03o} -> {actual:03o}"))
}

pub(crate) fn entry_for(path: &Path) -> Result<Entry> {
    let meta = fs::symlink_metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    let file_type = meta.file_type();
    if file_type.is_symlink() {
        let target = fs::read_link(path)?.to_string_lossy().into_owned();
        Ok(Entry::Link { target })
    } else if file_type.is_dir() {
        Ok(Entry::Dir { mode: mode_of(&meta) })
    } else if file_type.is_file() {
        let (size, sha256) = hash_file(path)?;
        Ok(Entry::File { size, sha256, mode: mode_of(&meta) })
    } else {
        Ok(Entry::Special)
    }
}

fn walk(root: &Path, rel: &str, out: &mut Manifest) -> Result<()> {
    let here = if rel.is_empty() { root.to_path_buf() } else { root.join(rel) };
    for child in children(&here).with_context(|| format!("cannot list {}", here.display()))? {
        let name = child.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let child_rel = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        let entry = entry_for(&child)?;
        let is_dir = matches!(entry, Entry::Dir { .. });
        out.insert(child_rel.clone(), entry);
        if is_dir {
            walk(root, &child_rel, out)?;
        }
    }
    Ok(())
}

fn resolve(path: &Path) -> Result<PathBuf> {
    let is_link = fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink());
    if is_link {
        fs::canonicalize(path).with_context(|| format!("{} is a link that leads nowhere", path.display()))
    } else {
        Ok(path.to_path_buf())
    }
}

pub fn manifest(path: &Path) -> Result<Manifest> {
    let mut out = Manifest::new();
    let resolved = resolve(path)?;
    match entry_for(&resolved)? {
        Entry::Dir { .. } => walk(&resolved, "", &mut out)?,
        Entry::Special => bail!("{} is not a file, folder or link", path.display()),
        top => {
            out.insert(String::new(), top);
        }
    }
    Ok(out)
}

pub(crate) fn describe_difference(expected: &Entry, actual: &Entry) -> Option<String> {
    match (expected, actual) {
        (
            Entry::File { size: es, sha256: eh, mode: em },
            Entry::File { size: asz, sha256: ah, mode: am },
        ) => {
            let (ex, ax) = (em & 0o111 != 0, am & 0o111 != 0);
            let mut reasons = Vec::new();
            if es != asz {
                reasons.push(format!("size {es} -> {asz}"));
            } else if eh != ah {
                reasons.push("content differs".to_string());
            }
            if ex != ax {
                reasons.push(format!(
                    "executable bit {} -> {}",
                    if ex { "set" } else { "clear" },
                    if ax { "set" } else { "clear" }
                ));
            } else if let Some(reason) = widened(*em, *am) {
                reasons.push(reason);
            }
            (!reasons.is_empty()).then(|| reasons.join(", "))
        }
        (Entry::Dir { mode: e }, Entry::Dir { mode: a }) => widened(*e, *a),
        (Entry::Link { target: e }, Entry::Link { target: a }) => {
            (e != a).then(|| format!("link target {e} -> {a}"))
        }
        (Entry::Special, Entry::Special) => None,
        (e, a) => Some(format!("{} -> {}", e.kind(), a.kind())),
    }
}

pub fn compare(expected: &Manifest, actual: &Manifest) -> Report {
    let mut missing = Vec::new();
    let mut changed = Vec::new();
    let (mut identical, mut skipped) = (0, 0);
    let show = |p: &str| if p.is_empty() { ".".to_string() } else { p.to_string() };

    for (path, want) in expected {
        match actual.get(path) {
            None if matches!(want, Entry::Special) => skipped += 1,
            None => missing.push(show(path)),
            Some(got) => match describe_difference(want, got) {
                None => identical += 1,
                Some(reason) => changed.push(Change { path: show(path), reason }),
            },
        }
    }
    let extra: Vec<String> = actual.keys().filter(|p| !expected.contains_key(*p)).map(|p| show(p)).collect();

    Report {
        ok: missing.is_empty() && extra.is_empty() && changed.is_empty(),
        entries: expected.len() - skipped,
        identical,
        missing,
        extra,
        changed,
    }
}

pub fn verify(expected: &Path, actual: &Path) -> Result<Report> {
    let want = manifest(expected)?;
    let got = manifest(actual)?;
    let want_is_tree = !want.contains_key("");
    let got_is_tree = !got.contains_key("");
    if want_is_tree != got_is_tree {
        let kind = |tree: bool| if tree { "folder" } else { "file" };
        return Ok(Report {
            ok: false,
            entries: want.len(),
            identical: 0,
            missing: vec![],
            extra: vec![],
            changed: vec![Change {
                path: ".".into(),
                reason: format!("{} -> {}", kind(want_is_tree), kind(got_is_tree)),
            }],
        });
    }
    let mut report = compare(&want, &got);
    if want_is_tree
        && let Some(reason) = describe_difference(&entry_for(&resolve(expected)?)?, &entry_for(&resolve(actual)?)?)
    {
        report.changed.insert(0, Change { path: ".".into(), reason });
        report.ok = false;
    }
    Ok(report)
}

impl Report {
    pub fn render(&self) -> String {
        let mut out = String::new();
        for path in &self.missing {
            out.push_str(&format!("  missing  {}\n", printable(path)));
        }
        for path in &self.extra {
            out.push_str(&format!("  extra    {}\n", printable(path)));
        }
        for change in &self.changed {
            out.push_str(&format!("  changed  {} ({})\n", printable(&change.path), printable(&change.reason)));
        }
        if self.ok {
            out.push_str(&format!("PASS  {} entries identical\n", self.identical));
        } else {
            out.push_str(&format!(
                "FAIL  {} of {} identical, {} missing, {} extra, {} changed\n",
                self.identical,
                self.entries,
                self.missing.len(),
                self.extra.len(),
                self.changed.len()
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::tempdir;

    fn write(path: &Path, data: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn make_tree(root: &Path) {
        write(&root.join("src/main.rs"), b"fn main() {}\n");
        write(&root.join(".claude/settings.json"), b"{}\n");
        write(&root.join(".env"), b"KEY=fake\n");
        write(&root.join("run.sh"), b"#!/bin/sh\n");
        fs::set_permissions(root.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::create_dir_all(root.join("assets/empty")).unwrap();
    }

    #[test]
    fn identical_trees_pass() {
        let a = tempdir().unwrap();
        let b = tempdir().unwrap();
        make_tree(a.path());
        make_tree(b.path());
        let report = verify(a.path(), b.path()).unwrap();
        assert!(report.ok, "{}", report.render());
        assert_eq!(report.entries, 8);
        assert_eq!(report.identical, 8);
        assert!(report.render().starts_with("PASS"));
    }

    #[test]
    fn missing_dot_file_detected() {
        let a = tempdir().unwrap();
        let b = tempdir().unwrap();
        make_tree(a.path());
        make_tree(b.path());
        fs::remove_file(b.path().join(".claude/settings.json")).unwrap();
        fs::remove_file(b.path().join(".env")).unwrap();
        let report = verify(a.path(), b.path()).unwrap();
        assert!(!report.ok);
        assert_eq!(report.missing, vec![".claude/settings.json", ".env"]);
    }

    #[test]
    fn missing_empty_folder_detected() {
        let a = tempdir().unwrap();
        let b = tempdir().unwrap();
        make_tree(a.path());
        make_tree(b.path());
        fs::remove_dir(b.path().join("assets/empty")).unwrap();
        let report = verify(a.path(), b.path()).unwrap();
        assert_eq!(report.missing, vec!["assets/empty"]);
    }

    #[test]
    fn extra_file_detected() {
        let a = tempdir().unwrap();
        let b = tempdir().unwrap();
        make_tree(a.path());
        make_tree(b.path());
        write(&b.path().join("src/extra.rs"), b"");
        let report = verify(a.path(), b.path()).unwrap();
        assert!(!report.ok);
        assert_eq!(report.extra, vec!["src/extra.rs"]);
    }

    #[test]
    fn changed_content_detected() {
        let a = tempdir().unwrap();
        let b = tempdir().unwrap();
        make_tree(a.path());
        make_tree(b.path());
        write(&b.path().join("src/main.rs"), b"fn main() {!}\n");
        write(&b.path().join(".env"), b"KEY=FAKE\n");
        let report = verify(a.path(), b.path()).unwrap();
        assert!(!report.ok);
        let reasons: BTreeMap<_, _> = report.changed.iter().map(|c| (c.path.as_str(), c.reason.as_str())).collect();
        assert_eq!(reasons[".env"], "content differs");
        assert_eq!(reasons["src/main.rs"], "size 13 -> 14");
    }

    #[test]
    fn mode_change_detected() {
        let a = tempdir().unwrap();
        let b = tempdir().unwrap();
        make_tree(a.path());
        make_tree(b.path());
        fs::set_permissions(b.path().join("run.sh"), fs::Permissions::from_mode(0o644)).unwrap();
        let report = verify(a.path(), b.path()).unwrap();
        assert!(!report.ok);
        assert_eq!(report.changed.len(), 1);
        assert_eq!(report.changed[0].path, "run.sh");
        assert!(report.changed[0].reason.contains("executable bit set -> clear"));
    }

    #[test]
    fn single_files_compare() {
        let dir = tempdir().unwrap();
        write(&dir.path().join("a.bin"), b"same");
        write(&dir.path().join("b.bin"), b"same");
        write(&dir.path().join("c.bin"), b"diff");
        assert!(verify(&dir.path().join("a.bin"), &dir.path().join("b.bin")).unwrap().ok);
        let report = verify(&dir.path().join("a.bin"), &dir.path().join("c.bin")).unwrap();
        assert!(!report.ok);
        assert_eq!(report.changed[0].path, ".");
    }

    #[test]
    fn file_against_folder_fails() {
        let dir = tempdir().unwrap();
        write(&dir.path().join("a.bin"), b"x");
        let report = verify(&dir.path().join("a.bin"), dir.path()).unwrap();
        assert!(!report.ok);
        assert_eq!(report.changed[0].reason, "file -> folder");
    }

    #[test]
    fn missing_path_is_an_error() {
        let dir = tempdir().unwrap();
        assert!(verify(&dir.path().join("nope"), dir.path()).is_err());
    }

    #[test]
    fn wider_permissions_are_reported() {
        use std::os::unix::fs::PermissionsExt;
        let (a, b) = (tempdir().unwrap(), tempdir().unwrap());
        for root in [a.path(), b.path()] {
            write(&root.join("keys/id_key"), b"secret");
            write(&root.join("notes.txt"), b"notes");
        }
        let set = |path: std::path::PathBuf, mode: u32| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        set(a.path().join("keys/id_key"), 0o600);
        set(a.path().join("keys"), 0o700);
        set(a.path().join("notes.txt"), 0o644);
        set(b.path().join("keys/id_key"), 0o644);
        set(b.path().join("keys"), 0o755);
        set(b.path().join("notes.txt"), 0o600);

        let report = verify(a.path(), b.path()).unwrap();
        assert!(!report.ok);
        let reasons: Vec<(&str, &str)> = report.changed.iter().map(|c| (c.path.as_str(), c.reason.as_str())).collect();
        assert_eq!(
            reasons,
            vec![("keys", "permissions widened 700 -> 755"), ("keys/id_key", "permissions widened 600 -> 644")]
        );
        assert!(verify(b.path(), b.path()).unwrap().ok);
    }

    #[test]
    fn report_escapes_control_characters() {
        let report = Report {
            ok: false,
            entries: 1,
            identical: 0,
            missing: vec!["gone\x1b[2J".into()],
            extra: vec!["new\x07".into()],
            changed: vec![Change { path: "a\nb".into(), reason: "link target x\x1b -> y".into() }],
        };
        let text = report.render();
        assert!(!text.chars().any(|c| c.is_control() && c != '\n'), "{text:?}");
        assert_eq!(text.lines().count(), 4);
    }

    #[test]
    fn link_given_as_argument_is_followed() {
        let dir = tempdir().unwrap();
        write(&dir.path().join("real/a.txt"), b"alpha");
        write(&dir.path().join("copy/a.txt"), b"alpha");
        std::os::unix::fs::symlink("real", dir.path().join("latest")).unwrap();
        std::os::unix::fs::symlink("a.txt", dir.path().join("real/alias")).unwrap();
        std::os::unix::fs::symlink("a.txt", dir.path().join("copy/alias")).unwrap();

        let report = verify(&dir.path().join("latest"), &dir.path().join("copy")).unwrap();
        assert!(report.ok, "{}", report.render());
        assert_eq!(report.entries, 2);
        assert_eq!(manifest(&dir.path().join("latest")).unwrap()["alias"], Entry::Link { target: "a.txt".into() });

        std::os::unix::fs::symlink("gone", dir.path().join("dangling")).unwrap();
        assert!(verify(&dir.path().join("dangling"), &dir.path().join("copy")).is_err());
    }

    #[test]
    fn widened_top_folder_is_reported() {
        let base = tempdir().unwrap();
        let (a, b) = (base.path().join("a"), base.path().join("b"));
        write(&a.join("f"), b"same");
        write(&b.join("f"), b"same");
        fs::set_permissions(&a, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&b, fs::Permissions::from_mode(0o777)).unwrap();
        let report = verify(&a, &b).unwrap();
        assert!(!report.ok);
        assert_eq!(report.changed, vec![Change { path: ".".into(), reason: "permissions widened 700 -> 777".into() }]);
        assert!(verify(&b, &a).unwrap().ok, "narrower is fine");
    }

    #[test]
    fn sockets_and_pipes_are_not_opened() {
        let base = tempdir().unwrap();
        let (a, b) = (base.path().join("a"), base.path().join("b"));
        write(&a.join("f"), b"same");
        write(&b.join("f"), b"same");
        let _listener = std::os::unix::net::UnixListener::bind(a.join("sock")).unwrap();
        let pipe = std::process::Command::new("mkfifo").arg(a.join("pipe")).status().is_ok_and(|s| s.success());
        assert!(pipe, "mkfifo is needed for this test");

        let report = verify(&a, &b).unwrap();
        assert!(report.ok, "{}", report.render());
        assert_eq!((report.entries, report.identical), (1, 1));
        assert_eq!(verify(&b, &a).unwrap().extra, vec!["pipe", "sock"]);
        assert!(verify(&a, &a).unwrap().ok);
        assert!(verify(&a.join("pipe"), &a.join("pipe")).is_err());
        fs::remove_file(b.join("f")).unwrap();
        std::os::unix::fs::symlink("nowhere", b.join("pipe")).unwrap();
        assert_eq!(verify(&a, &b).unwrap().changed[0].reason, "special file -> link");
    }
}
