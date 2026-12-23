use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use tar::{Archive, Builder, EntryType, Header};

pub struct Bundle {
    pub tar: Vec<u8>,
    pub entries: u64,
    pub roots: Vec<String>,
}

pub fn printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

fn show(path: &Path) -> String {
    printable(&path.to_string_lossy())
}

fn has_control(path: &Path) -> bool {
    path.to_string_lossy().chars().any(char::is_control)
}

#[cfg(unix)]
pub(crate) fn mode_of(meta: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o777
}

#[cfg(not(unix))]
pub(crate) fn mode_of(meta: &fs::Metadata) -> u32 {
    if meta.is_dir() { 0o755 } else { 0o644 }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn make_link(target: &Path, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

#[cfg(not(unix))]
fn make_link(_target: &Path, _at: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "links are not supported on this system"))
}

fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).map(|m| m.file_type().is_dir()).unwrap_or(false)
}

fn header(kind: EntryType, size: u64, mode: u32) -> Header {
    let mut header = Header::new_gnu();
    header.set_entry_type(kind);
    header.set_size(size);
    header.set_mode(mode & 0o777);
    header.set_mtime(0);
    header.set_uid(0);
    header.set_gid(0);
    header
}

pub fn pack(inputs: &[PathBuf]) -> Result<Bundle> {
    if inputs.is_empty() {
        bail!("nothing to send");
    }
    let mut builder = Builder::new(Vec::new());
    let mut entries = 0u64;
    let mut roots = Vec::new();
    let mut seen = BTreeSet::new();

    for input in inputs {
        let meta = fs::symlink_metadata(input).with_context(|| format!("cannot read {}", input.display()))?;
        let name = top_level_name(input)?;
        if !seen.insert(name.clone()) {
            bail!(
                "two inputs are both named {:?}; rename one or send their parent folder",
                name.to_string_lossy()
            );
        }
        let source = if meta.file_type().is_symlink() {
            fs::canonicalize(input).with_context(|| format!("{} is a link that leads nowhere", input.display()))?
        } else {
            input.clone()
        };
        add_path(&mut builder, &source, Path::new(&name), &mut entries)?;
        roots.push(name.to_string_lossy().into_owned());
    }

    let tar = builder.into_inner().context("failed to finish bundle")?;
    Ok(Bundle { tar, entries, roots })
}

pub fn pack_bytes(name: &str, data: &[u8]) -> Result<Bundle> {
    let name_path = Path::new(name);
    if name_path.components().count() != 1 || !matches!(name_path.components().next(), Some(Component::Normal(_))) {
        bail!("stdin name must be a plain file name, got {name:?}");
    }
    if has_control(name_path) {
        bail!("stdin name {} has control characters in it", show(name_path));
    }
    let mut builder = Builder::new(Vec::new());
    builder.append_data(&mut header(EntryType::Regular, data.len() as u64, 0o644), name, data)?;
    let tar = builder.into_inner()?;
    Ok(Bundle { tar, entries: 1, roots: vec![name.to_string()] })
}

fn top_level_name(input: &Path) -> Result<OsString> {
    if let Some(name) = input.file_name() {
        return Ok(name.to_os_string());
    }
    let canonical = input.canonicalize().with_context(|| format!("cannot resolve {}", input.display()))?;
    canonical
        .file_name()
        .map(|n| n.to_os_string())
        .with_context(|| format!("{} has no name to send it under", input.display()))
}

fn add_path(builder: &mut Builder<Vec<u8>>, src: &Path, name: &Path, entries: &mut u64) -> Result<()> {
    if has_control(name) {
        bail!("cannot send {}: its name has control characters in it", show(name));
    }
    let meta = fs::symlink_metadata(src).with_context(|| format!("cannot read {}", src.display()))?;
    let file_type = meta.file_type();
    let failed = || format!("cannot add {}", src.display());

    if file_type.is_dir() {
        builder.append_data(&mut header(EntryType::Directory, 0, mode_of(&meta)), name, io::empty()).with_context(failed)?;
        *entries += 1;
        let mut children = fs::read_dir(src)
            .with_context(|| format!("cannot list {}", src.display()))?
            .collect::<std::io::Result<Vec<_>>>()?;
        children.sort_by_key(|c| c.file_name());
        for child in children {
            add_path(builder, &child.path(), &name.join(child.file_name()), entries)?;
        }
    } else if file_type.is_symlink() {
        let target = fs::read_link(src).with_context(failed)?;
        builder.append_link(&mut header(EntryType::Symlink, 0, 0o777), name, &target).with_context(failed)?;
        *entries += 1;
    } else if file_type.is_file() {
        let data = fs::read(src).with_context(failed)?;
        builder
            .append_data(&mut header(EntryType::Regular, data.len() as u64, mode_of(&meta)), name, data.as_slice())
            .with_context(failed)?;
        *entries += 1;
    } else {
        eprintln!("qrx: skipping {} (not a file, folder or link)", src.display());
    }
    Ok(())
}

