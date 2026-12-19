//! The subsystems' start and stop, and the methods a JSON configuration runs between them.

use core::{
    ffi::{c_int, c_void},
    mem, slice,
};
use std::collections::VecDeque;

use cleantest_sim::provider::{Provider, fake};
use devlib_spdk as spdk;
use devlib_spdk::abi::{SPDK_RPC_RUNTIME, SPDK_RPC_STARTUP, spdk_nvme_transport_id, spdk_nvme_transport_type, spdk_subsystem_fini_fn, spdk_subsystem_init_fn};
use serde_json::{Map, Value};

use super::{
    After, Blocks,
    devices::{self, Bdev, Kind},
};
use crate::{
    drive::Media,
    library::{
        attach,
        drives::Context,
        held, options,
        text::put,
        threads::{Message, current},
    },
};

const BOTH: u32 = SPDK_RPC_STARTUP | SPDK_RPC_RUNTIME;

/// How many parts of the longest transfer a drive's request may have in one command list.
const SEGMENTS: u64 = 32;

/// A configuration that is being loaded: one method in each poll.
#[derive(Clone, Debug)]
pub(super) struct Load {
    steps: VecDeque<Step>,
    tells: spdk_subsystem_init_fn,
    context: Context,
    stops_on_error: bool,
}

#[derive(Clone, Debug)]
enum Step {
    Method(String, Map<String, Value>),
    /// An entry that is no method, or a subsystem that is none.
    Malformed,
}

/// How a method went.
enum Ran {
    Done,
    Refused,
    /// It is answered once a bdev is gone.
    Later,
}

/// The methods of a configuration, in order: `None` for a text that is none.
fn steps(value: &Value) -> Option<VecDeque<Step>> {
    let root = value.as_object()?;
    let Some(subsystems) = root.get("subsystems") else { return Some(VecDeque::new()) };
    let mut steps = VecDeque::new();
    for subsystem in subsystems.as_array()? {
        let (name, config) = (subsystem.get("subsystem"), subsystem.get("config"));
        match (name, config) {
            (Some(Value::String(_)), Some(Value::Null)) => {}
            (Some(Value::String(_)), Some(Value::Array(entries))) => steps.extend(entries.iter().map(method)),
            _ => steps.push_back(Step::Malformed),
        }
    }
    Some(steps)
}

fn method(entry: &Value) -> Step {
    match (entry.get("method"), entry.get("params")) {
        (Some(Value::String(name)), None) => Step::Method(name.clone(), Map::new()),
        (Some(Value::String(name)), Some(Value::Object(params))) => Step::Method(name.clone(), params.clone()),
        _ => Step::Malformed,
    }
}

/// The application's thread, which must be the current one.
fn app(e: &Provider<'_>) -> usize {
    let app = held(e, |l| l.threads.app());
    if app.is_none() || app != current(e) {
        e.fail("the subsystems are started, configured and stopped on the first thread made, as the current one");
    }
    app.unwrap_or_default()
}

/// Starts the subsystems: here all of them start at once, and the answer comes inside the call.
#[fake(entry = spdk::spdk_subsystem_init)]
pub(in crate::library) extern "C" fn spdk_subsystem_init(e: &Provider<'_>, cb_fn: spdk_subsystem_init_fn, cb_arg: *mut c_void) {
    app(e);
    let again = held(e, |l| {
        l.blocks.free = l.blocks.pool;
        mem::replace(&mut l.blocks.up, true)
    });
    if again {
        e.fail("the subsystems are started already");
    }
    // SAFETY: the program's callback, called once.
    e.call_program::<spdk::spdk_subsystem_init, _>(|| unsafe { cb_fn(0, cb_arg) });
}

#[fake(entry = spdk::spdk_rpc_set_state)]
pub(in crate::library) extern "C" fn spdk_rpc_set_state(e: &Provider<'_>, state_mask: u32) {
    held(e, |l| l.blocks.methods = state_mask);
}

