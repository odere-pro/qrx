use std::fs::{self, File, OpenOptions};
use std::io::{LineWriter, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Value, json};

use crate::decode::Reading;
use crate::log::Log;

const SAMPLE_EVERY: Duration = Duration::from_secs(2);
pub const LAYER_NAMES: [&str; 4] = ["gray", "red", "green", "blue"];

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub pictures: u64,
    pub size: (u32, u32),
    pub decode_ms: u64,
    pub codes: u64,
    pub found: [u64; 4],
    pub read: [u64; 4],
}

#[derive(Debug, Default)]
pub struct Journal {
    out: Option<LineWriter<File>>,
    path: Option<PathBuf>,
    told: u64,
    next_sample: Duration,
    counts: Counts,
}

impl Journal {
    pub fn open(dir: &Path) -> std::io::Result<Journal> {
        fs::create_dir_all(dir)?;
        let unix = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
        let path = dir.join(format!("qrx-{unix}-{}.jsonl", std::process::id()));
        let out = OpenOptions::new().append(true).create_new(true).mode(0o600).open(&path)?;
        Ok(Journal { out: Some(LineWriter::new(out)), path: Some(path), ..Journal::default() })
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref().filter(|_| self.out.is_some())
    }

    pub fn counts(&self) -> Counts {
        self.counts
    }

    pub fn note(&mut self, at: Duration, kind: &str, data: Value) {
        let Some(out) = &mut self.out else { return };
        let mut line = json!({ "at": (at.as_secs_f64() * 1000.0).round() / 1000.0, "kind": kind });
        if let (Some(line), Value::Object(data)) = (line.as_object_mut(), data) {
            line.extend(data);
        }
        if writeln!(out, "{line}").is_err() {
            self.out = None;
        }
    }

    pub fn picture(&mut self, reading: &Reading) {
        let counts = &mut self.counts;
        counts.pictures += 1;
        counts.size = reading.size;
        counts.decode_ms += u64::from(reading.millis);
        counts.codes += reading.codes.len() as u64;
        for layer in 0..LAYER_NAMES.len() {
            counts.found[layer] += u64::from(reading.found[layer]);
            counts.read[layer] += u64::from(reading.read[layer]);
        }
    }

    pub fn tell(&mut self, log: &Log) {
        let new = log.told() - self.told;
        self.told = log.told();
        let entries: Vec<_> = log.last(new as usize).cloned().collect();
        for entry in entries {
            self.note(entry.at, "log", json!({ "mark": format!("{:?}", entry.mark), "text": entry.text }));
        }
    }

    pub fn is_due(&mut self, now: Duration) -> bool {
        if self.out.is_none() || now < self.next_sample {
            return false;
        }
        self.next_sample = now + SAMPLE_EVERY;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::Mark;
    use std::os::unix::fs::PermissionsExt;

    fn lines(journal: &Journal) -> Vec<Value> {
        let text = fs::read_to_string(journal.path().unwrap()).unwrap();
        text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    #[test]
    fn each_note_is_one_line_that_a_program_can_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(&dir.path().join("deep/logs")).unwrap();
        let mut log = Log::default();
        log.tell(Duration::from_millis(1500), Mark::Good, "connected");
        journal.tell(&log);
        journal.tell(&log);
        log.tell(Duration::from_secs(2), Mark::Bad, "connection lost, trying again");
        journal.tell(&log);
        journal.note(Duration::from_millis(2345), "sample", json!({ "fps": 12.5, "colour": true }));
        let written = lines(&journal);
        assert_eq!(written.len(), 3, "an entry is written one time");
        assert_eq!(written[0], json!({ "at": 1.5, "kind": "log", "mark": "Good", "text": "connected" }));
        assert_eq!(written[1]["text"], "connection lost, trying again");
        assert_eq!(written[2], json!({ "at": 2.345, "kind": "sample", "fps": 12.5, "colour": true }));
        let file = journal.path().unwrap();
        assert!(file.file_name().unwrap().to_string_lossy().starts_with("qrx-") && file.extension().unwrap() == "jsonl");
        assert_eq!(fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o600, "only the owner reads the file names");
    }

    #[test]
    fn the_codes_of_each_colour_layer_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(dir.path()).unwrap();
        let reading = Reading { codes: vec![vec![1], vec![2]], found: [3, 3, 3, 2], read: [1, 0, 2, 0], size: (1920, 1080), millis: 7, ..Reading::default() };
        journal.picture(&reading);
        journal.picture(&reading);
        let expected = Counts { pictures: 2, size: (1920, 1080), decode_ms: 14, codes: 4, found: [6, 6, 6, 4], read: [2, 0, 4, 0] };
        assert_eq!(journal.counts(), expected);
        assert_eq!(json!(expected)["read"], json!([2, 0, 4, 0]));
    }

    #[test]
    fn a_sample_is_due_every_two_seconds_and_no_file_means_no_work() {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(dir.path()).unwrap();
        let due: Vec<bool> = [0, 500, 1999, 2000, 2100, 4000].iter().map(|&at| journal.is_due(Duration::from_millis(at))).collect();
        assert_eq!(due, [true, false, false, true, false, true]);
        let mut none = Journal::default();
        assert!(!none.is_due(Duration::from_secs(9)) && none.path().is_none());
        none.note(Duration::ZERO, "start", json!({}));
        assert!(Journal::open(Path::new("/dev/null/logs")).is_err());
    }
}
