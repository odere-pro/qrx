use anyhow::{Context, Result, bail};
use std::collections::{BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read, Write};
use std::ops::Bound;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{PoisonError, RwLock, RwLockWriteGuard};
use std::time::Duration;
use tar::{Archive, Builder, EntryType, Header};

use crate::protocol::{FileSpan, MAX_BUNDLE_BYTES};
use crate::send::human_bytes;

const MAX_PATH_BYTES: usize = 4096;
const MAX_UNLISTED_FOLDERS: usize = 10_000;
const SHOWN_CHARS: usize = 200;
const TAR_BLOCK: u64 = 512;

static UNPACKING: RwLock<()> = RwLock::new(());
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

pub(crate) fn stop_unpacking() -> RwLockWriteGuard<'static, ()> {
    INTERRUPTED.store(true, Ordering::SeqCst);
    UNPACKING.write().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug)]
pub struct AlreadyExists {
    name: String,
    out: PathBuf,
}

impl std::fmt::Display for AlreadyExists {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} already exists in {}", self.name, self.out.display())
    }
}

impl std::error::Error for AlreadyExists {}

pub struct Bundle {
    pub tar: Vec<u8>,
    pub entries: u64,
    pub roots: Vec<String>,
    pub files: Vec<FileSpan>,
}

#[derive(Default)]
struct Packed {
    entries: u64,
    files: Vec<FileSpan>,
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

pub(crate) fn show(path: &Path) -> String {
    let text = path.to_string_lossy();
    match text.char_indices().nth(SHOWN_CHARS) {
        Some((end, _)) => format!("{}...", printable(&text[..end])),
        None => printable(&text),
    }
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
pub(crate) fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
pub(crate) fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
pub(crate) fn make_link(target: &Path, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

#[cfg(not(unix))]
pub(crate) fn make_link(_target: &Path, _at: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "links are not supported on this system"))
}

pub(crate) fn children(folder: &Path) -> io::Result<Vec<PathBuf>> {
    fs::read_dir(folder)?.map(|child| child.map(|child| child.path())).collect()
}

fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).map(|m| m.file_type().is_dir()).unwrap_or(false)
}

pub(crate) fn header(kind: EntryType, size: u64, mode: u32) -> Header {
    let mut header = Header::new_gnu();
    header.set_entry_type(kind);
    header.set_size(size);
    header.set_mode(mode & 0o777);
    header.set_mtime(0);
    header.set_uid(0);
    header.set_gid(0);
    header
}

pub(crate) fn sources(inputs: &[PathBuf]) -> Result<Vec<(PathBuf, OsString)>> {
    if inputs.is_empty() {
        bail!("nothing to send");
    }
    let mut seen = BTreeSet::new();
    let mut sources = Vec::new();
    let mut total = 0u64;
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
        let kind = fs::symlink_metadata(&source).with_context(|| format!("cannot read {}", source.display()))?.file_type();
        if !kind.is_dir() && !kind.is_file() {
            bail!("cannot send {}: it is not a file, folder or link", input.display());
        }
        add_up(&source, &mut total)?;
        sources.push((source, name));
    }
    Ok(sources)
}

pub fn pack(inputs: &[PathBuf]) -> Result<Bundle> {
    let sources = sources(inputs)?;
    let mut builder = Builder::new(Vec::new());
    let mut packed = Packed::default();
    let mut roots = Vec::new();
    for (source, name) in &sources {
        add_path(&mut builder, source, Path::new(name), &mut packed)?;
        roots.push(name.to_string_lossy().into_owned());
    }

    let tar = builder.into_inner().context("failed to finish bundle")?;
    check_total(tar.len() as u64)?;
    Ok(Bundle { tar, entries: packed.entries, roots, files: packed.files })
}

fn check_total(bytes: u64) -> Result<()> {
    if bytes > MAX_BUNDLE_BYTES {
        bail!("the inputs hold over {} GB, more than a receiver accepts", MAX_BUNDLE_BYTES >> 30);
    }
    Ok(())
}

