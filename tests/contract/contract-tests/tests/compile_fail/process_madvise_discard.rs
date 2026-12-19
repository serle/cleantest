/// Safe code cannot discard pages through `process_madvise`: the safe call takes only advice that
/// keeps contents, and the discarding one is an `unsafe fn`.
use worldports::{Advice, DiscardAdvice, Os, ProcessAdvice, World};
use worldports_host::Host;

fn with_madvise_advice(w: &Host, v: &[u8]) {
    let (os, range) = (w.os(), [(v.as_ptr().addr(), v.len())]);
    let pidfd = os.pidfd_open(os.getpid()).expect("pidfd");
    let advice: ProcessAdvice = Advice::DontNeed; //~ mismatched types
    let _ = os.process_madvise(&pidfd, &range, advice);
}
fn with_a_discarding_process_advice(w: &Host, v: &[u8]) {
    let (os, range) = (w.os(), [(v.as_ptr().addr(), v.len())]);
    let pidfd = os.pidfd_open(os.getpid()).expect("pidfd");
    let _ = os.process_madvise(&pidfd, &range, ProcessAdvice::DontNeed); //~ named `DontNeed` found for enum `ProcessAdvice`
}
fn without_unsafe(w: &Host, v: &[u8]) {
    let (os, range) = (w.os(), [(v.as_ptr().addr(), v.len())]);
    let pidfd = os.pidfd_open(os.getpid()).expect("pidfd");
    let _ = os.process_madvise_discard(&pidfd, &range, DiscardAdvice::DontNeed); //~ call to unsafe function
}
#[test]
fn safe_code_cannot_discard_pages() {
    let v = [0xAB; 8192];
    with_madvise_advice(&Host::default(), &v);
    with_a_discarding_process_advice(&Host::default(), &v);
    without_unsafe(&Host::default(), &v);
}

fn main() {}
