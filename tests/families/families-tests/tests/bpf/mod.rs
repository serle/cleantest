//! The libbpf conformance cases on the simulated library, and on a real kernel under `test_hw`;
//! and what the suite does not reach: frames through a whole cable in a scheduled run, a process
//! without the rights, what the library says, and misuse.

#[cfg(feature = "test_hw")]
mod packets;
mod processes;
#[cfg(feature = "test_hw")]
mod real;

use core::{
    ffi::{CStr, VaList, c_char, c_int},
    ptr,
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use cleantest_conformance::CaseEnd;
use cleantest_contract::{
    SimClock, SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use cleantest_sim_bpf::{
    Rule, Verdict,
    conformance::{Rig, SimCable, Suite, simulated},
};
use devlib_bpf::{Bound, Link, LinkSpec, Object, ObjectSpec, abi, attached, codes};
use worldports::{Frames, Outgoing, Received, World, XdpBind, XdpMode, XdpUmemConfig, prelude::*};

use crate::support::{world_from, world_on};

const PROGRAMS: &[u8] = include_bytes!("../../../../../crates/cleantest-sim-bpf/src/conformance/programs.bpf.o");
const REFUSED: &[u8] = include_bytes!("../../../../../crates/cleantest-sim-bpf/src/conformance/refused.bpf.o");

#[expect(non_snake_case, reason = "libbpf's names have a double underscore")]
#[devlib::table(library = devlib_bpf::Bpf)]
struct Lib {
    libbpf_set_print: _,
    bpf_object__open_mem: _,
    bpf_object__load: _,
    bpf_object__close: _,
    bpf_object__find_program_by_name: _,
    bpf_object__find_map_by_name: _,
    bpf_map__set_max_entries: _,
    bpf_map__type: _,
    bpf_map__key_size: _,
    bpf_map__value_size: _,
    bpf_map__max_entries: _,
    bpf_map__update_elem: _,
    bpf_map__lookup_elem: _,
    bpf_program__attach_xdp: _,
    bpf_link__destroy: _,
    bpf_xdp_query: _,
}

/// Every entry `devlib-bpf` has: one the simulated library did not serve would fail the bind.
#[expect(non_snake_case, reason = "libbpf's names have a double underscore, and binding them is the test")]
#[devlib::table(library = devlib_bpf::Bpf)]
struct Every {
    libbpf_set_print: _,
    bpf_object__open_mem: _,
    bpf_object__load: _,
    bpf_object__close: _,
    bpf_object__find_program_by_name: _,
    bpf_object__find_map_by_name: _,
    bpf_map__set_max_entries: _,
    bpf_map__fd: _,
    bpf_map__map_flags: _,
    bpf_map__initial_value: _,
    bpf_map__type: _,
    bpf_map__key_size: _,
    bpf_map__value_size: _,
    bpf_map__max_entries: _,
    bpf_map__update_elem: _,
    bpf_map__lookup_elem: _,
    bpf_map__delete_elem: _,
    bpf_program__attach_xdp: _,
    bpf_link__destroy: _,
    bpf_xdp_query: _,
    ring_buffer__new: _,
    ring_buffer__free: _,
    ring_buffer__poll: _,
    ring_buffer__consume: _,
}

#[test]
fn every_catalogued_entry_is_served() {
    Every::resolve(&world("queues: 1", "", "bpf-served")).expect("an entry is not served");
}

/// `eth0` cabled to `eth1`, each with `keys`, for a user of `user`.
fn world(keys: &str, user: &str, name: &str) -> SimWorld {
    world_from(
        &format!(
            "{{ host: {{ {user} devices: [ {{ nic: {{ ports: [ {{ name: eth0, cable: eth1, {keys} }}, {{ name: eth1, {keys} }} ] }} }} ] }}, \
               libraries: {{ libbpf.so.1: {{}} }} }}"
        ),
        name,
    )
}

fn spec(bytes: &[u8]) -> ObjectSpec<'_> {
    ObjectSpec {
        bytes,
        name: None,
        sizes: &[],
        log: None,
    }
}

fn load<W: World>(lib: &Bound<W, &'static Lib>, bytes: &[u8]) -> Result<Object<W>, Option<i32>> {
    // SAFETY: an object of this repository.
    unsafe { Object::new(lib, spec(bytes)) }.map_err(|e| e.error().raw_os_error())
}

fn attach<W: World>(lib: &Bound<W, &'static Lib>, object: &Object<W>, name: &CStr, ifindex: u32) -> Result<Link<W>, Option<i32>> {
    let program = object.program(lib, name).expect("the program");
    // SAFETY: a port of a test world.
    unsafe { Link::new(lib, LinkSpec { program, ifindex }) }.map_err(|e| e.error().raw_os_error())
}

#[test]
fn the_simulated_library_passes_the_suite() {
    for (keys, rig) in [("queues: 1", "{ port: eth0 }"), ("queues: 4, zero_copy: true", "{ port: eth0, far: eth1, queue: 2 }")] {
        for seed in 0..4 {
            let w = world(keys, "", &format!("bpf-suite-{seed}"));
            let rig = Rig::from_yaml(rig).expect("a rig");
            // The suite waits on the world's clock, which a scheduled run moves.
            let ran = w.run_scheduled(&RunSettings::seeded(seed), move |w| {
                let mut cable = SimCable::new(&w, &rig, "eth1");
                let report = Suite::new(rig).run(&simulated(&w), &mut cable);
                println!("{report}");
                let absent = |name| name == "bpf_socket_of_another_queue" && keys == "queues: 1";
                assert!(report.cases().iter().all(|c| c.end == CaseEnd::Passed || absent(c.name) && c.is_accepted()), "{report}");
                assert_eq!(report.cases().len(), 19);
            });
            assert!(ran.end == RunEnded::Finished, "seed {seed}: {:?}", ran.end);
        }
    }
}

/// Where threads run free, on the machine's clock: whoever looks next carries the frames.
#[test]
fn the_simulated_library_passes_the_suite_with_no_scheduler() {
    let yaml = "{ host: { devices: [ { nic: { ports: [ { name: eth0, cable: eth1, queues: 4, zero_copy: true }, \
        { name: eth1, queues: 4, zero_copy: true } ] } } ] }, libraries: { libbpf.so.1: {} } }";
    let w = world_on(SimClock::machine(), yaml, "bpf-free");
    let rig = Rig::from_yaml("{ port: eth0, far: eth1, queue: 2 }").expect("a rig");
    let mut cable = SimCable::new(&w, &rig, "eth1");
    let report = Suite::new(rig).run(&simulated(&w), &mut cable);
    report.assert_passed();
}

/// The steering program of a receiver: every frame to the socket of its queue, counted.
fn steer(w: &SimWorld) {
    let decide = |f: &mut cleantest_sim_bpf::Frame<'_>| {
        f.add("seen", 0, 1);
        f.redirect("xsks", f.queue(), Verdict::Drop)
    };
    Rule::of("way", decide).register(w);
}