fn add_up(path: &Path, total: &mut u64) -> Result<()> {
    let Ok(meta) = fs::symlink_metadata(path) else { return Ok(()) };
    *total += TAR_BLOCK;
    if meta.file_type().is_file() {
        *total = total.saturating_add(meta.len());
    } else if meta.file_type().is_dir() {
        for child in children(path).unwrap_or_default() {
            add_up(&child, total)?;
        }
    }
    check_total(*total)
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
    let file = FileSpan { name: name.to_string(), size: data.len() as u64, end: builder.get_ref().len() as u64 };
    let tar = builder.into_inner()?;
    check_total(tar.len() as u64)?;
    Ok(Bundle { tar, entries: 1, roots: vec![name.to_string()], files: vec![file] })
}

pub(crate) fn top_level_name(input: &Path) -> Result<OsString> {
    if let Some(name) = input.file_name() {
        return Ok(name.to_os_string());
    }
    let canonical = input.canonicalize().with_context(|| format!("cannot resolve {}", input.display()))?;
    canonical
        .file_name()
        .map(|n| n.to_os_string())
        .with_context(|| format!("{} has no name to send it under", input.display()))
}

pub(crate) fn append_link(builder: &mut Builder<Vec<u8>>, name: &Path, target: &OsStr) -> io::Result<()> {
    let target = target.as_encoded_bytes();
    let mut link = header(EntryType::Symlink, 0, 0o777);
    if link.set_link_name_literal(target).is_err() {
        let mut long = header(EntryType::GNULongLink, target.len() as u64 + 1, 0o644);
        long.set_path("././@LongLink")?;
        long.set_cksum();
        builder.append(&long, target.chain(&[0u8][..]))?;
    }
    builder.append_data(&mut link, name, io::empty())
}

fn add_path(builder: &mut Builder<Vec<u8>>, src: &Path, name: &Path, packed: &mut Packed) -> Result<()> {
    if has_control(name) {
        bail!("cannot send {}: its name has control characters in it", show(name));
    }
    if name.as_os_str().len() > MAX_PATH_BYTES {
        bail!("cannot send {}: its path is longer than {MAX_PATH_BYTES} bytes", show(name));
    }
    let meta = fs::symlink_metadata(src).with_context(|| format!("cannot read {}", src.display()))?;
    let file_type = meta.file_type();
    let failed = || format!("cannot add {}", src.display());

    if file_type.is_dir() {
        builder.append_data(&mut header(EntryType::Directory, 0, mode_of(&meta)), name, io::empty()).with_context(failed)?;
        packed.entries += 1;
        let mut inside = children(src).with_context(|| format!("cannot list {}", src.display()))?;
        inside.sort();
        for child in inside {
            add_path(builder, &child, &name.join(child.file_name().unwrap_or_default()), packed)?;
        }
    } else if file_type.is_symlink() {
        let target = fs::read_link(src).with_context(failed)?;
        append_link(builder, name, target.as_os_str()).with_context(failed)?;
        packed.entries += 1;
    } else if file_type.is_file() {
        let data = fs::read(src).with_context(failed)?;
        builder
            .append_data(&mut header(EntryType::Regular, data.len() as u64, mode_of(&meta)), name, data.as_slice())
            .with_context(failed)?;
        packed.entries += 1;
        packed.files.push(FileSpan {
            name: name.to_string_lossy().into_owned(),
            size: data.len() as u64,
            end: builder.get_ref().len() as u64,
        });
    } else {
        eprintln!("qrx: skipping {} (not a file, folder or link)", src.display());
    }
    Ok(())
}

