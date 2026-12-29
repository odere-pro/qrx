use anyhow::{Result, bail};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::SeedableRng;
use raptorq::{Decoder, Encoder, EncodingPacket, ObjectTransmissionInformation};
use std::collections::HashSet;
use std::ops::Range;

use crate::protocol::{MAX_HEAD_BYTES, OTI_LEN, PACKET_ID_LEN, head_len};

pub const DEFAULT_BLOCK_SYMBOLS: u32 = 8192;
const MAX_BLOCK_SYMBOLS: u64 = 56403;
pub const MAX_PACKETS: u64 = 1 << 20;
pub const REPAIR_ID_WRAP: u32 = 1 << 23;
const REPAIR_BATCH: u32 = 16;
const HEAD_EVERY: u64 = 64;
const SPARE_PACKETS: u32 = 64;

fn block_symbol_counts(transfer_len: u64, symbol_size: u16, blocks: u8) -> Vec<u32> {
    let total = transfer_len.div_ceil(symbol_size as u64);
    let z = blocks as u64;
    let long = total.div_ceil(z);
    let short = total / z;
    let long_blocks = total - short * z;
    (0..z).map(|i| if i < long_blocks { long as u32 } else { short as u32 }).collect()
}

fn head_packets(head_bytes: usize, symbol_size: usize, first_block: usize) -> usize {
    head_bytes.div_ceil(symbol_size).min(first_block)
}

fn symbols_covering(bytes: &Range<u64>, len: u64, symbol: u64) -> Option<Range<u64>> {
    let end = bytes.end.min(len);
    (bytes.start < end).then(|| bytes.start / symbol..end.div_ceil(symbol))
}

fn transmission(len: u64, symbol_size: u16, block_symbols: u32) -> Result<ObjectTransmissionInformation> {
    if len == 0 {
        bail!("empty payload");
    }
    if symbol_size == 0 {
        bail!("symbol size must be positive");
    }
    let alignment: u8 = if symbol_size.is_multiple_of(8) { 8 } else { 1 };
    let total = len.div_ceil(symbol_size as u64);
    if total > MAX_PACKETS {
        bail!("payload of {len} bytes needs {total} frames of {symbol_size} bytes, over the limit of {MAX_PACKETS}; use a larger QR version");
    }
    let blocks = total.div_ceil(block_symbols.max(1) as u64).clamp(1, 255);
    if total.div_ceil(blocks) > MAX_BLOCK_SYMBOLS {
        bail!("payload of {len} bytes is too large for {symbol_size}-byte frames");
    }
    Ok(ObjectTransmissionInformation::new(len, symbol_size, blocks as u8, 1, alignment))
}

pub fn oti_for(len: u64, symbol_size: u16) -> Option<[u8; OTI_LEN]> {
    transmission(len, symbol_size, DEFAULT_BLOCK_SYMBOLS).ok().map(|config| config.serialize())
}

pub fn transfer_len(oti: &[u8; OTI_LEN]) -> u64 {
    ObjectTransmissionInformation::deserialize(oti).transfer_length()
}

struct BlockCursor {
    source: Vec<EncodingPacket>,
    emitted: u64,
    repair_buf: Vec<EncodingPacket>,
    next_repair: u32,
}

pub struct PacketStream {
    encoder: Encoder,
    oti: [u8; OTI_LEN],
    blocks: Vec<BlockCursor>,
    order: Vec<usize>,
    turn: usize,
    rng: StdRng,
    source_packets: u64,
    symbol_size: u16,
    payload_len: u64,
    head: u64,
    produced: u64,
    missing: Option<u32>,
}

impl PacketStream {
    pub fn new(payload: &[u8], symbol_size: u16) -> Result<Self> {
        Self::with_block_symbols(payload, symbol_size, DEFAULT_BLOCK_SYMBOLS)
    }