fn check_entry_path(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty() {
        bail!("bundle has an entry with an empty path");
    }
    if has_control(path) {
        bail!("bundle entry {} has control characters in its name", show(path));
    }
    for part in path.components() {
        match part {
            Component::Normal(_) | Component::CurDir => {}
            _ => bail!("bundle entry {:?} would land outside the output folder", show(path)),
        }
    }
    Ok(())
}

fn relative(path: &Path) -> PathBuf {
    path.components().filter(|c| matches!(c, Component::Normal(_))).collect()
}

fn inspect(tar_bytes: &[u8]) -> Result<Vec<String>> {
    let mut roots: Vec<String> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut links = BTreeSet::new();
    let mut archive = Archive::new(tar_bytes);
    for entry in archive.entries().context("bundle is not a valid tar stream")? {
        let entry = entry.context("bundle is not a valid tar stream")?;
        let path = entry.path().context("bundle entry has an unreadable path")?.into_owned();
        check_entry_path(&path)?;
        let kind = entry.header().entry_type();
        if !matches!(kind, EntryType::Regular | EntryType::Directory | EntryType::Symlink) {
            bail!("bundle entry {} has unsupported type {:?}", show(&path), kind);
        }
        let rel = relative(&path);
        let Some(Component::Normal(first)) = rel.components().next() else {
            bail!("bundle has an entry with an empty path");
        };
        if rel.ancestors().skip(1).any(|above| links.contains(above)) {
            bail!("bundle entry {} would be written through a link", show(&path));
        }
        if !seen.insert(rel.clone()) {
            bail!("bundle entry {} appears twice", show(&path));
        }
        if kind == EntryType::Symlink {
            links.insert(rel.clone());
        }
        let first = first.to_string_lossy().into_owned();
        if !roots.contains(&first) {
            roots.push(first);
        }
    }
    Ok(roots)
}

fn extract(tar_bytes: &[u8], stage: &Path, umask: u32) -> Result<Vec<(PathBuf, u32)>> {
    let mut folders = Vec::new();
    let mut archive = Archive::new(tar_bytes);
    for entry in archive.entries().context("bundle is not a valid tar stream")? {
        let mut entry = entry.context("bundle is not a valid tar stream")?;
        let rel = relative(&entry.path().context("bundle entry has an unreadable path")?);
        let target = stage.join(&rel);
        let mode = entry.header().mode().unwrap_or(0o644) & 0o777 & !umask;
        let shown = show(&rel);
        let failed = || format!("cannot write {shown}");
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).with_context(failed)?;
        }
        match entry.header().entry_type() {
            EntryType::Directory => {
                match fs::create_dir(&target) {
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists && is_folder(&target) => {}
                    other => other.with_context(failed)?,
                }
                folders.push((rel, mode));
            }
            EntryType::Symlink => {
                let link = entry.link_name().with_context(failed)?.with_context(|| format!("link {shown} has no target"))?;
                make_link(&link, &target).with_context(failed)?;
            }
            _ => {
                let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&target).with_context(failed)?;
                io::copy(&mut entry, &mut file).with_context(failed)?;
                drop(file);
                set_mode(&target, mode).with_context(failed)?;
            }
        }
    }
    Ok(folders)
}

fn seal<'a>(base: &Path, folders: impl Iterator<Item = &'a (PathBuf, u32)>) -> Result<()> {
    for (rel, mode) in folders {
        set_mode(&base.join(rel), *mode).with_context(|| format!("cannot set permissions on {}", show(rel)))?;
    }
    Ok(())
}

