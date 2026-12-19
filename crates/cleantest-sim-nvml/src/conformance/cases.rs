//! The cases and their order ([`all`]).

use core::{mem::MaybeUninit, ptr};
use std::ffi::CString;

use cleantest_conformance::{Armed, Stop};
use devlib_nvml::{
    Bound, Session,
    abi::{nvmlBAR1Memory_t, nvmlDevice_t, nvmlReturn_t},
    nvmlDeviceGetBAR1MemoryInfo, nvmlDeviceGetHandleByUUID, nvmlInit_v2, nvmlShutdown,
};
use worldports::Call as _;

use super::Rig;

/// The condition the last case asks of [`Armed::provoke`]: the GPU of that UUID falls off the bus.
pub const GPU_LOST: &str = "gpu_lost";

#[devlib::table(library = devlib_nvml::Nvml)]
pub(crate) struct Library {
    nvmlInit_v2: _,
    nvmlShutdown: _,
    nvmlDeviceGetHandleByUUID: _,
    nvmlDeviceGetBAR1MemoryInfo: _,
}

type Answer = nvmlReturn_t;
const OK: Answer = Answer::SUCCESS;

/// What every case is given.
pub(crate) struct Bench<'r, A: Armed> {
    armed: &'r A,
    rig: &'r Rig,
    lib: Bound<A::World, &'static Library>,
}

type Case<A> = fn(&Bench<'_, A>) -> Result<(), Stop>;

/// Every case in the order it runs: the one that ends its GPU is last.
pub(crate) fn all<A: Armed>() -> [(&'static str, Case<A>); 10] {
    [
        ("nvml_version_before_a_start", version),
        ("nvml_nothing_before_a_start", nothing_unstarted),
        ("nvml_starts_are_counted", starts_are_counted),
        ("nvml_device_by_uuid", device_by_uuid),
        ("nvml_uuid_as_written", uuid_as_written),
        ("nvml_null_arguments", null_arguments),
        ("nvml_bar1", bar1),
        ("nvml_owners", owners),
        ("nvml_refused_calls", refused_calls),
        ("nvml_lost", lost),
    ]
}

/// Checks `holds`, or the case failed for the reason `why` gives.
fn require(holds: bool, why: impl FnOnce() -> String) -> Result<(), Stop> {
    if holds { Ok(()) } else { Err(Stop::Failed(why())) }
}

/// Checks that the call `what` answered `wanted`.
fn answers(what: &str, got: Answer, wanted: Answer) -> Result<(), Stop> {
    require(got == wanted, || format!("{what} answered {got}, not {wanted}"))
}

fn shown(m: &nvmlBAR1Memory_t) -> String {
    format!("{} bytes, {} free and {} used", m.bar1Total, m.bar1Free, m.bar1Used)
}

/// A device no library gives: what a refused call must leave in its place.
const UNTOUCHED: nvmlDevice_t = ptr::without_provenance_mut(0xdead_b000);

impl<'r, A: Armed> Bench<'r, A> {
    pub(crate) fn open(armed: &'r A, rig: &'r Rig) -> Result<Self, Stop> {
        let lib = Library::resolve(armed.world()).map_err(|e| Stop::Environment(format!("libnvidia-ml does not bind: {e}")))?;
        Ok(Self { armed, rig, lib })
    }
    fn start(&self) -> Answer {
        // SAFETY: it takes no argument; each case undoes its starts.
        unsafe { self.lib.nvmlInit_v2() }
    }
    fn shut_down(&self) -> Answer {
        // SAFETY: no device of the library is used after a last one.
        unsafe { self.lib.nvmlShutdown() }
    }
    fn find(&self, uuid: &str) -> (Answer, nvmlDevice_t) {
        let uuid = CString::new(uuid).expect("no NUL");
        let mut device = UNTOUCHED;
        // SAFETY: a C string, and a place for the device.
        let answer = unsafe { self.lib.nvmlDeviceGetHandleByUUID(uuid.as_ptr(), &raw mut device) };
        (answer, device)
    }
    /// BAR1 of `device`: the started library's, or null while it is not started.
    fn query(&self, device: nvmlDevice_t) -> (Answer, nvmlBAR1Memory_t) {
        let mut memory = nvmlBAR1Memory_t {
            bar1Total: 1,
            bar1Free: 2,
            bar1Used: 3,
        };
        // SAFETY: every case keeps to what the doc says of `device`; the place is valid.
        let answer = unsafe { self.lib.nvmlDeviceGetBAR1MemoryInfo(device, &raw mut memory) };
        (answer, memory)
    }
    /// Runs `body` with the library started once.
    fn started(&self, body: impl FnOnce() -> Result<(), Stop>) -> Result<(), Stop> {
        answers("nvmlInit_v2", self.start(), OK)?;
        let done = body();
        let ended = self.shut_down();
        done?;
        answers("nvmlShutdown", ended, OK)
    }
    fn uuid(&self) -> Result<[u8; 16], Stop> {
        let hex = self.rig.uuid.strip_prefix("GPU-").unwrap_or("").replace('-', "");
        let number = u128::from_str_radix(&hex, 16).map_err(|e| Stop::Environment(format!("the rig's UUID {}: {e}", self.rig.uuid)))?;
        Ok(number.to_be_bytes())
    }
}

/// The version needs no start, and is the CUDA major version and then the driver's release.
fn version<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let status = devlib_nvml::status(bench.armed.world()).to_string();
    let is_release = |word: &str| word.split('.').count() >= 3 && word.split('.').all(|part| part.parse::<u32>().is_ok());
    let found = status.split(|c: char| !c.is_ascii_digit() && c != '.').any(is_release);
    require(found, || format!("the library reports itself as `{status}`"))
}

fn nothing_unstarted<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (answer, device) = bench.find(&bench.rig.uuid);
    answers("nvmlDeviceGetHandleByUUID", answer, Answer::UNINITIALIZED)?;
    require(device == UNTOUCHED, || "a refused lookup wrote a device".into())?;
    answers("nvmlDeviceGetBAR1MemoryInfo", bench.query(ptr::null_mut()).0, Answer::UNINITIALIZED)?;
    answers("nvmlShutdown", bench.shut_down(), Answer::UNINITIALIZED)
}