    pub fn with_block_symbols(payload: &[u8], symbol_size: u16, block_symbols: u32) -> Result<Self> {
        let config = transmission(payload.len() as u64, symbol_size, block_symbols)?;
        let encoder = Encoder::new(payload, config);

        let cursors: Vec<BlockCursor> = encoder
            .get_block_encoders()
            .iter()
            .map(|b| BlockCursor { source: b.source_packets(), emitted: 0, repair_buf: Vec::new(), next_repair: 0 })
            .collect();
        let head = head_packets(head_len(payload), symbol_size as usize, cursors[0].source.len()) as u64;
        let source_packets = cursors.iter().map(|c| c.source.len() as u64).sum();

        let order: Vec<usize> = (0..cursors.len()).collect();
        let rng = StdRng::seed_from_u64(0x5152_5846 ^ payload.len() as u64);
        Ok(PacketStream {
            encoder,
            oti: config.serialize(),
            turn: order.len(),
            order,
            blocks: cursors,
            rng,
            source_packets,
            symbol_size,
            payload_len: payload.len() as u64,
            head,
            produced: 0,
            missing: None,
        })
    }

    pub fn only_repairs(&mut self, missing: u32, next_repair: u32) {
        self.missing = Some(missing);
        for block in &mut self.blocks {
            block.emitted = block.source.len() as u64;
            block.repair_buf.clear();
            block.next_repair = next_repair % REPAIR_ID_WRAP;
        }
    }

    pub fn oti(&self) -> [u8; OTI_LEN] {
        self.oti
    }

    pub fn source_packets(&self) -> u64 {
        self.source_packets
    }

    pub fn planned(&self) -> u64 {
        self.missing.map_or(self.source_packets, |missing| missing as u64 * self.blocks.len() as u64)
    }

    pub fn shown(&self) -> u64 {
        match self.missing {
            Some(_) => (self.produced - self.produced.saturating_sub(1) / HEAD_EVERY).min(self.planned()),
            None => self.blocks.iter().map(|block| block.emitted.min(block.source.len() as u64)).sum(),
        }
    }

    pub fn shown_in(&self, bytes: Range<u64>) -> (u64, u64) {
        let Some(symbols) = symbols_covering(&bytes, self.payload_len, self.symbol_size as u64) else { return (0, 0) };
        let mut first = 0;
        let mut shown = 0;
        for block in &self.blocks {
            let emitted = first + block.emitted.min(block.source.len() as u64);
            shown += emitted.min(symbols.end).saturating_sub(symbols.start.max(first));
            first += block.source.len() as u64;
        }
        (shown, symbols.end - symbols.start)
    }

    pub fn frames_for(&self, overhead: f64) -> u64 {
        if let Some(missing) = self.missing {
            let distinct = ((missing as f64 * overhead).ceil() as u64 + 2) * self.blocks.len() as u64;
            return distinct + (distinct - 2) / (HEAD_EVERY - 1);
        }
        let longest = self.blocks.iter().map(|block| block.source.len() as u64).max().unwrap_or(0);
        let every_source_packet = longest * self.blocks.len() as u64;
        let distinct = ((self.source_packets as f64 * overhead).ceil() as u64 + 2).max(every_source_packet);
        distinct + (distinct - 2) / (HEAD_EVERY - 1)
    }

