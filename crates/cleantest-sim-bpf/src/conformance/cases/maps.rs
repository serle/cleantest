//! The maps a process reads and writes: arrays, hashes, and memory it shares with the programs.

use core::{
    ffi::c_void,
    ptr::{NonNull, null_mut},
    sync::atomic::{AtomicU64, Ordering},
};

use cleantest_conformance::Stop;
use devlib_bpf::{
    Map, MapError, MapMemory, Object,
    abi::{BPF_ANY, BPF_EXIST, BPF_NOEXIST, bpf_map_type},
    codes,
};
use worldports::World;

use super::{Bench, chain, code, failed, same};
use crate::conformance::Judged;

/// The answer of a call on an entry: 0, or its code.
pub(super) fn answer<T>(of: &Result<T, MapError>) -> i32 {
    of.as_ref().err().map_or(0, |e| e.error().map_or(-1, code))
}

pub(super) fn map<'o, A: Judged>(bench: &Bench<'_, A>, object: &'o Object<A::World>, name: &core::ffi::CStr) -> Result<Map<'o>, Stop> {
    object.map(&bench.lib, name).map_err(|e| failed("the map")(&e))
}

/// The eight-byte value at `key`, `None` where there is none, or the refusal.
pub(super) fn value<A: Judged>(bench: &Bench<'_, A>, map: Map<'_>, key: u32) -> Result<Option<u64>, i32> {
    let mut value = [0x5a; 8];
    let there = map.lookup(&bench.lib, &key.to_ne_bytes(), &mut value).map_err(|e| answer::<()>(&Err(e)))?;
    Ok(if there { Some(u64::from_ne_bytes(value)) } else { (value != [0x5a; 8]).then_some(u64::MAX) })
}

pub(super) fn array<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    let object = bench.loaded()?;
    let seen = map(bench, &object, c"seen")?;
    let put = |key: u32, n: u64, flags| answer(&seen.update(&bench.lib, &key.to_ne_bytes(), &n.to_ne_bytes(), flags));
    same("a fresh value", &value(bench, seen, 7), &Ok(Some(0)))?;
    same("a write", &(put(7, 0x0123_4567_89ab_cdef, BPF_EXIST), put(6, 9, BPF_ANY)), &(0, 0))?;
    let read = [7, 6, 5].map(|key| value(bench, seen, key));
    same("the values", &read, &[Ok(Some(0x0123_4567_89ab_cdef)), Ok(Some(9)), Ok(Some(0))])?;
    same("the key past the end", &value(bench, seen, 8), &Ok(None))?;
    let (exists, past, strange) = (put(7, 1, BPF_NOEXIST), put(8, 1, BPF_ANY), put(7, 1, 8));
    same("refused writes", &[exists, past, strange], &[codes::EEXIST, codes::E2BIG, codes::EINVAL].map(|c| c.get()))?;
    let gone = answer(&seen.delete(&bench.lib, &7_u32.to_ne_bytes()));
    same("a slot taken away", &gone, &codes::EINVAL.get())?;
    let short = seen.lookup(&bench.lib, &[0; 4], &mut [0; 4]);
    let long = seen.update(&bench.lib, &[0; 8], &[0; 8], BPF_ANY);
    same("wrong sizes", &(answer(&short), answer(&long)), &(codes::EINVAL.get(), codes::EINVAL.get()))?;
    same("the value after all this", &value(bench, seen, 7), &Ok(Some(0x0123_4567_89ab_cdef)))
}

pub(super) fn hash<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    let object = bench.loaded()?;
    let last = map(bench, &object, c"last")?;
    let put = |key: u32, n: u64, flags| answer(&last.update(&bench.lib, &key.to_ne_bytes(), &n.to_ne_bytes(), flags));
    let delete = |key: u32| last.delete(&bench.lib, &key.to_ne_bytes()).map_err(|e| answer::<()>(&Err(e)));
    let (no_entry, exists, full) = (codes::ENOENT.get(), codes::EEXIST.get(), codes::E2BIG.get());
    same("an empty one", &(value(bench, last, 1), put(1, 1, BPF_EXIST), delete(1)), &(Ok(None), no_entry, Ok(false)))?;
    same("a new key", &(put(1_000_000, 5, BPF_NOEXIST), put(1_000_000, 6, BPF_NOEXIST)), &(0, exists))?;
    same("its value", &value(bench, last, 1_000_000), &Ok(Some(5)))?;
    same("another value", &(put(1_000_000, 7, BPF_EXIST), value(bench, last, 1_000_000)), &(0, Ok(Some(7))))?;
    same("three more keys", &[1, 2, 3].map(|key| put(key, 0, BPF_ANY)), &[0; 3])?;
    same("a fifth of four", &(put(4, 0, BPF_ANY), put(3, 8, BPF_ANY)), &(full, 0))?;
    same("a key taken away", &(delete(1_000_000), value(bench, last, 1_000_000), put(4, 0, BPF_ANY)), &(Ok(true), Ok(None), 0))
}