/// Zero-copy sockets on both ends of a cable: a frame takes its time on the wire, and then the
/// rule hands it on, in order, in every schedule.
#[test]
fn frames_sent_by_a_socket_on_the_far_end_go_the_way_of_the_rule() {
    for seed in 0..8 {
        let w = world("queues: 1, zero_copy: true, latency: [5us, 20us]", "", &format!("bpf-cable-{seed}"));
        steer(&w);
        Rule::of("pass", |_| Verdict::Pass).register(&w);
        let ran = w.run_scheduled(&RunSettings::seeded(seed), steered_over_the_cable);
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    }
}

fn steered_over_the_cable(w: SimWorld) {
    let lib = Lib::resolve(&w).expect("the library binds");
    let object = load(&lib, PROGRAMS).expect("loaded");
    let [near, far] = ["eth0", "eth1"].map(|name| w.net().if_nametoindex(name).expect("a port"));
    let umem = w.net().xdp_umem(&XdpUmemConfig::default()).expect("a UMEM");
    let bind = |ifindex| {
        let mut bind = XdpBind::new(ifindex, 0);
        bind.mode = XdpMode::ZeroCopy;
        w.net().xdp_bind(&umem, &bind).expect("bound")
    };
    let ((mut rx, _near_tx), (_far_rx, mut tx)) = (bind(near), bind(far));
    let _links = [(c"way", near), (c"pass", far)].map(|(name, port)| attach(&lib, &object, name, port).expect("attached"));
    object.xsk_map(&lib, c"xsks").expect("the map").set(&lib, 0, &rx).expect("in its slot");
    let mut spare = Frames::<64>::new(&umem);
    assert_eq!(umem.issue(&mut spare), 64);
    let mut fill = Frames::<64>::new(&umem);
    let mut out = Outgoing::<64>::new(&umem);
    for n in 0..16 {
        fill.push(spare.pop().expect("a chunk")).expect("room");
        let mut frame = spare.pop().expect("a chunk");
        umem.bytes_mut(&mut frame)[..60].fill(n);
        out.push(frame, 0, 60).expect("room");
    }
    assert_eq!(rx.fill(&mut fill), 16);
    w.net().xdp_kick_rx(&rx).expect("kicked");
    let sent = w.clock().now();
    assert_eq!(tx.transmit(&mut out), 16);
    w.net().xdp_kick_tx(&tx).expect("kicked");
    let (mut got, mut came) = (Received::<64>::new(&umem), Vec::new());
    while came.len() < 16 && w.clock().now().saturating_since(sent) < Duration::from_secs(1) {
        if rx.receive(&mut got) == 0 {
            w.clock().sleep_by(w.clock().now() + Duration::from_micros(1));
        }
        while let Some(f) = got.pop() {
            came.push(f.bytes(&umem)[0]);
            let _ = spare.push(f.into_frame());
        }
    }
    assert_eq!(came, (0..16).collect::<Vec<u8>>());
    assert!(w.clock().now().saturating_since(sent) >= Duration::from_micros(5), "the wire takes time");
    let mut seen = [0; 8];
    assert!(object.map(&lib, c"seen").expect("the map").lookup(&lib, &[0; 4], &mut seen).expect("read"));
    assert_eq!(u64::from_ne_bytes(seen), 16);
}