    pub fn symbol_size(&self) -> u16 {
        self.symbol_size
    }

    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    pub fn next_packet(&mut self) -> Vec<u8> {
        let number = self.produced;
        self.produced += 1;
        if number > 0 && number.is_multiple_of(HEAD_EVERY) {
            return self.blocks[0].source[((number / HEAD_EVERY - 1) % self.head) as usize].serialize();
        }
        if self.turn >= self.order.len() {
            self.order.shuffle(&mut self.rng);
            self.turn = 0;
        }
        let index = self.order[self.turn];
        self.turn += 1;
        let cursor = &mut self.blocks[index];

        let packet = if (cursor.emitted as usize) < cursor.source.len() {
            cursor.source[cursor.emitted as usize].serialize()
        } else {
            if cursor.repair_buf.is_empty() {
                let encoder = &self.encoder.get_block_encoders()[index];
                let mut batch = encoder.repair_packets(cursor.next_repair, REPAIR_BATCH);
                cursor.next_repair = (cursor.next_repair + REPAIR_BATCH) % REPAIR_ID_WRAP;
                batch.reverse();
                cursor.repair_buf = batch;
            }
            cursor.repair_buf.pop().expect("repair batch is never empty").serialize()
        };
        cursor.emitted += 1;
        packet
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Push {
    Accepted,
    Duplicate,
    Complete,
}

pub struct Assembler {
    decoder: Decoder,
    symbol_size: usize,
    block_needed: Vec<u32>,
    block_seen: Vec<u32>,
    next_repair: u32,
    seen: HashSet<u32>,
    held: Vec<bool>,
    head: Vec<Option<Vec<u8>>>,
    result: Option<Vec<u8>>,
    complete: bool,
    transfer_len: u64,
}

impl Assembler {
    pub fn new(oti: [u8; OTI_LEN], max_payload: u64) -> Result<Self> {
        let config = ObjectTransmissionInformation::deserialize(&oti);
        let symbol = config.symbol_size();
        let blocks = config.source_blocks();
        let len = config.transfer_length();
        if symbol == 0 || blocks == 0 || len == 0 {
            bail!("invalid transmission info");
        }
        if config.sub_blocks() != 1 {
            bail!("sub-blocking is not supported");
        }
        let alignment = config.symbol_alignment();
        if alignment == 0 || !symbol.is_multiple_of(alignment as u16) {
            bail!("invalid symbol alignment");
        }
        if len > max_payload {
            bail!("transfer of {len} bytes is over the {max_payload}-byte limit");
        }
        let total = len.div_ceil(symbol as u64);
        if total > MAX_PACKETS {
            bail!("transfer of {total} packets is over the {MAX_PACKETS}-packet limit");
        }
        if total.div_ceil(blocks as u64) > MAX_BLOCK_SYMBOLS || (blocks as u64) > total {
            bail!("invalid block layout");
        }
        let block_needed = block_symbol_counts(len, symbol, blocks);
        let head = head_packets(MAX_HEAD_BYTES, symbol as usize, block_needed[0] as usize);
        Ok(Assembler {
            decoder: Decoder::new(config),
            symbol_size: symbol as usize,
            block_seen: vec![0; block_needed.len()],
            next_repair: 0,
            head: vec![None; head],
            block_needed,
            seen: HashSet::new(),
            held: vec![false; total as usize],
            result: None,
            complete: false,
            transfer_len: len,
        })
    }

    pub fn push(&mut self, packet: &[u8]) -> Result<Push> {
        if packet.len() != PACKET_ID_LEN + self.symbol_size {
            bail!("packet is {} bytes, expected {}", packet.len(), PACKET_ID_LEN + self.symbol_size);
        }
        let block = packet[0] as usize;
        if block >= self.block_needed.len() {
            bail!("packet names block {block}, transfer has {}", self.block_needed.len());
        }
        let key = u32::from_be_bytes([packet[0], packet[1], packet[2], packet[3]]);
        if !self.seen.insert(key) {
            return Ok(Push::Duplicate);
        }
        if self.complete {
            return Ok(Push::Accepted);
        }
        self.block_seen[block] += 1;
        let symbol = key & 0x00FF_FFFF;
        if symbol < self.block_needed[block] {
            let before: usize = self.block_needed[..block].iter().map(|&count| count as usize).sum();
            self.held[before + symbol as usize] = true;
        } else {
            self.next_repair = self.next_repair.max(symbol - self.block_needed[block] + 1);
        }
        if let Some(slot) = self.head.get_mut(key as usize) {
            *slot = Some(packet[PACKET_ID_LEN..].to_vec());
        }
        match self.decoder.decode(EncodingPacket::deserialize(packet)) {
            Some(data) => {
                self.result = Some(data);
                self.complete = true;
                self.held.fill(true);
                Ok(Push::Complete)
            }
            None => Ok(Push::Accepted),
        }
    }

    pub fn needed(&self) -> u64 {
        self.block_needed.iter().map(|&n| n as u64).sum()
    }

    pub fn have(&self) -> u64 {
        self.block_seen.iter().zip(&self.block_needed).map(|(&s, &n)| s.min(n) as u64).sum()
    }

    pub fn most_missing(&self) -> u32 {
        let missing = self.block_seen.iter().zip(&self.block_needed).map(|(&seen, &needed)| needed.saturating_sub(seen));
        missing.max().unwrap_or(0).max(1)
    }

    pub fn next_repair(&self) -> u32 {
        self.next_repair % REPAIR_ID_WRAP
    }

    pub fn held_in(&self, bytes: Range<u64>) -> (u64, u64) {
        let Some(symbols) = symbols_covering(&bytes, self.transfer_len, self.symbol_size as u64) else { return (0, 0) };
        let covering = &self.held[symbols.start as usize..symbols.end as usize];
        (covering.iter().filter(|&&held| held).count() as u64, covering.len() as u64)
    }

    pub fn wants(&self, packet: &[u8]) -> bool {
        let block = packet.first().map_or(usize::MAX, |&block| block as usize);
        !self.complete && self.block_needed.get(block).is_some_and(|&needed| self.block_seen[block] < needed + SPARE_PACKETS)
    }

    pub fn symbol_size(&self) -> usize {
        self.symbol_size
    }

    pub fn unique(&self) -> u64 {
        self.seen.len() as u64
    }

    pub fn transfer_len(&self) -> u64 {
        self.transfer_len
    }

    pub fn is_complete(&self) -> bool {
        self.complete
    }

    pub fn head(&self) -> Vec<u8> {
        let mut bytes: Vec<u8> = self.head.iter().map_while(|part| part.as_deref()).flatten().copied().collect();
        bytes.truncate(self.transfer_len as usize);
        bytes
    }

    pub fn take_result(&mut self) -> Option<Vec<u8>> {
        self.result.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::HEAD_BYTES;
    use rand::rngs::StdRng;
    use rand::seq::SliceRandom;
    use rand::{RngExt, SeedableRng};

    const LIMIT: u64 = 1 << 30;

    fn payload(len: usize, seed: u64) -> Vec<u8> {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut data = vec![0u8; len];
        rng.fill(&mut data[..]);
        data
    }

    fn receive(asm: &mut Assembler, packets: impl Iterator<Item = Vec<u8>>) -> (Option<Vec<u8>>, u64) {
        let mut pushed = 0;
        for p in packets {
            pushed += 1;
            if asm.push(&p).unwrap() == Push::Complete {
                return (asm.take_result(), pushed);
            }
        }
        (None, pushed)
    }

    #[test]
    fn clean_channel_needs_only_source_packets() {
        let data = payload(100_000, 1);
        let mut stream = PacketStream::new(&data, 832).unwrap();
        let k = stream.source_packets();
        assert_eq!(k, 100_000u64.div_ceil(832));
        let mut asm = Assembler::new(stream.oti(), LIMIT).unwrap();
        assert_eq!(asm.needed(), k);
        let (out, pushed) = receive(&mut asm, std::iter::from_fn(|| Some(stream.next_packet())));
        assert_eq!(out.unwrap(), data);
        assert_eq!(pushed, k + k / HEAD_EVERY);
    }

    #[test]
    fn planned_frames_make_up_for_the_repeats() {
        for (size, symbol, block_symbols) in [(1, 832, 500), (100_000, 832, 500), (100_000, 104, 90), (52_416, 832, 500)] {
            let data = payload(size, 9);
            let mut stream = PacketStream::with_block_symbols(&data, symbol, block_symbols).unwrap();
            for overhead in [1.0, 1.3] {
                let planned = stream.frames_for(overhead);
                let mut fresh = PacketStream::with_block_symbols(&data, symbol, block_symbols).unwrap();
                let distinct: HashSet<Vec<u8>> = (0..planned).map(|_| fresh.next_packet()).collect();
                let wanted = (stream.source_packets() as f64 * overhead).ceil() as u64 + 2;
                assert!(distinct.len() as u64 >= wanted, "{size}: {} of {wanted}", distinct.len());
            }
            let planned = stream.frames_for(1.0);
            let mut asm = Assembler::new(stream.oti(), LIMIT).unwrap();
            let (out, _) = receive(&mut asm, (0..planned).map(|_| stream.next_packet()));
            assert!(out.is_some_and(|out| out == data), "{size} bytes in {planned} frames");
        }
    }

    #[test]
    fn late_joiners_soon_learn_what_is_coming() {
        let data = payload(200_000, 8);
        for symbol in [104u16, 832] {
            let mut stream = PacketStream::with_block_symbols(&data, symbol, 500).unwrap();
            for _ in 0..stream.source_packets() / 2 {
                stream.next_packet();
            }
            let mut asm = Assembler::new(stream.oti(), LIMIT).unwrap();
            let parts = HEAD_BYTES.div_ceil(symbol as usize) as u64;
            for _ in 0..HEAD_EVERY * parts {
                asm.push(&stream.next_packet()).unwrap();
            }
            let head = asm.head();
            assert!(head.len() >= HEAD_BYTES, "{symbol}: {} bytes", head.len());
            assert_eq!(head, data[..head.len()]);
        }
        let mut stream = PacketStream::new(b"tiny", 832).unwrap();
        let mut asm = Assembler::new(stream.oti(), LIMIT).unwrap();
        asm.push(&stream.next_packet()).unwrap();
        assert_eq!(asm.head(), b"tiny");
    }

    #[test]
    fn a_long_head_is_repeated_and_a_short_one_is_not_padded() {
        let names: Vec<String> = (0..200).map(|n| format!("folder/file-{n}.txt")).collect();
        for (count, longest) in [(0, 1), (150, 5)] {
            let files: Vec<_> = names[..count]
                .iter()
                .zip(1u64..)
                .map(|(name, end)| crate::protocol::FileSpan { name: name[7..].into(), size: 1, end })
                .collect();
            let data = crate::protocol::wrap_listed(&payload(400_000, 8), 1, &[], &files, false).unwrap();
            let mut stream = PacketStream::new(&data, 832).unwrap();
            assert_eq!(stream.head, longest);
            (0..stream.source_packets()).for_each(|_| drop(stream.next_packet()));
            let mut asm = Assembler::new(stream.oti(), LIMIT).unwrap();
            for _ in 0..HEAD_EVERY * longest {
                asm.push(&stream.next_packet()).unwrap();
            }
            assert_eq!(crate::protocol::peek(&asm.head()).unwrap().files.len(), count);
        }
    }

    #[test]
    fn source_packets_are_credited_to_their_bytes() {
        let data = payload(10_000, 11);
        let mut stream = PacketStream::with_block_symbols(&data, 100, 40).unwrap();
        assert_eq!(stream.block_count(), 3);
        let packets: Vec<Vec<u8>> = (0..101).map(|_| stream.next_packet()).collect();
        let mut asm = Assembler::new(stream.oti(), LIMIT).unwrap();
        let at = |block: u8, symbol: u8| packets.iter().find(|p| p[..4] == [block, 0, 0, symbol]).unwrap();
        asm.push(at(0, 1)).unwrap();
        asm.push(at(1, 0)).unwrap();
        assert_eq!(asm.held_in(100..200), (1, 1));
        assert_eq!(asm.held_in(150..250), (1, 2));
        assert_eq!(asm.held_in(3400..3401), (1, 1), "the second block starts after 34 symbols");
        assert_eq!(asm.held_in(0..u64::MAX), (2, 100));
        assert_eq!(asm.held_in(5..5), (0, 0));
        assert_eq!(asm.held_in(u64::MAX - 1..u64::MAX), (0, 0));
    }

    #[test]
    fn repair_packets_count_for_no_range_until_the_end() {
        let data = payload(5_000, 12);
        let mut stream = PacketStream::new(&data, 100).unwrap();
        let k = stream.source_packets();
        (0..k).for_each(|_| drop(stream.next_packet()));
        let mut asm = Assembler::new(stream.oti(), LIMIT).unwrap();
        let mut packets = std::iter::from_fn(|| Some(stream.next_packet())).filter(|packet| packet[3] as u64 >= k);
        for packet in packets.by_ref().take(20) {
            asm.push(&packet).unwrap();
        }
        assert_eq!(asm.held_in(0..5_000), (0, 50));
        assert!(receive(&mut asm, packets.take(60)).0.is_some());
        assert_eq!(asm.held_in(0..5_000), (50, 50));
    }

    #[test]
    fn survives_loss_reordering_and_duplicates() {
        let data = payload(150_000, 2);
        let mut stream = PacketStream::new(&data, 832).unwrap();
        let k = stream.source_packets() as usize;
        let mut rng = StdRng::seed_from_u64(42);

        let mut packets: Vec<Vec<u8>> = Vec::new();
        for _ in 0..k * 2 {
            let p = stream.next_packet();
            if rng.random_bool(0.3) {
                continue;
            }
            if rng.random_bool(0.1) {
                packets.push(p.clone());
            }
            packets.push(p);
        }
        packets.shuffle(&mut rng);

        let mut asm = Assembler::new(stream.oti(), LIMIT).unwrap();
        let (out, _) = receive(&mut asm, packets.into_iter());
        assert_eq!(out.expect("should recover"), data);
        assert!(asm.unique() <= k as u64 + 10, "used {} packets for {} symbols", asm.unique(), k);
    }

    #[test]
    fn receiver_can_join_late() {
        let data = payload(60_000, 3);
        let mut stream = PacketStream::new(&data, 520).unwrap();
        let k = stream.source_packets();
        for _ in 0..k + 37 {
            stream.next_packet();
        }
        let mut asm = Assembler::new(stream.oti(), LIMIT).unwrap();
        let (out, pushed) = receive(&mut asm, std::iter::from_fn(|| Some(stream.next_packet())).take(k as usize * 2));
        assert_eq!(out.unwrap(), data);
        assert!(pushed <= k + 10);
    }

    #[test]
    fn large_payload_uses_several_blocks() {
        let data = payload(300_000, 4);
        let mut stream = PacketStream::with_block_symbols(&data, 256, 200).unwrap();
        assert!(stream.block_count() >= 5, "blocks: {}", stream.block_count());
        let k = stream.source_packets() as usize;
        let mut rng = StdRng::seed_from_u64(7);

        let mut packets: Vec<Vec<u8>> =
            (0..k * 2).map(|_| stream.next_packet()).filter(|_| !rng.random_bool(0.25)).collect();
        packets.shuffle(&mut rng);

        let mut asm = Assembler::new(stream.oti(), LIMIT).unwrap();
        assert_eq!(asm.needed(), k as u64);
        let (out, _) = receive(&mut asm, packets.into_iter());
        assert_eq!(out.expect("should recover"), data);
        assert_eq!(asm.have(), asm.needed());
    }

    #[test]
    fn periodic_loss_cannot_starve_a_block() {
        let data = payload(200_000, 9);
        for period in [2u64, 3, 5, 10, 15] {
            let mut stream = PacketStream::with_block_symbols(&data, 256, 160).unwrap();
            assert_eq!(stream.block_count(), 5);
            let k = stream.source_packets();
            let mut asm = Assembler::new(stream.oti(), LIMIT).unwrap();
            let mut sent = 0u64;
            let mut out = None;
            while sent < k * 4 {
                let packet = stream.next_packet();
                sent += 1;
                if sent.is_multiple_of(period) {
                    continue;
                }
                if asm.push(&packet).unwrap() == Push::Complete {
                    out = asm.take_result();
                    break;
                }
            }
            assert_eq!(out.unwrap_or_else(|| panic!("starved with period {period}")), data);
            let ideal = k as f64 * period as f64 / (period - 1) as f64;
            assert!((sent as f64) < ideal * 1.25 + 60.0, "period {period}: sent {sent}, ideal {ideal:.0}");
        }
    }

    #[test]
    fn every_round_visits_every_block_once() {
        let data = payload(100_000, 10);
        let mut stream = PacketStream::with_block_symbols(&data, 256, 100).unwrap();
        let blocks = stream.block_count();
        assert!(blocks >= 3);
        let mut orders = std::collections::HashSet::new();
        for _ in 0..50 {
            let mut round: Vec<u8> = Vec::new();
            while round.len() < blocks {
                let repeats_the_head = stream.produced > 0 && stream.produced.is_multiple_of(HEAD_EVERY);
                let packet = stream.next_packet();
                if !repeats_the_head {
                    round.push(packet[0]);
                }
            }
            orders.insert(round.clone());
            round.sort();
            assert_eq!(round, (0..blocks as u8).collect::<Vec<_>>());
        }
        assert!(orders.len() > 10, "block order should vary between rounds");
    }

    #[test]
    fn tiny_payload() {
        for len in [1usize, 7, 31, 32, 33] {
            let data = payload(len, len as u64);
            let mut stream = PacketStream::new(&data, 32).unwrap();
            let mut asm = Assembler::new(stream.oti(), LIMIT).unwrap();
            let (out, _) = receive(&mut asm, std::iter::from_fn(|| Some(stream.next_packet())).take(50));
            assert_eq!(out.unwrap(), data, "len {len}");
        }
    }

    #[test]
    fn too_few_packets_does_not_complete() {
        let data = payload(50_000, 5);
        let mut stream = PacketStream::new(&data, 832).unwrap();
        let k = stream.source_packets();
        let mut asm = Assembler::new(stream.oti(), LIMIT).unwrap();
        let (out, _) = receive(&mut asm, std::iter::from_fn(|| Some(stream.next_packet())).take(k as usize - 1));
        assert!(out.is_none());
        assert!(!asm.is_complete());
        assert_eq!(asm.have(), k - 1);
    }

    #[test]
    fn bad_packets_are_errors_not_panics() {
        let data = payload(10_000, 6);
        let mut stream = PacketStream::new(&data, 832).unwrap();
        let mut asm = Assembler::new(stream.oti(), LIMIT).unwrap();
        let good = stream.next_packet();
        assert!(asm.push(&good[..good.len() - 1]).is_err());
        let mut wrong_block = good.clone();
        wrong_block[0] = 9;
        assert!(asm.push(&wrong_block).is_err());
        assert_eq!(asm.push(&good).unwrap(), Push::Accepted);
        assert_eq!(asm.push(&good).unwrap(), Push::Duplicate);
    }

    #[test]
    fn invalid_transmission_info_rejected() {
        assert!(Assembler::new([0; OTI_LEN], LIMIT).is_err());
        let data = payload(10_000, 8);
        let stream = PacketStream::new(&data, 832).unwrap();
        assert!(Assembler::new(stream.oti(), 100).is_err(), "over the size limit");
        let mut oti = stream.oti();
        oti[8] = 0;
        assert!(Assembler::new(oti, LIMIT).is_err());
        let mut oti = stream.oti();
        oti[10] = 4;
        assert!(Assembler::new(oti, LIMIT).is_err());
    }

    #[test]
    fn block_partitioning_matches_rfc() {
        assert_eq!(block_symbol_counts(1000, 100, 3), vec![4, 3, 3]);
        assert_eq!(block_symbol_counts(900, 100, 3), vec![3, 3, 3]);
        assert_eq!(block_symbol_counts(1, 100, 1), vec![1]);
    }

    #[test]
    fn the_transmission_info_follows_from_the_length_and_the_symbol_size() {
        for (len, symbol) in [(1usize, 299u16), (299, 299), (300, 299), (100_000, 249), (100_000, 696), (3_000_000, 299), (70_000, 8)] {
            let stream = PacketStream::new(&payload(len, 3), symbol).unwrap();
            assert_eq!(oti_for(len as u64, symbol), Some(stream.oti()), "{len} bytes in symbols of {symbol}");
            assert_eq!(transfer_len(&stream.oti()), len as u64);
            assert!(Assembler::new(stream.oti(), LIMIT).is_ok());
        }
        assert_eq!(PacketStream::new(&payload(3_000_000, 3), 299).unwrap().block_count(), 2);
        let largest = crate::protocol::MAX_OBJECT_BYTES;
        for (len, symbol) in [(0, 299), (299, 0), (largest, 299), (u64::MAX, 299), (MAX_PACKETS * 299 + 1, 299)] {
            assert_eq!(oti_for(len, symbol), None, "{len} bytes in symbols of {symbol}");
        }
        assert!(oti_for(MAX_PACKETS * 299, 299).is_some());
        assert_eq!(oti_for(largest, u16::MAX).map(|oti| transfer_len(&oti)), Some(largest));
    }

    fn claim(len: u64, symbol: u16, blocks: u8) -> [u8; OTI_LEN] {
        ObjectTransmissionInformation::new(len, symbol, blocks, 1, 1).serialize()
    }

    #[test]
    fn oversized_claims_are_rejected() {
        let limit = crate::protocol::transfer_limit(crate::protocol::DEFAULT_MAX_BYTES);
        let err = Assembler::new(claim(4 << 30, 304, 255), limit).err().unwrap().to_string();
        assert!(err.contains("byte limit"), "{err}");

        let err = Assembler::new(claim(200 << 20, 40, 255), limit).err().unwrap().to_string();
        assert!(err.contains("packet limit"), "{err}");

        assert!(Assembler::new(claim(200 << 20, 832, 31), limit).is_ok());
    }

    #[test]
    fn sender_refuses_more_packets_than_a_receiver_accepts() {
        let payload = vec![1u8; 5 * 1024 * 1024];
        let err = PacketStream::new(&payload, 1).err().unwrap().to_string();
        assert!(err.contains("use a larger QR version"), "{err}");
    }

    #[test]
    fn repairs_alone_fill_the_gaps_of_every_block() {
        let data = payload(60_000, 5);
        let mut first = PacketStream::with_block_symbols(&data, 200, 100).unwrap();
        assert!(first.block_count() > 1);
        let mut assembler = Assembler::new(first.oti(), LIMIT).unwrap();
        for number in 0..first.source_packets() + 40 {
            let packet = first.next_packet();
            if number % 3 != 0 {
                assembler.push(&packet).unwrap();
            }
        }
        assert!(!assembler.is_complete() && assembler.next_repair() > 0);

        let mut second = PacketStream::with_block_symbols(&data, 200, 100).unwrap();
        second.only_repairs(assembler.most_missing(), assembler.next_repair());
        assert_eq!(second.shown(), 0);
        let frames = second.frames_for(1.0);
        assert!(frames < second.source_packets(), "{frames}");
        let (done, _) = receive(&mut assembler, (0..frames).map(|_| second.next_packet()));
        assert_eq!(done.unwrap(), data);
        assert!((0..second.planned()).all(|_| !second.next_packet().is_empty()));
        assert_eq!(second.shown(), second.planned());
    }

    #[test]
    fn what_was_shown_is_counted_per_byte_range() {
        let data = payload(10_000, 6);
        let mut stream = PacketStream::with_block_symbols(&data, 100, 50).unwrap();
        assert_eq!(stream.block_count(), 2);
        assert_eq!((stream.shown(), stream.shown_in(0..10_000)), (0, (0, 100)));
        for _ in 0..40 {
            stream.next_packet();
        }
        assert_eq!((stream.shown(), stream.shown_in(0..10_000)), (40, (40, 100)));
        assert_eq!(stream.shown_in(0..2_000), (20, 20));
        assert_eq!(stream.shown_in(1_950..2_050), (1, 2));
        assert_eq!(stream.shown_in(5_000..7_050), (20, 21));
        assert_eq!(stream.shown_in(2_000..5_000), (0, 30));
        assert_eq!(stream.shown_in(500..500), (0, 0));
        for _ in 0..200 {
            stream.next_packet();
        }
        assert_eq!((stream.shown(), stream.shown_in(0..99_999)), (100, (100, 100)));
    }
}
