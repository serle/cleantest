//! The suite: [`Suite`], which starts the environment, checks the rig, and runs every case.

use core::{
    cell::{Cell, RefCell},
    ffi::CStr,
};
use std::ffi::CString;

use cleantest_conformance::{Armed, Stop, SuiteReport};
use devlib_dpdk::{Eal, Mempool, MempoolSpec, abi};
use worldports::World;

use super::{
    bench::Bench,
    cases,
    far::{Far, FarPort},
    rig::{Rig, Wire},
    tables::{Dpdk, Library},
};
use crate::model::Model;

/// The DPDK conformance cases over one rig.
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

    /// Runs every case in `armed`'s world, the far end being the port the rig names, and reports
    /// each.
    ///
    /// A rig that does not open, or is not what it was declared to be, is the report's one entry,
    /// `rig`.
    ///
    /// It starts DPDK's environment and ends it, which a process does once. Nothing else in the
    /// process may use DPDK, and standard input must be no descriptor the process needs: DPDK
    /// may write to it. What it changes on the port (its address filters, its MTU) it puts back.
    pub fn run<A: Armed>(&self, armed: &A) -> SuiteReport {
        self.judge(armed, None)
    }

    /// As [`run`](Self::run), with `wire` at the far end.
    pub fn run_over<A: Armed>(&self, armed: &A, wire: &mut dyn Wire) -> SuiteReport {
        self.judge(armed, Some(wire))
    }

    fn judge<'r, A: Armed>(&'r self, armed: &'r A, wire: Option<&'r mut dyn Wire>) -> SuiteReport {
        let mut report = SuiteReport::default();
        match self.open(armed, wire) {
            Ok(bench) => {
                for (name, case) in cases::all::<A>() {
                    report.record(name, case(&bench));
                }
                for (name, end) in cases::last(bench) {
                    report.record(name, end);
                }
            }
            Err(stop) => report.record("rig", Err(stop)),
        }
        report
    }

    fn open<'r, A: Armed>(&'r self, armed: &'r A, wire: Option<&'r mut dyn Wire>) -> Result<Bench<'r, A>, Stop> {
        let unfit = |why: String| Stop::Environment(why);
        let dpdk = Dpdk::resolve(armed.world()).map_err(|e| unfit(format!("DPDK does not bind: {e}")))?;
        let eal = self.start(&dpdk)?;
        let port = number(&dpdk, &self.rig.port)?;
        let mut info = abi::rte_eth_dev_info::default();
        // SAFETY: the port exists, and `info` is valid for the write.
        let code = unsafe { dpdk.rte_eth_dev_info_get(port, &raw mut info) };
        if code != 0 {
            return Err(unfit(format!("{}: info answered {code}", self.rig.port)));
        }
        // SAFETY: the driver's own name, which lives while the environment does.
        let driver = unsafe { CStr::from_ptr(info.driver_name) };
        if driver.to_bytes() != self.rig.driver.as_bytes() {
            return Err(unfit(format!("{} is driven by {driver:?}, not {}", self.rig.port, self.rig.driver)));
        }
        let model = Model::of(driver.to_bytes()).ok_or_else(|| unfit(format!("nothing was measured of {driver:?}")))?;
        let mut address = abi::rte_ether_addr { addr_bytes: [0; 6] };
        // SAFETY: the port exists, and `address` is valid for the write.
        let code = unsafe { dpdk.rte_eth_macaddr_get(port, &raw mut address) };
        if code != 0 {
            return Err(unfit(format!("{}: its address answered {code}", self.rig.port)));
        }
        let far = match (wire, &self.rig.far) {
            (Some(wire), _) => Far::Wire(wire),
            (None, Some(name)) => Far::Port(FarPort::start(&dpdk, &eal, number(&dpdk, name)?)?),
            (None, None) => return Err(unfit("the rig names no far port, and no wire was given".into())),
        };
        let spec = MempoolSpec {
            name: c"near",
            packets: 8191,
            cache: 0,
            private: 0,
            room: 2176,
            node: None,
        };
        let pool = Mempool::new(&dpdk, &eal, spec).map_err(|e| unfit(format!("the suite's pool: {}", e.error())))?;
        Ok(Bench {
            armed,
            dpdk,
            port,
            model,
            address: address.addr_bytes,
            far: RefCell::new(far),
            pool,
            eal,
            next: Cell::new(1),
        })
    }

    /// Starts the environment with the rig's ports, and one worker beside the calling thread.
    fn start<W: World>(&self, dpdk: &Library<W>) -> Result<Eal<W>, Stop> {
        let allow = match &self.rig.options {
            Some(options) => format!("{},{options}", self.rig.port),
            None => self.rig.port.clone(),
        };
        let mut args = vec!["--in-memory", "--no-telemetry", "--lcores", "0,1", "-m", "1024", "--log-level", "*:error", "-a", &allow];
        if let Some(far) = &self.rig.far {
            args.extend(["-a", far]);
        }
        // SAFETY: `run` asks of its caller that standard input is no descriptor it needs.
        unsafe { Eal::init(dpdk, &args) }.map_err(|e| Stop::Environment(format!("the environment does not start: {}", e.error())))
    }
}

/// The number of the port called `name`.
fn number<W: World>(dpdk: &Library<W>, name: &str) -> Result<u16, Stop> {
    let text = CString::new(name).map_err(|_| Stop::Environment(format!("{name:?} is no port's name")))?;
    let mut port = 0;
    // SAFETY: a C string, and a place for the number.
    let code = unsafe { dpdk.rte_eth_dev_get_port_by_name(text.as_ptr(), &raw mut port) };
    if code == 0 {
        Ok(port)
    } else {
        Err(Stop::Environment(format!("no port is called {name}: {code}")))
    }
}
