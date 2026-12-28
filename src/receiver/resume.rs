use anyhow::{Context, Result, bail};
use rustix::fs::{FlockOperation, OFlags, flock};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::protocol::OTI_LEN;

const LENGTH_BYTES: usize = 2;
const PRIVATE: u32 = 0o600;

pub struct PacketFile {
    file: File,
    path: PathBuf,
    record_len: usize,
    used: u64,
    max_bytes: u64,
    created: bool,
    made_folders: Vec<PathBuf>,
}

pub fn file_name(transfer_id: u32, oti: &[u8; OTI_LEN]) -> String {
    format!(".qrx-resume-{transfer_id:08x}-{}", hex::encode(oti))
}

fn options() -> OpenOptions {
    let mut options = OpenOptions::new();
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    options.read(true).write(true).mode(PRIVATE).custom_flags(flags.bits() as i32);
    options
}

fn check_private(file: &File) -> Result<()> {
    let meta = file.metadata()?;
    if !meta.is_file() {
        bail!("it is not a plain file");
    }
    if meta.nlink() != 1 {
        bail!("it has more than one name");
    }
    if meta.mode() & 0o077 != 0 {
        bail!("other users can open it");
    }
    if flock(file, FlockOperation::NonBlockingLockExclusive).is_err() {
        bail!("another receiver is using it");
    }
    Ok(())
}

impl PacketFile {
    fn adopt(file: File, path: PathBuf, frame_len: usize, max_frames: u64, created: bool) -> Result<Self> {
        check_private(&file)?;
        let record_len = LENGTH_BYTES + frame_len;
        let max_bytes = max_frames.saturating_mul(record_len as u64);
        Ok(PacketFile { file, path, record_len, used: 0, max_bytes, created, made_folders: Vec::new() })
    }