/// Each start is undone by one shutdown, and only the last stops the library.
fn starts_are_counted<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    bench.started(|| {
        let (answer, device) = bench.find(&bench.rig.uuid);
        answers("the lookup in one start", answer, OK)?;
        bench.started(|| answers("the lookup in two starts", bench.find(&bench.rig.uuid).0, OK))?;
        answers("the query after one of two shutdowns", bench.query(device).0, OK)?;
        answers("the lookup after one of two shutdowns", bench.find(&bench.rig.uuid).0, OK)
    })?;
    answers("the lookup after the last shutdown", bench.find(&bench.rig.uuid).0, Answer::UNINITIALIZED)?;
    answers("one shutdown too many", bench.shut_down(), Answer::UNINITIALIZED)?;
    bench.started(|| answers("the lookup after a new start", bench.find(&bench.rig.uuid).0, OK))
}

fn device_by_uuid<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    bench.started(|| {
        let (answer, first) = bench.find(&bench.rig.uuid);
        answers("nvmlDeviceGetHandleByUUID", answer, OK)?;
        require(!first.is_null() && first != UNTOUCHED, || format!("the device is {first:p}"))?;
        let (_, second) = bench.find(&bench.rig.uuid);
        require(first == second, || format!("one GPU is {first:p}, then {second:p}"))
    })
}

/// The GPU's UUID is taken as it is written, with its `GPU-` or without; anything else is not
/// found, and no device is written.
fn uuid_as_written<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let own = &bench.rig.uuid;
    let bare = own.trim_start_matches("GPU-");
    let texts = [
        "GPU-a5a5a5a5-a5a5-a5a5-a5a5-a5a5a5a5a5a5",
        "",
        "GPU-",
        "no uuid",
        &own[..20],
        &own.to_uppercase(),
        &bare.replace('-', ""),
        &format!("{own}0"),
    ];
    bench.started(|| {
        for text in texts {
            let (answer, device) = bench.find(text);
            answers(&format!("the lookup of `{text}`"), answer, Answer::NOT_FOUND)?;
            require(device == UNTOUCHED, || format!("the lookup of `{text}` wrote a device"))?;
        }
        let ((answer, device), (_, same)) = (bench.find(bare), bench.find(own));
        answers(&format!("the lookup of `{bare}`"), answer, OK)?;
        require(device == same, || format!("`{bare}` is {device:p}, and `{own}` is {same:p}"))
    })
}

/// A null device is no case: the real library crashes on one once it is started.
fn null_arguments<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    bench.started(|| {
        let mut device = UNTOUCHED;
        // SAFETY: the library checks for a null name; the place for the device is valid.
        let answer = unsafe { bench.lib.nvmlDeviceGetHandleByUUID(ptr::null(), &raw mut device) };
        answers("a null UUID", answer, Answer::INVALID_ARGUMENT)?;
        let uuid = CString::new(bench.rig.uuid.as_str()).expect("no NUL");
        // SAFETY: a C string; the library checks for a null place.
        let answer = unsafe { bench.lib.nvmlDeviceGetHandleByUUID(uuid.as_ptr(), ptr::null_mut()) };
        answers("a null place for the device", answer, Answer::INVALID_ARGUMENT)?;
        let (_, device) = bench.find(&bench.rig.uuid);
        // SAFETY: the library's device; the library checks for a null place.
        let answer = unsafe { bench.lib.nvmlDeviceGetBAR1MemoryInfo(device, ptr::null_mut()) };
        answers("a null place for the sizes", answer, Answer::INVALID_ARGUMENT)
    })
}

