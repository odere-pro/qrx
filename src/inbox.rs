use anyhow::{Context, Result, anyhow, bail};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use rustix::io::Errno;
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use tar::{Archive, EntryType};

use crate::bundle::{check_entry_path, finish_before_exit, make_link, mode_of, relative, remove_tree, set_mode, show};
use crate::offer::{List, Picks};
use crate::protocol;
use crate::verify::Entry;

pub struct Inbox {
    out: PathBuf,
    list: List,
    by_path: HashMap<String, u32>,
    want: Picks,
    replace: Picks,
    made: BTreeSet<u32>,
    max_bytes: u64,
    umask: u32,
}

#[derive(Debug, Default)]
pub struct Saved {
    pub saved: Picks,
    pub problems: Vec<String>,
}

struct Received {
    index: u32,
    data: Vec<u8>,
}

impl Inbox {
    pub fn new(out: &Path, list: List, want: Picks, replace: Picks, max_bytes: u64) -> Inbox {
        let by_path = (0u32..).zip(&list.entries).map(|(index, listed)| (listed.path.clone(), index)).collect();
        Inbox { out: out.to_path_buf(), list, by_path, want, replace, made: BTreeSet::new(), max_bytes, umask: 0o077 }
    }

    pub fn save(&mut self, payload: &[u8]) -> Result<Saved> {
        let (_, tar) = protocol::unwrap(payload, self.max_bytes)?;
        let received = self.check(&tar)?;
        finish_before_exit(|| self.store(received))
    }

    fn check(&self, tar: &[u8]) -> Result<Vec<Received>> {
        let mut received: Vec<Received> = Vec::new();
        let mut seen = BTreeSet::new();
        let mut archive = Archive::new(tar);
        for entry in archive.entries().context("the batch is not valid")? {
            let mut entry = entry.context("the batch is not valid")?;
            let path = entry.path().context("the batch has an unreadable path")?.into_owned();
            check_entry_path(&path)?;
            let chosen = relative(&path).to_str().and_then(|path| self.by_path.get(path)).copied();
            let Some(index) = chosen.filter(|index| self.want.contains(index)) else {
                bail!("the batch holds {}, which was not chosen", show(&path));
            };
            if !seen.insert(index) {
                bail!("the batch holds {} twice", show(&path));
            }
            let mut data = Vec::new();
            let as_listed = match (&self.list.entries[index as usize].entry, entry.header().entry_type()) {
                (Entry::File { size, .. }, EntryType::Regular) => {
                    let fits = entry.size() == *size;
                    if fits {
                        entry.read_to_end(&mut data).context("the batch is not valid")?;
                    }
                    fits
                }
                (Entry::Dir { .. }, EntryType::Directory) => true,
                (Entry::Link { target }, EntryType::Symlink) => {
                    entry.link_name().context("the batch has an unreadable link")?.is_some_and(|link| link.to_string_lossy() == *target)
                }
                _ => false,
            };
            if !as_listed {
                bail!("the batch holds {}, which is not as listed", show(&path));
            }
            received.push(Received { index, data });
        }
        Ok(received)
    }

    fn store(&mut self, received: Vec<Received>) -> Result<Saved> {
        fs::create_dir_all(&self.out).with_context(|| format!("cannot create {}", self.out.display()))?;
        let stage = self.out.join(format!(".qrx-incoming-{}-{:08x}", std::process::id(), rand::random::<u32>()));
        fs::create_dir(&stage).with_context(|| format!("cannot create {}", stage.display()))?;
        let mut result = Saved::default();
        self.umask = fs::symlink_metadata(&stage).map_or(0o077, |meta| !mode_of(&meta) & 0o777);
        let ready = set_mode(&stage, 0o700).with_context(|| format!("cannot protect {}", stage.display()));
        if ready.is_ok() {
            for item in &received {
                match self.place(item, &stage) {
                    Ok(()) => {
                        result.saved.insert(item.index);
                    }
                    Err(error) => {
                        let path = show(Path::new(&self.list.entries[item.index as usize].path));
                        result.problems.push(format!("{path}: {error:#}"));
                    }
                }
            }
        }
        if let Err(error) = remove_tree(&stage) {
            result.problems.push(format!("could not remove {}: {error}", stage.display()));
        }
        ready.map(|()| result)
    }

