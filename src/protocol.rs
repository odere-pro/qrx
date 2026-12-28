use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::Write;

use crate::bundle::printable;

pub const MAGIC: u8 = 0xD0;
pub const PROTOCOL_VERSION: u8 = 1;
pub const OTI_LEN: usize = 12;
pub const PACKET_ID_LEN: usize = 4;
pub const HEADER_LEN: usize = 1 + 4 + OTI_LEN;
pub const CRC_LEN: usize = 4;
pub const FRAME_OVERHEAD: usize = HEADER_LEN + PACKET_ID_LEN + CRC_LEN;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub transfer_id: u32,
    pub oti: [u8; OTI_LEN],
    pub packet: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameError {
    TooShort,
    BadMagic,
    UnsupportedVersion(u8),
    BadChecksum,
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::TooShort => write!(f, "frame too short"),
            FrameError::BadMagic => write!(f, "not a qrx frame"),
            FrameError::UnsupportedVersion(v) => write!(f, "unsupported protocol version {v}"),
            FrameError::BadChecksum => write!(f, "frame checksum mismatch"),
        }
    }
}

impl std::error::Error for FrameError {}

impl Frame {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN + self.packet.len() + CRC_LEN);
        out.push(MAGIC | PROTOCOL_VERSION);
        out.extend_from_slice(&self.transfer_id.to_be_bytes());
        out.extend_from_slice(&self.oti);
        out.extend_from_slice(&self.packet);
        let crc = crc32fast::hash(&out);
        out.extend_from_slice(&crc.to_be_bytes());
        out
    }

    pub fn parse(bytes: &[u8]) -> Result<Frame, FrameError> {
        let first = *bytes.first().ok_or(FrameError::TooShort)?;
        if first & 0xF0 != MAGIC {
            return Err(FrameError::BadMagic);
        }
        let version = first & 0x0F;
        if version != PROTOCOL_VERSION {
            return Err(FrameError::UnsupportedVersion(version));
        }
        if bytes.len() < FRAME_OVERHEAD + 1 {
            return Err(FrameError::TooShort);
        }
        let (body, crc) = bytes.split_at(bytes.len() - CRC_LEN);
        if crc32fast::hash(body).to_be_bytes() != crc {
            return Err(FrameError::BadChecksum);
        }
        let mut oti = [0u8; OTI_LEN];
        oti.copy_from_slice(&body[5..HEADER_LEN]);
        Ok(Frame {
            transfer_id: u32::from_be_bytes(body[1..5].try_into().unwrap()),
            oti,
            packet: body[HEADER_LEN..].to_vec(),
        })
    }
}

const PAYLOAD_MAGIC: &[u8; 4] = b"QRX1";
pub const MAX_BUNDLE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
pub const DEFAULT_MAX_BYTES: u64 = 256 * 1024 * 1024;
const ENVELOPE_ROOM: u64 = ENVELOPE_START as u64 + u16::MAX as u64;
pub const HEAD_BYTES: usize = 512;
pub const MAX_HEAD_BYTES: usize = 4096;
const ENVELOPE_START: usize = 6;
const LEVEL: i32 = 19;
const FLUSH_EVERY: u64 = 8 * 1024;

pub fn transfer_limit(max_bytes: u64) -> u64 {
    max_bytes.min(MAX_BUNDLE_BYTES) + ENVELOPE_ROOM
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "(String, u64, u64)", into = "(String, u64, u64)")]
pub struct FileSpan {
    pub name: String,
    pub size: u64,
    pub end: u64,
}

impl From<(String, u64, u64)> for FileSpan {
    fn from((name, size, end): (String, u64, u64)) -> Self {
        FileSpan { name, size, end }
    }
}

