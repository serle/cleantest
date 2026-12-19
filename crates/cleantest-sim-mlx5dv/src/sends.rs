//! A send queue as the card reads it: the doorbell, the record, and the requests between the
//! last one taken and the record's count ([`Sends`]).
//!
//! ```text
//!  sends     blocks of 64 bytes, each request in one or more, wrapping at the end
//!  record    word 1: how many blocks were posted, 16 bits, big-endian
//!  register  two halves rung in turn, each with the first 8 bytes of the request
//! ```

use core::mem::{offset_of, size_of};

use cleantest_sim::device::{DeviceMemories, DeviceMemory};
use cleantest_sim_ibverbs::driven::{DrivenData, DrivenRequest, DrivenSends, DrivenVerb, Piece, Rung, SendsAt};
use devlib_mlx5dv::abi::{MLX5_INLINE_SEG, MLX5_RCV_DBR, MLX5_SND_DBR, mlx5_opcode, mlx5_wqe_atomic_seg, mlx5_wqe_ctrl, mlx5_wqe_ctrl_seg, mlx5_wqe_data_seg, mlx5_wqe_raddr_seg};

/// How many bytes a block is, as the structures count it.
pub(crate) const BLOCK: u32 = 64;
/// How many bytes a segment is.
const SEGMENT: usize = 16;
/// Where the register starts in its page, and how many bytes a half of it is.
pub(crate) const REGISTER: usize = 0x800;
pub(crate) const HALF: u32 = 256;
/// Where each half is.
const HALVES: [usize; 2] = [REGISTER, REGISTER + HALF as usize];
/// Where each word of the record is.
const POSTED: usize = MLX5_SND_DBR * 4;
const RECEIVED: usize = MLX5_RCV_DBR * 4;

/// The memory one pair's queues are handed over in.
#[derive(Clone, Debug)]
pub(crate) struct SendsMemory {
    pub(crate) sends: DeviceMemory,
    /// The receive queue, which the library fills: a program that writes it is told so by the
    /// record.
    pub(crate) receives: DeviceMemory,
    pub(crate) record: DeviceMemory,
    pub(crate) register: DeviceMemory,
}

impl SendsMemory {
    pub(crate) fn map(memories: &DeviceMemories<'_>, at: &SendsAt) -> Self {
        let pair = at.pair;
        let map = |what: &str, bytes: u32| memories.map_memory(&format!("{what} of pair {pair:#x}"), bytes.max(1) as usize);
        Self {
            sends: map("the send queue", at.blocks * BLOCK),
            receives: map("the receive queue", at.receives * at.receive_bytes),
            record: map("the doorbell record", 8),
            register: map("the doorbell register", 4096),
        }
    }

    fn retire(&self) {
        for memory in [&self.sends, &self.receives, &self.record, &self.register] {
            memory.retire();
        }
    }
}

/// One pair's send queue, and where the card stands in it.
pub(crate) struct Sends {
    memory: SendsMemory,
    pair: u32,
    blocks: u32,
    /// The block after the last one taken, running freely: the record has its low 16 bits.
    next: u32,
    /// What the receive queue's word of the record was made with.
    received: u32,
    /// The program rang at least once.
    written: bool,
}

impl Sends {
    pub(crate) fn new(memory: SendsMemory, at: &SendsAt) -> Self {
        let received = (at.received & 0xffff).to_be();
        memory.record.write_u32(POSTED, (at.posted & 0xffff).to_be());
        memory.record.write_u32(RECEIVED, received);
        Self {
            memory,
            pair: at.pair,
            blocks: at.blocks,
            next: at.posted,
            received,
            written: false,
        }
    }

