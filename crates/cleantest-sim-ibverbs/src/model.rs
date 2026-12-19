//! What one model of card is: its identity, its limits, and how it behaves where the verbs leave
//! it open ([`Model`]).

use core::time::Duration;

use crate::measured::Measured;
use cleantest_sim::device::Window;
use devlib_ibverbs::{
    DeadPeer, ProviderFacts,
    abi::{ibv_atomic_cap, ibv_device_attr, ibv_device_attr_ex, ibv_gid_type, ibv_qp_cap},
};

/// The bit of `device_cap_flags` for type 2 windows tied to a pair (`IBV_DEVICE_MEM_WINDOW_TYPE_2B`).
const MEM_WINDOW_TYPE_2B: u32 = 1 << 24;
/// The bit that says the device has windows (`IBV_DEVICE_MEM_WINDOW`).
const MEM_WINDOW: u32 = 1 << 17;

/// One model of card.
#[derive(Debug)]
pub(crate) struct Model {
    /// The kernel driver that says a device entry is this model.
    pub(crate) driver: &'static str,
    pub(crate) vendor: u32,
    pub(crate) part: u32,
    pub(crate) firmware: &'static str,
    /// Measured on the real card.
    pub(crate) facts: &'static ProviderFacts,
    pub(crate) measured: &'static Measured,
    /// Type 2 windows, and 8-byte atomics.
    pub(crate) windows: bool,
    pub(crate) atomics: bool,
    /// A completion queue's entries are a power of two, less the one the card keeps.
    pub(crate) rounds_queues: bool,
    /// How the provider lays out a pair's queues, and the most bytes a request may carry inline.
    pub(crate) layout: Layout,
    pub(crate) max_inline: u32,
    /// The address table's types: each address of the port once for each.
    pub(crate) gid_types: &'static [ibv_gid_type],
    /// The vendor's code of a request no peer answered.
    pub(crate) no_answer: u32,
}

/// How a provider lays out a pair's two queues, which says how much more than it was asked for a
/// pair is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layout {
    /// `mlx5`: sends in blocks of 64 bytes, the whole queue a power of two of them.
    Blocks,
    /// `irdma`: quanta of 32 bytes, of which the queue keeps some for itself.
    Quanta,
}

pub(crate) const MODELS: [Model; 2] = [
    Model {
        driver: "mlx5_core",
        vendor: 0x02c9,
        part: 4127,
        firmware: "26.38.1002",
        facts: &ProviderFacts::MLX5,
        measured: &Measured::MLX5,
        windows: true,
        atomics: true,
        rounds_queues: true,
        layout: Layout::Blocks,
        max_inline: 828,
        gid_types: &[ibv_gid_type::ROCE_V1, ibv_gid_type::ROCE_V2],
        no_answer: 0x81,
    },
    Model {
        driver: "ice",
        vendor: 0x8086,
        part: 5531,
        firmware: "1.71",
        facts: &ProviderFacts::IRDMA,
        measured: &Measured::IRDMA,
        windows: false,
        atomics: false,
        rounds_queues: false,
        layout: Layout::Quanta,
        max_inline: 101,
        gid_types: &[ibv_gid_type::ROCE_V2],
        no_answer: 0,
    },
];

/// The requests a queue may be made for, and the pieces of one.
pub(crate) const MAX_REQUESTS: u32 = 4096;
pub(crate) const MAX_PIECES: u32 = 13;
/// The completions a queue may be made for.
pub(crate) const MAX_COMPLETIONS: u32 = 1 << 20;
/// The largest message.
pub(crate) const MAX_MESSAGE: u32 = 1 << 30;

/// How long a dead peer takes to be found by the specification's arithmetic, which the samples
/// are scaled by: each try waits `4.096 us * 2^timeout`.
fn nominal(timeout: u8, retry_cnt: u8) -> f64 {
    4.096e-6 * f64::from(1_u32 << timeout.min(31)) * (f64::from(retry_cnt) + 1.0)
}

