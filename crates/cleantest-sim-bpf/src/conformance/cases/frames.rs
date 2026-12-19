//! Programs on a port, and the frames each verdict sends on.

use cleantest_conformance::Stop;
use devlib_bpf::{Link, LinkSpec, abi::bpf_xdp_query_opts, attached, codes};

use super::{Bench, failed, maps, require, same};
use crate::conformance::{
    Judged,
    frame::{self, Ask},
};

/// What came out of a port: each frame's number, and how often the program touched it.
pub(super) type Came = Vec<(u64, u8)>;

fn read(frames: &[Vec<u8>]) -> Came {
    frames.iter().filter_map(|f| frame::read(f)).collect()
}

impl<A: Judged> Bench<'_, A> {
    pub(super) fn is_attached(&self) -> Result<bool, Stop> {
        Ok(attached(&self.lib, self.port).map_err(|e| failed("the query")(&e))?.any())
    }
    /// Checks that the stack was given `stack`, and the far end `back`, and neither anything else.
    pub(super) fn came(&mut self, what: &str, stack: &[(u64, u8)], back: &[(u64, u8)]) -> Result<(), Stop> {
        let got = (read(&self.cable.stack(stack.len())), read(&self.cable.back(back.len())));
        same(&format!("{what}: to the stack, and back"), &got, &(stack.to_vec(), back.to_vec()))
    }
}

/// With nothing on the port every frame goes to the stack, untouched.
pub(super) fn no_program<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    let object = bench.loaded()?;
    let on = bench.attached(&object, c"way")?;
    bench.detached(on)?;
    let sent = [Ask::Abort, Ask::Drop, Ask::SendBack].map(|ask| (bench.send(ask), 0));
    bench.came("with no program", &sent, &[])
}

pub(super) fn attach_and_detach<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    let object = bench.loaded()?;
    let pass = object.program(&bench.lib, c"pass").map_err(|e| failed("the program")(&e))?;
    require(!bench.is_attached()?, || "the port has a program before the suite's".into())?;
    let link = bench.link(&object, c"pass", bench.port)?;
    let state = attached(&bench.lib, bench.port).map_err(|e| failed("the query")(&e))?;
    let one = state.is_native() && state.driver_program != 0 && state.generic_program == 0;
    require(one && state.features & 3 == 3, || format!("after an attach: {state:?}"))?;
    let refused = |ifindex| {
        // SAFETY: the suite's port, which has a program, or no port at all.
        let again = unsafe { Link::new(&bench.lib, LinkSpec { program: pass, ifindex }) };
        again.err().and_then(|e| e.error().raw_os_error())
    };
    same("a second program", &refused(bench.port), &Some(codes::EBUSY.get()))?;
    same("a program on no port", &refused(0x00ff_ffff), &Some(codes::EINVAL.get()))?;

    // The link keeps the program when its object goes.
    drop(object);
    require(bench.is_attached()?, || "the program went with its object".into())?;
    link.detach().map_err(|e| failed("the detach")(&e))?;
    require(!bench.is_attached()?, || "the program stayed after its link".into())?;

    let mut opts = bpf_xdp_query_opts::sized();
    opts.prog_id = 0x5a;
    // SAFETY: options of their own size.
    let answer = unsafe { bench.lib.bpf_xdp_query(0x00ff_ffff, 0, &raw mut opts) };
    same("a query of no port", &(answer, opts.prog_id, opts.feature_flags), &(-libc::ENODEV, 0, 0))?;
    // SAFETY: as above.
    same("a query of interface 0", &unsafe { bench.lib.bpf_xdp_query(0, 0, &raw mut opts) }, &-libc::ERANGE)?;
    opts.sz = 4;
    // SAFETY: options that say less than their size.
    let answer = unsafe { bench.lib.bpf_xdp_query(bench.port.cast_signed(), 0, &raw mut opts) };
    same("a query with no room", &answer, &-codes::EINVAL.get())
}

/// Each frame goes where the program says, and nowhere else, whatever went before it.
pub(super) fn verdicts<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    let object = bench.loaded()?;
    let on = bench.attached(&object, c"way")?;
    let alone = [
        (Ask::Abort, 0, 0),
        (Ask::Drop, 0, 0),
        (Ask::Pass, 1, 0),
        (Ask::SendBack, 0, 1),
        (Ask::SocketOrPass, 1, 0),
        (Ask::SocketOrDrop, 0, 0),
    ];
    for (ask, stack, back) in alone {
        let sent = [(bench.send(ask), 1)];
        bench.came(&format!("{ask:?}"), &sent[..stack], &sent[..back])?;
    }
    // Mixed, in unequal numbers.
    let mixed = [Ask::Pass, Ask::SendBack, Ask::Drop, Ask::Pass, Ask::Abort, Ask::Pass, Ask::SendBack];
    let sent = mixed.map(|ask| (ask, (bench.send(ask), 1)));
    let of = |which| sent.iter().filter(|(ask, _)| *ask == which).map(|(_, came)| *came).collect::<Came>();
    bench.came("mixed", &of(Ask::Pass), &of(Ask::SendBack))?;

    let (seen, last) = (maps::map(bench, &object, c"seen")?, maps::map(bench, &object, c"last")?);
    let counts = [0, 1, 2, 3, 4, 5].map(|key| maps::value(bench, seen, key).ok().flatten());
    same("the program's counts", &counts, &[2, 2, 4, 3, 1, 1].map(Some))?;
    // The hash holds four: the two ways that came last found it full.
    let full = [4, 5].map(|key| maps::value(bench, last, key));
    same("the program's writes to a full hash", &full, &[Ok(None), Ok(None)])?;
    same("the program's last write", &maps::value(bench, last, 3), &Ok(of(Ask::SendBack).last().map(|(n, _)| *n)))?;
    bench.detached(on)
}
