use qrcode::EcLevel;
use qrx::decode::{QrDecoder, ZxingDecoder};
use qrx::recv::{Receiver, RecvStats};
use qrx::render::{QUIET, to_image};
use qrx::send::{FrameMaker, symbol_size_for};
use qrx::{bundle, protocol, verify};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{RngExt, SeedableRng};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn samples() -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
    assert!(dir.join("README.md").is_file(), "samples/ is missing; run `make samples` first");
    fs::create_dir_all(dir.join("project/assets/empty")).unwrap();
    dir
}

fn pack(inputs: &[PathBuf]) -> Vec<u8> {
    let bundle = bundle::pack(inputs).unwrap();
    protocol::wrap(&bundle.tar, bundle.entries, true).unwrap()
}

#[derive(Debug, Clone)]
struct Channel {
    loss: f64,
    dup: f64,
    damage: f64,
    reorder_window: usize,
    late_by: u64,
    seed: u64,
}

impl Channel {
    const CLEAN: Channel = Channel { loss: 0.0, dup: 0.0, damage: 0.0, reorder_window: 1, late_by: 0, seed: 1 };

    fn lossy(loss: f64) -> Channel {
        Channel { loss, dup: 0.1, reorder_window: 64, ..Channel::CLEAN }
    }
}

fn damage(frame: &mut Vec<u8>, rng: &mut StdRng) {
    match rng.random_range(0..5) {
        0 => {
            let bit = rng.random_range(0..frame.len() * 8);
            frame[bit / 8] ^= 1 << (bit % 8);
        }
        1 => frame.truncate(rng.random_range(0..frame.len())),
        2 => frame.extend_from_slice(&[0xAA; 7]),
        3 => rng.fill(&mut frame[..]),
        _ => {
            let start = rng.random_range(0..frame.len() - 8);
            for byte in &mut frame[start..start + 8] {
                *byte = !*byte;
            }
        }
    }
}

struct Outcome {
    payload: Vec<u8>,
    stats: RecvStats,
    sent: u64,
    damaged: u64,
}

fn run_channel(mut next_frame: impl FnMut() -> Vec<u8>, channel: &Channel, limit: u64) -> Option<Outcome> {
    let mut rng = StdRng::seed_from_u64(channel.seed);
    let mut receiver = Receiver::new();
    let (mut sent, mut damaged) = (0u64, 0u64);

    for _ in 0..channel.late_by {
        next_frame();
        sent += 1;
    }
    while sent < limit {
        let mut window: Vec<(Vec<u8>, bool)> = Vec::new();
        for _ in 0..channel.reorder_window.max(1) {
            let mut frame = next_frame();
            sent += 1;
            if rng.random_bool(channel.loss) {
                continue;
            }
            let is_damaged = rng.random_bool(channel.damage);
            if is_damaged {
                damage(&mut frame, &mut rng);
            }
            if rng.random_bool(channel.dup) {
                window.push((frame.clone(), is_damaged));
            }
            window.push((frame, is_damaged));
        }
        if channel.reorder_window > 1 {
            window.shuffle(&mut rng);
        }
        for (frame, is_damaged) in window {
            if is_damaged {
                damaged += 1;
            }
            let (valid, done) = receiver.feed_bytes(&frame);
            assert_eq!(valid, !is_damaged, "a damaged frame must be rejected and a good one accepted");
            if let Some(payload) = done {
                return Some(Outcome { payload, stats: receiver.stats, sent, damaged });
            }
        }
    }
    None
}

fn frame_budget(needed: u64, channel: &Channel) -> u64 {
    let pass_rate = (1.0 - channel.loss) * (1.0 - channel.damage);
    channel.late_by + ((needed + 20) as f64 / pass_rate * 1.35) as u64 + 200
}

fn send_and_read(payload: &[u8], version: u8, ec: EcLevel, channel: &Channel) -> Outcome {
    let mut maker = FrameMaker::with_transfer_id(payload, version, ec, channel.seed as u32 ^ 0xC0FFEE).unwrap();
    let needed = maker.frames_needed();
    let budget = frame_budget(needed, channel);
    let outcome = run_channel(|| maker.next_frame_bytes(), channel, budget)
        .unwrap_or_else(|| panic!("not recovered within {budget} frames ({needed} needed) over {channel:?}"));
    assert_eq!(outcome.payload, payload, "payload changed in transit");
    assert_eq!(outcome.stats.packets_needed, needed);
    assert_eq!(outcome.stats.codes_rejected, outcome.damaged, "every damaged frame, and only those, is rejected");
    outcome
}