fn remove_tree(path: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !meta.file_type().is_dir() {
        return fs::remove_file(path);
    }
    set_mode(path, 0o700)?;
    for child in fs::read_dir(path)? {
        remove_tree(&child?.path())?;
    }
    fs::remove_dir(path)
}

fn refuse_existing(out: &Path, roots: &[String]) -> Result<()> {
    for root in roots {
        if fs::symlink_metadata(out.join(root)).is_ok() {
            bail!(
                "{} already exists in {}; pass --force to replace it, or choose another folder",
                printable(root),
                out.display()
            );
        }
    }
    Ok(())
}

fn publish(stage: &Path, out: &Path, roots: &[String], replace: bool) -> Result<()> {
    let aside = stage.join("old");
    fs::create_dir(&aside).with_context(|| format!("cannot create {}", aside.display()))?;
    if !replace {
        refuse_existing(out, roots)?;
    }
    let mut placed: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    let mut outcome = Ok(());
    for (index, root) in roots.iter().enumerate() {
        let to = out.join(root);
        let kept = aside.join(index.to_string());
        let had_old = fs::symlink_metadata(&to).is_ok();
        if had_old && let Err(e) = fs::rename(&to, &kept) {
            outcome = Err(e).with_context(|| format!("cannot replace {}", show(&to)));
            break;
        }
        if let Err(e) = fs::rename(stage.join("new").join(root), &to) {
            if had_old {
                let _ = fs::rename(&kept, &to);
            }
            outcome = Err(e).with_context(|| format!("cannot move {} into place", printable(root)));
            break;
        }
        placed.push((to, had_old.then_some(kept)));
    }
    if outcome.is_err() {
        for (to, kept) in placed.iter().rev() {
            let _ = remove_tree(to);
            if let Some(kept) = kept {
                let _ = fs::rename(kept, to);
            }
        }
    }
    outcome
}

fn stage_and_publish(tar_bytes: &[u8], out: &Path, stage: &Path, roots: &[String], replace: bool) -> Result<()> {
    fs::create_dir(stage).with_context(|| format!("cannot create {}", stage.display()))?;
    let umask = !mode_of(&fs::symlink_metadata(stage)?) & 0o777;
    set_mode(stage, 0o700)?;
    let fresh = stage.join("new");
    fs::create_dir(&fresh).with_context(|| format!("cannot create {}", fresh.display()))?;
    let folders = extract(tar_bytes, &fresh, umask)?;
    let is_root = |entry: &&(PathBuf, u32)| entry.0.components().count() == 1;
    seal(&fresh, folders.iter().rev().filter(|entry| !is_root(entry)))?;
    publish(stage, out, roots, replace)?;
    seal(out, folders.iter().rev().filter(is_root))
}

pub fn unpack(tar_bytes: &[u8], out: &Path) -> Result<Vec<String>> {
    unpack_into(tar_bytes, out, false)
}

pub fn unpack_into(tar_bytes: &[u8], out: &Path, replace: bool) -> Result<Vec<String>> {
    let roots = inspect(tar_bytes)?;
    if !replace {
        refuse_existing(out, &roots)?;
    }
    let created_out = fs::symlink_metadata(out).is_err();
    fs::create_dir_all(out).with_context(|| format!("cannot create {}", out.display()))?;
    let stage = out.join(format!(".qrx-incoming-{}-{:08x}", std::process::id(), rand::random::<u32>()));
    let result = stage_and_publish(tar_bytes, out, &stage, &roots, replace);
    let _ = remove_tree(&stage);
    if result.is_err() && created_out {
        let _ = fs::remove_dir(out);
    }
    result.map(|()| roots)
}