pub(crate) fn check_entry_path(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty() {
        bail!("bundle has an entry with an empty path");
    }
    if path.as_os_str().len() > MAX_PATH_BYTES {
        bail!("bundle entry {} is refused: its path is longer than {MAX_PATH_BYTES} bytes", show(path));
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

pub(crate) fn relative(path: &Path) -> PathBuf {
    path.components().filter(|c| matches!(c, Component::Normal(_))).collect()
}

fn unlisted_folders(listed: &BTreeSet<PathBuf>) -> usize {
    let mut implied = 0;
    let mut before = Path::new("");
    for path in listed {
        let shared = path.components().zip(before.components()).take_while(|(a, b)| a == b).count();
        implied += path.components().count() - shared;
        before = path;
    }
    implied - listed.len()
}

fn inspect(tar_bytes: &[u8]) -> Result<Vec<OsString>> {
    let mut roots = Vec::new();
    let mut known_roots = HashSet::new();
    let mut seen = BTreeSet::new();
    let mut links = Vec::new();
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
        if known_roots.insert(first.to_os_string()) {
            roots.push(first.to_os_string());
        }
        if kind == EntryType::Symlink {
            links.push(rel.clone());
        }
        if !seen.insert(rel) {
            bail!("bundle entry {} appears twice", show(&path));
        }
    }
    for link in &links {
        let next = seen.range::<Path, _>((Bound::Excluded(link.as_path()), Bound::Unbounded)).next();
        if let Some(inside) = next.filter(|path| path.starts_with(link)) {
            bail!("bundle entry {} would be written through a link", show(inside));
        }
    }
    let unlisted = unlisted_folders(&seen);
    if unlisted > MAX_UNLISTED_FOLDERS {
        bail!("bundle needs {unlisted} folders it does not list, over the limit of {MAX_UNLISTED_FOLDERS}");
    }
    Ok(roots)
}

fn make_folder(stage: &Path, rel: &Path, made: &mut HashSet<PathBuf>) -> io::Result<()> {
    if rel.as_os_str().is_empty() || made.contains(rel) {
        return Ok(());
    }
    if let Some(parent) = rel.parent() {
        make_folder(stage, parent, made)?;
    }
    fs::create_dir(stage.join(rel))?;
    made.insert(rel.to_path_buf());
    Ok(())
}

fn cannot_write(rel: &Path, error: io::Error) -> anyhow::Error {
    let taken = error.kind() == io::ErrorKind::AlreadyExists;
    let mut error = anyhow::Error::new(error);
    if taken {
        error = error.context("an earlier entry has the same name on this disk");
    }
    error.context(format!("cannot write {}", show(rel)))
}

fn go_on(stop: &dyn Fn() -> bool) -> Result<()> {
    if stop() {
        bail!("interrupted while unpacking");
    }
    Ok(())
}

fn extract(tar_bytes: &[u8], stage: &Path, umask: u32, stop: &dyn Fn() -> bool) -> Result<Vec<(PathBuf, u32)>> {
    let mut folders = Vec::new();
    let mut made = HashSet::new();
    let mut archive = Archive::new(tar_bytes);
    for entry in archive.entries().context("bundle is not a valid tar stream")? {
        go_on(stop)?;
        let mut entry = entry.context("bundle is not a valid tar stream")?;
        let rel = relative(&entry.path().context("bundle entry has an unreadable path")?);
        let target = stage.join(&rel);
        let mode = entry.header().mode().unwrap_or(0o644) & 0o777 & !umask;
        let failed = |error| cannot_write(&rel, error);
        if let Some(parent) = rel.parent() {
            make_folder(stage, parent, &mut made).map_err(failed)?;
        }
        match entry.header().entry_type() {
            EntryType::Directory => {
                make_folder(stage, &rel, &mut made).map_err(failed)?;
                folders.push((rel, mode));
            }
            EntryType::Symlink => {
                let link = entry.link_name().map_err(failed)?.with_context(|| format!("link {} has no target", show(&rel)))?;
                make_link(&link, &target).map_err(failed)?;
            }
            _ => {
                let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&target).map_err(failed)?;
                io::copy(&mut entry, &mut file).map_err(failed)?;
                drop(file);
                set_mode(&target, mode).map_err(failed)?;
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

pub(crate) fn remove_tree(path: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !meta.file_type().is_dir() {
        return fs::remove_file(path);
    }
    set_mode(path, 0o700)?;
    for child in children(path)? {
        remove_tree(&child)?;
    }
    fs::remove_dir(path)
}

pub(crate) fn refuse_existing<S: AsRef<OsStr>>(out: &Path, roots: &[S]) -> Result<()> {
    for root in roots.iter().map(|root| Path::new(root.as_ref())) {
        let mut parts = root.components();
        let plain = matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None));
        if plain && fs::symlink_metadata(out.join(root)).is_ok() {
            return Err(AlreadyExists { name: show(root), out: out.to_path_buf() }.into());
        }
    }
    Ok(())
}

fn nearest_existing(out: &Path) -> &Path {
    out.ancestors()
        .map(|folder| if folder.as_os_str().is_empty() { Path::new(".") } else { folder })
        .find(|folder| fs::symlink_metadata(folder).is_ok())
        .unwrap_or(Path::new("."))
}

pub(crate) fn check_room(out: &Path, bytes: u64) -> Result<()> {
    let Ok(disk) = rustix::fs::statvfs(nearest_existing(out)) else { return Ok(()) };
    let free = disk.f_bavail.saturating_mul(disk.f_frsize);
    if bytes > free {
        bail!("not enough room in {}: {} needed, {} free", out.display(), human_bytes(bytes), human_bytes(free));
    }
    Ok(())
}

pub(crate) fn check_writable(out: &Path) -> Result<()> {
    let nearest = nearest_existing(out);
    if !fs::metadata(nearest).is_ok_and(|meta| meta.is_dir()) {
        bail!("cannot write to {}: {} is not a folder", out.display(), nearest.display());
    }
    let probe = nearest.join(format!(".qrx-check-{}-{:08x}", std::process::id(), rand::random::<u32>()));
    fs::create_dir(&probe).with_context(|| format!("cannot write to {}", out.display()))?;
    let _ = fs::remove_dir(&probe);
    Ok(())
}

struct Aside {
    kept: PathBuf,
    locked: Option<fs::Permissions>,
}

fn move_aside(from: &Path, kept: PathBuf) -> io::Result<Aside> {
    match fs::rename(from, &kept) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied && is_folder(from) => {}
        moved => return moved.map(|()| Aside { kept, locked: None }),
    }
    let meta = fs::symlink_metadata(from)?;
    set_mode(from, mode_of(&meta) | 0o700)?;
    if let Err(error) = fs::rename(from, &kept) {
        let _ = fs::set_permissions(from, meta.permissions());
        return Err(error);
    }
    Ok(Aside { kept, locked: Some(meta.permissions()) })
}

fn put_back(aside: &Aside, to: &Path, stranded: &mut Vec<PathBuf>) {
    if fs::rename(&aside.kept, to).is_err() {
        stranded.push(aside.kept.clone());
    } else if let Some(locked) = &aside.locked {
        let _ = fs::set_permissions(to, locked.clone());
    }
}

fn publish(stage: &Path, out: &Path, roots: &[OsString], replace: bool, stranded: &mut Vec<PathBuf>) -> Result<()> {
    let old = stage.join("old");
    fs::create_dir(&old).with_context(|| format!("cannot create {}", old.display()))?;
    if !replace {
        refuse_existing(out, roots)?;
    }
    let mut placed: Vec<(PathBuf, Option<Aside>)> = Vec::new();
    let mut outcome = Ok(());
    for (index, root) in roots.iter().enumerate() {
        let to = out.join(root);
        let mut aside = None;
        if fs::symlink_metadata(&to).is_ok() {
            match move_aside(&to, old.join(index.to_string())) {
                Ok(moved) => aside = Some(moved),
                Err(error) => {
                    outcome = Err(error).with_context(|| format!("cannot replace {}", show(&to)));
                    break;
                }
            }
        }
        if let Err(error) = fs::rename(stage.join("new").join(root), &to) {
            if let Some(aside) = &aside {
                put_back(aside, &to, stranded);
            }
            outcome = Err(error).with_context(|| format!("cannot move {} into place", show(Path::new(root))));
            break;
        }
        placed.push((to, aside));
    }
    if outcome.is_err() {
        for (to, aside) in placed.iter().rev() {
            let _ = remove_tree(to);
            if let Some(aside) = aside {
                put_back(aside, to, stranded);
            }
        }
    }
    outcome
}

fn stage_and_publish(
    tar_bytes: &[u8],
    out: &Path,
    stage: &Path,
    roots: &[OsString],
    replace: bool,
    stop: &dyn Fn() -> bool,
    stranded: &mut Vec<PathBuf>,
) -> Result<()> {
    fs::create_dir(stage).with_context(|| format!("cannot create {}", stage.display()))?;
    let umask = !mode_of(&fs::symlink_metadata(stage)?) & 0o777;
    set_mode(stage, 0o700)?;
    let fresh = stage.join("new");
    fs::create_dir(&fresh).with_context(|| format!("cannot create {}", fresh.display()))?;
    let folders = extract(tar_bytes, &fresh, umask, stop)?;
    let is_root = |entry: &&(PathBuf, u32)| entry.0.components().count() == 1;
    seal(&fresh, folders.iter().rev().filter(|entry| !is_root(entry)))?;
    go_on(stop)?;
    publish(stage, out, roots, replace, stranded)?;
    seal(out, folders.iter().rev().filter(is_root))
}

fn clear_stage(stage: &Path, stranded: &[PathBuf]) {
    let leftover = if stranded.is_empty() { stage.to_path_buf() } else { stage.join("new") };
    if let Err(error) = remove_tree(&leftover) {
        let _ = writeln!(io::stderr(), "qrx: could not remove {}: {error}", leftover.display());
    }
}

pub fn unpack(tar_bytes: &[u8], out: &Path) -> Result<Vec<String>> {
    unpack_into(tar_bytes, out, false)
}

pub fn unpack_into(tar_bytes: &[u8], out: &Path, replace: bool) -> Result<Vec<String>> {
    finish_before_exit(|| unpack_unless_stopped(tar_bytes, out, replace, &interrupted))
}

pub(crate) fn unpack_within(tar_bytes: &[u8], out: &Path) -> Result<Vec<String>> {
    unpack_unless_stopped(tar_bytes, out, false, &interrupted)
}

fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}