    /// Reads one request, of those `left` blocks the record counts.
    fn request(&self, left: u32) -> Result<DrivenRequest, String> {
        let head = Segments(self.read(1));
        let first = head.be32(0, offset_of!(mlx5_wqe_ctrl_seg, opmod_idx_opcode));
        let named = head.be32(0, offset_of!(mlx5_wqe_ctrl_seg, qpn_ds));
        let (index, pair, count) = ((first >> 8) & 0xffff, named >> 8, named & 0x3f);
        let at = self.next & 0xffff;
        if index != at {
            return Err(format!("the request at block {at} says it is at block {index}"));
        }
        if pair != self.pair {
            return Err(format!("the request at block {at} is for pair {pair:#x}"));
        }
        let blocks = count.div_ceil(4);
        if count == 0 || blocks > left {
            return Err(format!("the request at block {at} is of {count} segments, and the record counts {left} blocks from there"));
        }
        let all = Segments(self.read(count as usize));
        let flags = u32::from(all.0[offset_of!(mlx5_wqe_ctrl_seg, fm_ce_se)]);
        let (verb, head) = all.verb(mlx5_opcode(first & 0xff))?;
        Ok(DrivenRequest {
            blocks,
            verb,
            data: all.data(head)?,
            signalled: flags & mlx5_wqe_ctrl::CQ_UPDATE.0 != 0,
            solicited: flags & mlx5_wqe_ctrl::SOLICITED.0 != 0,
        })
    }

    /// The first `segments` segments at the next block, wrapped at the queue's end.
    fn read(&self, segments: usize) -> Vec<u8> {
        let mut bytes = vec![0; segments * SEGMENT];
        let whole = self.blocks as usize * BLOCK as usize;
        let start = (self.next % self.blocks) as usize * BLOCK as usize;
        let (here, rest) = bytes.split_at_mut((whole - start).min(segments * SEGMENT));
        self.memory.sends.read_bytes(start, here);
        self.memory.sends.read_bytes(0, rest);
        bytes
    }
}

impl DrivenSends for Sends {
    fn rung(&mut self) -> Rung {
        let mut found = Rung::default();
        if self.blocks == 0 {
            return found;
        }
        // Each half by one swap, so a ring is never lost between a look at it and its wiping.
        let rang: Vec<u64> = HALVES.iter().map(|half| self.memory.register.take_u64(*half)).filter(|word| *word != 0).collect();
        if rang.is_empty() {
            return found;
        }
        self.written = true;
        if self.memory.record.read_u32(RECEIVED) != self.received {
            found.broken = Some("a receive was written into its receive queue directly, which is not simulated".into());
        }
        let posted = u32::from_be(self.memory.record.read_u32(POSTED)) & 0xffff;
        let mut left = posted.wrapping_sub(self.next) & 0xffff;
        for word in rang {
            // The word is the request's first 8 bytes as they lie in memory.
            let [_, high, low, _, ..] = word.to_ne_bytes();
            let index = u32::from(u16::from_be_bytes([high, low]));
            if index.wrapping_sub(self.next) & 0xffff >= left {
                found.broken = Some(format!("the doorbell was rung for the request at block {index}, which the record ({posted}) does not count"));
            }
        }
        if left > self.blocks {
            found.broken = Some(format!("the record counts {left} blocks more than the card took, in a queue of {}", self.blocks));
            left = 0;
        }
        while left > 0 {
            match self.request(left) {
                Ok(request) => {
                    left -= request.blocks;
                    self.next = self.next.wrapping_add(request.blocks);
                    found.requests.push(request);
                }
                Err(why) => {
                    found.broken = Some(why);
                    self.next = self.next.wrapping_add(left);
                    break;
                }
            }
        }
        found
    }

    fn posted(&mut self, blocks: u32) -> bool {
        if self.written {
            return false;
        }
        self.next = self.next.wrapping_add(blocks);
        self.memory.record.write_u32(POSTED, (self.next & 0xffff).to_be());
        true
    }

    fn reset(&mut self) {
        (self.next, self.received, self.written) = (0, 0, false);
        self.memory.record.write_u32(POSTED, 0);
        self.memory.record.write_u32(RECEIVED, 0);
    }
}

impl Drop for Sends {
    fn drop(&mut self) {
        self.memory.retire();
    }
}