impl Model {
    /// The model whose driver is `driver`.
    pub(crate) fn of_driver(driver: &str) -> Option<&'static Self> {
        MODELS.iter().find(|m| m.driver == driver)
    }

    /// How long a request to a peer that answers nothing takes to fail: the sample taken at this
    /// timer and count, or the nearest one scaled to them; `None` where it never does.
    pub(crate) fn dead_peer(&self, timeout: u8, retry_cnt: u8) -> Option<Window> {
        /// The longest timer at which one try was measured: its time was the same at them all.
        const TIMED: u8 = 14;
        match (timeout, retry_cnt) {
            // Asked to wait for good.
            (0, _) => None,
            (_, 0) => {
                let (least, most) = self.measured.unretried?;
                let times = 1 << timeout.saturating_sub(TIMED).min(17);
                Some(Window::new(least * times, most * times))
            }
            _ => Some(self.retried(timeout, retry_cnt)),
        }
    }

    fn retried(&self, timeout: u8, retry_cnt: u8) -> Window {
        let wanted = nominal(timeout, retry_cnt);
        let far = |s: &DeadPeer| (nominal(s.timeout, s.retry_cnt) / wanted).ln().abs();
        let Some(s) = self.facts.dead_peer.iter().min_by(|a, b| far(a).total_cmp(&far(b))) else {
            let whole = Duration::from_secs_f64(wanted);
            return Window::new(whole, whole);
        };
        let scale = wanted / nominal(s.timeout, s.retry_cnt);
        Window::new(s.least.mul_f64(scale), s.most.mul_f64(scale))
    }

    /// How long a send that found no receive waits before its next try, where the peer asks for
    /// `timer`: a third of the time three tries took at the timer they were measured with.
    pub(crate) fn no_receive_wait(&self, timer: u8) -> Window {
        let (least, most) = self.facts.no_receive_took;
        let scale = rnr_wait(timer).as_secs_f64() / rnr_wait(12).as_secs_f64() / 3.0;
        Window::new(least.mul_f64(scale), most.mul_f64(scale))
    }

    /// The entries a completion queue asked to hold `wanted` holds.
    pub(crate) fn completions_for(&self, wanted: u32) -> u32 {
        if self.rounds_queues { (wanted + 1).next_power_of_two() - 1 } else { wanted }
    }

    /// The receives a shared queue asked to hold `wanted` holds.
    pub(crate) fn shared_for(&self, wanted: u32) -> u32 {
        self.completions_for(wanted)
    }

    /// What a pair asked for `wanted` is given, and how many blocks its send queue has: the
    /// providers' own arithmetic, which the sizes they answered on a card agree with.
    pub(crate) fn sizes_for(&self, wanted: &ibv_qp_cap) -> (ibv_qp_cap, u32) {
        match self.layout {
            Layout::Blocks => blocks_for(wanted),
            Layout::Quanta => (quanta_for(wanted), 0),
        }
    }

    /// What the device answers of itself.
    pub(crate) fn attributes(&self, part: u32, firmware: &str, guid: u64) -> ibv_device_attr_ex {
        let mut name = [0; 64];
        for (to, from) in name.iter_mut().zip(firmware.bytes().take(63)) {
            *to = from.cast_signed();
        }
        let count = |n: u32| n.cast_signed();
        ibv_device_attr_ex {
            orig_attr: ibv_device_attr {
                fw_ver: name,
                node_guid: guid,
                sys_image_guid: guid,
                max_mr_size: 1 << 47,
                page_size_cap: !0xfff,
                vendor_id: self.vendor,
                vendor_part_id: part,
                max_qp: 1 << 17,
                max_qp_wr: count(MAX_REQUESTS),
                device_cap_flags: if self.windows { MEM_WINDOW | MEM_WINDOW_TYPE_2B } else { 0 },
                max_sge: count(MAX_PIECES),
                max_sge_rd: count(MAX_PIECES),
                max_cq: 1 << 16,
                max_cqe: count(MAX_COMPLETIONS),
                max_mr: 1 << 20,
                max_pd: 1 << 16,
                max_qp_rd_atom: 16,
                max_res_rd_atom: 1 << 20,
                max_qp_init_rd_atom: 16,
                atomic_cap: if self.atomics { ibv_atomic_cap::HCA } else { ibv_atomic_cap::NONE },
                max_mw: if self.windows { 1 << 20 } else { 0 },
                max_srq: 1 << 16,
                max_srq_wr: count(MAX_REQUESTS),
                max_srq_sge: count(MAX_PIECES),
                max_pkeys: 1,
                phys_port_cnt: 1,
                ..Default::default()
            },
            phys_port_cnt_ex: 1,
            ..Default::default()
        }
    }
}

/// `mlx5`'s sizes. Every request is given room for the longest head a reliable connection's may
/// have, a window's, beside its pieces or its inline bytes.
fn blocks_for(wanted: &ibv_qp_cap) -> (ibv_qp_cap, u32) {
    const BLOCK: u32 = 64;
    const HEAD: u32 = 192;
    const PIECE: u32 = 16;
    let inline = if wanted.max_inline_data == 0 { 0 } else { (4 + wanted.max_inline_data).next_multiple_of(PIECE) };
    let each = (HEAD + inline.max(wanted.max_send_sge * PIECE)).next_multiple_of(BLOCK);
    let sends = if wanted.max_send_wr == 0 { 0 } else { (wanted.max_send_wr * each).next_power_of_two() };
    let (receives, pieces) = if wanted.max_recv_wr == 0 {
        (0, 0)
    } else {
        let each = (wanted.max_recv_sge.max(1) * PIECE).next_power_of_two();
        ((wanted.max_recv_wr.next_power_of_two() * each).max(BLOCK) / each, each / PIECE)
    };
    let given = ibv_qp_cap {
        max_send_wr: sends / each,
        max_recv_wr: receives,
        max_send_sge: wanted.max_send_sge,
        max_recv_sge: pieces,
        // With no pieces and no inline bytes asked for, the provider answers four below zero.
        max_inline_data: (each - HEAD).wrapping_sub(4),
    };
    (given, sends / BLOCK)
}

