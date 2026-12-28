use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use tar::{Builder, EntryType};

use crate::bundle::{self, append_link, check_entry_path, children, header, printable, show};
use crate::protocol;
use crate::send::human_bytes;
use crate::verify::{Entry, describe_difference, entry_for};

pub const BATCH_BYTES: u64 = 256 * 1024;
const ENTRY_WEIGHT: u64 = 512;

pub type Picks = BTreeSet<u32>;
pub type Ranges = Vec<(u32, u32)>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub path: String,
    pub entry: Entry,
}

impl Listed {
    pub fn is_folder(&self) -> bool {
        matches!(self.entry, Entry::Dir { .. })
    }

    pub fn size(&self) -> u64 {
        match self.entry {
            Entry::File { size, .. } => size,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct List {
    pub number: u32,
    pub entries: Vec<Listed>,
}

impl List {
    pub fn check(&self, max_bytes: u64) -> Result<()> {
        if self.entries.is_empty() {
            bail!("the list has no files");
        }
        let mut folders: HashMap<&str, bool> = HashMap::new();
        let mut total = 0u64;
        for Listed { path, entry } in &self.entries {
            check_entry_path(Path::new(path))?;
            let plain = Path::new(path).components().all(|part| matches!(part, Component::Normal(_)));
            if !plain || path.split('/').any(|part| part.is_empty() || part == ".") {
                bail!("entry {} has a path that is not plain", show(Path::new(path)));
            }
            if let Some((parent, _)) = path.rsplit_once('/')
                && folders.get(parent) != Some(&true)
            {
                bail!("entry {} is not inside a listed folder", show(Path::new(path)));
            }
            match entry {
                Entry::File { size, sha256, .. } => {
                    if sha256.len() != 64 || !sha256.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
                        bail!("entry {} has no valid SHA-256", show(Path::new(path)));
                    }
                    total = total.saturating_add(*size);
                }
                Entry::Special => bail!("entry {} is not a file, folder or link", show(Path::new(path))),
                Entry::Dir { .. } | Entry::Link { .. } => {}
            }
            if folders.insert(path, matches!(entry, Entry::Dir { .. })).is_some() {
                bail!("entry {} appears twice", show(Path::new(path)));
            }
        }
        if total > max_bytes {
            bail!("the files hold {}, over the limit of {}", human_bytes(total), human_bytes(max_bytes));
        }
        Ok(())
    }

    pub fn bytes(&self, picks: &Picks) -> u64 {
        picks.iter().filter_map(|&index| self.entries.get(index as usize)).map(Listed::size).sum()
    }

    pub fn batches(&self, want: &Picks) -> Vec<Picks> {
        let mut batches: Vec<Picks> = Vec::new();
        let mut open: Option<(usize, u64)> = None;
        for &index in want {
            let Some(listed) = self.entries.get(index as usize) else { continue };
            if listed.size() > BATCH_BYTES {
                batches.push(Picks::from([index]));
                continue;
            }
            let weight = ENTRY_WEIGHT + listed.size();
            match &mut open {
                Some((at, filled)) if *filled + weight <= BATCH_BYTES + ENTRY_WEIGHT => {
                    batches[*at].insert(index);
                    *filled += weight;
                }
                _ => {
                    open = Some((batches.len(), weight));
                    batches.push(Picks::from([index]));
                }
            }
        }
        batches
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub list: u32,
    pub round: u8,
    pub want: Ranges,
    pub same: Ranges,
    pub refused: Ranges,
    pub failed: Ranges,
}

pub fn ranges(picks: &Picks) -> Ranges {
    let mut out = Ranges::new();
    for &index in picks {
        match out.last_mut() {
            Some((start, count)) if *start + *count == index => *count += 1,
            _ => out.push((index, 1)),
        }
    }
    out
}

pub fn expand(ranges: &[(u32, u32)], entries: usize) -> Result<Picks> {
    let mut picks = Picks::new();
    let mut free = 0u64;
    for &(start, count) in ranges {
        let end = start as u64 + count as u64;
        if count == 0 || (start as u64) < free || end > entries as u64 {
            bail!("the answer names files that are not in the list");
        }
        picks.extend(start..end as u32);
        free = end;
    }
    Ok(picks)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    New,
    Same,
    Different,
    Blocked,
}

pub fn compare(list: &List, out: &Path) -> Vec<Standing> {
    let mut folders: HashMap<&str, Standing> = HashMap::new();
    let mut standings = Vec::with_capacity(list.entries.len());
    for Listed { path, entry } in &list.entries {
        let parent = path.rsplit_once('/').map_or(Standing::Same, |(parent, _)| {
            folders.get(parent).copied().unwrap_or(Standing::Blocked)
        });
        let standing = match parent {
            Standing::Same => stands(entry, &out.join(path)),
            other => other,
        };
        if matches!(entry, Entry::Dir { .. }) {
            folders.insert(path, standing);
        }
        standings.push(standing);
    }
    standings
}

fn stands(listed: &Entry, path: &Path) -> Standing {
    let Ok(meta) = fs::symlink_metadata(path) else { return Standing::New };
    let kind = meta.file_type();
    match listed {
        Entry::Dir { .. } => if kind.is_dir() { Standing::Same } else { Standing::Blocked },
        _ if !kind.is_file() && !kind.is_symlink() => Standing::Blocked,
        Entry::File { size, .. } if kind.is_file() && *size != meta.len() => Standing::Different,
        _ => match entry_for(path) {
            Ok(there) if describe_difference(listed, &there).is_none() => Standing::Same,
            _ => Standing::Different,
        },
    }
}

pub fn standing(standings: &[Standing], wanted: Standing) -> Picks {
    (0u32..).zip(standings).filter(|(_, standing)| **standing == wanted).map(|(index, _)| index).collect()
}

pub struct Offer {
    pub list: List,
    pub skipped: Vec<String>,
    sources: Vec<PathBuf>,
}

pub struct Batch {
    pub payload: Vec<u8>,
    pub changed: Vec<String>,
}

impl Offer {
    pub fn build(inputs: &[PathBuf]) -> Result<Offer> {
        let mut offer = Offer { list: List { number: 0, entries: Vec::new() }, skipped: Vec::new(), sources: Vec::new() };
        for (source, name) in bundle::sources(inputs)? {
            offer.add(&source, Path::new(&name))?;
        }
        Ok(offer)
    }

    fn add(&mut self, source: &Path, name: &Path) -> Result<()> {
        let Some(path) = name.to_str() else { bail!("cannot send {}: its name is not valid text", show(name)) };
        check_entry_path(name).with_context(|| format!("cannot send {}", source.display()))?;
        let entry = entry_for(source)?;
        if entry == Entry::Special {
            self.skipped.push(printable(path));
            return Ok(());
        }
        let is_folder = matches!(entry, Entry::Dir { .. });
        self.list.entries.push(Listed { path: path.to_string(), entry });
        self.sources.push(source.to_path_buf());
        if is_folder {
            let mut inside = children(source).with_context(|| format!("cannot list {}", source.display()))?;
            inside.sort();
            for child in inside {
                self.add(&child, &name.join(child.file_name().unwrap_or_default()))?;
            }
        }
        Ok(())
    }

    pub fn pack(&self, picks: &Picks) -> Result<Batch> {
        let mut builder = Builder::new(Vec::new());
        let mut changed = Vec::new();
        let mut packed = 0;
        for &index in picks {
            let (Some(listed), Some(source)) =
                (self.list.entries.get(index as usize), self.sources.get(index as usize))
            else {
                bail!("the list has no file number {index}");
            };
            if append(&mut builder, listed, source)? {
                packed += 1;
            } else {
                changed.push(listed.path.clone());
            }
        }
        let tar = builder.into_inner().context("cannot finish the batch")?;
        Ok(Batch { payload: protocol::wrap(&tar, packed, true)?, changed })
    }
}

fn append(builder: &mut Builder<Vec<u8>>, listed: &Listed, source: &Path) -> Result<bool> {
    let name = Path::new(&listed.path);
    let failed = || format!("cannot add {}", show(name));
    match &listed.entry {
        Entry::Dir { mode } => {
            builder.append_data(&mut header(EntryType::Directory, 0, *mode), name, io::empty()).with_context(failed)?;
        }
        Entry::Link { target } => {
            let Ok(now) = fs::read_link(source) else { return Ok(false) };
            if now.to_string_lossy() != *target {
                return Ok(false);
            }
            append_link(builder, name, now.as_os_str()).with_context(failed)?;
        }
        Entry::File { size, sha256, mode } => {
            let still_a_file = fs::symlink_metadata(source).is_ok_and(|meta| meta.is_file() && meta.len() == *size);
            let Some(data) = still_a_file.then(|| fs::read(source).ok()).flatten() else { return Ok(false) };
            if hex::encode(Sha256::digest(&data)) != *sha256 {
                return Ok(false);
            }
            builder
                .append_data(&mut header(EntryType::Regular, *size, *mode), name, data.as_slice())
                .with_context(failed)?;
        }
        Entry::Special => return Ok(false),
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use tempfile::tempdir;

    fn file(path: &str, size: u64) -> Listed {
        Listed { path: path.into(), entry: Entry::File { size, sha256: "0".repeat(64), mode: 0o644 } }
    }

    fn folder(path: &str) -> Listed {
        Listed { path: path.into(), entry: Entry::Dir { mode: 0o755 } }
    }

    fn list(entries: Vec<Listed>) -> List {
        List { number: 1, entries }
    }

    #[test]
    fn a_folder_is_listed_with_its_hashes_and_links() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("docs");
        fs::create_dir_all(root.join("empty")).unwrap();
        fs::write(root.join("a.txt"), "hello").unwrap();
        symlink("a.txt", root.join("link")).unwrap();
        let offer = Offer::build(&[root]).unwrap();
        let names: Vec<_> = offer.list.entries.iter().map(|listed| listed.path.as_str()).collect();
        assert_eq!(names, ["docs", "docs/a.txt", "docs/empty", "docs/link"]);
        let Entry::File { size, sha256, .. } = &offer.list.entries[1].entry else { panic!("not a file") };
        assert_eq!((*size, sha256.as_str()), (5, protocol::sha256_hex(b"hello").as_str()));
        offer.list.check(5).unwrap();
        assert!(offer.list.check(4).unwrap_err().to_string().contains("over the limit"));
    }

    #[test]
    fn a_hostile_list_is_refused() {
        let link = Listed { path: "l".into(), entry: Entry::Link { target: "/".into() } };
        let special = Listed { path: "s".into(), entry: Entry::Special };
        let no_hash = Listed { path: "f".into(), entry: Entry::File { size: 1, sha256: "../x".into(), mode: 0 } };
        for (entries, reason) in [
            (vec![], "no files"),
            (vec![file("../x", 1)], "outside"),
            (vec![file("/etc/x", 1)], "outside"),
            (vec![folder("a"), file("a/../x", 1)], "outside"),
            (vec![file("./x", 1)], "not plain"),
            (vec![folder("a"), file("a//x", 1)], "not plain"),
            (vec![folder("a"), file("a/./x", 1)], "not plain"),
            (vec![file("x/", 1)], "not plain"),
            (vec![file("a\u{1b}[2J", 1)], "control characters"),
            (vec![file("a", 1), file("a", 1)], "twice"),
            (vec![file("a/b", 1)], "listed folder"),
            (vec![link, file("l/passwd", 1)], "listed folder"),
            (vec![special], "not a file"),
            (vec![no_hash], "SHA-256"),
            (vec![file("a", u64::MAX), file("b", u64::MAX)], "over the limit"),
        ] {
            let error = list(entries).check(1 << 30).unwrap_err().to_string();
            assert!(error.contains(reason), "{reason:?} not in {error:?}");
        }
    }

    #[test]
    fn each_file_is_compared_with_the_folder() {
        let (from, to) = (tempdir().unwrap(), tempdir().unwrap());
        let root = from.path().join("d");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir_all(root.join("sly")).unwrap();
        for name in ["blocked", "changed", "new", "same", "sly/inside", "sub/new"] {
            fs::write(root.join(name), name).unwrap();
        }
        let there = to.path().join("d");
        fs::create_dir_all(there.join("blocked")).unwrap();
        fs::write(there.join("changed"), "CHANGED").unwrap();
        fs::write(there.join("same"), "same").unwrap();
        symlink(from.path(), there.join("sly")).unwrap();
        let list = Offer::build(&[root]).unwrap().list;
        let standings = compare(&list, to.path());
        let found: Vec<_> = list.entries.iter().map(|listed| listed.path.as_str()).zip(standings.iter().copied()).collect();
        assert_eq!(
            found,
            [
                ("d", Standing::Same),
                ("d/blocked", Standing::Blocked),
                ("d/changed", Standing::Different),
                ("d/new", Standing::New),
                ("d/same", Standing::Same),
                ("d/sly", Standing::Blocked),
                ("d/sly/inside", Standing::Blocked),
                ("d/sub", Standing::New),
                ("d/sub/new", Standing::New),
            ]
        );
        assert_eq!(standing(&standings, Standing::New), Picks::from([3, 7, 8]));
    }

    #[test]
    fn a_new_executable_bit_counts_as_different() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("run");
        fs::write(&path, "x").unwrap();
        let list = Offer::build(std::slice::from_ref(&path)).unwrap().list;
        assert_eq!(compare(&list, dir.path()), [Standing::Same]);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(compare(&list, dir.path()), [Standing::Different]);
    }

    #[test]
    fn small_files_share_a_batch_and_a_large_file_has_its_own() {
        let small = BATCH_BYTES / 2;
        let list = list(vec![file("a", small), file("b", BATCH_BYTES + 1), file("c", small), file("d", small), file("e", 1)]);
        let all: Picks = (0..5).collect();
        let batches = list.batches(&all);
        assert_eq!(batches, [Picks::from([0]), Picks::from([1]), Picks::from([2]), Picks::from([3, 4])]);
        assert_eq!(list.batches(&Picks::from([4])), [Picks::from([4])]);
        assert!(list.batches(&Picks::new()).is_empty());
        assert_eq!(list.bytes(&Picks::from([0, 4])), small + 1);
    }

    #[test]
    fn ranges_name_only_listed_files() {
        let picks = Picks::from([0, 1, 2, 5, 7, 8]);
        assert_eq!(ranges(&picks), [(0, 3), (5, 1), (7, 2)]);
        assert_eq!(expand(&ranges(&picks), 9).unwrap(), picks);
        for bad in [vec![(8, 2)], vec![(0, 0)], vec![(3, 2), (4, 1)], vec![(u32::MAX, u32::MAX)]] {
            assert!(expand(&bad, 9).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_file_that_changed_after_the_list_is_left_out() {
        let dir = tempdir().unwrap();
        for name in ["a", "b", "c"] {
            fs::write(dir.path().join(name), name).unwrap();
        }
        let inputs = ["a", "b", "c"].map(|name| dir.path().join(name));
        let offer = Offer::build(&inputs).unwrap();
        fs::write(dir.path().join("a"), "A").unwrap();
        fs::remove_file(dir.path().join("b")).unwrap();
        let batch = offer.pack(&(0..3).collect()).unwrap();
        assert_eq!(batch.changed, ["a", "b"]);
        let (_, tar) = protocol::unwrap(&batch.payload, 1 << 20).unwrap();
        assert_eq!(bundle::list(&tar).unwrap(), [(PathBuf::from("c"), 1)]);
    }
}
