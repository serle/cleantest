//! The suite: [`Suite`], which opens the rig, checks it, and runs every case.

use core::mem::size_of;
use core::ptr;

use cleantest_conformance::{Armed, Stop, SuiteReport};
use devlib_ibverbs::abi;
use devlib_ibverbs::{Facts, Pd, ProviderFacts};
use worldports::World;

use crate::conformance::cases;
use crate::conformance::link::{Link, LinkSpec, Side, require};
use crate::conformance::rig::{Identity, Port, Rig};
use crate::conformance::tables::{Library, Ops, Verbs};
use crate::measured::Measured;

/// The condition the last case asks of [`Armed::provoke`]: the device of side `a` goes away
/// for good, as after a fatal error of the card.
pub const DEVICE_FATAL: &str = "device_fatal";

/// The condition `verbs_port_down` asks for: the port of the device goes down, and stays down.
pub const PORT_DOWN: &str = "port_down";
/// The port of the device comes back, after [`PORT_DOWN`].
pub const PORT_UP: &str = "port_up";

/// What every case is given: the rig, opened.
pub(crate) struct Bench<'r, A: Armed> {
    pub(crate) armed: &'r A,
    pub(crate) verbs: Library<A::World>,
    pub(crate) a: Side<A::World>,
    pub(crate) b: Side<A::World>,
    facts: Option<&'static ProviderFacts>,
    measured: Option<&'static Measured>,
}

impl<A: Armed> Bench<'_, A> {
    fn open<'r>(armed: &'r A, rig: &Rig) -> Result<Bench<'r, A>, Stop> {
        let verbs = Verbs::resolve(armed.world()).map_err(|e| Stop::Environment(format!("libibverbs does not bind: {e}")))?;
        let (a, facts) = side(&verbs, &rig.a, &rig.identity)?;
        let (b, _) = side(&verbs, &rig.b, &rig.identity)?;
        Ok(Bench {
            armed,
            verbs,
            a,
            b,
            facts: facts.provider.facts(),
            measured: Measured::of(facts.provider),
        })
    }

    /// Two fresh pairs, connected.
    pub(crate) fn link(&self, spec: LinkSpec) -> Result<Link<'_, A::World>, Stop> {
        Link::connect(&self.verbs, [&self.a, &self.b], spec)
    }

    /// The provider's facts. A case that compares with them says first what it saw.
    pub(crate) fn facts(&self, seen: impl FnOnce() -> String) -> Result<&ProviderFacts, Stop> {
        self.facts.ok_or_else(|| Stop::Failed(format!("no facts for this provider; observed {}", seen())))
    }
}

impl<A: Armed> Bench<'_, A> {
    /// What was measured of the provider beside its facts; as [`facts`](Self::facts).
    pub(crate) fn measured(&self, seen: impl FnOnce() -> String) -> Result<&Measured, Stop> {
        self.measured.ok_or_else(|| Stop::Failed(format!("nothing was measured of this provider; observed {}", seen())))
    }

    /// Whether both sides are one port, so the traffic turns round inside the card.
    pub(crate) fn one_port(&self) -> bool {
        self.a.name == self.b.name
    }
}

/// Opens one side of the rig and checks that it is the card declared.
fn side<W: World>(verbs: &Library<W>, port: &Port, declared: &Identity) -> Result<(Side<W>, Facts), Stop> {
    let name = &port.device;
    let pd = Pd::open(verbs, name).map_err(|e| Stop::Environment(format!("{name} does not open: {}", e.error())))?;
    let ctx = pd.device().context().as_ptr();
    // SAFETY: the context is open, and the side holds its domain, which holds it.
    let ops = unsafe { verbs.resolve_for::<Ops>(ctx) }.map_err(|e| Stop::Environment(format!("{name}'s functions do not bind: {e}")))?;

    let mut attr = abi::ibv_device_attr_ex::default();
    let size = size_of::<abi::ibv_device_attr_ex>();
    // SAFETY: the context is open and `attr` is valid for a write of its size.
    let code = unsafe { ops.query_device_ex(ctx, ptr::null(), &raw mut attr, size) };
    require(code == 0, || format!("{name}: query_device_ex: {code}"))?;
    let is = &attr.orig_attr;
    let firmware: String = is.fw_ver.iter().map(|c| char::from(c.cast_unsigned())).take_while(|c| *c != '\0').collect();
    let same = (is.vendor_id, is.vendor_part_id) == (declared.vendor, declared.part) && declared.firmware.as_ref().is_none_or(|f| *f == firmware);
    if !same {
        return Err(Stop::Environment(format!(
            "{name} is vendor {:#06x} part {} firmware {firmware}, not {declared:?}",
            is.vendor_id, is.vendor_part_id
        )));
    }

    let mut gid = abi::ibv_gid { raw: [0; 16] };
    // SAFETY: the context is open and `gid` is valid for the write.
    let code = unsafe { verbs.ibv_query_gid(ctx, 1, i32::from(port.gid), &raw mut gid) };
    // SAFETY: every bit pattern is 16 bytes.
    let gid = unsafe { gid.raw };
    if code != 0 || gid == [0; 16] {
        return Err(Stop::Environment(format!("{name}: port 1 has no GID {}", port.gid)));
    }
    let side = Side {
        name: name.clone(),
        pd,
        ops,
        gid_index: port.gid,
        gid,
    };
    Ok((side, Facts::from_attr(&attr)))
}

/// The verbs conformance cases over one rig.
#[derive(Clone, Debug)]
pub struct Suite {
    rig: Rig,
}

impl Suite {
    /// The suite over `rig`.
    #[must_use]
    pub const fn new(rig: Rig) -> Self {
        Self { rig }
    }

    /// Runs every case in `armed`'s world and reports each.
    ///
    /// A rig that does not open, or is not the card it was declared to be, is the report's one
    /// entry, `rig`.
    ///
    /// It makes queue pairs, completion queues and 64 KiB registrations on both ports and sends
    /// traffic between them, and destroys what it made. It changes a port only through
    /// [`Armed::provoke`]: it asks for [`PORT_DOWN`], and then always for [`PORT_UP`].
    pub fn run<A: Armed>(&self, armed: &A) -> SuiteReport {
        let mut report = SuiteReport::default();
        match Bench::open(armed, &self.rig) {
            Ok(bench) => {
                for (name, case) in cases::all::<A>() {
                    report.record(name, case(&bench));
                }
            }
            Err(stop) => report.record("rig", Err(stop)),
        }
        report
    }
}
