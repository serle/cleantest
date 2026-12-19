//! The reader of a ring buffer, which hands each record to a function of the program's.

#![expect(non_snake_case, reason = "each function keeps its C name, so the manual reads across")]

use core::{
    ffi::{c_int, c_void},
    ptr,
    time::Duration,
};
use std::sync::Arc;

use cleantest_sim::provider::{Provider, fake};
use devlib_bpf::{
    self as bpf,
    abi::{ring_buffer, ring_buffer_opts, ring_buffer_sample_fn},
    codes,
};
use worldports::{Call, Clock as _};

use super::{Library, handle, stale};
use crate::map::{Map, Refused};

/// How long a wait without an end goes on before it fails the test.
const PATIENCE: Duration = Duration::from_mins(1);
/// How often a wait looks.
const LOOK: Duration = Duration::from_micros(10);

/// A reader of one ring buffer.
#[derive(Clone)]
pub(super) struct Reader {
    ring: Arc<Map>,
    sample: ring_buffer_sample_fn,
    /// The program's own word, by address.
    context: usize,
}

#[fake(entry = bpf::ring_buffer__new)]
pub(super) unsafe extern "C" fn ring_buffer__new(
    e: &Provider<'_>,
    map_fd: c_int,
    sample_cb: ring_buffer_sample_fn,
    ctx: *mut c_void,
    opts: *const ring_buffer_opts,
) -> Result<*mut ring_buffer, Refused> {
    // SAFETY: null, or options that start with their size.
    if !opts.is_null() && unsafe { (*opts).sz } < size_of::<usize>() {
        return Err(codes::EINVAL);
    }
    // SAFETY: the call reads no memory, and answers for any number.
    if unsafe { libc::fcntl(map_fd, libc::F_GETFD) } < 0 {
        return Err(codes::EBADF);
    }
    let at = e.state(|l: &mut Library| {
        let ring = l.map_of(map_fd).filter(|m| m.is_ring())?;
        let at = l.token();
        let reader = Reader {
            ring,
            sample: sample_cb,
            context: ctx.expose_provenance(),
        };
        l.readers.insert(at, reader);
        Some(at)
    });
    at.map(handle).ok_or(codes::EINVAL)
}

#[fake(entry = bpf::ring_buffer__free, on = rb)]
pub(super) extern "C" fn ring_buffer__free(e: &Provider<'_>, rb: *mut ring_buffer) {
    let was = e.state(|l: &mut Library| l.readers.remove(&rb.addr()));
    if was.is_none() && !rb.is_null() {
        stale(e, "ring_buffer__free", "reader");
    }
}

fn reader(e: &Provider<'_>, call: &str, rb: *const ring_buffer) -> Result<Reader, c_int> {
    e.state(|l: &mut Library| l.readers.get(&rb.addr()).cloned()).ok_or_else(|| {
        stale(e, call, "reader");
        -libc::EINVAL
    })
}

/// Hands over every record there is: how many, or the first negative answer, whose record is
/// consumed as the others are.
fn taken<C: Call>(e: &Provider<'_>, reader: &Reader) -> c_int {
    let mut count = 0;
    while let Some(record) = reader.ring.oldest() {
        // Records start at a multiple of eight, as in the kernel's ring.
        let mut words = vec![0_u64; record.len().div_ceil(8)];
        // SAFETY: the words are as many bytes as the record or more, and are the world's own.
        unsafe { ptr::copy_nonoverlapping(record.as_ptr(), words.as_mut_ptr().cast(), record.len()) };
        let context = ptr::with_exposed_provenance_mut(reader.context);
        // SAFETY: the program's function, with its own word and a record that lives across the call.
        let answer = e.call_program::<C, _>(|| unsafe { (reader.sample)(context, words.as_mut_ptr().cast(), record.len()) });
        reader.ring.consumed();
        if answer < 0 {
            return answer;
        }
        count += 1;
    }
    count
}

#[fake(entry = bpf::ring_buffer__consume, on = rb)]
pub(super) extern "C" fn ring_buffer__consume(e: &Provider<'_>, rb: *mut ring_buffer) -> c_int {
    let reader = match reader(e, "ring_buffer__consume", rb) {
        Ok(reader) => reader,
        Err(code) => return code,
    };
    settle(e);
    taken::<bpf::ring_buffer__consume>(e, &reader)
}

/// Lets the frames that are due arrive: their programs write the records.
fn settle(e: &Provider<'_>) {
    let _ = e.network().xdp(1);
}

#[fake(entry = bpf::ring_buffer__poll, on = rb)]
pub(super) extern "C" fn ring_buffer__poll(e: &Provider<'_>, rb: *mut ring_buffer, timeout_ms: c_int) -> c_int {
    let reader = match reader(e, "ring_buffer__poll", rb) {
        Ok(reader) => reader,
        Err(code) => return code,
    };
    let wait = u64::try_from(timeout_ms).map_or(PATIENCE, Duration::from_millis);
    let until = e.clock().now() + wait;
    loop {
        settle(e);
        let count = taken::<bpf::ring_buffer__poll>(e, &reader);
        let now = e.clock().now();
        if count != 0 {
            return count;
        }
        if now >= until {
            if timeout_ms < 0 {
                e.fail(format_args!("ring_buffer__poll waits for good: no record came in {PATIENCE:?}"));
            }
            return 0;
        }
        e.clock().sleep_by((now + LOOK).min(until));
    }
}
