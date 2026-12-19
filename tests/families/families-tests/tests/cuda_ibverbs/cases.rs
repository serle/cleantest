//! What is the same on the simulated cards and on real ones: a GPU's memory, registered with a
//! network card by its dma-buf, is sent from and landed in with no copy through the host.

use cleantest_sim_ibverbs::conformance::Port;
use devlib_cuda::abi::{CUdevice_attribute, CUflushGPUDirectRDMAWritesScope};
use devlib_ibverbs::abi::ibv_wr_opcode;
use worldports::ShareFds;

use super::bench::{Card, End, Verbs};

/// Each request's bytes, and how many requests.
const PART: usize = 1024;
const PARTS: usize = 4;
pub const LEN: usize = PART * PARTS;

/// Which way the bytes go: the near end asks either time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// They land in the far end's memory.
    Write,
    /// They land in the near end's.
    Read,
}

/// What the program does between the completion and the GPU's work on what landed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    Flush,
    /// The fault: the work starts with nothing done.
    Nothing,
}

/// Whether the driver exports the GPU's memory as a dma-buf: NVIDIA's open module does.
pub fn is_offered<W: ShareFds>(w: &W) -> bool {
    Card::open(w).says(CUdevice_attribute::DMA_BUF_SUPPORTED) != 0
}

/// What a run sent, and what the GPU's work found where it landed.
pub struct Landed {
    pub sent: Vec<u8>,
    pub found: Vec<u8>,
}

/// Moves one allocation's bytes to another's, over two ports.
pub fn moved<W: ShareFds>(w: &W, (near, far): (&Port, &Port), way: Way, after: After) -> Landed {
    let card = Card::open(w);
    let _current = card.context.current().expect("current");
    let verbs = Verbs::resolve(w).expect("libibverbs");
    let sent: Vec<u8> = (1_u32..).flat_map(|i| i.wrapping_mul(0x9e37_79b9).to_ne_bytes()).take(LEN).collect();
    let (full, empty) = (card.holding(&sent), card.holding(&[0; LEN]));
    let (ours, theirs) = match way {
        Way::Write => (full, empty),
        Way::Read => (empty, full),
    };
    let near = End::open(&verbs, near, &card.gpu, ours);
    let far = End::open(&verbs, far, &card.gpu, theirs);
    near.connect(&verbs, &far);
    far.connect(&verbs, &near);

    let (opcode, into) = match way {
        Way::Write => (ibv_wr_opcode::RDMA_WRITE, &far),
        Way::Read => (ibv_wr_opcode::RDMA_READ, &near),
    };
    for part in 0..PARTS {
        near.post(opcode, &far, (part * PART, PART), part == PARTS - 1);
    }
    near.completes();
    if after == After::Flush {
        card.context.flush_rdma_writes(&card.gpu, CUflushGPUDirectRDMAWritesScope::OWNER).expect("a flush");
    }
    let found = card.finds(into.memory.ptr(), LEN);
    Landed { sent, found }
}

/// Both ways, with the flush: every byte is there.
pub fn all<W: ShareFds>(w: &W, ports: (&Port, &Port)) {
    for way in [Way::Write, Way::Read] {
        let Landed { sent, found } = moved(w, ports, way, After::Flush);
        let wrong = found.iter().zip(&sent).position(|(f, s)| f != s);
        assert_eq!(wrong, None, "{way:?}: the first byte the GPU finds wrong");
    }
}