fn unpack_and_compare(payload: &[u8], sources: &[PathBuf]) {
    let (meta, tar) = protocol::unwrap(payload, qrx::protocol::MAX_BUNDLE_BYTES).unwrap();
    assert_eq!(meta.size as usize, tar.len());
    let out = TempDir::new().unwrap();
    let roots = bundle::unpack(&tar, out.path()).unwrap();
    assert_eq!(roots.len(), sources.len());
    for (source, root) in sources.iter().zip(&roots) {
        assert_eq!(source.file_name().unwrap().to_string_lossy(), root.as_str());
        let report = verify::verify(source, &out.path().join(root)).unwrap();
        assert!(report.ok, "{} differs after the round trip:\n{}", source.display(), report.render());
    }
}

fn round_trip(sources: &[PathBuf], version: u8, ec: EcLevel, channel: &Channel) -> Outcome {
    let payload = pack(sources);
    let outcome = send_and_read(&payload, version, ec, channel);
    unpack_and_compare(&outcome.payload, sources);
    outcome
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut children: Vec<PathBuf> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    children.sort();
    for child in children {
        if child.is_dir() {
            files_under(&child, out);
        } else {
            out.push(child);
        }
    }
}

#[test]
fn every_sample_file_on_its_own() {
    let mut files = Vec::new();
    files_under(&samples(), &mut files);
    assert!(files.len() >= 30, "expected the full sample set, found {}", files.len());
    assert!(files.iter().any(|f| f.ends_with(".claude/settings.json")), "dot folders must be walked");
    assert!(files.iter().any(|f| f.ends_with(".env")), "dot files must be walked");
    for file in files {
        let outcome = round_trip(std::slice::from_ref(&file), 20, EcLevel::L, &Channel::CLEAN);
        let needed = outcome.stats.packets_needed;
        let repeated_heads = (outcome.sent - 1) / 64;
        assert_eq!(outcome.sent, needed + repeated_heads, "{}", file.display());
    }
}

#[test]
fn every_sample_folder_and_the_whole_tree() {
    let samples = samples();
    for folder in ["images", "pdfs", "archives", "docs", "project", "edge", "project/.claude", "project/.github"] {
        round_trip(&[samples.join(folder)], 20, EcLevel::L, &Channel::lossy(0.3));
    }
    round_trip(std::slice::from_ref(&samples), 25, EcLevel::L, &Channel::lossy(0.3));
}

#[test]
fn several_inputs_in_one_transfer() {
    let s = samples();
    round_trip(
        &[
            s.join("images/logo.png"),
            s.join("pdfs/invoice.pdf"),
            s.join("archives/release.zip"),
            s.join("docs"),
            s.join("project/.claude"),
            s.join("project/.env"),
        ],
        20,
        EcLevel::L,
        &Channel::lossy(0.2),
    );
}

#[test]
fn whole_tree_over_bad_channels() {
    let sources = [samples()];
    let payload = pack(&sources);
    let channels = [
        Channel::CLEAN,
        Channel { loss: 0.1, ..Channel::CLEAN },
        Channel::lossy(0.5),
        Channel { loss: 0.8, seed: 3, ..Channel::CLEAN },
        Channel { reorder_window: 500, dup: 0.5, seed: 4, ..Channel::CLEAN },
        Channel { damage: 0.3, seed: 5, ..Channel::CLEAN },
        Channel { loss: 0.3, dup: 0.2, damage: 0.2, reorder_window: 32, late_by: 0, seed: 6 },
        Channel { late_by: 2_000, seed: 7, ..Channel::lossy(0.2) },
    ];
    for channel in channels {
        let outcome = send_and_read(&payload, 30, EcLevel::L, &channel);
        unpack_and_compare(&outcome.payload, &sources);
        assert!(
            outcome.stats.packets_unique <= outcome.stats.packets_needed,
            "progress may not exceed what is needed"
        );
        let arrived = outcome.sent - channel.late_by;
        let ideal = outcome.stats.packets_needed as f64 / ((1.0 - channel.loss) * (1.0 - channel.damage));
        assert!(
            (arrived as f64) < ideal * 1.25 + channel.reorder_window as f64 + 60.0,
            "took {arrived} frames, ideal is {ideal:.0}, over {channel:?}"
        );
    }
}