/// `irdma`'s sizes: a request takes two quanta, four or eight, by what it may carry.
fn quanta_for(wanted: &ibv_qp_cap) -> ibv_qp_cap {
    /// What the send queue keeps for itself.
    const KEPT: u32 = 258;
    let (pieces, inline) = (wanted.max_send_sge, wanted.max_inline_data);
    let each = match () {
        () if pieces < 4 && inline <= 39 => 2,
        () if pieces < 8 => 4,
        () => 8,
    };
    let sends = (wanted.max_send_wr * each + KEPT).next_power_of_two() - KEPT;
    ibv_qp_cap {
        max_send_wr: sends / each,
        max_recv_wr: if wanted.max_recv_wr == 0 { 0 } else { (wanted.max_recv_wr + 1).next_power_of_two().max(8) - 1 },
        ..*wanted
    }
}

/// The time an RNR timer code asks for, as the verbs number them.
pub(crate) fn rnr_wait(code: u8) -> Duration {
    /// The 32 codes' times, in units of 10 us; code 0 is the longest.
    const TENS: [u32; 32] = [
        65_536, 1, 2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 1536, 2048, 3072, 4096, 6144, 8192, 12_288, 16_384, 24_576, 32_768, 49_152,
    ];
    Duration::from_micros(10) * TENS[usize::from(code & 31)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dead_peer_takes_the_time_measured_at_its_timer() {
        for model in &MODELS {
            for s in model.facts.dead_peer {
                let w = model.dead_peer(s.timeout, s.retry_cnt).expect("it is found");
                assert_eq!((w.least(), w.most()), (s.least, s.most), "{} {s:?}", model.driver);
            }
            let longer = model.retried(16, 7);
            assert!(longer.least() > model.retried(14, 7).most(), "{}: {longer:?}", model.driver);
            assert!(model.dead_peer(0, 7).is_none(), "a timer of 0 waits for good");
        }
    }

    #[test]
    fn three_waits_for_a_receive_take_the_time_measured() {
        for model in &MODELS {
            let (least, most) = model.facts.no_receive_took;
            let w = model.no_receive_wait(12);
            let near = |a: Duration, b: Duration| a.abs_diff(b) < Duration::from_micros(1);
            assert!(near(w.least() * 3, least) && near(w.most() * 3, most), "{}: {w:?}", model.driver);
        }
        assert_eq!(rnr_wait(12), Duration::from_micros(640));
    }

    #[test]
    fn a_queue_holds_at_least_what_was_asked() {
        let [mlx5, irdma] = &MODELS;
        assert_eq!((mlx5.completions_for(4), mlx5.completions_for(64), mlx5.shared_for(10)), (7, 127, 15));
        assert_eq!((irdma.completions_for(4), irdma.shared_for(10)), (4, 10));
    }

    /// Sends, receives, the pieces of each, and inline bytes: asked, and answered by the cards.
    #[test]
    fn a_pair_is_given_what_the_real_card_gives() {
        type Sizes = [u32; 5];
        let cap = |[max_send_wr, max_recv_wr, max_send_sge, max_recv_sge, max_inline_data]: Sizes| ibv_qp_cap {
            max_send_wr,
            max_recv_wr,
            max_send_sge,
            max_recv_sge,
            max_inline_data,
        };
        let sizes = |c: &ibv_qp_cap| [c.max_send_wr, c.max_recv_wr, c.max_send_sge, c.max_recv_sge, c.max_inline_data];
        let [mlx5, irdma] = &MODELS;
        let answered: [(Sizes, Sizes, u32); 10] = [
            ([16, 16, 1, 1, 0], [16, 16, 1, 1, 60], 64),
            ([16, 16, 1, 1, 96], [25, 16, 1, 1, 124], 128),
            ([64, 64, 1, 1, 220], [73, 64, 1, 1, 252], 512),
            ([1, 1, 1, 1, 0], [1, 4, 1, 1, 60], 4),
            ([100, 100, 13, 13, 0], [146, 128, 13, 16, 252], 1024),
            ([256, 1, 1, 3, 60], [256, 1, 1, 4, 60], 1024),
            ([3, 3, 8, 1, 512], [5, 4, 8, 1, 572], 64),
            ([10, 0, 4, 1, 0], [16, 0, 4, 0, 60], 64),
            ([16, 16, 0, 0, 0], [21, 16, 0, 1, 0_u32.wrapping_sub(4)], 64),
            ([16, 16, 1, 1, 189], [18, 16, 1, 1, 252], 128),
        ];
        for (asked, given, blocks) in answered {
            let (cap, has) = mlx5.sizes_for(&cap(asked));
            assert_eq!((sizes(&cap), has), (given, blocks), "{asked:?}");
        }
        for (asked, given) in [
            ([16, 16, 1, 1, 0], [127, 31, 1, 1, 0]),
            ([16, 16, 1, 1, 60], [63, 31, 1, 1, 60]),
            ([10, 10, 2, 2, 30], [127, 15, 2, 2, 30]),
            ([1, 1, 1, 1, 0], [127, 7, 1, 1, 0]),
            ([100, 100, 3, 3, 90], [191, 127, 3, 3, 90]),
        ] {
            assert_eq!(sizes(&irdma.sizes_for(&cap(asked)).0), given, "{asked:?}");
        }
    }
}