/// Takes a configuration, whose methods later polls run. A text that is none is refused here.
#[fake(entry = spdk::spdk_subsystem_load_config)]
pub(in crate::library) unsafe extern "C" fn spdk_subsystem_load_config(e: &Provider<'_>, json: *mut c_void, json_size: isize, cb_fn: spdk_subsystem_init_fn, cb_arg: *mut c_void, stop_on_error: bool) {
    let app = app(e);
    let text = match usize::try_from(json_size) {
        Ok(len) if len > 0 && !json.is_null() => {
            // SAFETY: valid for a read of its size, by the caller's promise.
            unsafe { slice::from_raw_parts(json.cast::<u8>(), len) }
        }
        _ => &[],
    };
    let parsed = serde_json::from_slice::<Value>(text);
    if parsed.is_err() && text.windows(2).any(|w| w == b"/*" || w == b"//") {
        e.fail("comments in a configuration are not simulated, though SPDK takes them");
    }
    let Some(steps) = parsed.ok().as_ref().and_then(steps) else {
        // SAFETY: the program's callback, called once.
        return e.call_program::<spdk::spdk_subsystem_load_config, _>(|| unsafe { cb_fn(-libc::EINVAL, cb_arg) });
    };
    let load = Load {
        steps,
        tells: cb_fn,
        context: Context(cb_arg),
        stops_on_error: stop_on_error,
    };
    if held(e, |l| l.blocks.load.replace(load)).is_some() {
        e.fail("two configurations loaded at once are not simulated");
    }
    held(e, |l| l.threads.send(app, Message::Configure));
}

/// Runs the next method of the configuration, or ends it.
pub(in crate::library) fn configure(e: &Provider<'_>) {
    let Some(step) = held(e, |l| l.blocks.load.as_mut().map(|load| load.steps.pop_front())) else {
        return;
    };
    match step {
        None => loaded(e, 0),
        Some(Step::Malformed) => loaded(e, -libc::EINVAL),
        Some(Step::Method(name, params)) => answered(e, &run(e, &name, &params)),
    }
}

/// Goes on after a method.
fn answered(e: &Provider<'_>, ran: &Ran) {
    match ran {
        Ran::Later => {}
        Ran::Refused if held(e, |l| l.blocks.load.as_ref().is_some_and(|load| load.stops_on_error)) => loaded(e, -libc::EINVAL),
        Ran::Done | Ran::Refused => held(e, |l| {
            if let Some(app) = l.threads.app() {
                l.threads.send(app, Message::Configure);
            }
        }),
    }
}

fn loaded(e: &Provider<'_>, code: c_int) {
    let Some(load) = held(e, |l| l.blocks.load.take()) else { return };
    // SAFETY: the program's callback, called once.
    e.call_program::<spdk::spdk_subsystem_load_config, _>(|| unsafe { (load.tells)(code, load.context.0) });
}

