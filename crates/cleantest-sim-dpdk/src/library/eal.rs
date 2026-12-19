//! The environment: its start and its end, the lcores, and threads that take a number.

use core::{
    ffi::{c_char, c_int, c_uint, c_void},
    mem, slice,
    time::Duration,
};
use std::collections::BTreeSet;

use cleantest_sim::provider::{LibraryThread, Provider, fake};
use devlib_dpdk as dpdk;
use devlib_dpdk::abi::{LCORE_ID_ANY, lcore_function_t, rte_epoll_event, rte_iova_mode, rte_proc_type_t};
use worldports::prelude::*;

use super::{EINVAL, Port, Refused, code, held, lcore, rte_errno, set_lcore, text};
use crate::{nic::DpdkNic, pool::LCORES};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    NotStarted,
    Started,
    Ended,
}

/// A function launched on a worker.
#[derive(Clone, Copy, Debug)]
struct Job {
    function: lcore_function_t,
    arg: *mut c_void,
}

// SAFETY: handing the pointer to the worker's thread is what `rte_eal_remote_launch` is for; the
// program's function answers for what it does with it there.
unsafe impl Send for Job {}

#[derive(Clone, Debug)]
struct Worker {
    lcore: c_uint,
    thread: LibraryThread,
    /// What it was told to run, until it has.
    told: Option<Job>,
    /// What its last function answered.
    answer: c_int,
}

/// Which devices of the PCI bus the environment may use, by address.
#[derive(Clone, Debug, Default)]
pub(super) struct Devices {
    /// Those allowed; all of them where it is `None`.
    allowed: Option<Vec<String>>,
    blocked: Vec<String>,
}

/// Whether `address`, written in full or without its domain, is the device at `pci`.
fn is_at(address: &str, pci: &str) -> bool {
    address == pci || pci.strip_prefix("0000:") == Some(address)
}

impl Devices {
    pub(super) fn has_bus(&self) -> bool {
        self.allowed.as_ref().is_none_or(|all| !all.is_empty())
    }
    pub(super) fn allow(&self, pci: &str) -> bool {
        let names = |list: &[String]| list.iter().any(|name| is_at(name, pci));
        self.allowed.as_deref().is_none_or(names) && !names(&self.blocked)
    }
}

/// The environment of one world.
#[derive(Clone, Debug, Default)]
pub(super) struct Environment {
    stage: Stage,
    workers: Vec<Worker>,
    /// The numbers in use: the main lcore's, the workers', and those of registered threads.
    lcores: BTreeSet<c_uint>,
    registered: BTreeSet<c_uint>,
    pub(super) no_huge: bool,
    pub(super) devices: Devices,
}

impl Environment {
    pub(super) fn is_started(&self) -> bool {
        self.stage == Stage::Started
    }
    fn worker(&mut self, lcore: c_uint) -> Option<&mut Worker> {
        self.workers.iter_mut().find(|w| w.lcore == lcore)
    }
}

/// What the arguments say, as far as the simulated library has a use for it.
#[derive(Debug, Default)]
struct Arguments {
    lcores: BTreeSet<c_uint>,
    devices: Devices,
    no_huge: bool,
}

/// The numbers of `0-3,6` and `(0-3)@5`: what stands before an `@`, whatever the CPUs are.
fn numbers(list: &str) -> Option<BTreeSet<c_uint>> {
    let mut all = BTreeSet::new();
    for item in list.split(',') {
        let item = item.split('@').next()?.trim_matches(['(', ')']);
        let (from, to) = item.split_once('-').unwrap_or((item, item));
        let (from, to): (c_uint, c_uint) = (from.parse().ok()?, to.parse().ok()?);
        if from > to || to as usize >= LCORES {
            return None;
        }
        all.extend(from..=to);
    }
    Some(all)
}

fn mask(text: &str) -> Option<BTreeSet<c_uint>> {
    let bits = u128::from_str_radix(text.trim_start_matches("0x"), 16).ok()?;
    Some((0..128).filter(|i| bits >> i & 1 == 1).collect())
}

/// An option and the value written with it: `--lcores=0`, `-m256`, `-c 0x1` in one argument.
fn split(arg: &str) -> (&str, Option<String>) {
    if arg.starts_with("--") {
        return arg.split_once('=').map_or((arg, None), |(key, value)| (key, Some(value.to_owned())));
    }
    match arg.split_at_checked(2) {
        Some((key, value)) if !value.is_empty() => (key, Some(value.trim_start_matches(['=', ' ']).to_owned())),
        _ => (arg, None),
    }
}

