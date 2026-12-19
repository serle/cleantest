//! What is the same on the simulated cards and on real ones: memory that Vulkan exports as a
//! dma-buf, offered to a network card.

use cleantest_sim_ibverbs::conformance::Port;
use devlib_ibverbs::{Mr, MrSpec, Pd, Range, abi::ibv_access_flags as Access};
use devlib_vulkan::{BufferUse, Exports, Memory, MemorySpec, Properties};
use worldports::{LendFd as _, ShareFds};

use crate::{
    cuda_ibverbs::bench::Verbs,
    cuda_vulkan::bench::{Both, Program},
};

const LEN: u64 = 64 << 10;

/// What the registration of memory with `wanted` answers at `port`: an errno, or `None` where it
/// was made.
fn answer<W: ShareFds>(w: &W, port: &Port, wanted: Properties) -> Option<i32> {
    let both = Both::open(w);
    let program = Program::new(&both.card);
    let verbs = Verbs::resolve(w).expect("libibverbs");
    let pd = Pd::open(&verbs, &port.device).expect("the card opens");
    let of = BufferUse {
        size: LEN,
        exports: Exports::DMA_BUF,
        ..BufferUse::storage()
    };
    let needs = program.device.buffer_requirements(&of).expect("what a buffer needs");
    let spec = MemorySpec {
        size: needs.size,
        memory_type: program.device.physical().facts().memory_types.first(needs.memory_types, wanted).expect("a type"),
        exports: Exports::DMA_BUF,
        mapped: false,
    };
    let memory = Memory::new(&program.device, spec).expect("memory");
    let buffer = memory.export_dma_buf().expect("a dma-buf");
    let spec = MrSpec {
        pd: &pd,
        range: Range::Dmabuf {
            fd: buffer.descriptor().lend_fd().expect("a descriptor"),
            offset: 0,
            len: buffer.size(),
        },
        access: Access::LOCAL_WRITE | Access::REMOTE_WRITE | Access::REMOTE_READ,
        iova: None,
    };
    // SAFETY: the memory outlives the registration, which goes at the end of this call.
    let made: Result<Mr<W>, _> = unsafe { Mr::register(&verbs, spec) };
    made.err().map(|e| e.error().raw_os_error().expect("an errno"))
}

/// NVIDIA's driver has no pages to give a network card for the GPU's memory, so the card refuses
/// it; the host's has them. CUDA exports the GPU's memory in a way of its own, which a card takes.
pub fn all<W: ShareFds>(w: &W, port: &Port) {
    assert_eq!(answer(w, port, Properties::DEVICE_LOCAL), Some(libc::ENOMEM), "the GPU's memory");
    assert_eq!(answer(w, port, Properties::HOST_VISIBLE | Properties::HOST_COHERENT), None, "the host's memory");
}