    fn place(&mut self, item: &Received, stage: &Path) -> Result<()> {
        let listed = self.list.entries[item.index as usize].clone();
        let rel = Path::new(&listed.path);
        if let Entry::File { sha256, .. } = &listed.entry
            && hex::encode(Sha256::digest(&item.data)) != *sha256
        {
            bail!("the content does not match its SHA-256");
        }
        for folder in rel.ancestors().skip(1).filter(|folder| !folder.as_os_str().is_empty()).collect::<Vec<_>>().iter().rev() {
            self.make_folder(folder)?;
        }
        let staged = stage.join(item.index.to_string());
        match &listed.entry {
            Entry::Dir { .. } => return self.make_folder(rel),
            Entry::Link { target } => make_link(Path::new(target), &staged)?,
            Entry::File { mode, .. } => {
                let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&staged)?;
                file.write_all(&item.data)?;
                drop(file);
                set_mode(&staged, mode & 0o777 & !self.umask)?;
            }
            Entry::Special => bail!("it is not a file, folder or link"),
        }
        move_into_place(&staged, &self.out.join(rel), self.replace.contains(&item.index))
    }

    fn make_folder(&mut self, rel: &Path) -> Result<()> {
        let path = self.out.join(rel);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_dir() => return Ok(()),
            Ok(_) => bail!("{} is in the way", show(rel)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).with_context(|| format!("cannot read {}", show(rel))),
        }
        fs::create_dir(&path).with_context(|| format!("cannot create {}", show(rel)))?;
        set_mode(&path, 0o700)?;
        self.made.extend(rel.to_str().and_then(|path| self.by_path.get(path)));
        Ok(())
    }

    pub fn finish(self) -> Vec<String> {
        let mut problems = Vec::new();
        for &index in self.made.iter().rev() {
            let listed = &self.list.entries[index as usize];
            let Entry::Dir { mode } = listed.entry else { continue };
            let path = self.out.join(&listed.path);
            let still_a_folder = fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_dir());
            if still_a_folder && let Err(error) = set_mode(&path, mode & 0o777 & !self.umask) {
                problems.push(format!("{}: cannot set permissions: {error}", show(Path::new(&listed.path))));
            }
        }
        problems
    }
}

