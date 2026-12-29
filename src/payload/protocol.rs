use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::Write;

use crate::bundle::printable;
use crate::control::State;
use crate::fountain;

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

pub const LINK_VERSION: u8 = 3;
const SYSTEM_MAGIC: u8 = 0xE0;
pub const DATA_CODE: u8 = MAGIC | LINK_VERSION;
const SYSTEM_CODE: u8 = SYSTEM_MAGIC | LINK_VERSION;
const DATA_HEADER_LEN: usize = 1 + 4 + 1 + 4 + 4;
pub const DATA_OVERHEAD: usize = DATA_HEADER_LEN + PACKET_ID_LEN + CRC_LEN;
const KIND_BITS: u32 = 6;
const LENGTH_BITS: u32 = 32 + 8 - KIND_BITS;
pub const MAX_OBJECT_BYTES: u64 = (1 << LENGTH_BITS) - 1;
pub const FIRST_LINK_VERSION: u8 = 2;
const REPORT_END: usize = 39;
const FACTS_LEN: usize = 12;
pub const SYSTEM_LEN: usize = REPORT_END + FACTS_LEN + CRC_LEN;
pub const MAX_ROUND: u8 = 7;
const LAST: u8 = 0x08;
const NOT_KNOWN: u8 = 0xFF;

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
        let len = fountain::transfer_len(&self.oti).min(MAX_OBJECT_BYTES);
        out.push(self.object.kind.to_byte() | ((len >> 32) as u8) << KIND_BITS);
        out.extend_from_slice(&self.object.id.to_be_bytes());
        out.extend_from_slice(&(len as u32).to_be_bytes());
        out.extend_from_slice(&self.packet);
        with_checksum(out)
    }

    fn read(body: &[u8]) -> Option<DataFrame> {
        let symbol = body.len().checked_sub(DATA_HEADER_LEN + PACKET_ID_LEN).filter(|symbol| *symbol > 0)?;
        let kind = Kind::from_byte(body[5] & ((1 << KIND_BITS) - 1))?;
        let len = u64::from(body[5] >> KIND_BITS) << 32 | u64::from(number(body, 10));
        let oti = match kind {
            Kind::Probe if len == 0 => [0; OTI_LEN],
            Kind::Probe => return None,
            _ => fountain::oti_for(len, u16::try_from(symbol).ok()?)?,
        };
        Some(DataFrame { from: number(body, 1), object: Object { kind, id: number(body, 6) }, oti, packet: body[DATA_HEADER_LEN..].to_vec() })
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Shows {
    pub fps_x2: Option<u8>,
    pub places: Option<u8>,
    pub layers: Option<u8>,
    pub version: Option<u8>,
    pub shifts: Option<u16>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sees {
    pub fps: Option<u8>,
    pub module_px_x10: Option<u8>,
    pub full_percent: Option<u8>,
    pub codes_x10: Option<u16>,
    pub layers: Option<u8>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Facts {
    pub shows: Shows,
    pub sees: Sees,
}

fn byte_of(value: f64) -> Option<u8> {
    (value.is_finite() && value >= 0.0).then(|| value.round().min(f64::from(NOT_KNOWN - 1)) as u8)
}

fn pair_of(value: f64) -> Option<u16> {
    (value.is_finite() && value >= 0.0).then(|| value.round().min(f64::from(u16::MAX - 1)) as u16)
}

impl Shows {
    pub fn of(fps: f64, places: usize, layers: usize, version: u8, shifts: u32) -> Shows {
        Shows {
            fps_x2: byte_of(2.0 * fps),
            places: byte_of(places as f64),
            layers: byte_of(layers as f64),
            version: Some(version),
            shifts: pair_of(f64::from(shifts)),
        }
    }

    pub fn fps(&self) -> Option<f64> {
        self.fps_x2.map(|halves| f64::from(halves) / 2.0)
    }
}

impl Sees {
    pub fn of(fps: Option<f64>, module_px: Option<f32>, full_percent: Option<f64>, codes: Option<f64>, layers: Option<u8>) -> Sees {
        Sees {
            fps: fps.and_then(byte_of),
            module_px_x10: module_px.and_then(|px| byte_of(10.0 * f64::from(px))),
            full_percent: full_percent.and_then(byte_of),
            codes_x10: codes.and_then(|codes| pair_of(10.0 * codes)),
            layers,
        }
    }

    pub fn module_px(&self) -> Option<f64> {
        self.module_px_x10.map(|tenths| f64::from(tenths) / 10.0)
    }

    pub fn codes(&self) -> Option<f64> {
        self.codes_x10.map(|tenths| f64::from(tenths) / 10.0)
    }
}

impl Facts {
    fn write(&self, out: &mut Vec<u8>) {
        let (shows, sees) = (&self.shows, &self.sees);
        let byte = |value: Option<u8>| value.map_or(NOT_KNOWN, |value| value.min(NOT_KNOWN - 1));
        let pair = |value: Option<u16>| value.map_or(u16::MAX, |value| value.min(u16::MAX - 1)).to_be_bytes();
        out.extend_from_slice(&[byte(shows.fps_x2), byte(shows.places), byte(shows.layers), byte(shows.version)]);
        out.extend_from_slice(&pair(shows.shifts));
        out.extend_from_slice(&[byte(sees.fps), byte(sees.module_px_x10), byte(sees.full_percent)]);
        out.extend_from_slice(&pair(sees.codes_x10));
        out.push(byte(sees.layers));
    }

    fn read(bytes: &[u8]) -> Option<Facts> {
        let byte = |at: usize| Some(bytes[at]).filter(|value| *value != NOT_KNOWN);
        let pair = |at: usize| Some(u16::from_be_bytes([bytes[at], bytes[at + 1]])).filter(|value| *value != u16::MAX);
        let shows = Shows { fps_x2: byte(0), places: byte(1), layers: byte(2), version: byte(3), shifts: pair(4) };
        let sees = Sees { fps: byte(6), module_px_x10: byte(7), full_percent: byte(8), codes_x10: pair(9), layers: byte(11) };
        let is_possible = shows.places != Some(0)
            && shows.layers != Some(0)
            && shows.version.is_none_or(|version| (1..=40).contains(&version))
            && sees.full_percent.is_none_or(|percent| percent <= 100);
        is_possible.then_some(Facts { shows, sees })
    }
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
    pub facts: Facts,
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
                out.resize(REPORT_END, 0);
            }
        }
        self.facts.write(&mut out);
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
            facts: Facts::read(&body[REPORT_END..])?,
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
    let ours = first == DATA_CODE || (first == SYSTEM_CODE && bytes.len() == SYSTEM_LEN);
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
        DataFrame { from: PEER, object, oti: fountain::oti_for(100_000, 240).unwrap(), packet: vec![5; 4 + 240] }
    }

    fn facts() -> Facts {
        Facts { shows: Shows::of(12.5, 6, 3, 11, 300), sees: Sees::of(Some(29.6), Some(4.9), Some(83.4), Some(17.64), Some(2)) }
    }

    fn patched(code: &[u8], patch: impl Fn(&mut Vec<u8>)) -> Vec<u8> {
        let mut body = code[..code.len() - CRC_LEN].to_vec();
        patch(&mut body);
        with_checksum(body)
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
            facts: facts(),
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
        assert_eq!(classify(&with_checksum(vec![0xE4, 1, 2]), OWN), Code::OtherVersion(4));
        for older in [0xD2, 0xE2] {
            assert_eq!(classify(&patched(&data().encode(), |body| body[0] = older), OWN), Code::OtherVersion(2));
        }
        for foreign in ["https://example.com/ticket", "", "\u{3042}\u{3044}\u{3046}"] {
            assert_eq!(classify(foreign.as_bytes(), OWN), Code::Foreign, "{foreign:?}");
        }
        assert_eq!("\u{3042}".as_bytes()[0], SYSTEM_CODE, "a text can start with the byte of a system message");
        assert_eq!(classify("\u{3042}".repeat(SYSTEM_LEN).as_bytes()[..SYSTEM_LEN].as_ref(), OWN), Code::Damaged);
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
    fn a_data_code_has_22_fixed_bytes_and_the_rest_is_file_data() {
        let code = data().encode();
        assert_eq!((DATA_OVERHEAD, code.len()), (22, 22 + 240));
        assert_eq!((code[0], code[5], &code[10..14]), (0xD3, 0x3A, &100_000u32.to_be_bytes()[..]), "the length is 4 bytes after the object id");
        let capacity = |version| crate::render::capacity(version, qrcode::EcLevel::L).unwrap();
        let file_data = |version| crate::link::symbol_size_for(capacity(version)).unwrap() as usize;
        assert_eq!([11, 15, 18].map(file_data), [299, 498, 696]);
        assert_eq!([11, 15, 18].map(|version| capacity(version) - file_data(version)), [DATA_OVERHEAD; 3], "no byte is lost to rounding");
    }

    #[test]
    fn the_transmission_info_of_a_data_code_comes_back_from_its_length() {
        assert!(MAX_OBJECT_BYTES >= transfer_limit(u64::MAX));
        for (len, symbol) in [(1, 299), (299, 299), (100_000, 299), (5_000_000, 696), (transfer_limit(u64::MAX), 8192), (MAX_OBJECT_BYTES, 16_384)] {
            let oti = fountain::oti_for(len, symbol).unwrap();
            let frame = DataFrame { oti, packet: vec![7; PACKET_ID_LEN + symbol as usize], ..data() };
            let code = frame.encode();
            assert_eq!((code[5] >> 6) as u64, len >> 32, "the two spare bits of the type hold the top of the length");
            assert_eq!(classify(&code, OWN), Code::Data(frame), "{len} bytes in symbols of {symbol}");
        }
        let idle = DataFrame { object: Object { id: 0, kind: Kind::Probe }, oti: [0; OTI_LEN], ..data() };
        assert_eq!(classify(&idle.encode(), OWN), Code::Data(idle.clone()));
        assert_eq!(classify(&patched(&idle.encode(), |body| body[13] = 1), OWN), Code::Damaged, "a waiting code has no length");
    }

    #[test]
    fn a_data_code_with_a_length_that_cannot_be_true_is_refused() {
        let good = data().encode();
        let with_length = |len: u64| {
            patched(&good, |body| {
                body[5] = body[5] & 0x3F | ((len >> 32) as u8) << 6;
                body[10..14].copy_from_slice(&(len as u32).to_be_bytes());
            })
        };
        assert_eq!(classify(&with_length(100_000), OWN), Code::Data(data()));
        let most = crate::fountain::MAX_PACKETS * 240;
        assert!(matches!(classify(&with_length(most), OWN), Code::Data(_)));
        for len in [0, most + 1, u64::from(u32::MAX), MAX_OBJECT_BYTES] {
            assert_eq!(classify(&with_length(len), OWN), Code::Damaged, "{len} bytes in symbols of 240");
        }
        assert_eq!(classify(&patched(&good, |body| body.truncate(DATA_OVERHEAD - CRC_LEN)), OWN), Code::Damaged, "no symbol");
    }

    #[test]
    fn a_system_message_with_impossible_values_is_refused() {
        for (at, value) in [(9, 6), (10, 8), (17, 5), (18, 0x40), (40, 0), (41, 0), (42, 0), (42, 41), (47, 101)] {
            let code = patched(&system().encode(), |body| body[at] = value);
            assert_eq!(classify(&code, OWN), Code::Damaged, "byte {at}");
        }
    }

    #[test]
    fn a_system_message_fits_a_small_code_with_medium_correction() {
        assert_eq!((system().encode().len(), SYSTEM_LEN), (55, 55));
        assert_eq!(crate::render::capacity(5, qrcode::EcLevel::M).unwrap() - SYSTEM_LEN, 29, "bytes are left in the small code");
    }

    #[test]
    fn a_system_message_tells_what_a_side_shows_and_what_its_camera_sees() {
        let code = system().encode();
        assert_eq!(code[39..51], [25, 6, 3, 11, 1, 44, 30, 49, 83, 0, 176, 2]);
        let Code::System(read) = classify(&code, OWN) else { panic!("not a system message") };
        assert_eq!(read.facts, facts());
        let (shows, sees) = (read.facts.shows, read.facts.sees);
        assert_eq!((shows.fps(), shows.places, shows.layers, shows.version, shows.shifts), (Some(12.5), Some(6), Some(3), Some(11), Some(300)));
        assert_eq!((sees.fps, sees.module_px(), sees.full_percent, sees.codes(), sees.layers), (Some(30), Some(4.9), Some(83), Some(17.6), Some(2)));
    }

    #[test]
    fn a_fact_that_is_not_known_has_a_value_of_its_own() {
        let quiet = System { facts: Facts::default(), ..system() };
        let code = quiet.encode();
        assert_eq!(code[39..51], [0xFF; 12]);
        assert_eq!(classify(&code, OWN), Code::System(quiet));
        assert_eq!(Sees::of(None, None, None, None, None), Sees::default());
        assert_eq!(Sees::of(Some(f64::NAN), Some(f32::INFINITY), Some(-1.0), None, None), Sees::default());
        let large = Facts { shows: Shows::of(500.0, 1000, 3, 40, 70_000), sees: Sees::of(Some(900.0), Some(99.0), Some(100.0), Some(9000.0), Some(3)) };
        let Code::System(read) = classify(&System { facts: large, ..system() }.encode(), OWN) else { panic!("not a system message") };
        assert_eq!(read.facts, large, "a value that is too large becomes the largest value, not the one for not known");
        assert_eq!((read.facts.shows.fps_x2, read.facts.shows.places, read.facts.shows.shifts), (Some(254), Some(254), Some(65_534)));
        assert_eq!((read.facts.sees.fps, read.facts.sees.module_px_x10, read.facts.sees.codes_x10), (Some(254), Some(254), Some(65_534)));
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