/// Runs a method, if the state lets it: one of both states runs only at the start.
fn run(e: &Provider<'_>, name: &str, params: &Map<String, Value>) -> Ran {
    type Method = fn(&Provider<'_>, &Map<String, Value>) -> Option<Ran>;
    let (when, known, method): (u32, &[&str], Method) = match name {
        "iobuf_set_options" => (SPDK_RPC_STARTUP, &["small_pool_count", "large_pool_count", "small_bufsize", "large_bufsize"], |_, _| Some(Ran::Done)),
        "bdev_set_options" => (SPDK_RPC_STARTUP, &["bdev_io_pool_size", "bdev_io_cache_size"], set_options),
        "bdev_nvme_set_options" => (BOTH, &["enable_flush"], set_drive_options),
        "bdev_malloc_create" => (SPDK_RPC_RUNTIME, &["name", "num_blocks", "block_size", "optimal_io_boundary"], make_memory),
        "bdev_null_create" => (SPDK_RPC_RUNTIME, &["name", "num_blocks", "block_size"], make_null),
        "bdev_nvme_attach_controller" => (SPDK_RPC_RUNTIME, &["name", "trtype", "traddr", "adrfam", "trsvcid", "subnqn"], attach_drive),
        "bdev_malloc_delete" | "bdev_null_delete" | "bdev_nvme_detach_controller" => (SPDK_RPC_RUNTIME, &["name"], delete),
        _ => {
            e.fail(format!("the method {name} is not simulated, or is none of SPDK's"));
            return Ran::Refused;
        }
    };
    let (now, up) = held(e, |l| (l.blocks.methods, l.blocks.up));
    if when & now != now || when == BOTH && now == SPDK_RPC_RUNTIME {
        return Ran::Done;
    }
    if when == SPDK_RPC_RUNTIME && !up {
        e.fail(format!("{name} before the subsystems are started"));
    }
    if let Some(key) = params.keys().find(|key| !known.contains(&key.as_str())) {
        e.fail(format!("`{key}` of {name} is not simulated, or is none of its parameters"));
    }
    method(e, params).unwrap_or(Ran::Refused)
}

/// A count under `key`, or what stands for one that is left out; `None` for anything else.
fn count(params: &Map<String, Value>, key: &str, or: Option<u64>) -> Option<u64> {
    params.get(key).map_or(or, Value::as_u64)
}

fn word<'p>(params: &'p Map<String, Value>, key: &str) -> Option<&'p str> {
    params.get(key)?.as_str()
}

fn set_options(e: &Provider<'_>, params: &Map<String, Value>) -> Option<Ran> {
    held(e, |l| {
        let pool = usize::try_from(count(params, "bdev_io_pool_size", u64::try_from(l.blocks.pool).ok())?).ok()?;
        let cache = usize::try_from(count(params, "bdev_io_cache_size", u64::try_from(l.blocks.cache).ok())?).ok()?;
        if pool < cache * (l.threads.count() + 1) {
            return Some(Ran::Refused);
        }
        (l.blocks.pool, l.blocks.cache) = (pool, cache);
        Some(Ran::Done)
    })
}

fn set_drive_options(e: &Provider<'_>, params: &Map<String, Value>) -> Option<Ran> {
    if let Some(flushes) = params.get("enable_flush") {
        let flushes = flushes.as_bool()?;
        held(e, |l| l.blocks.flushes = flushes);
    }
    Some(Ran::Done)
}

/// Adds a bdev, unless its name is taken.
fn add(e: &Provider<'_>, bdev: Bdev) -> Ran {
    held(e, |l| {
        if l.blocks.bdevs.values().any(|b| b.name == bdev.name) {
            return Ran::Refused;
        }
        let number = l.drives.number();
        l.blocks.bdevs.insert(number, bdev);
        Ran::Done
    })
}

/// The blocks of a bdev that is made of none: how many, and of what size.
fn shape(params: &Map<String, Value>) -> Option<(u64, u32)> {
    let block = u32::try_from(count(params, "block_size", None)?).ok()?;
    let blocks = count(params, "num_blocks", None)?;
    (block > 0 && block.is_multiple_of(512) && blocks > 0).then_some((blocks, block))
}

fn make_memory(e: &Provider<'_>, params: &Map<String, Value>) -> Option<Ran> {
    let (blocks, block) = shape(params)?;
    let boundary = count(params, "optimal_io_boundary", Some(0))?;
    let name = match params.get("name") {
        Some(name) => name.as_str()?.to_owned(),
        None => held(e, |l| {
            l.blocks.unnamed += 1;
            format!("Malloc{}", l.blocks.unnamed - 1)
        }),
    };
    Some(add(
        e,
        Bdev {
            name,
            kind: Kind::Memory(Media::new(block as usize, blocks)),
            block,
            blocks,
            boundary: Some(boundary).filter(|b| *b > 0),
            longest: None,
            removal: None,
        },
    ))
}

fn make_null(e: &Provider<'_>, params: &Map<String, Value>) -> Option<Ran> {
    let (blocks, block) = shape(params)?;
    Some(add(
        e,
        Bdev {
            name: word(params, "name")?.to_owned(),
            kind: Kind::Null,
            block,
            blocks,
            boundary: None,
            longest: None,
            removal: None,
        },
    ))
}

