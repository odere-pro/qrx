use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::Write;

use crate::bundle::printable;
use crate::control::State;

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

pub const LINK_VERSION: u8 = 2;
const SYSTEM_MAGIC: u8 = 0xE0;
pub const DATA_CODE: u8 = MAGIC | LINK_VERSION;
const SYSTEM_CODE: u8 = SYSTEM_MAGIC | LINK_VERSION;
const DATA_HEADER_LEN: usize = 1 + 4 + 1 + 4 + OTI_LEN;
pub const DATA_OVERHEAD: usize = DATA_HEADER_LEN + PACKET_ID_LEN + CRC_LEN;
pub const SYSTEM_LEN: usize = 43;
pub const MAX_ROUND: u8 = 7;
const LAST: u8 = 0x08;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Probe,
    List,
    Answer,
    Batch { round: u8, last: bool },
}

impl Kind {
    fn to_byte(self) -> u8 {
        match self {
            Kind::Probe => 0x00,
            Kind::List => 0x10,
            Kind::Answer => 0x20,
            Kind::Batch { round, last } => 0x30 | (round & MAX_ROUND) | if last { LAST } else { 0 },
        }
    }

    fn from_byte(byte: u8) -> Option<Kind> {
        match byte {
            0x00 => Some(Kind::Probe),
            0x10 => Some(Kind::List),
            0x20 => Some(Kind::Answer),
            0x30..=0x3F => Some(Kind::Batch { round: byte & MAX_ROUND, last: byte & LAST != 0 }),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Object {
    pub id: u32,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataFrame {
    pub from: u32,
    pub object: Object,
    pub oti: [u8; OTI_LEN],
    pub packet: Vec<u8>,
}

impl DataFrame {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(DATA_HEADER_LEN + self.packet.len() + CRC_LEN);
        out.push(DATA_CODE);
        out.extend_from_slice(&self.from.to_be_bytes());
        out.push(self.object.kind.to_byte());
        out.extend_from_slice(&self.object.id.to_be_bytes());
        out.extend_from_slice(&self.oti);
        out.extend_from_slice(&self.packet);
        with_checksum(out)
    }

    fn read(body: &[u8]) -> Option<DataFrame> {
        if body.len() <= DATA_HEADER_LEN + PACKET_ID_LEN {
            return None;
        }
        Some(DataFrame {
            from: number(body, 1),
            object: Object { kind: Kind::from_byte(body[5])?, id: number(body, 6) },
            oti: body[10..DATA_HEADER_LEN].try_into().ok()?,
            packet: body[DATA_HEADER_LEN..].to_vec(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Verdict {
    Receiving = 0,
    Complete = 1,
    Damaged = 2,
    Saved = 3,
    Refused = 4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    pub object: Object,
    pub held: u32,
    pub needed: u32,
    pub gap: u32,
    pub next_repair: u32,
    pub verdict: Verdict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct System {
    pub from: u32,
    pub to: u32,
    pub state: State,
    pub paused: bool,
    pub leaving: bool,
    pub saw_leaving: bool,
    pub pause_turn: u16,
    pub data_codes_read: u32,
    pub report: Option<Report>,
}

const STATES: [State; 6] =
    [State::NotStarted, State::InProgress, State::Paused, State::Stopped, State::Finished, State::Error];
const VERDICTS: [Verdict; 5] =
    [Verdict::Receiving, Verdict::Complete, Verdict::Damaged, Verdict::Saved, Verdict::Refused];
const NO_REPORT: u8 = 0xFF;

impl System {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(SYSTEM_LEN);
        out.push(SYSTEM_CODE);
        out.extend_from_slice(&self.from.to_be_bytes());
        out.extend_from_slice(&self.to.to_be_bytes());
        out.push(STATES.iter().position(|&state| state == self.state).unwrap_or(0) as u8);
        out.push(self.paused as u8 | (self.leaving as u8) << 1 | (self.saw_leaving as u8) << 2);
        out.extend_from_slice(&self.pause_turn.to_be_bytes());
        out.extend_from_slice(&self.data_codes_read.to_be_bytes());
        match &self.report {
            Some(report) => {
                out.push(report.verdict as u8);
                out.push(report.object.kind.to_byte());
                for part in [report.object.id, report.held, report.needed, report.gap, report.next_repair] {
                    out.extend_from_slice(&part.to_be_bytes());
                }
            }
            None => {
                out.push(NO_REPORT);
                out.resize(SYSTEM_LEN - CRC_LEN, 0);
            }
        }
        with_checksum(out)
    }

    fn read(body: &[u8]) -> Option<System> {
        if body.len() != SYSTEM_LEN - CRC_LEN || body[10] > 0b111 {
            return None;
        }
        let report = match body[17] {
            NO_REPORT => None,
            verdict => Some(Report {
                verdict: *VERDICTS.get(verdict as usize)?,
                object: Object { kind: Kind::from_byte(body[18])?, id: number(body, 19) },
                held: number(body, 23),
                needed: number(body, 27),
                gap: number(body, 31),
                next_repair: number(body, 35),
            }),
        };
        Some(System {
            from: number(body, 1),
            to: number(body, 5),
            state: *STATES.get(body[9] as usize)?,
            paused: body[10] & 1 != 0,
            leaving: body[10] & 2 != 0,
            saw_leaving: body[10] & 4 != 0,
            pause_turn: u16::from_be_bytes([body[11], body[12]]),
            data_codes_read: number(body, 13),
            report,
        })
    }
}

fn number(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn with_checksum(mut out: Vec<u8>) -> Vec<u8> {
    let crc = crc32fast::hash(&out);
    out.extend_from_slice(&crc.to_be_bytes());
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Code {
    Data(DataFrame),
    System(System),
    Own,
    OtherVersion(u8),
    Damaged,
    Foreign,
}

pub fn classify(bytes: &[u8], own: u32) -> Code {
    let Some(&first) = bytes.first() else { return Code::Foreign };
    let ours = first == DATA_CODE || first == SYSTEM_CODE;
    if !ours && !matches!(first & 0xF0, MAGIC | SYSTEM_MAGIC) {
        return Code::Foreign;
    }
    let intact = bytes.split_last_chunk::<CRC_LEN>().filter(|(body, crc)| crc32fast::hash(body).to_be_bytes() == **crc);
    let Some((body, _)) = intact else { return if ours { Code::Damaged } else { Code::Foreign } };
    let code = match first {
        DATA_CODE => DataFrame::read(body).map(Code::Data),
        SYSTEM_CODE => System::read(body).map(Code::System),
        _ => return Code::OtherVersion(first & 0x0F),
    };
    match code {
        Some(Code::Data(DataFrame { from, .. }) | Code::System(System { from, .. })) if from == own => Code::Own,
        Some(code) => code,
        None => Code::Damaged,
    }
}

const NOTE_MAGIC: &[u8; 4] = b"QRX2";
const NOTE_START: usize = 4 + 4 + 32;
pub const MAX_NOTE_BYTES: u64 = 32 * 1024 * 1024;

pub fn seal_note(note: &impl Serialize) -> Result<Vec<u8>> {
    let text = serde_json::to_vec(note)?;
    if text.len() as u64 > MAX_NOTE_BYTES {
        bail!("the list of files is too long; send fewer files at once");
    }
    let mut out = NOTE_MAGIC.to_vec();
    out.extend_from_slice(&(text.len() as u32).to_be_bytes());
    out.extend_from_slice(&Sha256::digest(&text));
    out.extend_from_slice(&zstd::bulk::compress(&text, LEVEL).context("zstd compression failed")?);
    Ok(out)
}

pub fn open_note<T: serde::de::DeserializeOwned>(payload: &[u8]) -> Result<T> {
    if payload.len() < NOTE_START || &payload[..4] != NOTE_MAGIC {
        bail!("not a qrx message");
    }
    let size = number(payload, 4) as u64;
    if size > MAX_NOTE_BYTES {
        bail!("message of {size} bytes is over the limit of {MAX_NOTE_BYTES}");
    }
    let text = zstd::bulk::decompress(&payload[NOTE_START..], size as usize).context("zstd decompression failed")?;
    if text.len() as u64 != size || Sha256::digest(&text)[..] != payload[8..NOTE_START] {
        bail!("message does not match its SHA-256");
    }
    serde_json::from_slice(&text).context("message is not valid")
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

    const OWN: u32 = 7;
    const PEER: u32 = 0xA1B2C3D4;

    fn data() -> DataFrame {
        let object = Object { id: 99, kind: Kind::Batch { round: 2, last: true } };
        DataFrame { from: PEER, object, oti: [9; OTI_LEN], packet: vec![5; 4 + 240] }
    }

    fn system() -> System {
        System {
            from: PEER,
            to: OWN,
            state: State::Paused,
            paused: true,
            leaving: false,
            saw_leaving: true,
            pause_turn: 513,
            data_codes_read: 70_000,
            report: Some(Report {
                object: data().object,
                held: 10,
                needed: 400,
                gap: 390,
                next_repair: 12,
                verdict: Verdict::Damaged,
            }),
        }
    }

    #[test]
    fn each_code_is_recognised_by_its_content() {
        assert_eq!(classify(&data().encode(), OWN), Code::Data(data()));
        assert_eq!(classify(&system().encode(), OWN), Code::System(system()));
        let quiet = System { report: None, ..system() };
        assert_eq!(classify(&quiet.encode(), OWN), Code::System(quiet));
        assert_eq!(classify(&data().encode(), PEER), Code::Own);
        assert_eq!(classify(&system().encode(), PEER), Code::Own);
        assert_eq!(classify(&sample_frame().encode(), OWN), Code::OtherVersion(1));
        assert_eq!(classify(&with_checksum(vec![0xE3, 1, 2]), OWN), Code::OtherVersion(3));
        for foreign in ["https://example.com/ticket", "", "\u{3042}\u{3044}\u{3046}"] {
            assert_eq!(classify(foreign.as_bytes(), OWN), Code::Foreign, "{foreign:?}");
        }
    }

    #[test]
    fn every_kind_survives_the_trip() {
        let batches = (0..=MAX_ROUND).flat_map(|round| [true, false].map(|last| Kind::Batch { round, last }));
        for kind in [Kind::Probe, Kind::List, Kind::Answer].into_iter().chain(batches) {
            assert_eq!(Kind::from_byte(kind.to_byte()), Some(kind));
        }
        assert_eq!(Kind::from_byte(0x40), None);
    }

    #[test]
    fn a_damaged_code_never_counts_as_data_or_as_a_system_message() {
        for good in [data().encode(), system().encode()] {
            for bit in 0..good.len() * 8 {
                let mut bad = good.clone();
                bad[bit / 8] ^= 1 << (bit % 8);
                assert!(matches!(classify(&bad, OWN), Code::Damaged | Code::Foreign), "bit {bit}");
            }
            for len in 0..good.len() {
                assert!(matches!(classify(&good[..len], OWN), Code::Damaged | Code::Foreign), "length {len}");
            }
        }
    }

    #[test]
    fn a_system_message_with_impossible_values_is_refused() {
        for (at, value) in [(9, 6), (10, 8), (17, 5), (18, 0x40)] {
            let mut body = system().encode();
            body.truncate(SYSTEM_LEN - CRC_LEN);
            body[at] = value;
            assert_eq!(classify(&with_checksum(body), OWN), Code::Damaged, "byte {at}");
        }
    }

    #[test]
    fn a_system_message_fits_a_small_code_with_medium_correction() {
        assert_eq!(system().encode().len(), SYSTEM_LEN);
        assert!(crate::render::capacity(5, qrcode::EcLevel::M).unwrap() >= SYSTEM_LEN);
    }

    #[test]
    fn a_note_is_checked_before_it_is_read() {
        let sealed = seal_note(&vec!["one", "two"]).unwrap();
        assert_eq!(open_note::<Vec<String>>(&sealed).unwrap(), ["one", "two"]);
        for at in [0, 5, 20, sealed.len() - 1] {
            let mut bad = sealed.clone();
            bad[at] ^= 1;
            assert!(open_note::<Vec<String>>(&bad).is_err(), "byte {at}");
        }
        let mut huge = sealed;
        huge[4..8].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(open_note::<Vec<String>>(&huge).unwrap_err().to_string().contains("over the limit"));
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