fn move_into_place(staged: &Path, target: &Path, replace: bool) -> Result<()> {
    if replace {
        return fs::rename(staged, target).context("cannot replace the old copy");
    }
    match renameat_with(CWD, staged, CWD, target, RenameFlags::NOREPLACE) {
        Err(Errno::EXIST) => Err(anyhow!("a file with this name is already there")),
        Err(Errno::INVAL | Errno::NOTSUP | Errno::NOSYS) => {
            if fs::symlink_metadata(target).is_ok() {
                bail!("a file with this name is already there");
            }
            fs::rename(staged, target).context("cannot move it into place")
        }
        moved => moved.context("cannot move it into place"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::{append_link, header};
    use crate::offer::{Offer, Standing, compare};
    use crate::verify;
    use std::ffi::OsStr;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use tar::Builder;
    use tempfile::{TempDir, tempdir};

    const LIMIT: u64 = 1 << 20;

    fn sample() -> (TempDir, Offer) {
        let dir = tempdir().unwrap();
        let root = dir.path().join("d");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("a"), "alpha").unwrap();
        fs::write(root.join("sub/b"), "beta").unwrap();
        symlink("a", root.join("z")).unwrap();
        fs::set_permissions(root.join("a"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(root.join("sub"), fs::Permissions::from_mode(0o500)).unwrap();
        let offer = Offer::build(&[root]).unwrap();
        (dir, offer)
    }

    fn everything(offer: &Offer) -> Picks {
        (0..offer.list.entries.len() as u32).collect()
    }

    fn inbox(out: &Path, offer: &Offer, want: Picks, replace: Picks) -> Inbox {
        Inbox::new(out, offer.list.clone(), want, replace, LIMIT)
    }

    fn entries_in(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> =
            fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    fn payload(build: impl FnOnce(&mut Builder<Vec<u8>>)) -> Vec<u8> {
        let mut builder = Builder::new(Vec::new());
        build(&mut builder);
        protocol::wrap(&builder.into_inner().unwrap(), 1, true).unwrap()
    }

    fn holding(name: &str, data: &[u8]) -> Vec<u8> {
        payload(|builder| {
            let mut head = header(EntryType::Regular, data.len() as u64, 0o644);
            head.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            head.set_cksum();
            builder.append(&head, data).unwrap();
        })
    }

    #[test]
    fn a_folder_saved_in_several_batches_equals_the_source() {
        let (dir, offer) = sample();
        let out = tempdir().unwrap();
        let mut inbox = inbox(out.path(), &offer, everything(&offer), Picks::new());
        for index in everything(&offer) {
            let picks = Picks::from([index]);
            let saved = inbox.save(&offer.pack(&picks).unwrap().payload).unwrap();
            assert_eq!((saved.saved, saved.problems), (picks, vec![]));
        }
        assert_eq!(inbox.finish(), Vec::<String>::new());
        let report = verify::verify(&dir.path().join("d"), &out.path().join("d")).unwrap();
        assert!(report.ok, "{}", report.render());
        assert_eq!(mode_of(&fs::metadata(out.path().join("d/sub")).unwrap()), 0o500);
        assert_eq!(entries_in(out.path()), ["d"]);
        assert!(compare(&offer.list, out.path()).iter().all(|&standing| standing == Standing::Same));
    }

    #[test]
    fn a_batch_with_anything_not_chosen_writes_nothing() {
        let (_dir, offer) = sample();
        let chosen = Picks::from([1]);
        let link = |name: &'static str, target: &'static str| {
            payload(move |builder| append_link(builder, Path::new(name), OsStr::new(target)).unwrap())
        };
        for (bad, reason) in [
            (offer.pack(&everything(&offer)).unwrap().payload, "not chosen"),
            (holding("d/sub/b", b"beta"), "not chosen"),
            (holding("../d/a", b"alpha"), "outside the output folder"),
            (holding("elsewhere", b"alpha"), "not chosen"),
            (holding("d/a", b"longer than listed"), "not as listed"),
            (link("d/a", "/etc/passwd"), "not as listed"),
        ] {
            let out = tempdir().unwrap();
            let error = inbox(out.path(), &offer, chosen.clone(), Picks::new()).save(&bad).unwrap_err();
            assert!(error.to_string().contains(reason), "{reason:?} not in {error:#}");
            assert!(entries_in(out.path()).is_empty(), "{reason}: something was written");
        }
    }

    #[test]
    fn a_link_that_differs_from_the_list_is_refused() {
        let (_dir, offer) = sample();
        let out = tempdir().unwrap();
        let bad = payload(|builder| append_link(builder, Path::new("d/z"), OsStr::new("/etc/passwd")).unwrap());
        let error = inbox(out.path(), &offer, everything(&offer), Picks::new()).save(&bad).unwrap_err();
        assert!(error.to_string().contains("not as listed"), "{error:#}");
        assert!(entries_in(out.path()).is_empty());
    }

    #[test]
    fn an_entry_that_comes_twice_is_refused() {
        let (_dir, offer) = sample();
        let out = tempdir().unwrap();
        let bad = payload(|builder| {
            for _ in 0..2 {
                builder.append_data(&mut header(EntryType::Directory, 0, 0o755), "d", io::empty()).unwrap();
            }
        });
        let error = inbox(out.path(), &offer, everything(&offer), Picks::new()).save(&bad).unwrap_err();
        assert!(error.to_string().contains("twice"), "{error:#}");
    }

    #[test]
    fn a_file_with_wrong_content_is_not_saved_and_the_others_are() {
        let (_dir, offer) = sample();
        let out = tempdir().unwrap();
        let mixed = payload(|builder| {
            for (name, data) in [("d/a", b"ALPHA".as_slice()), ("d/sub/b", b"beta")] {
                builder.append_data(&mut header(EntryType::Regular, data.len() as u64, 0o644), name, data).unwrap();
            }
        });
        let result = inbox(out.path(), &offer, everything(&offer), Picks::new()).save(&mixed).unwrap();
        assert_eq!(result.saved, Picks::from([3]));
        assert!(result.problems[0].contains("SHA-256"), "{:?}", result.problems);
        assert!(!out.path().join("d/a").exists());
        assert_eq!(fs::read(out.path().join("d/sub/b")).unwrap(), b"beta");
    }

    #[test]
    fn only_a_ticked_file_is_replaced() {
        let (_dir, offer) = sample();
        let batch = offer.pack(&Picks::from([1])).unwrap().payload;
        let out = tempdir().unwrap();
        fs::create_dir(out.path().join("d")).unwrap();
        let old = out.path().join("d/a");
        fs::write(&old, "mine").unwrap();
        let kept = inbox(out.path(), &offer, everything(&offer), Picks::new()).save(&batch).unwrap();
        assert!(kept.saved.is_empty() && kept.problems[0].contains("already there"), "{kept:?}");
        assert_eq!(fs::read(&old).unwrap(), b"mine");
        let replaced = inbox(out.path(), &offer, everything(&offer), Picks::from([1])).save(&batch).unwrap();
        assert_eq!(replaced.saved, Picks::from([1]));
        assert_eq!(fs::read(&old).unwrap(), b"alpha");
    }

    #[test]
    fn nothing_is_written_through_a_link() {
        let (_dir, offer) = sample();
        let (out, outside) = (tempdir().unwrap(), tempdir().unwrap());
        fs::write(outside.path().join("a"), "mine").unwrap();
        symlink(outside.path(), out.path().join("d")).unwrap();
        let all = everything(&offer);
        let result = inbox(out.path(), &offer, all.clone(), all.clone()).save(&offer.pack(&all).unwrap().payload).unwrap();
        assert!(result.saved.is_empty(), "{result:?}");
        assert_eq!(fs::read(outside.path().join("a")).unwrap(), b"mine");
        assert_eq!(entries_in(outside.path()), ["a"]);
    }

    #[test]
    fn a_ticked_link_is_replaced_and_its_target_is_not() {
        let (_dir, offer) = sample();
        let (out, outside) = (tempdir().unwrap(), tempdir().unwrap());
        let target = outside.path().join("precious");
        fs::write(&target, "mine").unwrap();
        fs::create_dir(out.path().join("d")).unwrap();
        symlink(&target, out.path().join("d/a")).unwrap();
        let one = Picks::from([1]);
        inbox(out.path(), &offer, one.clone(), one.clone()).save(&offer.pack(&one).unwrap().payload).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"mine");
        assert!(fs::symlink_metadata(out.path().join("d/a")).unwrap().is_file());
    }
}