/// The size is the kernel's, the parts add up, and some is mapped and some is free.
fn bar1<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    bench.started(|| {
        let (_, device) = bench.find(&bench.rig.uuid);
        let mut memory = MaybeUninit::<nvmlBAR1Memory_t>::zeroed();
        // SAFETY: the library's device, and a place for the structure.
        let answer = unsafe { bench.lib.nvmlDeviceGetBAR1MemoryInfo(device, memory.as_mut_ptr()) };
        answers("nvmlDeviceGetBAR1MemoryInfo", answer, OK)?;
        // SAFETY: zeroed, and then written.
        let memory = unsafe { memory.assume_init() };
        require(memory.bar1Total == bench.rig.bar1, || format!("{} is not of {} bytes", shown(&memory), bench.rig.bar1))?;
        require(memory.bar1Free.checked_add(memory.bar1Used) == Some(memory.bar1Total), || format!("{} does not add up", shown(&memory)))?;
        require(memory.bar1Free > 0 && memory.bar1Used > 0, || format!("{}: all of it, or none, is free", shown(&memory)))
    })
}

/// The driver crate's owners: a device keeps the library started, and the last one out stops it.
fn owners<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let failed = |e: devlib_nvml::CallError| Stop::Failed(e.to_string());
    let session = Session::start(&bench.lib).map_err(failed)?;
    let device = session.device(&bench.lib, bench.uuid()?).map_err(failed)?;
    drop(session);
    let bar1 = device.bar1(&bench.lib).map_err(failed)?;
    require(bar1.total == bench.rig.bar1 && bar1.free < bar1.total, || format!("{bar1:?}"))?;
    drop(device);
    answers("the lookup after the last owner", bench.find(&bench.rig.uuid).0, Answer::UNINITIALIZED)
}

/// A call the world refuses is not made: it answers the reason, and nothing is started, stopped or
/// written by it.
fn refused_calls<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let refused = |entry: &'static str, (reason, wanted): (&'static str, Answer), attempt: &dyn Fn() -> Answer| {
        let before = bench.armed.told(entry);
        bench.armed.refuse_next(entry, reason);
        answers(entry, attempt(), wanted)?;
        let after = bench.armed.told(entry);
        let once = after.refused == before.refused + 1 && after.succeeded == before.succeeded;
        require(once, || format!("{entry} was to be refused once: {before:?}, then {after:?}"))
    };
    let none_loaded = ("DRIVER_NOT_LOADED", Answer::DRIVER_NOT_LOADED);
    refused(nvmlInit_v2::ENTRY, none_loaded, &|| bench.start())?;
    answers("the shutdown of a refused start", bench.shut_down(), Answer::UNINITIALIZED)?;
    bench.started(|| {
        let gone = ("GPU_IS_LOST", Answer::GPU_IS_LOST);
        let uuid = &bench.rig.uuid;
        refused(nvmlDeviceGetHandleByUUID::ENTRY, gone, &|| {
            let (answer, device) = bench.find(uuid);
            if device == UNTOUCHED { answer } else { OK }
        })?;
        let (answer, device) = bench.find(uuid);
        answers("the lookup after a refused one", answer, OK)?;
        refused(nvmlDeviceGetBAR1MemoryInfo::ENTRY, gone, &|| {
            let (answer, m) = bench.query(device);
            if (m.bar1Total, m.bar1Free, m.bar1Used) == (1, 2, 3) { answer } else { OK }
        })?;
        answers("the query after a refused one", bench.query(device).0, OK)
    })?;
    let told = bench.armed.told(nvmlShutdown::ENTRY);
    require(told.refused == 0, || format!("a shutdown was refused: {told:?}"))
}

/// A GPU off its bus answers nothing more, and the library itself goes on.
fn lost<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    bench.started(|| {
        let (answer, device) = bench.find(&bench.rig.uuid);
        answers("nvmlDeviceGetHandleByUUID", answer, OK)?;
        if !bench.armed.provoke(&bench.rig.uuid, GPU_LOST) {
            return Err(Stop::Owed("nothing takes the GPU off its bus".into()));
        }
        for _ in 0..2 {
            answers("the query of a lost GPU", bench.query(device).0, Answer::GPU_IS_LOST)?;
        }
        answers("the lookup of a lost GPU", bench.find(&bench.rig.uuid).0, Answer::GPU_IS_LOST)
    })
}