#[test]
fn every_qr_version_and_level_through_real_qr_images() {
    let sources = [samples().join("project")];
    let payload = pack(&sources);
    let mut too_small = Vec::new();
    let mut combos = 0;
    for version in 3..=40u8 {
        for ec in [EcLevel::L, EcLevel::M, EcLevel::Q, EcLevel::H] {
            if symbol_size_for(version, ec).is_err() {
                too_small.push((version, ec));
                continue;
            }
            combos += 1;
            let mut maker = FrameMaker::with_transfer_id(&payload, version, ec, version as u32).unwrap();
            let mut receiver = Receiver::new();
            let mut recovered = None;
            for index in 0..maker.frames_needed() * 2 + 20 {
                let qr = maker.next_qr().unwrap();
                if index % 4 == 3 {
                    continue;
                }
                let image = to_image(&qr, 3, QUIET);
                let codes = ZxingDecoder.decode(&image);
                assert_eq!(codes.len(), 1, "v{version} {ec:?} frame {index} did not decode");
                if let (true, Some(done)) = receiver.feed_bytes(&codes[0]) {
                    recovered = Some(done);
                    break;
                }
            }
            let recovered = recovered.unwrap_or_else(|| panic!("v{version} {ec:?} not recovered"));
            assert_eq!(recovered, payload, "v{version} {ec:?}");
        }
    }
    assert!(combos >= 140, "only {combos} combinations ran");
    assert!(too_small.iter().all(|(v, _)| *v <= 6), "unexpectedly unusable: {too_small:?}");
    unpack_and_compare(&payload, &sources);
}

#[test]
fn payload_sizes_from_empty_to_megabytes() {
    let mut rng = StdRng::seed_from_u64(11);
    for size in [0usize, 1, 2, 100, 700, 831, 832, 833, 1663, 1664, 1665, 10_000, 100_000, 1_000_000] {
        let mut data = vec![0u8; size];
        rng.fill(&mut data[..]);
        let bundle = bundle::pack_bytes("blob.bin", &data).unwrap();
        let payload = protocol::wrap(&bundle.tar, bundle.entries, true).unwrap();
        let outcome = send_and_read(&payload, 20, EcLevel::L, &Channel { seed: size as u64 + 1, ..Channel::lossy(0.25) });

        let (_, tar) = protocol::unwrap(&outcome.payload, qrx::protocol::MAX_BUNDLE_BYTES).unwrap();
        let out = TempDir::new().unwrap();
        bundle::unpack(&tar, out.path()).unwrap();
        assert_eq!(fs::read(out.path().join("blob.bin")).unwrap(), data, "{size} bytes");
    }
}

#[test]
fn large_payload_spans_several_fountain_blocks() {
    let mut data = vec![0u8; 8 * 1024 * 1024];
    StdRng::seed_from_u64(12).fill(&mut data[..]);
    let bundle = bundle::pack_bytes("big.bin", &data).unwrap();
    let payload = protocol::wrap(&bundle.tar, bundle.entries, true).unwrap();
    assert!(payload.len() > 8 * 1024 * 1024);

    let outcome = send_and_read(&payload, 20, EcLevel::L, &Channel { reorder_window: 256, ..Channel::lossy(0.2) });
    assert!(outcome.stats.packets_needed > 8192, "should need more than one block");
    let (_, tar) = protocol::unwrap(&outcome.payload, qrx::protocol::MAX_BUNDLE_BYTES).unwrap();
    let out = TempDir::new().unwrap();
    bundle::unpack(&tar, out.path()).unwrap();
    assert!(fs::read(out.path().join("big.bin")).unwrap() == data);
}

const NAMES: &[&str] = &[
    "src", "lib", "docs", "README.md", "main.rs", "index.ts", "Makefile", "data.json", "notes.txt", "a b c.txt",
    ".env", ".gitignore", ".claude", ".github", ".config", ".hidden.d", "\u{fc}ber.md", "\u{65e5}\u{672c}\u{8a9e}.txt",
    "caf\u{e9} menu.pdf", "x", "UPPER.TXT", "trailing.dot.", "-dash", "name with  two spaces", "archive.tar.gz", "0",
];