#[test]
fn a_frame_that_reaches_a_port_that_is_down_is_lost_before_its_program() {
    let w = world("queues: 1", "", "bpf-down");
    steer(&w);
    let lib = Lib::resolve(&w).expect("the library binds");
    let object = load(&lib, PROGRAMS).expect("loaded");
    let _link = attach(&lib, &object, c"way", 2).expect("attached");
    let mut seen = [0; 8];
    for up in [true, false, true] {
        w.network().set_up("eth0", up).expect("the port");
        w.network().put("eth0", 0, &[0; 60]).expect("sent");
    }
    assert!(object.map(&lib, c"seen").expect("the map").lookup(&lib, &[0; 4], &mut seen).expect("read"));
    assert_eq!(u64::from_ne_bytes(seen), 2);
}

/// A map needs `CAP_BPF`, and an XDP program `CAP_NET_ADMIN` beside it.
#[test]
fn a_process_without_the_rights_loads_nothing() {
    for (caps, wanted) in [("", Some(codes::EPERM.get())), ("cap_bpf", Some(codes::EPERM.get())), ("cap_bpf, cap_net_admin", None)] {
        let w = world("queues: 1", &format!("user: {{ uid: 1000, caps: [{caps}] }},"), "bpf-rights");
        let lib = Lib::resolve(&w).expect("the library binds");
        assert_eq!(load(&lib, PROGRAMS).err(), wanted.map(Some), "with [{caps}]");
    }
}

/// What the library said, with each line's level.
static SAID: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());

