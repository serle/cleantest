//! A completion queue as the card writes it: an entry, its owner bit last, as long as the
//! program gives places back ([`Completions`]).

use core::mem::{offset_of, size_of};

use cleantest_sim::device::{DeviceMemories, DeviceMemory};
use cleantest_sim_ibverbs::driven::{Arming, CompletionsAt, DrivenCompletion, DrivenCompletions};
use devlib_ibverbs::abi::{ibv_wc_opcode, ibv_wc_status as Status};
use devlib_mlx5dv::abi::{MLX5_CQ_DB_REQ_NOT_SOL, MLX5_CQ_DOORBELL, MLX5_CQ_SET_CI, MLX5_INLINE_SCATTER_32, mlx5_cqe_opcode, mlx5_cqe_syndrome as Syndrome, mlx5_cqe64, mlx5_err_cqe, mlx5_opcode};

/// Where the consumer index is in the record.
const TAKEN: usize = MLX5_CQ_SET_CI * 4;
/// The indexes' bits.
const INDEX: u32 = 0xff_ffff;
/// How many bytes of an entry say what completed: its last ones, where it is longer.
const SAYS: usize = size_of::<mlx5_cqe64>();

/// The memory one completion queue is handed over in.
#[derive(Clone, Debug)]
pub(crate) struct CompletionsMemory {
    pub(crate) entries: DeviceMemory,
    pub(crate) record: DeviceMemory,
    /// The page it is armed through.
    pub(crate) page: DeviceMemory,
    /// How many bytes an entry is.
    pub(crate) size: u32,
}

impl CompletionsMemory {
    pub(crate) fn map(memories: &DeviceMemories<'_>, at: &CompletionsAt, size: u32) -> Self {
        let number = at.number;
        let map = |what: &str, bytes: u32| memories.map_memory(&format!("{what} of completion queue {number}"), bytes as usize);
        Self {
            entries: map("the entries", at.entries * size),
            record: map("the doorbell record", 8),
            page: map("the doorbell page", 4096),
            size,
        }
    }
}

/// One completion queue, and where the card stands in it.
pub(crate) struct Completions {
    memory: CompletionsMemory,
    entries: u32,
    /// How many completions were written, running freely.
    written: u32,
    /// How many events the channel was told, of which the program names the low two bits.
    events: u32,
}

impl Completions {
    pub(crate) fn new(memory: CompletionsMemory, at: &CompletionsAt) -> Self {
        memory.record.write_u32(TAKEN, (at.taken & INDEX).to_be());
        let made = Self {
            memory,
            entries: at.entries,
            written: at.taken,
            events: 0,
        };
        #[expect(clippy::cast_possible_truncation, reason = "four bits")]
        let nobodys = (mlx5_cqe_opcode::INVALID.0 as u8) << 4;
        for index in 0..at.entries {
            made.memory.entries.write_u8(made.place(index) + offset_of!(mlx5_cqe64, op_own), nobodys);
        }
        made
    }

    /// Where what entry `index` says starts.
    fn place(&self, index: u32) -> usize {
        let size = self.memory.size as usize;
        (index % self.entries) as usize * size + size - SAYS
    }
}

/// The card's word for how a request failed.
const fn syndrome(status: Status) -> Syndrome {
    match status {
        Status::LOC_LEN_ERR => Syndrome::LOCAL_LENGTH_ERR,
        Status::LOC_PROT_ERR => Syndrome::LOCAL_PROT_ERR,
        Status::WR_FLUSH_ERR => Syndrome::WR_FLUSH_ERR,
        Status::MW_BIND_ERR => Syndrome::MW_BIND_ERR,
        Status::BAD_RESP_ERR => Syndrome::BAD_RESP_ERR,
        Status::LOC_ACCESS_ERR => Syndrome::LOCAL_ACCESS_ERR,
        Status::REM_INV_REQ_ERR => Syndrome::REMOTE_INVAL_REQ_ERR,
        Status::REM_ACCESS_ERR => Syndrome::REMOTE_ACCESS_ERR,
        Status::REM_OP_ERR => Syndrome::REMOTE_OP_ERR,
        Status::RETRY_EXC_ERR => Syndrome::TRANSPORT_RETRY_EXC_ERR,
        Status::RNR_RETRY_EXC_ERR => Syndrome::RNR_RETRY_EXC_ERR,
        Status::REM_ABORT_ERR => Syndrome::REMOTE_ABORTED_ERR,
        _ => Syndrome::LOCAL_QP_OP_ERR,
    }
}

