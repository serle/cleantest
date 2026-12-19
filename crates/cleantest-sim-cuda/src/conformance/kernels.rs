//! The kernels the cases launch: their PTX, which a real driver compiles, and their twins, which
//! the simulated one runs ([`twins`]).

use core::ffi::CStr;

use cleantest_sim::device::Want;

use crate::{Step, Twin};

/// `store(out, value)`: one 64-bit store.
///
/// `halves(out, words, value, said, gate)`: writes the first half of `words` words, says so by
/// storing 1 at `said`, spins until `gate` is not zero, and writes the rest. The spin is bounded,
/// so a kernel nobody lets go on ends all the same: the card may be driving a display.
pub(super) const MODULE: &CStr = c"
.version 6.4
.target sm_52
.address_size 64

.visible .entry store(.param .u64 store_out, .param .u64 store_value)
{
    .reg .b64 %rd<3>;
    ld.param.u64 %rd1, [store_out];
    ld.param.u64 %rd2, [store_value];
    st.global.u64 [%rd1], %rd2;
    ret;
}

.visible .entry halves(.param .u64 halves_out, .param .u64 halves_words, .param .u64 halves_value,
                       .param .u64 halves_said, .param .u64 halves_gate)
{
    .reg .b64 %rd<12>;
    .reg .pred %p<4>;
    ld.param.u64 %rd1, [halves_out];
    ld.param.u64 %rd2, [halves_words];
    ld.param.u64 %rd3, [halves_value];
    ld.param.u64 %rd4, [halves_said];
    ld.param.u64 %rd5, [halves_gate];
    shr.u64 %rd6, %rd2, 1;
    mov.u64 %rd7, 0;
first:
    setp.ge.u64 %p1, %rd7, %rd6;
    @%p1 bra say;
    st.global.u64 [%rd1], %rd3;
    add.u64 %rd1, %rd1, 8;
    add.u64 %rd7, %rd7, 1;
    bra first;
say:
    membar.sys;
    mov.u64 %rd10, 1;
    st.global.u64 [%rd4], %rd10;
    mov.u64 %rd8, 0;
held:
    ld.volatile.global.u64 %rd9, [%rd5];
    setp.ne.u64 %p2, %rd9, 0;
    @%p2 bra rest;
    add.u64 %rd8, %rd8, 1;
    setp.lt.u64 %p3, %rd8, 50000;
    @%p3 bra held;
rest:
    setp.ge.u64 %p1, %rd7, %rd2;
    @%p1 bra done;
    st.global.u64 [%rd1], %rd3;
    add.u64 %rd1, %rd1, 8;
    add.u64 %rd7, %rd7, 1;
    bra rest;
done:
    ret;
}
";

/// The twins of both.
pub(super) fn twins() -> [Twin; 2] {
    let store = Twin::of("store", [8, 8], |k| k.store(k.u64(0), k.u64(1)));
    let halves = Twin::in_steps("halves", [8; 5], |k| {
        let (out, words, value) = (k.u64(0), k.u64(1), k.u64(2));
        let half = words / 2;
        let part = if k.step() == 0 { 0..half } else { half..words };
        for n in part {
            k.store(out + n * 8, value);
        }
        if k.step() > 0 {
            return Step::Done;
        }
        k.fence();
        k.store(k.u64(3), 1);
        Step::Until(k.u64(4), Want::Equal(1))
    });
    [store, halves]
}