/// A ring buffer and an arena have no entries to read or write.
pub(super) fn without_entries<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    /// The kernel's own `ENOTSUPP`.
    const NOT_SUPPORTED: i32 = 524;
    let object = bench.loaded()?;
    let calls = |name| {
        let m = map(bench, &object, name)?;
        // Any key at all is refused, even one of no bytes; a null one is none.
        let mut answers = [[0; 3]; 2];
        for (answer, key) in answers.iter_mut().zip([NonNull::<c_void>::dangling().as_ptr(), null_mut()]) {
            // SAFETY: a map of the loaded object, and a key and a value of no bytes.
            answer[0] = unsafe { bench.lib.bpf_map__lookup_elem(m.as_ptr(), key, 0, key, 0, 0) };
            // SAFETY: as above.
            answer[1] = unsafe { bench.lib.bpf_map__update_elem(m.as_ptr(), key, 0, key, 0, BPF_ANY) };
            // SAFETY: as above.
            answer[2] = unsafe { bench.lib.bpf_map__delete_elem(m.as_ptr(), key, 0, 0) };
        }
        Ok::<_, Stop>(answers)
    };
    let (none, no, refused) = (-NOT_SUPPORTED, -codes::EOPNOTSUPP.get(), -codes::EINVAL.get());
    let both = (calls(c"events")?, calls(c"arena")?);
    same("a ring buffer, and an arena", &both, &([[refused; 3], [none; 3]], [[refused; 3], [refused, no, no]]))
}

/// The word at `index` of the memory, as both sides reach it.
fn word<W: World>(memory: &MapMemory<W>, index: usize) -> &AtomicU64 {
    assert!((index + 1) * 8 <= memory.len(), "inside the memory");
    let at = memory.as_ptr().as_ptr().wrapping_add(index * 8).cast();
    // SAFETY: mapped while the memory lives, aligned, and reached by atomics alone.
    unsafe { AtomicU64::from_ptr(at) }
}

pub(super) fn shared_memory<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    let object = bench.loaded()?;
    let mapped = |name| object.map_memory(&bench.lib, name);
    let stats = mapped(c"stats").map_err(|e| failed("the array's memory")(&e))?;
    let map = map(bench, &object, c"stats")?;
    same("an array's length", &stats.len(), &4096)?;
    word(&stats, 1).store(0x5a5a, Ordering::Relaxed);
    same("a store, as the kernel reads it", &value(bench, map, 1), &Ok(Some(0x5a5a)))?;
    let written = map.update(&bench.lib, &2_u32.to_ne_bytes(), &7_u64.to_ne_bytes(), BPF_ANY);
    same("the kernel's write", &(answer(&written), word(&stats, 2).load(Ordering::Relaxed)), &(0, 7))?;
    for (name, wanted) in [(c"seen", bpf_map_type::ARRAY), (c"last", bpf_map_type::HASH)] {
        match mapped(name) {
            Err(MapError::NotMappable { kind, .. }) if kind == wanted => {}
            Err(e) => return Err(Stop::Failed(format!("{name:?}: {}", chain(&e)))),
            Ok(_) => return Err(Stop::Failed(format!("{name:?} was mapped"))),
        }
    }
    let arena = mapped(c"arena").map_err(|e| failed("the arena's memory")(&e))?;
    same("an arena's length and first word", &(arena.len(), word(&arena, 0).load(Ordering::Relaxed)), &(16384, 0))?;
    word(&arena, 2047).store(0xa5, Ordering::Relaxed);
    // The memory keeps the object it is of.
    drop(object);
    word(&stats, 3).store(9, Ordering::Relaxed);
    let after = (word(&stats, 3).load(Ordering::Relaxed), word(&arena, 2047).load(Ordering::Relaxed));
    same("the memory after its object's handle", &after, &(9, 0xa5))
}