/// The opcode a completion names its request by.
const fn opcode(of: ibv_wc_opcode) -> mlx5_opcode {
    match of {
        ibv_wc_opcode::SEND => mlx5_opcode::SEND,
        ibv_wc_opcode::RDMA_WRITE => mlx5_opcode::RDMA_WRITE,
        ibv_wc_opcode::RDMA_READ => mlx5_opcode::RDMA_READ,
        ibv_wc_opcode::COMP_SWAP => mlx5_opcode::ATOMIC_CS,
        ibv_wc_opcode::FETCH_ADD => mlx5_opcode::ATOMIC_FA,
        _ => mlx5_opcode::NOP,
    }
}

impl DrivenCompletions for Completions {
    fn write(&mut self, done: &DrivenCompletion<'_>) -> bool {
        // Acquired, so the program's last read of the place comes before the write below.
        let taken = u32::from_be(self.memory.record.read_u32(TAKEN)) & INDEX;
        if self.written.wrapping_sub(taken) & INDEX >= self.entries {
            return false;
        }
        let mut entry = [0_u8; SAYS];
        let mut put = |at: usize, bytes: &[u8]| entry[at..at + bytes.len()].copy_from_slice(bytes);
        let named = (opcode(done.opcode).0 << 24) | done.pair;
        put(offset_of!(mlx5_cqe64, sop_drop_qpn), &named.to_be_bytes());
        put(offset_of!(mlx5_cqe64, wqe_counter), &done.block.to_be_bytes());
        let (kind, format) = if done.status == Status::SUCCESS {
            put(offset_of!(mlx5_cqe64, byte_cnt), &done.byte_len.to_be_bytes());
            put(0, done.carried.unwrap_or_default());
            (mlx5_cqe_opcode::REQ, if done.carried.is_some() { MLX5_INLINE_SCATTER_32 } else { 0 })
        } else {
            let [why, ..] = syndrome(done.status).0.to_le_bytes();
            let [vendor, ..] = done.vendor_err.to_le_bytes();
            put(offset_of!(mlx5_err_cqe, syndrome), &[why]);
            put(offset_of!(mlx5_err_cqe, vendor_err_synd), &[vendor]);
            (mlx5_cqe_opcode::REQ_ERR, 0)
        };
        let lap = u8::from(self.written & self.entries != 0);
        let [kind, ..] = kind.0.to_le_bytes();
        let place = self.place(self.written);
        let owner = offset_of!(mlx5_cqe64, op_own);
        self.memory.entries.write_bytes(place, &entry[..owner]);
        // Last, and released: the entry is the program's once it reads this byte.
        self.memory.entries.write_u8(place + owner, (kind << 4) | format | lap);
        self.written = self.written.wrapping_add(1);
        true
    }

    fn armed(&mut self) -> Option<Arming> {
        let rung = self.memory.page.take_u64(MLX5_CQ_DOORBELL);
        if rung == 0 {
            return None;
        }
        let [a, b, c, d, ..] = rung.to_ne_bytes();
        let word = u32::from_be_bytes([a, b, c, d]);
        // Armed before the event of the last time was counted: the card takes no notice.
        if word >> 28 != self.events & 3 {
            return None;
        }
        let solicited = word & MLX5_CQ_DB_REQ_NOT_SOL != 0;
        Some(if solicited { Arming::Solicited } else { Arming::Next })
    }

    fn waits(&self) -> bool {
        let taken = u32::from_be(self.memory.record.read_u32(TAKEN)) & INDEX;
        self.written & INDEX != taken
    }

    fn told(&mut self) {
        self.events = self.events.wrapping_add(1);
    }
}

impl Drop for Completions {
    fn drop(&mut self) {
        for memory in [&self.memory.entries, &self.memory.record, &self.memory.page] {
            memory.retire();
        }
    }
}
