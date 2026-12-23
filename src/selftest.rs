use anyhow::{Result, anyhow, bail};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::recv::{self, Ended, RecvStats};
use crate::send::{self, Prepared, SendOpts, Tick, human_bytes};
use crate::source::{self, SourceSpec};
use crate::{bundle, protocol, render, verify};

pub struct SelfTestOpts {
    pub send: SendOpts,
    pub source: Option<SourceSpec>,
    pub timeout: Option<f64>,
    pub keep: Option<PathBuf>,
    pub json: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SelfTestResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub roots: Vec<String>,
    pub entries: u64,
    pub bytes: u64,
    pub payload_bytes: u64,
    pub source: String,
    pub qr_version: u8,
    pub ec: String,
    pub bytes_per_frame: usize,
    pub fps: f64,
    pub frames_shown: u64,
    pub frames_needed: u64,
    #[serde(flatten)]
    pub stats: RecvStats,
    pub seconds: f64,
    pub kb_per_s: f64,
    pub identical: usize,
    pub differences: Vec<String>,
    #[serde(skip)]
    pub exit_code: u8,
}

impl SelfTestResult {
    pub fn render(&self) -> String {
        let s = &self.stats;
        let names = bundle::printable(&self.roots.join(", "));
        let what = format!("{names}: {} entries, {}", self.entries, human_bytes(self.bytes));
        let mut out = match &self.error {
            None => format!("self-test PASS  {what}, read back identical\n"),
            Some(error) => format!("self-test FAILED  {error}\n  sent   {what}\n"),
        };
        for line in &self.differences {
            out.push_str(&format!("  {}\n", bundle::printable(line)));
        }
        out.push_str(&format!(
            "  shown  v{}-{}, {} B/frame at {} fps ({:.1} KB/s on screen); {} frames, {} needed\n",
            self.qr_version,
            self.ec,
            self.bytes_per_frame,
            self.fps,
            self.bytes_per_frame as f64 * self.fps / 1024.0,
            self.frames_shown,
            self.frames_needed,
        ));
        out.push_str(&format!(
            "  read   {}: {} pictures, {} with a valid frame, {} of {} packets\n",
            self.source, s.frames_seen, s.frames_decoded, s.packets_unique, self.frames_needed
        ));
        if self.error.is_none() {
            out.push_str(&format!("  speed  {:.1} s, {:.1} KB/s\n", self.seconds, self.kb_per_s));
        }
        if let Some(hint) = self.hint() {
            out.push_str(&format!("  hint   {hint}\n"));
        }
        out
    }

    fn hint(&self) -> Option<&'static str> {
        if self.error.is_none() || !self.differences.is_empty() || self.exit_code == 1 {
            return None;
        }
        let s = &self.stats;
        Some(if s.frames_seen == 0 {
            "the source delivered no pictures"
        } else if s.frames_decoded == 0 {
            "no code was read. Keep this terminal fully visible on the captured screen for the whole \
             test; the default is the main display, `--source camera:N` picks another \
             (`qrx recv --list-cameras`). A larger font or a lower --qr-version also helps"
        } else {
            "codes were read, but not enough of them before the test ended. Lower --fps or raise --timeout"
        })
    }
}

fn compare(payload: &[u8], inputs: &[PathBuf], out: &Path) -> Result<(usize, Vec<String>)> {
    let (_, tar) = protocol::unwrap(payload, protocol::MAX_BUNDLE_BYTES)?;
    let roots = bundle::unpack_into(&tar, out, true)?;
    if roots.len() != inputs.len() {
        bail!("sent {} top-level entries, read back {}", inputs.len(), roots.len());
    }
    let mut identical = 0;
    let mut differences = Vec::new();
    for (input, root) in inputs.iter().zip(&roots) {
        let report = verify::verify(input, &out.join(root))?;
        identical += report.identical;
        let name = |path: &str| if path.is_empty() { root.clone() } else { format!("{root}/{path}") };
        differences.extend(report.missing.iter().map(|p| format!("missing  {}", name(p))));
        differences.extend(report.extra.iter().map(|p| format!("extra    {}", name(p))));
        differences.extend(report.changed.iter().map(|c| format!("changed  {} ({})", name(&c.path), c.reason)));
        if !report.ok && differences.is_empty() {
            differences.push(format!("changed  {root}"));
        }
    }
    Ok((identical, differences))
}

fn default_timeout(opts: &SendOpts, prepared: &Prepared, version: u8) -> Result<f64> {
    let symbol = send::symbol_size_for(version, opts.ec)? as f64;
    let needed = (prepared.payload.len() as f64 / symbol).ceil().max(1.0);
    Ok(30.0 + 4.0 * needed / opts.fps)
}

