//! What the suite does not reach: a fault armed on the card meets a request the program posted
//! itself, another card's queues are refused, and what a misused queue tells the test.

use core::{mem::size_of, ptr};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use devlib::Version;
use devlib_ibverbs::{
    ConnectSpec, Cq, CqSpec,
    abi::{ibv_cq, ibv_qp, ibv_wc_status},
};
use devlib_mlx5dv::{
    Bound,
    abi::{MLX5_INLINE_SEG, MLX5_SND_DBR, mlx5_opcode, mlx5_wqe_ctrl, mlx5dv_cq, mlx5dv_obj, mlx5dv_obj_type, mlx5dv_qp},
};

use super::world;
use crate::ibverbs::program::{Program, SOON};

const OK: ibv_wc_status = ibv_wc_status::SUCCESS;

#[devlib::table(library = devlib_mlx5dv::Mlx5dv, requires("rdma:cleantest" = Version::node("MLX5_1.8")))]
struct Direct {
    mlx5dv_is_supported: _,
    mlx5dv_init_obj: _,
}

fn direct(w: &SimWorld) -> Bound<SimWorld, &'static Direct> {
    Direct::resolve(w).expect("the library binds")
}

/// Where the pair's queues are: the code, and the answer.
fn sends_of(lib: &Bound<SimWorld, &'static Direct>, qp: *mut ibv_qp) -> (i32, mlx5dv_qp) {
    let mut at = mlx5dv_qp::default();
    let mut asked = mlx5dv_obj::default();
    (asked.qp.r#in, asked.qp.out) = (qp, &raw mut at);
    // SAFETY: the pair is live and the answer's place valid for a write.
    let code = unsafe { lib.mlx5dv_init_obj(&raw mut asked, mlx5dv_obj_type::QP.bits().into()) };
    (code, at)
}

/// Where the queue's completions are: the code, and how many bytes one is.
fn completions_of(lib: &Bound<SimWorld, &'static Direct>, cq: *mut ibv_cq) -> (i32, u32) {
    let mut at = mlx5dv_cq::default();
    let mut asked = mlx5dv_obj::default();
    (asked.cq.r#in, asked.cq.out) = (cq, &raw mut at);
    // SAFETY: the queue is live and the answer's place valid for a write.
    let code = unsafe { lib.mlx5dv_init_obj(&raw mut asked, mlx5dv_obj_type::CQ.bits().into()) };
    (code, at.cqe_size)
}

/// A completion queue of four that no pair uses.
fn queue(p: &Program) -> Cq<SimWorld> {
    let spec = CqSpec {
        device: p.a.pd.device(),
        cqe: 4,
        channel: None,
        comp_vector: 0,
        cq_context: ptr::null_mut(),
    };
    Cq::new(&p.verbs, spec).expect("a completion queue")
}

/// A connected pair whose send queue the test writes word by word.
pub(super) struct Hand {
    pub(super) program: Program,
    at: mlx5dv_qp,
}

impl Hand {
    pub(super) fn new(w: &SimWorld) -> Self {
        let program = Program::new(w, &ConnectSpec::default());
        let (code, at) = sends_of(&direct(w), program.a.qp.as_ptr());
        assert_eq!(code, 0);
        Self { program, at }
    }

    fn pair(&self) -> u32 {
        self.program.a.qp.qp_num()
    }

    /// Writes a signalled write of `value` to the peer's first word at block `at`, which says it
    /// is at block `says` and for pair `pair`: its first 8 bytes.
    fn write(&self, at: u32, says: u32, pair: u32, value: u64) -> u64 {
        let (addr, key) = self.program.there(0);
        let mut bytes = Vec::with_capacity(64);
        bytes.extend(((says << 8) | mlx5_opcode::RDMA_WRITE.0).to_be_bytes());
        bytes.extend(((pair << 8) | 3).to_be_bytes());
        bytes.extend([0, 0, 0, mlx5_wqe_ctrl::CQ_UPDATE.0.to_le_bytes()[0]]);
        bytes.extend([0; 4]);
        bytes.extend(addr.to_be_bytes());
        bytes.extend(key.to_be_bytes());
        bytes.extend([0; 4]);
        bytes.extend((MLX5_INLINE_SEG | 8).to_be_bytes());
        bytes.extend(value.to_ne_bytes());
        bytes.resize(64, 0);
        let to = self.at.sq.buf.cast::<u8>().wrapping_add(at as usize * 64);
        // SAFETY: one block of the queue, which the card has no request in.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len()) };
        let first = bytes.first_chunk::<{ size_of::<u64>() }>().expect("a block");
        u64::from_ne_bytes(*first)
    }

    /// Says in the record that `blocks` were posted.
    fn record(&self, blocks: u32) {
        let word = self.at.dbrec.wrapping_add(MLX5_SND_DBR);
        // SAFETY: the record's own word.
        unsafe { word.write_volatile(blocks.to_be()) };
    }

    /// Rings with `word`; the card sees it at the next poll.
    fn ring(&self, word: u64) {
        // SAFETY: the pair's register.
        unsafe { self.at.bf.reg.cast::<u64>().write_volatile(word) };
    }

    /// Sends `value` to the peer's first word as request `at`, the next one: whether it ended well.
    pub(super) fn send(&self, at: u32, value: u64) -> bool {
        let word = self.write(at, at, self.pair(), value);
        self.record(at + 1);
        self.ring(word);
        self.program.a.completion(SOON).map(|c| c.1) == Some(OK)
    }
}

/// Runs `test` in two scheduled runs, where the clock moves as the program waits.
#[track_caller]
fn runs(driver: &str, more: &str, name: &str, test: impl Fn(&SimWorld) + Copy + Send + Sync + 'static) {
    for seed in 1..=2 {
        let ran = world(driver, more, name).run_scheduled(&RunSettings::seeded(seed), move |w| test(&w));
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    }
}

/// What the test was told, one line each.
fn said(w: &SimWorld) -> Vec<String> {
    w.take_declined().iter().map(|d| format!("{d:?}")).collect()
}

#[track_caller]
fn said_once(w: &SimWorld, what: &str) {
    let said = said(w);
    assert!(said.len() == 1 && said[0].contains(what), "{what}: {said:?}");
}

#[test]
fn a_request_written_by_hand_is_sent_once_it_is_rung_and_not_before() {
    runs("mlx5_core", "", "direct-rung", |w| {
        let h = Hand::new(w);
        let word = h.write(0, 0, h.pair(), 41);
        h.record(1);
        assert_eq!(h.program.a.completion(SOON), None);
        assert_eq!(h.program.b.word(0), 0);
        h.ring(word);
        assert_eq!(h.program.a.completion(SOON).map(|c| c.1), Some(OK));
        assert_eq!(h.program.b.word(0), 41);
    });
}

#[test]
fn a_fault_of_the_card_ends_a_request_the_program_posted_itself() {
    runs("mlx5_core", ", faults: { rdma0.wc: { nth: 2, ends: REM_OP_ERR } }", "direct-fault", |w| {
        let h = Hand::new(w);
        for at in 0..2 {
            let word = h.write(at, at, h.pair(), 1);
            h.record(at + 1);
            h.ring(word);
        }
        let ends = || h.program.a.completion(SOON).map(|c| c.1);
        assert_eq!((ends(), ends()), (Some(OK), Some(ibv_wc_status::REM_OP_ERR)));
    });
}

#[test]
fn a_queue_written_wrong_fails_the_test_and_says_how() {
    let wrong = |name: &str, what: &'static str, write: fn(&Hand) -> u64, recorded: u32| {
        runs("mlx5_core", "", name, move |w| {
            let h = Hand::new(w);
            let word = write(&h);
            h.record(recorded);
            h.ring(word);
            assert_eq!(h.program.a.completion(SOON), None, "{what}");
            said_once(w, what);
        });
    };
    wrong("direct-uncounted", "which the record (0) does not count", |h| h.write(0, 0, h.pair(), 1), 0);
    wrong("direct-misplaced", "the request at block 0 says it is at block 3", |h| h.write(0, 3, h.pair(), 1) & !0xffff00, 1);
    wrong("direct-anothers", "the request at block 0 is for pair 0x7", |h| h.write(0, 0, 7, 1), 1);
    wrong("direct-overfull", "65 blocks more than the card took, in a queue of 64", |h| h.write(0, 0, h.pair(), 1), 65);
}

#[test]
fn the_library_posts_no_more_to_a_queue_the_program_wrote() {
    runs("mlx5_core", "", "direct-both", |w| {
        let h = Hand::new(w);
        let a = &h.program.a;
        // Until the program writes to it, the queue is the library's as well.
        assert_eq!(a.write(1, h.program.there(0), true), 0);
        assert_eq!(a.completion(SOON), Some((1, OK)));
        let word = h.write(1, 1, h.pair(), 5);
        h.record(2);
        h.ring(word);
        assert_eq!(a.completion(SOON).map(|c| c.1), Some(OK));
        assert_eq!(said(w), [""; 0]);
        assert_eq!(a.write(2, h.program.there(0), true), 22);
        said_once(w, "ibv_post_send on a send queue the program writes itself");
    });
}

#[test]
fn another_makers_card_is_not_driven() {
    runs("ice", "", "direct-ice", |w| {
        let p = Program::new(w, &ConnectSpec::default());
        let lib = direct(w);
        let context = p.a.pd.device().context().as_ptr();
        // SAFETY: the context is open.
        let device = unsafe { (*context).device };
        // SAFETY: an open context's device.
        assert!(!unsafe { lib.mlx5dv_is_supported(device) });
        assert_eq!(sends_of(&lib, p.a.qp.as_ptr()).0, 95);
        assert_eq!(completions_of(&lib, p.a.cq.as_ptr()).0, 95);
        assert_eq!(said(w), [""; 0]);
    });
}

#[test]
fn a_completion_queue_is_handed_over_whole_or_not_at_all() {
    runs("mlx5_core", "", "direct-cq", |w| {
        let p = Program::new(w, &ConnectSpec::default());
        let lib = direct(w);
        assert_eq!(completions_of(&lib, p.a.cq.as_ptr()).0, 95);
        said_once(w, "some pair's receives' too");
        let cq = queue(&p);
        assert_eq!(completions_of(&lib, cq.as_ptr()), (0, 64));
        let mut wc = devlib_ibverbs::abi::ibv_wc::default();
        // SAFETY: the queue is live, with room for one.
        let polled = unsafe { p.a.ops().poll_cq(cq.as_ptr(), 1, &raw mut wc) };
        assert!(polled < 0, "{polled}");
        said_once(w, "ibv_poll_cq on completion queue");
    });
}

#[test]
fn the_environment_asks_for_wide_completions() {
    runs("mlx5_core", ", env: { MLX5_CQE_SIZE: \"128\" }", "direct-wide", |w| {
        let p = Program::new(w, &ConnectSpec::default());
        assert_eq!(completions_of(&direct(w), queue(&p).as_ptr()), (0, 128));
    });
}