fn random_tree(dir: &Path, rng: &mut StdRng, depth: u32) -> usize {
    fs::create_dir_all(dir).unwrap();
    let mut names: Vec<&str> = NAMES.to_vec();
    names.shuffle(rng);
    let count = rng.random_range(0..=6);
    let mut created = 0;
    for name in names.into_iter().take(count) {
        let path = dir.join(name);
        created += 1;
        match rng.random_range(0..10) {
            0..=2 if depth < 4 => created += random_tree(&path, rng, depth + 1),
            3 => fs::create_dir_all(&path).unwrap(),
            4 => fs::write(&path, b"").unwrap(),
            5 => {
                std::os::unix::fs::symlink(NAMES[rng.random_range(0..NAMES.len())], &path).unwrap();
            }
            kind => {
                let size = rng.random_range(1..20_000);
                let mut data = vec![0u8; size];
                if kind % 2 == 0 {
                    rng.fill(&mut data[..]);
                } else {
                    for (i, byte) in data.iter_mut().enumerate() {
                        *byte = b"the quick brown fox \n"[i % 21];
                    }
                }
                fs::write(&path, data).unwrap();
                if rng.random_bool(0.2) {
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
                }
            }
        }
    }
    created
}

#[test]
fn random_folder_trees() {
    let mut total_entries = 0;
    for seed in 0..40u64 {
        let mut rng = StdRng::seed_from_u64(seed);
        let work = TempDir::new().unwrap();
        let root = work.path().join(if seed % 3 == 0 { ".dot-root" } else { "tree" });
        total_entries += random_tree(&root, &mut rng, 0);

        let version = rng.random_range(5..=40u8);
        let channel = Channel {
            loss: rng.random_range(0.0..0.6),
            dup: rng.random_range(0.0..0.3),
            damage: rng.random_range(0.0..0.2),
            reorder_window: rng.random_range(1..100),
            late_by: rng.random_range(0..50),
            seed,
        };
        round_trip(&[root], version, EcLevel::L, &channel);
    }
    assert!(total_entries > 200, "trees were too small to mean much: {total_entries} entries");
}

#[test]
fn frames_of_another_transfer_mixed_in() {
    let s = samples();
    let ours = pack(&[s.join("docs")]);
    let theirs = pack(&[s.join("images")]);
    let mut a = FrameMaker::with_transfer_id(&ours, 20, EcLevel::L, 1).unwrap();
    let mut b = FrameMaker::with_transfer_id(&theirs, 20, EcLevel::L, 2).unwrap();

    let mut turn = 0u64;
    let mut receiver = Receiver::new();
    let mut recovered = None;
    while turn < 2_000 {
        let frame = if turn.is_multiple_of(2) { a.next_frame_bytes() } else { b.next_frame_bytes() };
        turn += 1;
        if let (_, Some(done)) = receiver.feed_bytes(&frame) {
            recovered = Some(done);
            break;
        }
    }
    assert_eq!(recovered.expect("should complete"), ours);
    assert_eq!(receiver.restarts, 0);
    unpack_and_compare(&ours, &[s.join("docs")]);
}

#[test]
fn sender_restarted_mid_transfer() {
    let s = samples();
    let first = pack(&[s.join("images")]);
    let second = pack(&[s.join("docs")]);
    let mut old = FrameMaker::with_transfer_id(&first, 20, EcLevel::L, 10).unwrap();
    let mut new = FrameMaker::with_transfer_id(&second, 15, EcLevel::M, 11).unwrap();

    let mut rng = StdRng::seed_from_u64(9);
    let mut receiver = Receiver::new();
    let mut recovered = None;
    for sent in 0..5_000u64 {
        let frame = if sent < 40 { old.next_frame_bytes() } else { new.next_frame_bytes() };
        if rng.random_bool(0.2) {
            continue;
        }
        if let (_, Some(done)) = receiver.feed_bytes(&frame) {
            recovered = Some(done);
            break;
        }
    }
    let recovered = recovered.expect("should complete the second transfer");
    assert_eq!(recovered, second);
    assert_eq!(receiver.restarts, 1);
    unpack_and_compare(&recovered, &[s.join("docs")]);
}

#[test]
fn too_few_frames_never_yields_a_payload() {
    let payload = pack(&[samples().join("images")]);
    let mut maker = FrameMaker::with_transfer_id(&payload, 20, EcLevel::L, 3).unwrap();
    let needed = maker.frames_needed();
    let outcome = run_channel(|| maker.next_frame_bytes(), &Channel::CLEAN, needed - 1);
    assert!(outcome.is_none(), "one frame short must not complete");
}

#[test]
fn damaged_payload_is_refused_at_the_end() {
    let sources = [samples().join("docs")];
    let mut payload = pack(&sources);
    let last = payload.len() - 1;
    payload[last] ^= 0x01;
    assert!(protocol::unwrap(&payload, qrx::protocol::MAX_BUNDLE_BYTES).is_err());
}