    pub fn open(path: &Path, frame_len: usize, max_frames: u64) -> Result<Option<Self>> {
        let failed = || format!("cannot use the kept packets in {}", path.display());
        match options().open(path) {
            Ok(file) => Self::adopt(file, path.to_path_buf(), frame_len, max_frames, false).map(Some).with_context(failed),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).with_context(failed),
        }
    }

    pub fn create(path: &Path, frame_len: usize, max_frames: u64) -> Result<Self> {
        let failed = || format!("cannot keep packets in {}", path.display());
        let folder = path.parent().unwrap_or(Path::new("."));
        let missing: Vec<PathBuf> = folder
            .ancestors()
            .take_while(|folder| !folder.as_os_str().is_empty() && fs::symlink_metadata(folder).is_err())
            .map(Path::to_path_buf)
            .collect();
        fs::create_dir_all(folder).with_context(failed)?;
        let file = options().create_new(true).open(path).with_context(failed)?;
        let mut kept = Self::adopt(file, path.to_path_buf(), frame_len, max_frames, true).with_context(failed)?;
        kept.made_folders = missing;
        Ok(kept)
    }

    pub fn read_frames(&mut self, each: &mut dyn FnMut(&[u8])) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(0))?;
        let mut reader = BufReader::new(&self.file);
        let mut record = vec![0u8; self.record_len];
        self.used = 0;
        while self.used + self.record_len as u64 <= self.max_bytes {
            match reader.read_exact(&mut record) {
                Err(error) if error.kind() == ErrorKind::UnexpectedEof => break,
                other => other?,
            }
            let (length, frame) = record.split_at(LENGTH_BYTES);
            if u16::from_be_bytes([length[0], length[1]]) as usize != frame.len() {
                break;
            }
            each(frame);
            self.used += self.record_len as u64;
        }
        self.file.set_len(self.used)
    }

    pub fn append(&mut self, frame: &[u8]) -> io::Result<()> {
        let mut record = Vec::with_capacity(self.record_len);
        record.extend_from_slice(&(frame.len() as u16).to_be_bytes());
        record.extend_from_slice(frame);
        if record.len() != self.record_len || self.used + self.record_len as u64 > self.max_bytes {
            return Ok(());
        }
        self.file.seek(SeekFrom::Start(self.used))?;
        if let Err(error) = self.file.write_all(&record) {
            let _ = self.file.set_len(self.used);
            return Err(error);
        }
        self.used += self.record_len as u64;
        Ok(())
    }

    pub fn starts_with(&mut self, first: u8) -> bool {
        let mut start = [0u8; LENGTH_BYTES + 1];
        let read = self.file.seek(SeekFrom::Start(0)).and_then(|_| self.file.read_exact(&mut start));
        read.is_ok() && start[LENGTH_BYTES] == first
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_new(&self) -> bool {
        self.created
    }

    pub fn remove(self) -> io::Result<()> {
        let ours = self.file.metadata()?;
        let there = fs::symlink_metadata(&self.path)?;
        if (ours.dev(), ours.ino()) == (there.dev(), there.ino()) {
            fs::remove_file(&self.path)?;
        }
        for folder in &self.made_folders {
            let _ = fs::remove_dir(folder);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::tempdir;

    const FRAME: usize = 10;

    fn frame(n: u8) -> Vec<u8> {
        vec![n; FRAME]
    }

    fn frames(path: &Path) -> Vec<Vec<u8>> {
        let mut found = Vec::new();
        PacketFile::open(path, FRAME, 100).unwrap().unwrap().read_frames(&mut |frame| found.push(frame.to_vec())).unwrap();
        found
    }

    fn filled(path: &Path, count: u8) {
        let mut kept = PacketFile::create(path, FRAME, 100).unwrap();
        (0..count).for_each(|n| kept.append(&frame(n)).unwrap());
    }

    #[test]
    fn frames_come_back_and_the_file_is_private() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("new/folder/kept");
        assert!(PacketFile::open(&path, FRAME, 100).unwrap().is_none());
        filled(&path, 3);
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(frames(&path), [frame(0), frame(1), frame(2)]);
    }

    #[test]
    fn a_cut_off_record_is_dropped_and_writing_goes_on() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("kept");
        filled(&path, 3);
        let whole = fs::read(&path).unwrap();
        fs::write(&path, &whole[..whole.len() - 4]).unwrap();
        let mut kept = PacketFile::open(&path, FRAME, 100).unwrap().unwrap();
        let mut count = 0;
        kept.read_frames(&mut |_| count += 1).unwrap();
        assert_eq!(count, 2);
        kept.append(&frame(9)).unwrap();
        drop(kept);
        assert_eq!(frames(&path), [frame(0), frame(1), frame(9)]);
    }

    #[test]
    fn a_wrong_length_ends_the_reading() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("kept");
        filled(&path, 3);
        let mut bytes = fs::read(&path).unwrap();
        bytes[LENGTH_BYTES + FRAME] = 0xFF;
        fs::write(&path, bytes).unwrap();
        assert_eq!(frames(&path), [frame(0)]);
        fs::write(&path, b"").unwrap();
        assert!(frames(&path).is_empty());
    }

    #[test]
    fn the_size_is_bounded_both_ways() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("kept");
        filled(&path, 5);
        let mut kept = PacketFile::open(&path, FRAME, 3).unwrap().unwrap();
        let mut count = 0;
        kept.read_frames(&mut |_| count += 1).unwrap();
        kept.append(&frame(7)).unwrap();
        assert_eq!(count, 3);
        assert_eq!(fs::metadata(&path).unwrap().len(), 3 * (LENGTH_BYTES + FRAME) as u64);
    }

    #[test]
    fn links_and_shared_files_are_refused() {
        let dir = tempdir().unwrap();
        let private = |name: &str| {
            let path = dir.path().join(name);
            fs::write(&path, "precious").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            path
        };
        let (victim, other_victim) = (private("victim"), private("other-victim"));
        let (soft, hard, open) = (dir.path().join("soft"), dir.path().join("hard"), dir.path().join("open"));
        std::os::unix::fs::symlink(&victim, &soft).unwrap();
        fs::hard_link(&other_victim, &hard).unwrap();
        fs::write(&open, "").unwrap();
        fs::set_permissions(&open, fs::Permissions::from_mode(0o644)).unwrap();
        for path in [&soft, &hard, &open] {
            assert!(PacketFile::open(path, FRAME, 100).is_err(), "{}", path.display());
            assert!(PacketFile::create(path, FRAME, 100).is_err(), "{}", path.display());
        }
        for path in [&victim, &other_victim] {
            assert_eq!(fs::read_to_string(path).unwrap(), "precious");
        }
    }

    #[test]
    fn one_receiver_at_a_time() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("kept");
        let first = PacketFile::create(&path, FRAME, 100).unwrap();
        assert!(PacketFile::open(&path, FRAME, 100).is_err());
        drop(first);
        assert!(PacketFile::open(&path, FRAME, 100).unwrap().is_some());
    }

    #[test]
    fn removal_takes_its_own_file_and_folders_only() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a/b/kept");
        PacketFile::create(&path, FRAME, 100).unwrap().remove().unwrap();
        assert!(!dir.path().join("a").exists());

        let kept = PacketFile::create(&path, FRAME, 100).unwrap();
        fs::remove_file(&path).unwrap();
        fs::write(&path, "received").unwrap();
        kept.remove().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "received");
    }
}