impl From<FileSpan> for (String, u64, u64) {
    fn from(file: FileSpan) -> Self {
        (file.name, file.size, file.end)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Damaged(String);

impl fmt::Display for Damaged {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Damaged {}

fn damaged(error: anyhow::Error) -> anyhow::Error {
    Damaged(format!("{error:#}")).into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub entries: u64,
    pub size: u64,
    pub sha256: String,
    pub compressed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileSpan>,
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

pub fn wrap(tar: &[u8], entries: u64, compress: bool) -> Result<Vec<u8>> {
    wrap_named(tar, entries, &[], compress)
}

pub fn wrap_named(tar: &[u8], entries: u64, roots: &[String], compress: bool) -> Result<Vec<u8>> {
    wrap_listed(tar, entries, roots, &[], compress)
}

fn squeeze(tar: &[u8], files: &[FileSpan]) -> std::io::Result<(Vec<u8>, Vec<FileSpan>)> {
    let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), LEVEL)?;
    encoder.set_pledged_src_size(Some(tar.len() as u64))?;
    let mut placed = files.to_vec();
    let (mut written, mut first_unplaced) = (0u64, 0);
    for (index, file) in files.iter().enumerate() {
        if file.end - written < FLUSH_EVERY && index + 1 < files.len() {
            continue;
        }
        encoder.write_all(&tar[written as usize..file.end as usize])?;
        encoder.flush()?;
        written = file.end;
        let end = encoder.get_ref().len() as u64;
        placed[first_unplaced..=index].iter_mut().for_each(|file| file.end = end);
        first_unplaced = index + 1;
    }
    encoder.write_all(&tar[written as usize..])?;
    Ok((encoder.finish()?, placed))
}

pub fn wrap_listed(tar: &[u8], entries: u64, roots: &[String], files: &[FileSpan], compress: bool) -> Result<Vec<u8>> {
    let packed = if compress {
        Some(squeeze(tar, files).context("zstd compression failed")?).filter(|(z, _)| z.len() < tar.len())
    } else {
        None
    };
    let mut meta = Meta {
        entries,
        size: tar.len() as u64,
        sha256: sha256_hex(tar),
        compressed: packed.is_some(),
        roots: roots.to_vec(),
        files: packed.as_ref().map_or(files, |(_, placed)| placed).to_vec(),
    };
    let mut meta_json = serde_json::to_vec(&meta)?;
    if !meta.files.is_empty() && meta_json.len() > MAX_HEAD_BYTES - ENVELOPE_START {
        meta.files.clear();
        meta_json = serde_json::to_vec(&meta)?;
    }
    if meta.files.is_empty() && meta_json.len() > HEAD_BYTES - ENVELOPE_START {
        meta.roots.clear();
        meta_json = serde_json::to_vec(&meta)?;
    }
    let meta_len = u16::try_from(meta_json.len()).context("metadata too large")?;
    let body = packed.as_ref().map_or(tar, |(z, _)| z);

    let mut out = Vec::with_capacity(ENVELOPE_START + meta_json.len() + body.len());
    out.extend_from_slice(PAYLOAD_MAGIC);
    out.extend_from_slice(&meta_len.to_be_bytes());
    out.extend_from_slice(&meta_json);
    out.extend_from_slice(body);
    Ok(out)
}

pub fn body_start(head: &[u8]) -> Option<usize> {
    let known = head.len() >= ENVELOPE_START && &head[..4] == PAYLOAD_MAGIC;
    known.then(|| ENVELOPE_START + u16::from_be_bytes([head[4], head[5]]) as usize)
}

pub fn head_len(payload: &[u8]) -> usize {
    body_start(payload).unwrap_or(HEAD_BYTES).min(MAX_HEAD_BYTES)
}

pub fn transfer_id(payload: &[u8]) -> u32 {
    let hash = Sha256::digest(payload);
    u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]])
}

fn split(payload: &[u8]) -> Result<(Meta, &[u8])> {
    let Some(start) = body_start(payload) else { bail!("payload is not a qrx bundle") };
    if payload.len() < start {
        bail!("payload metadata is truncated");
    }
    let meta = serde_json::from_slice(&payload[ENVELOPE_START..start]).context("payload metadata is corrupt")?;
    Ok((meta, &payload[start..]))
}

pub fn peek(head: &[u8]) -> Option<Meta> {
    split(head).ok().map(|(meta, _)| meta)
}

pub fn check_size(meta: &Meta, max_bytes: u64) -> Result<()> {
    let limit = max_bytes.min(MAX_BUNDLE_BYTES);
    if meta.size > limit {
        bail!("bundle is {} bytes, over the {limit}-byte limit; raise --max-size to accept it", meta.size);
    }
    Ok(())
}