unsafe extern "C" {
    fn vsnprintf(buffer: *mut c_char, size: usize, format: *const c_char, args: VaList<'_>) -> c_int;
}

unsafe extern "C" fn keep(level: abi::libbpf_print_level, format: *const c_char, args: VaList<'_>) -> c_int {
    let mut line: [c_char; 512] = [0; 512];
    // SAFETY: the buffer is 512 bytes, and the format and the arguments are the library's own.
    let written = unsafe { vsnprintf(line.as_mut_ptr(), line.len(), format, args) };
    // SAFETY: `vsnprintf` ends what it writes, within the size given.
    let text = unsafe { CStr::from_ptr(line.as_ptr()) };
    SAID.lock().expect("no test panics holding it").push((level.0, text.to_string_lossy().into_owned()));
    written
}

#[test]
fn a_refused_load_is_said_to_the_program_s_printer_and_no_other_load_is() {
    let w = world("queues: 1", "", "bpf-printer");
    Rule::refused("unchecked", "invalid access to packet").register(&w);
    let lib = Lib::resolve(&w).expect("the library binds");
    // SAFETY: the printer is sound to call on any thread, and does not unwind.
    let first = unsafe { lib.libbpf_set_print(Some(keep)) };
    assert!(first.is_some(), "the library's own printer");
    drop(load(&lib, PROGRAMS).expect("loaded"));
    assert_eq!(*SAID.lock().expect("whole"), []);
    assert_eq!(load(&lib, REFUSED).err(), Some(Some(codes::EACCES.get())));
    let said = SAID.lock().expect("whole").clone();
    assert!(matches!(&said[..], [(0, line)] if line.contains("'unchecked'") && line.contains("invalid access")), "{said:?}");
    // SAFETY: as above.
    let mine = unsafe { lib.libbpf_set_print(None) };
    assert!(mine.is_some());
    assert_eq!(load(&lib, REFUSED).err(), Some(Some(codes::EACCES.get())));
    assert_eq!(SAID.lock().expect("whole").len(), 1, "no printer, no words");
}

fn declined(w: &SimWorld) -> Vec<String> {
    w.take_declined().iter().map(|d| format!("{d:?}")).collect()
}

#[test]
fn a_program_with_no_rule_loads_and_its_attach_fails_the_test() {
    let w = world("queues: 1", "", "bpf-no-rule");
    let lib = Lib::resolve(&w).expect("the library binds");
    let object = load(&lib, PROGRAMS).expect("loaded");
    assert_eq!(attach(&lib, &object, c"notify", 2).err(), Some(Some(codes::EINVAL.get())));
    let said = declined(&w);
    assert!(said.len() == 1 && said[0].contains("no rule says what it does with a frame"), "{said:?}");
}

#[test]
fn what_the_library_took_back_fails_the_test_when_it_is_used() {
    let w = world("queues: 1", "", "bpf-stale");
    let lib = Lib::resolve(&w).expect("the library binds");
    // SAFETY: the object of this repository, and no options.
    let object = unsafe { lib.bpf_object__open_mem(PROGRAMS.as_ptr().cast(), PROGRAMS.len(), ptr::null()) };
    // SAFETY: the object is open, and the name a C string.
    let map = unsafe { lib.bpf_object__find_map_by_name(object, c"seen".as_ptr()) };
    // SAFETY: the object is open.
    unsafe { lib.bpf_object__close(object) };
    assert_eq!(declined(&w), [""; 0]);
    // SAFETY: (of the program) none: the object is gone, which the simulated library tells by its
    // address alone; so are the map and the second close.
    let entries = unsafe { lib.bpf_map__max_entries(map) };
    // SAFETY: as above.
    unsafe { lib.bpf_object__close(object) };
    let said = declined(&w);
    assert!(
        entries == 0 && said.len() == 2 && said[0].contains("no map of the library") && said[1].contains("no object"),
        "{said:?}"
    );
}

/// One port has one program: the test's own stand-in for one, or a library's.
#[test]
fn a_port_steered_by_the_test_takes_no_program_and_the_other_way_round() {
    let w = world("queues: 1", "", "bpf-steered");
    steer(&w);
    let lib = Lib::resolve(&w).expect("the library binds");
    let object = load(&lib, PROGRAMS).expect("loaded");
    let umem = w.net().xdp_umem(&XdpUmemConfig::default()).expect("a UMEM");
    let [(near, _a), (far, _b)] = [2, 3].map(|port| w.net().xdp_bind(&umem, &XdpBind::new(port, 0)).expect("bound"));
    w.network().steer(&near).expect("steered");
    assert_eq!(attach(&lib, &object, c"way", 2).err(), Some(Some(codes::EBUSY.get())));
    let link = attach(&lib, &object, c"way", 3).expect("attached");
    assert_eq!(w.network().steer(&far).map_err(|e| e.raw_os_error()), Err(Some(libc::EBUSY)));
    drop(link);
    assert!(!attached(&lib, 3).expect("asked").any());
    w.network().steer(&far).expect("free again");
}

/// A rule changes the frame that goes on, and shares an arena with the program.
#[test]
fn a_rule_changes_a_frame_and_writes_an_arena() {
    let w = world("queues: 1", "", "bpf-arena");
    let met = Arc::new(Mutex::new(Vec::new()));
    let keeps = Arc::clone(&met);
    let decide = move |f: &mut cleantest_sim_bpf::Frame<'_>| {
        let mut word = [0; 8];
        f.load("arena", 8, &mut word);
        keeps.lock().expect("whole").push(u64::from_ne_bytes(word));
        f.store("arena", 8, &(f.bytes().len() as u64).to_ne_bytes());
        f.bytes_mut().truncate(20);
        Verdict::Tx
    };
    Rule::of("way", decide).register(&w);
    let lib = Lib::resolve(&w).expect("the library binds");
    let object = load(&lib, PROGRAMS).expect("loaded");
    let _link = attach(&lib, &object, c"way", 2).expect("attached");
    for len in [60, 90] {
        w.network().put("eth0", 0, &vec![len; len.into()]).expect("sent");
    }
    assert_eq!(*met.lock().expect("whole"), [0, 60]);
    assert_eq!(w.network().taken_by_stack("eth1").expect("the far end"), [vec![60; 20], vec![90; 20]]);
}