pub fn run(opts: &SelfTestOpts) -> Result<SelfTestResult> {
    let send_opts = &opts.send;
    if send_opts.fps.is_nan() || send_opts.fps <= 0.0 || send_opts.fps > 240.0 {
        bail!("--fps must be between 0 and 240");
    }
    if send_opts.inputs.iter().any(|p| p.as_os_str() == "-") {
        bail!("selftest compares with files on disk; give it files or folders, not stdin");
    }
    let (version, _, _) = send::live_version(send_opts)?;
    let prepared = send::prepare(send_opts)?;
    let timeout = match opts.timeout {
        Some(secs) if secs.is_nan() || secs <= 0.0 => bail!("--timeout must be above 0"),
        Some(secs) => secs,
        None => default_timeout(send_opts, &prepared, version)?,
    };

    let spec = match &opts.source {
        Some(spec) => spec.clone(),
        None => SourceSpec::Camera(source::camera::screen()?),
    };
    if let SourceSpec::Camera(index) = &spec
        && !opts.json
    {
        eprintln!("opening capture device {index}; if macOS asks for screen recording or camera access, allow it");
    }
    let mut frames = source::open(&spec)?;
    let label = frames.label();

    let seen = Arc::new(Mutex::new(RecvStats::default()));
    let stop = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let deadline = Instant::now() + Duration::from_secs_f64(timeout);
    let reader = {
        let (seen, stop, finished) = (seen.clone(), stop.clone(), finished.clone());
        std::thread::spawn(move || {
            let result = recv::collect(frames.as_mut(), Some(deadline), protocol::MAX_BUNDLE_BYTES, &mut |stats| {
                *seen.lock().unwrap() = stats.clone();
                !stop.load(Ordering::SeqCst)
            });
            finished.store(true, Ordering::SeqCst);
            result
        })
    };

    let shown = send::live_loop(send_opts, &prepared, &mut |_| {
        let stats = seen.lock().unwrap().clone();
        let note = if stats.packets_needed == 0 {
            format!("reading: no code yet in {} pictures", stats.frames_seen)
        } else {
            format!("read {}/{} packets", stats.packets_unique, stats.packets_needed)
        };
        let overdue = Instant::now() >= deadline + Duration::from_secs(1);
        Tick { stop: overdue || finished.load(Ordering::SeqCst), note: Some(note) }
    });
    let overdue = Instant::now() >= deadline;

    stop.store(true, Ordering::SeqCst);
    let waiting = Instant::now();
    while !finished.load(Ordering::SeqCst) && waiting.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(20));
    }
    if !finished.load(Ordering::SeqCst) {
        source::stop_all();
    }
    let collected = reader.join().map_err(|_| anyhow!("the reader stopped unexpectedly"))?;
    let shown = shown?;
    let collected = collected?;

    let stats = collected.stats;
    let mut result = SelfTestResult {
        ok: false,
        error: None,
        roots: prepared.roots.clone(),
        entries: prepared.entries,
        bytes: prepared.bundle_bytes,
        payload_bytes: prepared.payload.len() as u64,
        source: label,
        qr_version: shown.version,
        ec: render::ec_name(send_opts.ec).to_string(),
        bytes_per_frame: shown.symbol_size,
        fps: send_opts.fps,
        frames_shown: shown.frames_shown,
        frames_needed: shown.frames_needed,
        seconds: collected.seconds,
        kb_per_s: 0.0,
        identical: 0,
        differences: Vec::new(),
        exit_code: 2,
        stats,
    };
    let progress = format!("{} of {} packets", result.stats.packets_unique, result.frames_needed);
    let payload = match collected.ended {
        Ended::Complete(payload) => payload,
        Ended::Timeout => {
            result.error = Some(format!("timeout after {timeout:.0} s with {progress}"));
            result.exit_code = 3;
            return Ok(result);
        }
        Ended::Stopped if overdue && !shown.quit => {
            result.error = Some(format!("timeout after {timeout:.0} s with {progress}"));
            result.exit_code = 3;
            return Ok(result);
        }
        Ended::SourceEnded => {
            result.error = Some(format!("incomplete: source ended with {progress}"));
            return Ok(result);
        }
        Ended::Stopped => {
            result.error = Some(format!("stopped with {progress}"));
            return Ok(result);
        }
    };
    if result.seconds > 0.0 {
        result.kb_per_s = payload.len() as f64 / 1024.0 / result.seconds;
    }

    let (out, temporary) = match &opts.keep {
        Some(dir) => (dir.clone(), false),
        None => {
            let name = format!("qrx-selftest-{}-{:08x}", std::process::id(), rand::random::<u32>());
            (std::env::temp_dir().join(name), true)
        }
    };
    let compared = compare(&payload, &send_opts.inputs, &out);
    if temporary {
        let _ = std::fs::remove_dir_all(&out);
    }
    match compared {
        Ok((identical, differences)) => {
            result.identical = identical;
            result.ok = differences.is_empty();
            result.exit_code = if result.ok { 0 } else { 1 };
            if !result.ok {
                result.error = Some(format!("{} entries differ from what was sent", differences.len()));
            }
            result.differences = differences;
        }
        Err(e) => {
            result.error = Some(format!("{e:#}"));
            result.exit_code = 1;
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrcode::EcLevel;
    use std::fs;
    use tempfile::tempdir;

    fn result(error: Option<&str>, stats: RecvStats, exit_code: u8) -> SelfTestResult {
        SelfTestResult {
            ok: error.is_none(),
            error: error.map(str::to_string),
            roots: vec!["docs".to_string()],
            entries: 7,
            bytes: 37_888,
            payload_bytes: 9_900,
            source: "camera:6 (3456x2234)".to_string(),
            qr_version: 6,
            ec: "L".to_string(),
            bytes_per_frame: 104,
            fps: 8.0,
            frames_shown: 130,
            frames_needed: 96,
            stats,
            seconds: if error.is_none() { 12.5 } else { 0.0 },
            kb_per_s: if error.is_none() { 0.8 } else { 0.0 },
            identical: 6,
            differences: vec![],
            exit_code,
        }
    }

    #[test]
    fn report_reads_well() {
        let stats = RecvStats {
            frames_seen: 400,
            frames_decoded: 380,
            codes_rejected: 0,
            packets_unique: 96,
            packets_needed: 96,
            refused: None,
        };
        let text = result(None, stats, 0).render();
        assert!(text.starts_with("self-test PASS  docs: 7 entries, 37.0 KB, read back identical\n"), "{text}");
        assert!(text.contains("shown  v6-L, 104 B/frame at 8 fps (0.8 KB/s on screen); 130 frames, 96 needed"), "{text}");
        assert!(text.contains("read   camera:6 (3456x2234): 400 pictures, 380 with a valid frame, 96 of 96 packets"));
        assert!(text.contains("speed  12.5 s, 0.8 KB/s"), "{text}");
        assert!(!text.contains("hint"), "{text}");
    }

    #[test]
    fn failure_gets_a_fitting_hint() {
        let blind = RecvStats { frames_seen: 900, ..Default::default() };
        let text = result(Some("timeout after 78 s with 0 of 96 packets"), blind, 3).render();
        assert!(text.starts_with("self-test FAILED  timeout after 78 s with 0 of 96 packets\n"), "{text}");
        assert!(text.contains("no code was read"), "{text}");

        let slow = RecvStats { frames_seen: 900, frames_decoded: 40, packets_unique: 30, packets_needed: 96, ..Default::default() };
        let text = result(Some("timeout"), slow, 3).render();
        assert!(text.contains("not enough of them") && !text.contains("speed"), "{text}");

        let nothing = RecvStats::default();
        assert!(result(Some("timeout"), nothing, 3).render().contains("delivered no pictures"));

        let mut differs = result(Some("1 entries differ from what was sent"), RecvStats::default(), 1);
        differs.differences = vec!["changed  docs/notes.txt (content)".to_string()];
        let text = differs.render();
        assert!(text.contains("  changed  docs/notes.txt (content)\n") && !text.contains("hint"), "{text}");
    }

    #[test]
    fn compare_checks_every_root_against_its_input() {
        let dir = tempdir().unwrap();
        let folder = dir.path().join("tree");
        fs::create_dir_all(folder.join(".hidden")).unwrap();
        fs::write(folder.join("a.txt"), "alpha").unwrap();
        fs::write(folder.join(".hidden/b"), "beta").unwrap();
        let file = dir.path().join("single.bin");
        fs::write(&file, [1u8, 2, 3]).unwrap();
        let inputs = vec![folder.clone(), file.clone()];

        let packed = bundle::pack(&inputs).unwrap();
        let payload = protocol::wrap(&packed.tar, packed.entries, true).unwrap();
        let (identical, differences) = compare(&payload, &inputs, &dir.path().join("out1")).unwrap();
        assert_eq!(differences, Vec::<String>::new());
        assert!(identical >= 4, "{identical}");

        fs::write(folder.join("a.txt"), "ALPHA").unwrap();
        fs::write(&file, [9u8]).unwrap();
        let (_, differences) = compare(&payload, &inputs, &dir.path().join("out2")).unwrap();
        assert!(differences.iter().any(|d| d.starts_with("changed  tree/a.txt")), "{differences:?}");
        assert!(differences.iter().any(|d| d.starts_with("changed  single.bin")), "{differences:?}");
    }

    #[test]
    fn stdin_and_bad_numbers_are_refused() {
        let send = |inputs: Vec<PathBuf>, fps: f64| SendOpts {
            inputs,
            stdin_name: "stdin.bin".to_string(),
            fps,
            qr_version: None,
            ec: EcLevel::L,
            compress: true,
            frames_out: None,
            overhead: 1.3,
            px: 4,
            max_frames: None,
        };
        let opts = |send| SelfTestOpts { send, source: None, timeout: None, keep: None, json: true };
        let err = run(&opts(send(vec![PathBuf::from("-")], 10.0))).unwrap_err().to_string();
        assert!(err.contains("not stdin"), "{err}");
        let err = run(&opts(send(vec![PathBuf::from("x")], 0.0))).unwrap_err().to_string();
        assert!(err.contains("--fps"), "{err}");
    }
}