fn restore(meta: &Meta, body: &[u8]) -> Result<Vec<u8>> {
    let tar = if meta.compressed {
        zstd::bulk::decompress(body, meta.size as usize).context("zstd decompression failed")?
    } else {
        body.to_vec()
    };
    if tar.len() as u64 != meta.size {
        bail!("bundle size mismatch: expected {} bytes, got {}", meta.size, tar.len());
    }
    let actual = sha256_hex(&tar);
    if actual != meta.sha256 {
        bail!("SHA-256 mismatch: expected {}, got {}", printable(&meta.sha256), actual);
    }
    Ok(tar)
}

pub fn unwrap(payload: &[u8], max_bytes: u64) -> Result<(Meta, Vec<u8>)> {
    let (meta, body) = split(payload).map_err(damaged)?;
    check_size(&meta, max_bytes)?;
    let tar = restore(&meta, body).map_err(damaged)?;
    Ok((meta, tar))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_frame() -> Frame {
        Frame {
            transfer_id: 0xDEADBEEF,
            oti: [1, 2, 3, 4, 5, 0, 3, 64, 1, 0, 1, 8],
            packet: (0..=255u8).cycle().take(4 + 832).collect(),
        }
    }

    #[test]
    fn frame_round_trip() {
        let frame = sample_frame();
        let bytes = frame.encode();
        assert_eq!(bytes.len(), FRAME_OVERHEAD + 832);
        assert_eq!(Frame::parse(&bytes).unwrap(), frame);
    }

    #[test]
    fn bad_magic_rejected() {
        let mut bytes = sample_frame().encode();
        bytes[0] = 0x41;
        assert_eq!(Frame::parse(&bytes), Err(FrameError::BadMagic));
        assert_eq!(Frame::parse(b"https://example.com/some/long/url/in/a/qr"), Err(FrameError::BadMagic));
    }

    #[test]
    fn wrong_version_rejected() {
        let mut bytes = sample_frame().encode();
        bytes[0] = MAGIC | 2;
        assert_eq!(Frame::parse(&bytes), Err(FrameError::UnsupportedVersion(2)));
    }

    #[test]
    fn truncated_rejected() {
        let bytes = sample_frame().encode();
        assert_eq!(Frame::parse(&[]), Err(FrameError::TooShort));
        assert_eq!(Frame::parse(&bytes[..FRAME_OVERHEAD]), Err(FrameError::TooShort));
        assert_eq!(Frame::parse(&bytes[..bytes.len() - 7]), Err(FrameError::BadChecksum));
    }

    #[test]
    fn flipped_bit_rejected() {
        let mut bytes = sample_frame().encode();
        bytes[100] ^= 0x04;
        assert_eq!(Frame::parse(&bytes), Err(FrameError::BadChecksum));
    }

    #[test]
    fn payload_round_trip_compressed() {
        let tar = b"hello hello hello hello hello hello hello hello".repeat(100);
        let payload = wrap(&tar, 3, true).unwrap();
        assert!(payload.len() < tar.len());
        let (meta, out) = unwrap(&payload, MAX_BUNDLE_BYTES).unwrap();
        assert_eq!(out, tar);
        assert_eq!(meta.entries, 3);
        assert!(meta.compressed);
    }

    #[test]
    fn payload_round_trip_raw() {
        let tar = b"short".to_vec();
        let (meta, out) = unwrap(&wrap(&tar, 1, false).unwrap(), MAX_BUNDLE_BYTES).unwrap();
        assert_eq!(out, tar);
        assert!(!meta.compressed);
    }

    #[test]
    fn incompressible_data_is_stored_raw() {
        let mut x = 0x9E3779B97F4A7C15u64;
        let tar: Vec<u8> = (0..4096)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect();
        let payload = wrap(&tar, 1, true).unwrap();
        let (meta, out) = unwrap(&payload, MAX_BUNDLE_BYTES).unwrap();
        assert!(!meta.compressed);
        assert_eq!(out, tar);
    }

    #[test]
    fn corrupt_payload_rejected() {
        let tar = b"some data that will be damaged in transit".to_vec();
        let mut payload = wrap(&tar, 1, false).unwrap();
        let last = payload.len() - 1;
        payload[last] ^= 1;
        let err = unwrap(&payload, MAX_BUNDLE_BYTES).unwrap_err().to_string();
        assert!(err.contains("SHA-256 mismatch"), "{err}");
        assert!(unwrap(b"nope", MAX_BUNDLE_BYTES).is_err());
    }

    #[test]
    fn size_limit_is_checked_before_inflating() {
        let tar = vec![0u8; 4 * 1024 * 1024];
        let payload = wrap(&tar, 1, true).unwrap();
        assert!(payload.len() < 4096, "zeros should compress: {}", payload.len());

        let err = unwrap(&payload, 1024 * 1024).unwrap_err().to_string();
        assert!(err.contains("over the 1048576-byte limit"), "{err}");
        assert!(err.contains("--max-size"), "{err}");
        assert_eq!(unwrap(&payload, tar.len() as u64).unwrap().1.len(), tar.len());
        assert!(unwrap(&payload, u64::MAX).is_ok());
    }

    #[test]
    fn body_larger_than_it_claims_is_rejected() {
        let body = zstd::bulk::compress(&vec![0u8; 1024 * 1024], 3).unwrap();
        let meta = Meta { entries: 1, size: 10, sha256: sha256_hex(&[0u8; 10]), compressed: true, roots: vec![], files: vec![] };
        let meta_json = serde_json::to_vec(&meta).unwrap();
        let mut payload = PAYLOAD_MAGIC.to_vec();
        payload.extend_from_slice(&(meta_json.len() as u16).to_be_bytes());
        payload.extend_from_slice(&meta_json);
        payload.extend_from_slice(&body);
        assert!(unwrap(&payload, MAX_BUNDLE_BYTES).is_err());
    }

    #[test]
    fn first_bytes_tell_what_is_coming() {
        let tar = vec![7u8; 5000];
        let names = ["docs".to_string(), "notes.txt".to_string()];
        let payload = wrap_named(&tar, 2, &names, false).unwrap();
        let meta = peek(&payload[..HEAD_BYTES]).unwrap();
        assert_eq!((meta.size, meta.entries, &meta.roots[..]), (5000, 2, &names[..]));
        assert_eq!(peek(&payload[..60]), None);
        assert_eq!(peek(b""), None);
        assert!(check_size(&meta, 4999).unwrap_err().to_string().contains("--max-size"));
        assert!(check_size(&meta, 5000).is_ok());

        let many: Vec<String> = (0..5000).map(|i| format!("file-{i}.txt")).collect();
        let payload = wrap_named(&tar, 5000, &many, false).unwrap();
        assert_eq!(peek(&payload[..HEAD_BYTES]).unwrap().roots, Vec::<String>::new());
        assert_eq!(unwrap(&payload, MAX_BUNDLE_BYTES).unwrap().1, tar);
    }

    fn noise(len: usize) -> Vec<u8> {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        std::iter::repeat_with(|| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .take(len)
        .collect()
    }

    fn spans(sizes: &[u64]) -> Vec<FileSpan> {
        let mut end = 0;
        let place = |(index, &size): (usize, &u64)| {
            end += size;
            FileSpan { name: format!("f{index}"), size, end }
        };
        sizes.iter().enumerate().map(place).collect()
    }

    #[test]
    fn each_file_is_complete_at_its_end_offset() {
        use std::io::Read;

        let mut tar = noise(20_000);
        tar.extend(vec![0u8; 1000]);
        tar.extend(noise(300));
        tar.extend(vec![7u8; 30_000]);
        let files = spans(&[20_000, 1000, 300, 29_000]);
        let payload = wrap_listed(&tar, 4, &[], &files, true).unwrap();
        let (meta, out) = unwrap(&payload, MAX_BUNDLE_BYTES).unwrap();
        assert_eq!((out == tar, meta.compressed, meta.files.len()), (true, true, 4));
        assert_eq!(meta.files[1].end, meta.files[3].end, "small files share an end");
        assert!(meta.files[0].end < meta.files[1].end);

        let body = &payload[body_start(&payload).unwrap()..];
        for (placed, file) in meta.files.iter().zip(&files) {
            let mut prefix = vec![0u8; file.end as usize];
            zstd::stream::read::Decoder::new(&body[..placed.end as usize]).unwrap().read_exact(&mut prefix).unwrap();
            assert_eq!(prefix, tar[..file.end as usize], "{}", file.name);
        }

        let raw = wrap_listed(&tar, 4, &[], &files, false).unwrap();
        assert_eq!(unwrap(&raw, MAX_BUNDLE_BYTES).unwrap().0.files, files);
    }

    #[test]
    fn a_file_list_that_does_not_fit_is_left_out() {
        let tar = vec![7u8; 5000];
        let roots = ["docs".to_string()];
        let payload = wrap_listed(&tar, 300, &roots, &spans(&[10; 300]), true).unwrap();
        let meta = peek(&payload[..head_len(&payload)]).unwrap();
        assert_eq!((meta.files.len(), &meta.roots[..]), (0, &roots[..]));

        let payload = wrap_listed(&tar, 100, &roots, &spans(&[10; 100]), true).unwrap();
        assert!(head_len(&payload) > HEAD_BYTES && head_len(&payload) <= MAX_HEAD_BYTES);
        assert_eq!(peek(&payload[..head_len(&payload)]).unwrap().files.len(), 100);
    }

    #[test]
    fn older_and_newer_payloads_are_understood() {
        let older = br#"{"entries":1,"size":3,"sha256":"x","compressed":false,"roots":["a"]}"#;
        assert_eq!(serde_json::from_slice::<Meta>(older).unwrap().files, []);
        let newer = br#"{"entries":1,"size":3,"sha256":"x","compressed":false,"files":[["a",3,1024]],"later":7}"#;
        let files = serde_json::from_slice::<Meta>(newer).unwrap().files;
        assert_eq!(files, [FileSpan { name: "a".into(), size: 3, end: 1024 }]);
    }

    #[test]
    fn damage_is_told_apart_from_a_refusal() {
        let tar = vec![7u8; 5000];
        let mut payload = wrap(&tar, 1, true).unwrap();
        assert!(!unwrap(&payload, 100).unwrap_err().is::<Damaged>());
        let last = payload.len() - 1;
        payload[last] ^= 0xFF;
        assert!(unwrap(&payload, MAX_BUNDLE_BYTES).unwrap_err().is::<Damaged>());
        assert!(unwrap(b"nope", MAX_BUNDLE_BYTES).unwrap_err().is::<Damaged>());
        payload[8] = 0;
        assert!(unwrap(&payload, MAX_BUNDLE_BYTES).unwrap_err().is::<Damaged>());
    }

    #[test]
    fn the_transfer_id_follows_the_content() {
        assert_eq!(transfer_id(b"abc"), 0xBA78_16BF);
        assert_ne!(transfer_id(b"abc"), transfer_id(b"abd"));
    }

    #[test]
    fn hash_from_the_sender_is_escaped_in_errors() {
        let meta = Meta { entries: 1, size: 3, sha256: "\u{1b}[2J\u{9b}31m".into(), compressed: false, roots: vec![], files: vec![] };
        let meta_json = serde_json::to_vec(&meta).unwrap();
        let mut payload = PAYLOAD_MAGIC.to_vec();
        payload.extend_from_slice(&(meta_json.len() as u16).to_be_bytes());
        payload.extend_from_slice(&meta_json);
        payload.extend_from_slice(b"abc");
        let err = unwrap(&payload, MAX_BUNDLE_BYTES).unwrap_err().to_string();
        assert!(err.contains("SHA-256 mismatch") && !err.contains(char::is_control), "{err:?}");
    }

    #[test]
    fn transfer_limit_leaves_room_for_the_envelope() {
        assert_eq!(transfer_limit(1000), 1000 + 6 + 65535);
        assert_eq!(transfer_limit(u64::MAX), MAX_BUNDLE_BYTES + 6 + 65535);
        let tar = vec![7u8; 1000];
        assert!(wrap(&tar, 1, false).unwrap().len() as u64 <= transfer_limit(1000));
    }
}