/// Reads the arguments: `None` where one is wrong, `Err` where one is right and not simulated.
fn arguments(line: &[String]) -> Result<Option<Arguments>, String> {
    let mut said = Arguments::default();
    let mut args = line.iter();
    while let Some(arg) = args.next() {
        let (key, joined) = split(arg);
        let mut value = || joined.clone().or_else(|| args.next().cloned());
        match key {
            "--" => break,
            "--lcores" | "-l" => match value().as_deref().and_then(numbers) {
                Some(lcores) => said.lcores = lcores,
                None => return Ok(None),
            },
            "-c" => match value().as_deref().and_then(mask) {
                Some(lcores) => said.lcores = lcores,
                None => return Ok(None),
            },
            "-a" | "--allow" => {
                let Some(device) = value() else { return Ok(None) };
                let card = device.split(',').next().map(str::to_owned);
                said.devices.allowed.get_or_insert_default().extend(card);
            }
            "-b" | "--block" => {
                let Some(device) = value() else { return Ok(None) };
                said.devices.blocked.push(device);
            }
            "--vdev" => return Err(format!("{key} is not simulated")),
            // The one process there is, is the first.
            "--proc-type" => match value().as_deref() {
                Some("auto" | "primary") => {}
                Some("secondary") => return Err("a secondary process is not simulated".into()),
                _ => return Ok(None),
            },
            "--iova-mode" => match value().as_deref() {
                Some("va") => {}
                Some("pa") => return Err("physical addresses for the cards are not simulated".into()),
                _ => return Ok(None),
            },
            "--no-pci" => said.devices.allowed = Some(Vec::new()),
            "--no-huge" => said.no_huge = true,
            "--in-memory" | "--no-telemetry" | "--legacy-mem" | "--huge-unlink" | "--no-shconf" | "--no-hpet" | "--match-allocations" | "--single-file-segments" => {}
            "-m" | "-n" | "-r" | "-d" | "--log-level" | "--file-prefix" | "--vfio-vf-token" | "--socket-mem" | "--main-lcore" | "--huge-dir" | "--base-virtaddr" => {
                if value().is_none() {
                    return Ok(None);
                }
            }
            _ => return Ok(None),
        }
    }
    let both = |one: &str, other: &str| [one, other].iter().all(|key| line.iter().any(|arg| arg == key));
    if said.devices.allowed.is_some() && !said.devices.blocked.is_empty() || both("--in-memory", "--huge-unlink") {
        return Ok(None);
    }
    if said.lcores.is_empty() {
        said.lcores.insert(0);
    }
    Ok(Some(said))
}

/// # Safety
///
/// None: the C type alone makes it unsafe.
pub(super) unsafe extern "C" fn rte_version() -> *const c_char {
    c"DPDK 25.11.3".as_ptr()
}

/// Starts the environment, and answers how many arguments were its own. The ports are the
/// allowed cards, in the order of their PCI addresses.
#[fake(entry = dpdk::rte_eal_init, convention = rte_errno)]
pub(super) unsafe extern "C" fn rte_eal_init(e: &Provider<'_>, argc: c_int, argv: *mut *mut c_char) -> Result<c_int, Refused> {
    let count = usize::try_from(argc).ok().filter(|n| *n > 0 && !argv.is_null()).ok_or(EINVAL)?;
    // SAFETY: the caller's array of `argc` pointers.
    let args = unsafe { slice::from_raw_parts(argv, count) };
    // SAFETY: each is a C string, by the caller's promise.
    let args: Vec<String> = args[1..].iter().filter_map(|a| unsafe { text(*a) }).collect();
    start(e, &args)?;
    Ok(argc - 1)
}

/// Starts the environment with `args`, the program's name left out.
pub(super) fn start(e: &Provider<'_>, args: &[String]) -> Result<(), Refused> {
    if held(e, |l| l.environment.stage != Stage::NotStarted) {
        return Err(code(libc::EALREADY));
    }
    let said = match arguments(args) {
        Ok(Some(said)) => said,
        Ok(None) => return Err(EINVAL),
        Err(why) => {
            e.fail(format!("rte_eal_init: {why}"));
            return Err(EINVAL);
        }
    };
    let ports = ports_of(e, &said);
    let mut lcores = said.lcores.iter().copied();
    let main = lcores.next().unwrap_or(0);
    let worker = |lcore| Worker {
        lcore,
        thread: e.spawn(&format!("rte-worker-{lcore}"), move |e| work(e, lcore)),
        told: None,
        answer: 0,
    };
    let workers = lcores.map(worker).collect();
    held(e, |l| {
        l.environment = Environment {
            stage: Stage::Started,
            workers,
            lcores: said.lcores,
            registered: BTreeSet::new(),
            no_huge: said.no_huge,
            devices: said.devices,
        };
        l.ports = ports;
    });
    set_lcore(e, main);
    // It loads its drivers' files, and those the Ethernet devices'.
    e.load("librte_ethdev.so.26");
    Ok(())
}

