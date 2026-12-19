//! A program on a simulated port: its answer alone decides where a frame goes, and one
//! port has one.

use std::{
    io,
    os::fd::AsFd as _,
    sync::{Arc, Mutex},
};

use cleantest_contract::SimWorld;
use cleantest_sim::{Arrival, PortProgram, Way, XskId};
use worldports::{Frames, Received, XdpBind, XdpUmemConfig, prelude::*};

use crate::support::{expect, world_from};

fn cabled(name: &str) -> SimWorld {
    let yaml = "host: { devices: [ { nic: { ports: [ { name: eth0, cable: eth1, queues: 2 }, { name: eth1, queues: 2 } ] } } ] }";
    world_from(yaml, name).expect("the card")
}

const ETH0: u32 = 2;
const ETH1: u32 = 3;

/// Answers as the frame's first byte says, marks the frame, and writes down what it was given.
struct Asked {
    socket: Option<XskId>,
    given: Arc<Mutex<Vec<(u32, u32)>>>,
}

impl PortProgram for Asked {
    fn decide(&mut self, frame: &mut Arrival<'_>) -> Way {
        self.given.lock().expect("whole").push((frame.ifindex, frame.queue));
        frame.bytes.push(0xee);
        match (frame.bytes[0], self.socket.filter(|s| frame.is_open(*s))) {
            (0, _) => Way::Lost,
            (1, _) => Way::Back,
            (2, Some(s)) => Way::Socket(s),
            _ => Way::Stack,
        }
    }
}

/// The shortest frame there is, its header alone: `kind`, then 9.
fn frame(kind: u8, marked: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; 14];
    bytes[..2].copy_from_slice(&[kind, 9]);
    bytes.extend(marked);
    bytes
}

fn errno_of<T>(r: io::Result<T>) -> Option<i32> {
    r.err().and_then(|e| e.raw_os_error())
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_frame_goes_where_the_program_says_and_nowhere_else() {
    let w = cabled("net-program");
    let net = w.network();
    let umem = w.net().xdp_umem(&XdpUmemConfig::default()).expect("a UMEM");
    let (mut rx, _tx) = w.net().xdp_bind(&umem, &XdpBind::new(ETH0, 1)).expect("bound");
    let mut chunks = Frames::<64>::new(&umem);
    umem.issue(&mut chunks);
    rx.fill(&mut chunks);
    let given = Arc::default();
    let asked = Asked {
        socket: Some(net.xsk(rx.as_fd()).expect("an AF_XDP socket")),
        given: Arc::clone(&given),
    };
    net.put("eth0", 1, &[0]).expect("before any program");
    net.attach(ETH0, 7, Box::new(asked)).expect("attached");
    let state = net.xdp(ETH0).expect("the port");
    expect(&(state.program, state.native, net.xdp(ETH1).expect("the other").program)).eq((Some(7), true, None));
    // The socket is on queue 1: a frame of queue 0 that is sent to it is lost.
    for (kind, queue) in [(0, 1), (1, 1), (2, 1), (3, 1), (2, 0), (3, 0)] {
        net.put("eth0", queue, &frame(kind, &[])).expect("sent");
    }
    expect(&net.taken_by_stack("eth0").expect("the stack")).eq(vec![vec![0], frame(3, &[0xee]), frame(3, &[0xee])]);
    expect(&net.taken_by_stack("eth1").expect("the far stack")).eq(vec![frame(1, &[0xee])]);
    let mut got = Received::<64>::new(&umem);
    expect(&rx.receive(&mut got)).eq(1);
    expect(&got.pop().expect("a frame").bytes(&umem).to_vec()).eq(frame(2, &[0xee]));
    expect(&*given.lock().expect("whole")).eq(vec![(ETH0, 1), (ETH0, 1), (ETH0, 1), (ETH0, 1), (ETH0, 0), (ETH0, 0)]);
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_port_has_one_program_until_that_one_is_taken_off() {
    let w = cabled("net-one-program");
    let net = w.network();
    let pass = || Box::new(Asked { socket: None, given: Arc::default() });
    expect(&errno_of(net.attach(99, 1, pass()))).eq(Some(libc::ENODEV));
    net.attach(ETH0, 1, pass()).expect("attached");
    expect(&errno_of(net.attach(ETH0, 2, pass()))).eq(Some(libc::EBUSY));
    expect(&net.detach(ETH0, 2)).eq(false);
    expect(&(net.detach(ETH0, 1), net.detach(ETH0, 1))).eq((true, false));

    // The test's own steering is a program too.
    let umem = w.net().xdp_umem(&XdpUmemConfig::default()).expect("a UMEM");
    let (rx, _tx) = w.net().xdp_bind(&umem, &XdpBind::new(ETH0, 0)).expect("bound");
    net.attach(ETH0, 3, pass()).expect("attached");
    expect(&errno_of(net.steer(&rx))).eq(Some(libc::EBUSY));
    expect(&net.detach(ETH0, 3)).eq(true);
    net.steer(&rx).expect("steered");
    expect(&errno_of(net.attach(ETH0, 4, pass()))).eq(Some(libc::EBUSY));
}

/// Two programs that send every frame back keep it between them for good: each trip takes time,
/// so a call that looks at the network ends.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn two_programs_that_send_a_frame_back_and_forth_take_time_over_it() {
    let w = cabled("net-back-and-forth");
    let net = w.network();
    let given = Arc::default();
    for port in [ETH0, ETH1] {
        let asked = Asked {
            socket: None,
            given: Arc::clone(&given),
        };
        net.attach(port, port, Box::new(asked)).expect("attached");
    }
    net.put("eth0", 0, &frame(1, &[])).expect("sent");
    w.clock().advance(std::time::Duration::from_micros(100));
    expect(&net.taken_by_stack("eth0").expect("the stack").len()).eq(0);
    let trips = given.lock().expect("whole").len();
    assert!((2..=102).contains(&trips), "{trips} trips");
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_socket_is_told_from_another_file_and_an_open_one_from_a_closed() {
    let w = cabled("net-xsk-of");
    let net = w.network();
    let file = std::fs::File::open("/dev/null").expect("a file");
    expect(&errno_of(net.xsk(file.as_fd()))).eq(Some(libc::ENOTSOCK));
    let umem = w.net().xdp_umem(&XdpUmemConfig::default()).expect("a UMEM");
    let (rx, tx) = w.net().xdp_bind(&umem, &XdpBind::new(ETH0, 0)).expect("bound");
    let socket = net.xsk(rx.as_fd()).expect("bound");
    expect(&net.is_open(socket)).eq(true);
    // The UMEM holds a descriptor of the socket too.
    drop((rx, tx, umem));
    expect(&net.is_open(socket)).eq(false);
}