pub(crate) fn finish_before_exit<T>(work: impl FnOnce() -> T) -> T {
    let busy = UNPACKING.read().unwrap_or_else(PoisonError::into_inner);
    let result = work();
    drop(busy);
    while interrupted() {
        std::thread::sleep(Duration::from_millis(50));
    }
    result
}

fn unpack_unless_stopped(tar_bytes: &[u8], out: &Path, replace: bool, stop: &dyn Fn() -> bool) -> Result<Vec<String>> {
    let roots = inspect(tar_bytes)?;
    if !replace {
        refuse_existing(out, &roots)?;
    }
    let missing: Vec<&Path> = out
        .ancestors()
        .take_while(|folder| !folder.as_os_str().is_empty() && fs::symlink_metadata(folder).is_err())
        .collect();
    let stage = out.join(format!(".qrx-incoming-{}-{:08x}", std::process::id(), rand::random::<u32>()));
    let mut stranded = Vec::new();
    let result = fs::create_dir_all(out)
        .with_context(|| format!("cannot create {}", out.display()))
        .and_then(|()| stage_and_publish(tar_bytes, out, &stage, &roots, replace, stop, &mut stranded));
    clear_stage(&stage, &stranded);
    if let Err(error) = result {
        for folder in missing {
            let _ = fs::remove_dir(folder);
        }
        return Err(match stranded.first() {
            Some(kept) => error.context(format!("the earlier copy could not be put back and is kept in {}", kept.display())),
            None => error,
        });
    }
    Ok(roots.iter().map(|root| root.to_string_lossy().into_owned()).collect())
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
    fn files_are_listed_with_where_they_end() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("top/inner")).unwrap();
        fs::write(dir.path().join("top/a.txt"), vec![1u8; 700]).unwrap();
        fs::write(dir.path().join("top/inner/b.txt"), "b").unwrap();
        std::os::unix::fs::symlink("a.txt", dir.path().join("top/link")).unwrap();
        let bundle = pack(&[dir.path().join("top")]).unwrap();
        let listed: Vec<_> = bundle.files.iter().map(|file| (file.name.as_str(), file.size, file.end)).collect();
        assert_eq!(listed, [("top/a.txt", 700, 2048), ("top/inner/b.txt", 1, 3584)]);
        assert_eq!(bundle.tar[1024..1724], [1u8; 700]);
        assert_eq!(pack_bytes("in.bin", &[9; 10]).unwrap().files, [FileSpan { name: "in.bin".into(), size: 10, end: 1024 }]);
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
    fn links_are_not_followed_under_another_spelling() {
        let base = tempdir().unwrap();
        let outside = base.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let target = outside.to_str().unwrap();
        for (link, alias) in [("d/L", "d/l"), ("d/caf\u{e9}", "d/cafe\u{301}")] {
            let (planted, folder) = (format!("{alias}/planted"), format!("{alias}/sub"));
            for hidden in [Raw::File(&planted, 0o755, b"planted"), Raw::Folder(&folder, 0o755)] {
                let out = base.path().join("out");
                let _ = unpack(&raw_tar(&[Raw::Folder("d", 0o755), Raw::Link(link, target), hidden]), &out);
                assert_eq!(names_in(&outside), Vec::<String>::new(), "{alias} was written through {link}");
                let _ = remove_tree(&out);
            }
        }
    }

    #[test]
    fn names_that_are_equal_on_this_disk_are_refused_not_merged() {
        let base = tempdir().unwrap();
        fs::write(base.path().join("probe"), b"").unwrap();
        if !base.path().join("PROBE").exists() {
            return;
        }
        for entries in [
            vec![Raw::Folder("x", 0o755), Raw::Folder("x/Docs", 0o755), Raw::Folder("x/docs", 0o755)],
            vec![Raw::File("x/Docs/a", 0o644, b"a"), Raw::File("x/docs/b", 0o644, b"b")],
            vec![Raw::File("x/Makefile", 0o644, b"a"), Raw::File("x/makefile", 0o644, b"b")],
        ] {
            let out = base.path().join("out");
            let err = format!("{:#}", unpack(&raw_tar(&entries), &out).unwrap_err());
            assert!(err.contains("same name on this disk"), "{err}");
            assert!(!out.exists());
        }
    }

    #[test]
    fn old_copy_is_kept_when_it_cannot_be_moved_back() {
        let base = tempdir().unwrap();
        let (to, stage) = (base.path().join("site"), base.path().join(".stage"));
        write(&to.join("mine.html"), b"mine");
        write(&stage.join("new/site/theirs.html"), b"theirs");
        fs::create_dir(stage.join("old")).unwrap();
        let aside = move_aside(&to, stage.join("old/0")).unwrap();
        write(&to.join("recreated.html"), b"by another program");

        let mut stranded = Vec::new();
        put_back(&aside, &to, &mut stranded);
        clear_stage(&stage, &stranded);
        assert_eq!(stranded, vec![stage.join("old/0")]);
        assert_eq!(fs::read(stage.join("old/0/mine.html")).unwrap(), b"mine");
        assert!(!stage.join("new").exists());

        remove_tree(&to).unwrap();
        stranded.clear();
        put_back(&aside, &to, &mut stranded);
        clear_stage(&stage, &stranded);
        assert_eq!(names_in(&to), vec!["mine.html"]);
        assert!(!stage.exists());
    }

    #[test]
    fn interrupted_unpacking_leaves_nothing_behind() {
        let base = tempdir().unwrap();
        let tar = raw_tar(&[Raw::Folder("docs", 0o755), Raw::File("docs/a", 0o644, b"new")]);
        let out = base.path().join("out");
        for (existing, checks_passed) in [(false, 0), (false, 1), (false, 2), (true, 2)] {
            if existing {
                write(&out.join("docs/a"), b"old");
            }
            let checks = std::cell::Cell::new(0);
            let stop = || checks.replace(checks.get() + 1) >= checks_passed;
            let err = unpack_unless_stopped(&tar, &out, true, &stop).unwrap_err();
            assert!(format!("{err:#}").contains("interrupted"), "{err:#}");
            assert_eq!(out.exists(), existing);
        }
        assert_eq!(names_in(&out), vec!["docs"]);
        assert_eq!(fs::read(out.join("docs/a")).unwrap(), b"old");
    }

    #[test]
    fn folders_a_bundle_does_not_list_are_limited() {
        let (src, base) = (tempdir().unwrap(), tempdir().unwrap());
        let deep = "a/".repeat(300);
        let mut builder = Builder::new(Vec::new());
        for number in 0..40 {
            let name = format!("{number}/{deep}end");
            builder.append_data(&mut header(EntryType::Regular, 0, 0o644), name, io::empty()).unwrap();
        }
        let out = base.path().join("out");
        let err = format!("{:#}", unpack(&builder.into_inner().unwrap(), &out).unwrap_err());
        assert!(err.contains("folders it does not list"), "{err}");
        assert!(!out.exists());

        fs::create_dir_all(src.path().join(format!("tree/{deep}"))).unwrap();
        let listed = pack(&[src.path().join("tree")]).unwrap();
        assert_eq!(listed.entries, 301);
        unpack(&listed.tar, &out).unwrap();
        assert!(out.join(format!("tree/{deep}")).is_dir());
    }

    #[test]
    fn a_folder_that_is_put_back_keeps_all_its_mode_bits() {
        let base = tempdir().unwrap();
        for mode in [0o1755, 0o1555] {
            let (site, kept) = (base.path().join("site"), base.path().join("old/0"));
            fs::create_dir_all(&site).unwrap();
            fs::create_dir_all(base.path().join("old")).unwrap();
            fs::set_permissions(&site, fs::Permissions::from_mode(mode)).unwrap();
            let aside = move_aside(&site, kept).unwrap();
            let mut stranded = Vec::new();
            put_back(&aside, &site, &mut stranded);
            assert_eq!((mode_bits(&site), stranded), (mode, vec![]));
            remove_tree(&site).unwrap();
        }
    }

    #[test]
    fn link_targets_arrive_exactly_as_written() {
        let (src, out) = (tempdir().unwrap(), tempdir().unwrap());
        let tree = src.path().join("tree");
        fs::create_dir(&tree).unwrap();
        let long = format!("..//{}./end/", "deep//".repeat(60));
        let targets = ["a//b", "./a/./b", "folder/", "/abs//olute", &long];
        for (number, target) in targets.iter().enumerate() {
            std::os::unix::fs::symlink(target, tree.join(format!("{}{number}", "n".repeat(120)))).unwrap();
        }
        unpack(&pack(&[tree]).unwrap().tar, out.path()).unwrap();
        for (number, target) in targets.iter().enumerate() {
            let arrived = fs::read_link(out.path().join(format!("tree/{}{number}", "n".repeat(120)))).unwrap();
            assert_eq!(arrived.to_str().unwrap(), *target);
        }
    }

    #[test]
    fn unusable_output_folders_are_noticed_before_receiving() {
        let base = tempdir().unwrap();
        check_writable(base.path()).unwrap();
        check_writable(&base.path().join("one/two")).unwrap();
        assert_eq!(names_in(base.path()), Vec::<String>::new());

        write(&base.path().join("file"), b"");
        for bad in ["file", "file/below"] {
            let err = check_writable(&base.path().join(bad)).unwrap_err().to_string();
            assert!(err.contains("is not a folder"), "{err}");
        }
        let locked = base.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let blocked = fs::create_dir(locked.join("probe")).is_err();
        let result = check_writable(&locked.join("out"));
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(result.is_err(), blocked);
    }

    #[test]
    fn transfers_that_do_not_fit_on_the_disk_are_noticed() {
        let base = tempdir().unwrap();
        check_room(&base.path().join("not/yet/there"), 1).unwrap();
        let err = check_room(&base.path().join("not/yet/there"), u64::MAX).unwrap_err().to_string();
        assert!(err.contains("not enough room"), "{err}");
    }

    #[test]
    fn read_only_folders_can_be_replaced() {
        let base = tempdir().unwrap();
        let tar = raw_tar(&[Raw::Folder("vendor", 0o555), Raw::File("vendor/lib.rs", 0o444, b"code")]);
        unpack(&tar, base.path()).unwrap();
        let again = unpack_into(&tar, base.path(), true);
        let mode = mode_bits(&base.path().join("vendor"));
        fs::set_permissions(base.path().join("vendor"), fs::Permissions::from_mode(0o755)).unwrap();
        again.unwrap();
        assert_eq!(mode, 0o555);
        assert_eq!(names_in(base.path()), vec!["vendor"]);
    }

    #[test]
    fn folders_created_for_a_failed_bundle_are_removed() {
        let base = tempdir().unwrap();
        let clash = raw_tar(&[Raw::File("a", 0o644, b"a"), Raw::File("a/b", 0o644, b"b")]);
        assert!(unpack(&clash, &base.path().join("one/two/three")).is_err());
        assert_eq!(names_in(base.path()), Vec::<String>::new());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn names_that_are_not_utf8_arrive() {
        use std::os::unix::ffi::OsStrExt;
        let (src, out) = (tempdir().unwrap(), tempdir().unwrap());
        let name = std::ffi::OsStr::from_bytes(b"caf\xe9.txt");
        fs::write(src.path().join(name), b"menu").unwrap();
        unpack(&pack(&[src.path().join(name)]).unwrap().tar, out.path()).unwrap();
        assert_eq!(fs::read(out.path().join(name)).unwrap(), b"menu");
    }

    #[test]
    fn very_long_paths_are_refused_quickly() {
        let base = tempdir().unwrap();
        let deep = "a/".repeat(500_000);
        let mut builder = Builder::new(Vec::new());
        for (kind, name) in [(EntryType::Symlink, format!("{deep}link")), (EntryType::Regular, format!("{deep}file"))] {
            let mut long = header(EntryType::GNULongName, name.len() as u64 + 1, 0o644);
            long.set_cksum();
            builder.append(&long, [name.as_bytes(), &[0]].concat().as_slice()).unwrap();
            let mut entry = header(kind, 0, 0o644);
            entry.as_gnu_mut().unwrap().name[..1].copy_from_slice(b"x");
            entry.as_gnu_mut().unwrap().linkname[..1].copy_from_slice(b"y");
            entry.set_cksum();
            builder.append(&entry, io::empty()).unwrap();
        }
        let started = std::time::Instant::now();
        let err = format!("{:#}", unpack(&builder.into_inner().unwrap(), &base.path().join("out")).unwrap_err());
        assert!(err.contains("path is longer than"), "{}", &err[..err.len().min(200)]);
        assert!(err.len() < 1000, "the path itself must not flood the message");
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "took {:?}", started.elapsed());
    }

    #[test]
    fn special_files_are_not_sent_as_an_empty_bundle() {
        let base = tempdir().unwrap();
        let socket = base.path().join("app.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let err = format!("{:#}", pack(&[socket]).err().unwrap());
        assert!(err.contains("not a file, folder or link"), "{err}");
        write(&base.path().join("notes.txt"), b"notes");
        assert_eq!(pack(&[base.path().to_path_buf()]).unwrap().entries, 2, "inside a folder it is only skipped");
    }

    #[test]
    fn inputs_over_the_limit_are_refused_before_reading() {
        let base = tempdir().unwrap();
        let huge = fs::File::create(base.path().join("disk.img")).unwrap();
        huge.set_len(crate::protocol::MAX_BUNDLE_BYTES + 1).unwrap();
        let started = std::time::Instant::now();
        let err = format!("{:#}", pack(&[base.path().to_path_buf()]).err().unwrap());
        assert!(err.contains("more than a receiver accepts"), "{err}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "took {:?}", started.elapsed());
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
