//! What the test world's source must keep true of the calls it serves, read from the contract's
//! own tables: the method table of each part (`Part::methods`) and the host's list of the real
//! calls each entry reaches (`RAW_CALLS`). Which methods the world answers at all, and which it
//! declares unserved, is the `world-lint` lane's check, over the same table.

use std::{
    borrow::ToOwned,
    collections::BTreeSet,
    format,
    string::{String, ToString},
    vec::Vec,
};

use worldports::Part;
use worldports_host::RAW_CALLS;

use crate::os::{ADMITTED, NEVER_REACHED};

const OS: &str = include_str!("../os/mod.rs");
/// The calls of the sharing family, written by a macro `OS`'s impl expands.
const OS_SHARING: &str = include_str!("../os/sharing.rs");
/// The calls on event counters, written by a macro too.
const OS_COUNTERS: &str = include_str!("../os/counters.rs");
const KERNEL: &str = include_str!("../os/kernel/mod.rs");
/// The kernel's rows for the objects it models, written by a macro `KERNEL`'s impl expands.
const KERNEL_OBJECTS: &str = include_str!("../os/kernel/objects/rows.rs");
/// The rows a macro writes for the simulated network.
const KERNEL_NETWORK: &str = include_str!("../os/kernel/network.rs");
/// The rows a macro writes for stream sockets.
const KERNEL_DATAGRAMS: &str = include_str!("../os/kernel/datagrams.rs");
const KERNEL_SOCKETS: &str = include_str!("../os/kernel/sockets.rs");
/// The rows a macro writes for event counters.
const KERNEL_COUNTERS: &str = include_str!("../os/kernel/counters.rs");
/// The rows a macro writes for signals.
const KERNEL_SIGNALS: &str = include_str!("../os/kernel/signals.rs");
/// The rows a macro writes for child processes.
const KERNEL_PROCESSES: &str = include_str!("../os/kernel/processes.rs");
const PROCESSES: &str = include_str!("../processes.rs");
const SOCKETS: &str = include_str!("../sockets.rs");
const SIGNALS: &str = include_str!("../signals.rs");

/// The entries a test world serves through `Host`'s typed parts: each call `SimOs` forwards, the
/// sockets and the signal `SimNet` and `SimSignals` forward, and every call of the parts handed
/// out whole (`Random`, `Shm`'s inner part, `Threads`).
fn served_entries() -> BTreeSet<String> {
    let mut served: BTreeSet<String> = [OS, OS_SHARING, OS_COUNTERS]
        .into_iter()
        .flat_map(|os| os.match_indices("self.inner.").filter_map(|(at, head)| os[at + head.len()..].split_once('(')))
        .map(|(m, _)| format!("os.{m}"))
        .collect();
    served.remove("os.kernel");
    for (file, part) in [(SOCKETS, "net"), (SIGNALS, "signals"), (PROCESSES, "processes")] {
        served.extend(
            file.match_indices("self.inner.")
                .filter_map(|(at, head)| file[at + head.len()..].split_once('('))
                .map(|(m, _)| format!("{part}.{m}")),
        );
    }
    served.extend(
        RAW_CALLS
            .iter()
            .map(|r| r.entry)
            .filter(|e| ["random.", "shm.", "threads.", "LibcThreads::"].iter().any(|p| e.starts_with(p)))
            .map(str::to_owned),
    );
    served
}