/// A request's bytes.
struct Segments(Vec<u8>);

impl Segments {
    /// The big-endian word at `field` of segment `index`.
    fn be32(&self, index: usize, field: usize) -> u32 {
        u32::from_be_bytes(self.at(index, field))
    }
    fn be64(&self, index: usize, field: usize) -> u64 {
        u64::from_be_bytes(self.at(index, field))
    }
    fn at<const N: usize>(&self, index: usize, field: usize) -> [u8; N] {
        let from = index * SEGMENT + field;
        let bytes = self.0.get(from..from + N).and_then(|b| b.first_chunk());
        bytes.copied().unwrap_or([0; N])
    }

    /// What the request does, and how many segments say so.
    fn verb(&self, opcode: mlx5_opcode) -> Result<(DrivenVerb, usize), String> {
        let word = u32::from_ne_bytes(self.at(0, offset_of!(mlx5_wqe_ctrl_seg, imm)));
        let addr = self.be64(1, offset_of!(mlx5_wqe_raddr_seg, raddr));
        let key = self.be32(1, offset_of!(mlx5_wqe_raddr_seg, rkey));
        let stored = self.be64(2, offset_of!(mlx5_wqe_atomic_seg, swap_add));
        let compare = self.be64(2, offset_of!(mlx5_wqe_atomic_seg, compare));
        let (verb, head) = match opcode {
            mlx5_opcode::SEND => (DrivenVerb::Send { immediate: None }, 1),
            mlx5_opcode::SEND_IMM => (DrivenVerb::Send { immediate: Some(word) }, 1),
            mlx5_opcode::RDMA_WRITE => (DrivenVerb::Write { addr, key, immediate: None }, 2),
            mlx5_opcode::RDMA_WRITE_IMM => (DrivenVerb::Write { addr, key, immediate: Some(word) }, 2),
            mlx5_opcode::RDMA_READ => (DrivenVerb::Read { addr, key }, 2),
            mlx5_opcode::ATOMIC_CS => (DrivenVerb::Swap { addr, key, compare, swap: stored }, 3),
            mlx5_opcode::ATOMIC_FA => (DrivenVerb::Add { addr, key, add: stored }, 3),
            other => return Err(format!("a request of opcode {:#x}, which is not simulated", other.0)),
        };
        if self.0.len() < head * SEGMENT {
            return Err(format!("a request of opcode {:#x} in {} segments: it needs {head}", opcode.0, self.0.len() / SEGMENT));
        }
        Ok((verb, head))
    }

    /// The request's data, from segment `index` on.
    fn data(&self, mut index: usize) -> Result<DrivenData, String> {
        let (mut pieces, mut copied) = (Vec::new(), None::<Vec<u8>>);
        while index * SEGMENT < self.0.len() {
            let count = self.be32(index, offset_of!(mlx5_wqe_data_seg, byte_count));
            if count & MLX5_INLINE_SEG == 0 {
                pieces.push(Piece {
                    addr: self.be64(index, offset_of!(mlx5_wqe_data_seg, addr)),
                    // The card reads no bytes as 2 GiB.
                    len: if count == 0 { MLX5_INLINE_SEG } else { count },
                    key: self.be32(index, offset_of!(mlx5_wqe_data_seg, lkey)),
                });
                index += 1;
                continue;
            }
            let len = (count & !MLX5_INLINE_SEG) as usize;
            let from = index * SEGMENT + size_of::<u32>();
            let bytes = self.0.get(from..from + len);
            let bytes = bytes.ok_or_else(|| format!("{len} bytes of inline data run past the end of their request"))?;
            copied.get_or_insert_default().extend_from_slice(bytes);
            index += (size_of::<u32>() + len).div_ceil(SEGMENT);
        }
        match copied {
            None => Ok(DrivenData::Registered(pieces)),
            Some(bytes) if pieces.is_empty() => Ok(DrivenData::Inline(bytes)),
            Some(_) => Err("a request with inline data beside registered memory, which is not simulated".into()),
        }
    }
}