/// Attaches a controller for a bdev of its namespace, named for both.
fn attach_drive(e: &Provider<'_>, params: &Map<String, Value>) -> Option<Ran> {
    let mut trid = spdk_nvme_transport_id {
        trtype: match word(params, "trtype")?.to_ascii_lowercase().as_str() {
            "pcie" => spdk_nvme_transport_type::PCIE,
            "tcp" => spdk_nvme_transport_type::TCP,
            _ => return None,
        },
        ..spdk_nvme_transport_id::default()
    };
    put(&mut trid.traddr, word(params, "traddr")?.as_bytes())?;
    put(&mut trid.trsvcid, word(params, "trsvcid").unwrap_or_default().as_bytes())?;
    put(&mut trid.subnqn, word(params, "subnqn").unwrap_or_default().as_bytes())?;
    let name = format!("{}n1", word(params, "name")?);
    if held(e, |l| l.blocks.bdevs.values().any(|b| b.name == name)) {
        return None;
    }
    let controller = attach::at(e, &trid, &options::defaults(e)).ok()?;
    let facts = held(e, |l| l.drives.controllers[&controller].facts.clone());
    let longest = u64::from(facts.transfer / facts.block_size);
    Some(add(
        e,
        Bdev {
            name,
            kind: Kind::Drive { controller, cache: facts.cache },
            block: facts.block_size,
            blocks: facts.blocks,
            boundary: None,
            longest: Some((longest, longest * SEGMENTS)),
            removal: None,
        },
    ))
}

fn delete(e: &Provider<'_>, params: &Map<String, Value>) -> Option<Ran> {
    let name = word(params, "name")?;
    let drive = format!("{name}n1");
    let bdev = held(e, |l| {
        let is_it = |b: &Bdev| if matches!(b.kind, Kind::Drive { .. }) { b.name == drive } else { b.name == name };
        l.blocks.bdevs.iter().find(|(_, b)| is_it(b)).map(|(number, _)| *number)
    });
    devices::remove(e, bdev?, After::Configure).then_some(Ran::Later)
}

/// A bdev is gone: whoever removed it goes on.
pub(in crate::library) fn gone(e: &Provider<'_>, after: After) {
    devices::detach(e);
    match after {
        After::Configure => answered(e, &Ran::Done),
        After::Stop => stop_next(e),
    }
}

/// Stops the subsystems: each bdev goes, the last one made first, and waits for its descriptors.
#[fake(entry = spdk::spdk_subsystem_fini)]
pub(in crate::library) extern "C" fn spdk_subsystem_fini(e: &Provider<'_>, cb_fn: spdk_subsystem_fini_fn, cb_arg: *mut c_void) {
    app(e);
    if !held(e, |l| l.blocks.up) {
        e.fail("the subsystems are not started");
    }
    held(e, |l| l.blocks.stopping = Some((cb_fn, Context(cb_arg))));
    stop_next(e);
}

fn stop_next(e: &Provider<'_>) {
    let last = held(e, |l| {
        let last = l.blocks.bdevs.last_key_value().map(|(number, _)| *number);
        if last.is_none()
            && let (Some(app), Some((tells, context))) = (l.threads.app(), l.blocks.stopping.take())
        {
            l.threads.send(app, Message::Stopped(tells, context));
        }
        last
    });
    if let Some(bdev) = last
        && !devices::remove(e, bdev, After::Stop)
    {
        e.fail("the subsystems' stop while a bdev is being removed is not simulated");
    }
}

pub(in crate::library) fn stopped(e: &Provider<'_>, tells: spdk_subsystem_fini_fn, context: Context) {
    held(e, |l| {
        l.blocks = Blocks {
            methods: l.blocks.methods,
            ..Blocks::default()
        }
    });
    // SAFETY: the program's callback, called once.
    e.call_program::<spdk::spdk_subsystem_fini, _>(|| unsafe { tells(context.0) });
}