/// The allowed cards as ports.
fn ports_of(e: &Provider<'_>, said: &Arguments) -> Vec<Option<Port>> {
    let port = |card| e.card(card, |nic: &mut DpdkNic, _| said.devices.allow(nic.pci()).then(|| Port::new(card, nic.pci(), nic.model())));
    let mut ports: Vec<Port> = e.cards::<DpdkNic>().into_iter().filter_map(|(_, card)| port(card)).collect();
    ports.sort_by(|a, b| a.name().cmp(b.name()));
    ports.into_iter().map(Some).collect()
}

/// Ends the environment: its memory is gone from here, every pool's with it.
#[fake(entry = dpdk::rte_eal_cleanup, convention = rte_errno)]
pub(super) extern "C" fn rte_eal_cleanup(e: &Provider<'_>) -> Result<c_int, Refused> {
    if held(e, |l| l.environment.stage != Stage::Started) {
        return Err(code(libc::EALREADY));
    }
    let (ports, workers, pools) = held(e, |l| {
        l.environment.stage = Stage::Ended;
        (mem::take(&mut l.ports), mem::take(&mut l.environment.workers), mem::take(&mut l.pools))
    });
    for port in ports.into_iter().flatten() {
        // The packets it held go with the pools' pages.
        e.card(port.card, |nic, _| nic.stop());
    }
    workers.iter().for_each(|w| w.thread.stop());
    pools.values().for_each(|p| p.memory().retire());
    Ok(0)
}

#[fake(entry = dpdk::rte_eal_process_type)]
pub(super) extern "C" fn rte_eal_process_type(_: &Provider<'_>) -> rte_proc_type_t {
    rte_proc_type_t::PRIMARY
}

#[fake(entry = dpdk::rte_eal_iova_mode)]
pub(super) extern "C" fn rte_eal_iova_mode(e: &Provider<'_>) -> rte_iova_mode {
    if held(e, |l| l.environment.stage == Stage::NotStarted) {
        rte_iova_mode::DC
    } else {
        rte_iova_mode::VA
    }
}

#[fake(entry = dpdk::rte_lcore_count)]
pub(super) extern "C" fn rte_lcore_count(e: &Provider<'_>) -> c_uint {
    held(e, |l| c_uint::try_from(l.environment.lcores.len()).unwrap_or(c_uint::MAX))
}

/// One turn of a worker's thread.
fn work(e: &Provider<'_>, number: c_uint) {
    set_lcore(e, number);
    let told = held(e, |l| l.environment.worker(number).and_then(|w| w.told));
    let Some(job) = told else { return };
    // SAFETY: the function and its argument are the program's, launched to run here, once.
    let answer = e.call_program::<dpdk::rte_eal_remote_launch, _>(|| unsafe { (job.function)(job.arg) });
    held(e, |l| {
        if let Some(worker) = l.environment.worker(number) {
            (worker.told, worker.answer) = (None, answer);
        }
    });
}

/// Launches a function on a worker: `EBUSY` for one that still runs its last.
#[fake(entry = dpdk::rte_eal_remote_launch, on = worker_id)]
pub(super) unsafe extern "C" fn rte_eal_remote_launch(e: &Provider<'_>, f: lcore_function_t, arg: *mut c_void, worker_id: c_uint) -> Result<c_int, Refused> {
    let thread = held(e, |l| {
        let worker = l.environment.worker(worker_id)?;
        let waits = worker.told.is_none();
        if waits {
            worker.told = Some(Job { function: f, arg });
        }
        Some(waits.then(|| worker.thread.clone()))
    });
    let Some(thread) = thread else {
        e.fail(format!("rte_eal_remote_launch: lcore {worker_id} is no worker; DPDK would write to descriptor 0"));
        return Err(code(libc::EPIPE));
    };
    thread.ok_or(code(libc::EBUSY))?.wake();
    Ok(0)
}