pub fn list(tar_bytes: &[u8]) -> Result<Vec<(PathBuf, u64)>> {
    let mut out = Vec::new();
    let mut archive = Archive::new(tar_bytes);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let size = entry.header().size()?;
        std::io::copy(&mut entry.by_ref().take(0), &mut std::io::sink())?;
        out.push((path, size));
    }
    Ok(out)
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

    #[test]
    fn tree_with_dot_entries_survives() {
        let src = tempdir().unwrap();
        let root = src.path().join("project");
        write(&root.join("src/main.rs"), b"fn main() {}\n");
        write(&root.join(".claude/settings.json"), b"{}\n");
        write(&root.join(".claude/commands/review.md"), b"review\n");
        write(&root.join(".gitignore"), b"target/\n");
        write(&root.join(".env"), b"KEY=fake\n");
        write(&root.join("docs/\u{fc}berblick.md"), "gr\u{fc}\u{df}e\n".as_bytes());
        write(&root.join("docs/design notes.md"), b"notes\n");
        write(&root.join("empty.txt"), b"");
        fs::create_dir_all(root.join("assets/empty")).unwrap();
        write(&root.join("scripts/build.sh"), b"#!/bin/sh\necho hi\n");
        fs::set_permissions(root.join("scripts/build.sh"), fs::Permissions::from_mode(0o755)).unwrap();

        let bundle = pack(std::slice::from_ref(&root)).unwrap();
        assert_eq!(bundle.roots, vec!["project"]);

        let out = tempdir().unwrap();
        let roots = unpack(&bundle.tar, out.path()).unwrap();
        assert_eq!(roots, vec!["project"]);

        let got = out.path().join("project");
        assert_eq!(fs::read(got.join("src/main.rs")).unwrap(), b"fn main() {}\n");
        assert_eq!(fs::read(got.join(".claude/settings.json")).unwrap(), b"{}\n");
        assert_eq!(fs::read(got.join(".claude/commands/review.md")).unwrap(), b"review\n");
        assert_eq!(fs::read(got.join(".gitignore")).unwrap(), b"target/\n");
        assert_eq!(fs::read(got.join(".env")).unwrap(), b"KEY=fake\n");
        assert_eq!(fs::read(got.join("docs/\u{fc}berblick.md")).unwrap(), "gr\u{fc}\u{df}e\n".as_bytes());
        assert_eq!(fs::read(got.join("docs/design notes.md")).unwrap(), b"notes\n");
        assert_eq!(fs::read(got.join("empty.txt")).unwrap(), b"");
        assert!(got.join("assets/empty").is_dir());
        let mode = fs::metadata(got.join("scripts/build.sh")).unwrap().permissions().mode();
        assert_ne!(mode & 0o111, 0, "executable bit lost");
        let mode = fs::metadata(got.join("src/main.rs")).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0, "executable bit invented");
    }

    #[test]
    fn multiple_inputs_become_top_level_entries() {
        let src = tempdir().unwrap();
        write(&src.path().join("a/logo.png"), b"png");
        write(&src.path().join("b/invoice.pdf"), b"pdf");
        write(&src.path().join("c/.claude/settings.json"), b"{}");
        let bundle = pack(&[
            src.path().join("a/logo.png"),
            src.path().join("b/invoice.pdf"),
            src.path().join("c/.claude"),
        ])
        .unwrap();
        assert_eq!(bundle.roots, vec!["logo.png", "invoice.pdf", ".claude"]);
        assert_eq!(bundle.entries, 4);

        let out = tempdir().unwrap();
        unpack(&bundle.tar, out.path()).unwrap();
        assert_eq!(fs::read(out.path().join("logo.png")).unwrap(), b"png");
        assert_eq!(fs::read(out.path().join("invoice.pdf")).unwrap(), b"pdf");
        assert_eq!(fs::read(out.path().join(".claude/settings.json")).unwrap(), b"{}");
    }

    #[test]
    fn name_clash_rejected() {
        let src = tempdir().unwrap();
        write(&src.path().join("a/config.json"), b"1");
        write(&src.path().join("b/config.json"), b"2");
        let err = pack(&[src.path().join("a/config.json"), src.path().join("b/config.json")])
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("both named"), "{err}");
    }

    #[test]
    fn missing_input_rejected() {
        assert!(pack(&[PathBuf::from("/definitely/not/here.txt")]).is_err());
        assert!(pack(&[]).is_err());
    }

    #[test]
    fn symlink_is_stored_as_link() {
        let src = tempdir().unwrap();
        let root = src.path().join("tree");
        write(&root.join("real.txt"), b"real");
        std::os::unix::fs::symlink("real.txt", root.join("alias.txt")).unwrap();
        let bundle = pack(&[root]).unwrap();

        let out = tempdir().unwrap();
        unpack(&bundle.tar, out.path()).unwrap();
        let link = out.path().join("tree/alias.txt");
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_link(&link).unwrap(), PathBuf::from("real.txt"));
    }

    #[test]
    fn stdin_bytes_become_one_file() {
        let bundle = pack_bytes("stdin.bin", b"piped").unwrap();
        let out = tempdir().unwrap();
        unpack(&bundle.tar, out.path()).unwrap();
        assert_eq!(fs::read(out.path().join("stdin.bin")).unwrap(), b"piped");
        assert!(pack_bytes("../x", b"").is_err());
        assert!(pack_bytes("a/b", b"").is_err());
    }

    fn evil_tar(name: &[u8]) -> Vec<u8> {
        let mut header = Header::new_old();
        header.as_old_mut().name[..name.len()].copy_from_slice(name);
        header.set_size(4);
        header.set_mode(0o644);
        header.set_entry_type(EntryType::Regular);
        header.set_cksum();
        let mut builder = Builder::new(Vec::new());
        builder.append(&header, &b"evil"[..]).unwrap();
        builder.into_inner().unwrap()
    }

    #[test]
    fn parent_traversal_rejected() {
        let base = tempdir().unwrap();
        let out = base.path().join("out");
        let err = unpack(&evil_tar(b"../escaped.txt"), &out).unwrap_err().to_string();
        assert!(err.contains("outside the output folder"), "{err}");
        assert!(!base.path().join("escaped.txt").exists());
        assert!(!out.exists(), "nothing may be written when the bundle is unsafe");

        assert!(unpack(&evil_tar(b"ok/../../escaped.txt"), &out).is_err());
        assert!(!base.path().join("escaped.txt").exists());
    }

    #[test]
    fn absolute_path_rejected() {
        let base = tempdir().unwrap();
        let target = base.path().join("abs.txt");
        let name = target.to_str().unwrap().as_bytes().to_vec();
        if name.len() < 100 {
            let out = base.path().join("out");
            assert!(unpack(&evil_tar(&name), &out).is_err());
            assert!(!target.exists());
        }
        assert!(unpack(&evil_tar(b"/tmp/qrx-abs-test.txt"), &base.path().join("out")).is_err());
    }

    #[test]
    fn pack_is_deterministic() {
        let src = tempdir().unwrap();
        let root = src.path().join("t");
        write(&root.join("b.txt"), b"b");
        write(&root.join("a.txt"), b"a");
        write(&root.join(".hidden"), b"h");
        let first = pack(std::slice::from_ref(&root)).unwrap().tar;
        let second = pack(&[root]).unwrap().tar;
        assert_eq!(first, second);
        let names: Vec<_> = list(&first).unwrap().into_iter().map(|(p, _)| p).collect();
        assert_eq!(
            names,
            vec![PathBuf::from("t"), PathBuf::from("t/.hidden"), PathBuf::from("t/a.txt"), PathBuf::from("t/b.txt")]
        );
    }

    enum Raw<'a> {
        File(&'a str, u32, &'a [u8]),
        Folder(&'a str, u32),
        Link(&'a str, &'a str),
        HardLink(&'a str, &'a str),
    }

    fn raw_tar(entries: &[Raw]) -> Vec<u8> {
        let mut builder = Builder::new(Vec::new());
        for entry in entries {
            let mut header = Header::new_gnu();
            let (name, kind, mode, data, link): (&str, EntryType, u32, &[u8], Option<&str>) = match entry {
                Raw::File(name, mode, data) => (name, EntryType::Regular, *mode, data, None),
                Raw::Folder(name, mode) => (name, EntryType::Directory, *mode, &[], None),
                Raw::Link(name, target) => (name, EntryType::Symlink, 0o777, &[], Some(target)),
                Raw::HardLink(name, target) => (name, EntryType::Link, 0o644, &[], Some(target)),
            };
            header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
            header.set_entry_type(kind);
            header.set_mode(mode);
            header.set_size(data.len() as u64);
            if let Some(target) = link {
                header.set_link_name(target).unwrap();
            }
            header.set_cksum();
            builder.append(&header, data).unwrap();
        }
        builder.into_inner().unwrap()
    }

    fn mode_bits(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn refused_bundle_leaves_nothing_behind() {
        let base = tempdir().unwrap();
        let outside = base.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let target = outside.to_str().unwrap();
        let tar = raw_tar(&[
            Raw::File("tool", 0o755, b"#!/bin/sh\n"),
            Raw::File("notes.txt", 0o644, b"notes"),
            Raw::Link("link", target),
            Raw::File("link/planted", 0o644, b"planted"),
        ]);

        let fresh = base.path().join("fresh");
        let err = unpack(&tar, &fresh).unwrap_err().to_string();
        assert!(err.contains("through a link"), "{err}");
        assert!(!fresh.exists());

        let used = base.path().join("used");
        write(&used.join("keep.txt"), b"keep");
        assert!(unpack(&tar, &used).is_err());
        assert_eq!(names_in(&used), vec!["keep.txt"]);
        assert!(names_in(&outside).is_empty());
    }

    #[test]
    fn failure_while_writing_leaves_nothing_behind() {
        let base = tempdir().unwrap();
        let tar = raw_tar(&[
            Raw::File("first.txt", 0o644, b"first"),
            Raw::File("clash", 0o644, b"a file"),
            Raw::File("clash/inside.txt", 0o644, b"needs a folder"),
        ]);
        let out = base.path().join("out");
        write(&out.join("keep.txt"), b"keep");
        let err = format!("{:#}", unpack(&tar, &out).unwrap_err());
        assert!(err.contains("cannot write clash/inside.txt"), "{err}");
        assert_eq!(names_in(&out), vec!["keep.txt"]);
    }

    #[test]
    fn existing_entries_are_kept_unless_replacing() {
        let base = tempdir().unwrap();
        let out = base.path().join("out");
        write(&out.join("config.json"), b"mine");
        write(&out.join("site/old.html"), b"old page");
        let tar = raw_tar(&[
            Raw::File("fresh.txt", 0o644, b"fresh"),
            Raw::File("config.json", 0o644, b"theirs"),
            Raw::Folder("site", 0o755),
            Raw::File("site/index.html", 0o644, b"new page"),
        ]);

        let err = unpack(&tar, &out).unwrap_err().to_string();
        assert!(err.contains("config.json already exists"), "{err}");
        assert!(err.contains("--force"), "{err}");
        assert_eq!(fs::read(out.join("config.json")).unwrap(), b"mine");
        assert_eq!(names_in(&out), vec!["config.json", "site"]);

        let roots = unpack_into(&tar, &out, true).unwrap();
        assert_eq!(roots, vec!["fresh.txt", "config.json", "site"]);
        assert_eq!(fs::read(out.join("config.json")).unwrap(), b"theirs");
        assert_eq!(names_in(&out.join("site")), vec!["index.html"]);
        assert_eq!(names_in(&out), vec!["config.json", "fresh.txt", "site"]);
    }

    #[test]
    fn special_permission_bits_are_dropped() {
        let base = tempdir().unwrap();
        let probe = base.path().join("probe");
        fs::create_dir(&probe).unwrap();
        let allowed = mode_bits(&probe);

        let out = base.path().join("out");
        let tar = raw_tar(&[Raw::Folder("bin", 0o7777), Raw::File("bin/tool", 0o6777, b"#!/bin/sh\n")]);
        unpack(&tar, &out).unwrap();
        for path in [out.join("bin"), out.join("bin/tool")] {
            let mode = mode_bits(&path);
            assert_eq!(mode & 0o7000, 0, "{} kept special bits: {mode:o}", path.display());
            assert_eq!(mode & !allowed, 0, "{} is wider than this user allows: {mode:o}", path.display());
            assert_ne!(mode & 0o100, 0);
        }
    }

    #[test]
    fn private_modes_survive() {
        let src = tempdir().unwrap();
        let root = src.path().join("keys");
        write(&root.join("id_key"), b"secret");
        write(&root.join("agent.sh"), b"#!/bin/sh\n");
        write(&root.join("public.txt"), b"public");
        fs::set_permissions(root.join("id_key"), fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(root.join("agent.sh"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(root.join("public.txt"), fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();

        let out = tempdir().unwrap();
        unpack(&pack(&[root]).unwrap().tar, out.path()).unwrap();
        assert_eq!(mode_bits(&out.path().join("keys")), 0o700);
        assert_eq!(mode_bits(&out.path().join("keys/id_key")), 0o600);
        assert_eq!(mode_bits(&out.path().join("keys/agent.sh")), 0o700);
        assert_eq!(mode_bits(&out.path().join("keys/public.txt")) & 0o133, 0);
    }

    #[test]
    fn read_only_folders_round_trip() {
        let src = tempdir().unwrap();
        let root = src.path().join("vendor");
        write(&root.join("lib/code.rs"), b"fn main() {}");
        fs::set_permissions(root.join("lib"), fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o555)).unwrap();
        let packed = pack(std::slice::from_ref(&root));
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(root.join("lib"), fs::Permissions::from_mode(0o755)).unwrap();

        let out = tempdir().unwrap();
        unpack(&packed.unwrap().tar, out.path()).unwrap();
        let (top, lib) = (out.path().join("vendor"), out.path().join("vendor/lib"));
        let modes = (mode_bits(&top), mode_bits(&lib));
        fs::set_permissions(&top, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&lib, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(modes, (0o555, 0o555));
        assert_eq!(fs::read(lib.join("code.rs")).unwrap(), b"fn main() {}");
        assert_eq!(names_in(out.path()), vec!["vendor"]);
    }

    #[test]
    fn link_given_as_input_sends_what_it_points_to() {
        let src = tempdir().unwrap();
        write(&src.path().join("real/sub/file.txt"), b"content");
        std::os::unix::fs::symlink("real", src.path().join("latest")).unwrap();
        let bundle = pack(&[src.path().join("latest")]).unwrap();
        assert_eq!(bundle.roots, vec!["latest"]);
        assert_eq!(bundle.entries, 3);

        let out = tempdir().unwrap();
        unpack(&bundle.tar, out.path()).unwrap();
        assert!(fs::symlink_metadata(out.path().join("latest")).unwrap().file_type().is_dir());
        assert_eq!(fs::read(out.path().join("latest/sub/file.txt")).unwrap(), b"content");

        std::os::unix::fs::symlink("gone", src.path().join("dangling")).unwrap();
        let err = format!("{:#}", pack(&[src.path().join("dangling")]).err().unwrap());
        assert!(err.contains("leads nowhere"), "{err}");
    }

    #[test]
    fn control_characters_in_names_rejected() {
        let base = tempdir().unwrap();
        let out = base.path().join("out");
        for name in ["evil\x1b[2J\x1b[31mname", "two\nlines", "dir/bell\x07.txt"] {
            let err = format!("{:#}", unpack(&raw_tar(&[Raw::File(name, 0o644, b"x")]), &out).unwrap_err());
            assert!(err.contains("control characters"), "{err}");
            assert!(!err.chars().any(char::is_control), "{err:?}");
            assert!(!out.exists());
        }

        let odd = base.path().join("odd\x1bname.txt");
        fs::write(&odd, b"x").unwrap();
        let err = format!("{:#}", pack(&[odd]).err().unwrap());
        assert!(err.contains("control characters"), "{err}");
        assert!(!err.chars().any(char::is_control), "{err:?}");
        assert!(pack_bytes("bad\x1bname", b"").is_err());

        assert_eq!(printable("plain name.txt"), "plain name.txt");
        assert_eq!(printable("a\x1b[2Jb\n"), "a\\u{1b}[2Jb\\u{a}");
    }

    #[test]
    fn repeated_and_unsupported_entries_rejected() {
        let base = tempdir().unwrap();
        let out = base.path().join("out");
        let twice = raw_tar(&[Raw::File("a.txt", 0o644, b"1"), Raw::File("./a.txt", 0o644, b"2")]);
        let err = unpack(&twice, &out).unwrap_err().to_string();
        assert!(err.contains("appears twice"), "{err}");

        let hard = raw_tar(&[Raw::File("a.txt", 0o644, b"1"), Raw::HardLink("b.txt", "a.txt")]);
        let err = unpack(&hard, &out).unwrap_err().to_string();
        assert!(err.contains("unsupported type"), "{err}");

        let nested = raw_tar(&[Raw::Folder("d", 0o755), Raw::Link("d/l", ".."), Raw::File("d/l/up.txt", 0o644, b"x")]);
        let err = unpack(&nested, &out).unwrap_err().to_string();
        assert!(err.contains("through a link"), "{err}");
        assert!(!out.exists());
    }
}