/// Every real call an entry the world serves may reach (`RAW_CALLS`) is `SimKernel`'s own method
/// or one it admits on purpose (`ADMITTED`): one left to its default and admitted makes the real
/// call, unmodelled and unjournaled. The mapping, the descriptor, the socket and the region a
/// test world hands out are `Host`'s, so this is what keeps their calls the world's.
#[test]
fn every_real_call_a_served_entry_reaches_is_simkernels_own_or_admitted() {
    let mut own = methods(trait_body(KERNEL, "unsafe impl Kernel for SimKernel {"));
    own.extend(methods(KERNEL_OBJECTS));
    own.extend(methods(KERNEL_NETWORK));
    own.extend(methods(KERNEL_SOCKETS));
    own.extend(methods(KERNEL_DATAGRAMS));
    own.extend(methods(KERNEL_COUNTERS));
    own.extend(methods(KERNEL_SIGNALS));
    own.extend(methods(KERNEL_PROCESSES));
    for hook in ["admits_real", "enter", "leave", "leave_unwound", "leak", "hand_over"] {
        assert!(own.contains(hook), "SimKernel leaves `{hook}` to its default");
    }
    let served = served_entries();
    assert!(
        served.contains("os.munmap") && served.contains("net.send_fds") && served.contains("signals.kill"),
        "no served entry read: the parser no longer matches the source"
    );
    let reached: BTreeSet<&str> = RAW_CALLS
        .iter()
        .filter(|r| served.contains(r.entry))
        .flat_map(|r| r.calls.iter().map(|c| c.name()))
        .filter(|m| !own.contains(*m))
        .collect();
    let admitted: BTreeSet<&str> = ADMITTED.iter().chain(&NEVER_REACHED).map(|c| c.name()).collect();
    let refused: BTreeSet<&&str> = reached.difference(&admitted).collect();
    assert!(refused.is_empty(), "a served entry reaches these real calls, which SimKernel neither makes nor admits: {refused:?}");
    let stale: BTreeSet<&&str> = admitted.difference(&reached).collect();
    assert!(
        stale.is_empty(),
        "ADMITTED or NEVER_REACHED lists these real calls, which no served entry reaches or SimKernel makes itself: {stale:?}"
    );
}

/// Every `Os` call that takes a deadline (the contract's table says which) is `SimOs`'s own,
/// never the inner `LibcOs`'s: the inner one reads its deadline on the system clock, and a
/// test's deadline is on the world's. One `SimOs` does not write is left to the contract, whose
/// default refuses and whose provided body is built on the world's own calls.
#[test]
fn every_os_call_with_a_deadline_is_answered_on_the_worlds_clock() {
    let ours = trait_body(OS, "impl Os for SimOs {");
    let timed: Vec<&str> = Part::OS.methods().iter().filter(|m| m.takes_deadline()).map(|m| m.name()).collect();
    assert!(
        timed.contains(&"futex_wait_by") && timed.contains(&"poll_by"),
        "the contract's table names no `Os` call with a deadline: {timed:?}"
    );
    let forwarded: Vec<&str> = timed
        .iter()
        .copied()
        .filter(|name| {
            let Some(head) = ours.lines().position(|l| fn_name(l.trim()) == Some(name)) else { return false };
            ours.lines().skip(head + 1).take_while(|l| fn_name(l.trim()).is_none()).any(|l| l.contains("self.inner."))
        })
        .collect();
    assert!(forwarded.is_empty(), "`SimOs` forwards these, whose deadline the inner calls read on the system clock: {forwarded:?}");
    assert!(
        timed.iter().any(|name| ours.lines().any(|l| fn_name(l.trim()) == Some(name))),
        "`SimOs` writes no call with a deadline: the parser no longer matches its source"
    );
}

/// The text between the braces of the block that starts at `head`.
fn trait_body<'t>(text: &'t str, head: &str) -> &'t str {
    let start = text.find(head).unwrap_or_else(|| panic!("`{head}` not found"));
    let open = start + text[start..].find('{').expect("a block");
    let mut depth = 0_usize;
    for (i, c) in text[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &text[open + 1..open + i];
                }
            }
            _ => {}
        }
    }
    panic!("`{head}`'s block never closes")
}

/// The methods an impl's body defines.
fn methods(body: &str) -> BTreeSet<String> {
    body.lines().map(str::trim).filter_map(fn_name).map(ToString::to_string).collect()
}

/// The name of the `fn` a line declares, past its qualifiers.
fn fn_name(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("pub ").unwrap_or(line);
    let rest = rest.strip_prefix("unsafe ").unwrap_or(rest);
    let rest = rest.strip_prefix("async ").unwrap_or(rest);
    let rest = rest.strip_prefix("fn ")?;
    rest.split(['(', '<']).next().filter(|n| !n.is_empty())
}