/// Waits for a worker, and answers what its last function did: 0 for one that ran none.
#[fake(entry = dpdk::rte_eal_wait_lcore, on = worker_id)]
pub(super) extern "C" fn rte_eal_wait_lcore(e: &Provider<'_>, worker_id: c_uint) -> c_int {
    const LOOK: Duration = Duration::from_micros(10);
    loop {
        let answer = held(e, |l| {
            let Some(worker) = l.environment.worker(worker_id) else { return Some(0) };
            worker.told.is_none().then_some(worker.answer)
        });
        if let Some(answer) = answer {
            return answer;
        }
        let clock = e.clock();
        clock.sleep_by(clock.now() + LOOK);
    }
}

/// Gives the calling thread the next free lcore number, and with it a cache in every pool.
#[fake(entry = dpdk::rte_thread_register, convention = rte_errno)]
pub(super) extern "C" fn rte_thread_register(e: &Provider<'_>) -> Result<c_int, Refused> {
    let number = held(e, |l| {
        let environment = &mut l.environment;
        if !environment.is_started() {
            return Err(EINVAL);
        }
        let mut all = (0..LCORE_ID_ANY).take(LCORES);
        let free = all.find(|n| !environment.lcores.contains(n)).ok_or(code(libc::ENOMEM))?;
        environment.lcores.insert(free);
        environment.registered.insert(free);
        Ok(free)
    })?;
    set_lcore(e, number);
    Ok(0)
}

#[fake(entry = dpdk::rte_thread_unregister)]
pub(super) extern "C" fn rte_thread_unregister(e: &Provider<'_>) {
    let number = lcore(e);
    if held(e, |l| l.environment.registered.remove(&number) && l.environment.lcores.remove(&number)) {
        set_lcore(e, LCORE_ID_ANY);
    }
}

/// Waits on an epoll descriptor. No port here raises an interrupt, so nothing is ever ready:
/// the call takes its time and answers 0.
#[fake(entry = dpdk::rte_epoll_wait)]
pub(super) unsafe extern "C" fn rte_epoll_wait(e: &Provider<'_>, epfd: c_int, _: *mut rte_epoll_event, maxevents: c_int, timeout: c_int) -> Result<c_int, Refused> {
    // SAFETY: the call reads no memory, and answers a number that is no descriptor with an error.
    if unsafe { libc::fcntl(epfd, libc::F_GETFD) } < 0 {
        return Err(code(libc::EBADF));
    }
    if maxevents <= 0 {
        return Err(EINVAL);
    }
    let Ok(timeout) = u64::try_from(timeout) else {
        e.fail("rte_epoll_wait waits for good: no port here raises an interrupt");
        return Err(code(libc::EINTR));
    };
    if timeout > 0 {
        let clock = e.clock();
        clock.sleep_by(clock.now() + Duration::from_millis(timeout));
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::{arguments, mask, numbers};

    fn args(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn lcores_are_lists_ranges_groups_and_masks() {
        assert_eq!(numbers("0-2,5").map(Vec::from_iter), Some(vec![0, 1, 2, 5]));
        assert_eq!(numbers("(0-1)@7").map(Vec::from_iter), Some(vec![0, 1]));
        assert_eq!(mask("0x5").map(Vec::from_iter), Some(vec![0, 2]));
        for wrong in ["", "2-1", "128", "a"] {
            assert_eq!(numbers(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_arguments_say_the_cards_and_the_lcores() {
        let said = arguments(&args("--in-memory --lcores=0-1 -m 64 -a 0000:01:00.0,x=1 -- -a other")).expect("simulated").expect("right");
        assert_eq!((said.lcores.len(), said.devices.allowed), (2, Some(vec!["0000:01:00.0".to_owned()])));
        assert!(arguments(&args("--nonsense")).expect("simulated").is_none());
        assert!(arguments(&args("--vdev net_null0")).is_err());
        let said = arguments(&["-c 0x5".to_owned(), "-b 0000:01:00.1".to_owned(), "-m256".to_owned()]).expect("simulated").expect("right");
        assert_eq!((said.lcores.len(), said.devices.blocked), (2, vec!["0000:01:00.1".to_owned()]));
        for contradiction in ["--in-memory --huge-unlink", "-a 0000:01:00.0 -b 0000:01:00.1"] {
            assert!(arguments(&args(contradiction)).expect("simulated").is_none(), "{contradiction}");
        }
    }
}
