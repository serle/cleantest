//! Planted world calls: each `PLANT` line is a system call outside the world, each `PASS` line
//! is not a world call (a value, a type's arithmetic, the runtime's lock).

#![allow(unused, reason = "a plant")]

use std::{
    io::BufRead,
    path::Path,
    sync::{Condvar, Mutex, mpsc},
    time::{Duration, SystemTime},
};

/// The seventeen planted std system calls, each a real one.
pub fn std_calls() {
    let _ = std::env::current_dir(); // PLANT
    let _ = std::env::set_current_dir("/"); // PLANT
    let _ = std::env::current_exe(); // PLANT
    let _ = std::thread::available_parallelism(); // PLANT
    let _ = std::fs::exists("/etc"); // PLANT
    let _ = std::fs::read_link("/proc/self/exe"); // PLANT
    let _ = std::fs::set_permissions("/tmp/x", std::os::unix::fs::PermissionsExt::from_mode(0o644)); // PLANT
    #[allow(deprecated, reason = "a plant")]
    let _ = std::fs::soft_link("/a", "/b"); // PLANT
    let _ = std::fs::DirBuilder::new().create("/tmp/d"); // PLANT
    let _ = std::os::unix::fs::chown("/tmp/x", None, None); // PLANT
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line); // PLANT
    let _ = std::os::unix::process::parent_id(); // PLANT
    let pair = (Mutex::new(()), Condvar::new());
    let _ = pair.1.wait_timeout(pair.0.lock().unwrap(), Duration::from_millis(1)); // PLANT
    let (_tx, rx) = mpsc::channel::<()>();
    let _ = rx.recv_timeout(Duration::from_millis(1)); // PLANT
    std::thread::park_timeout(Duration::from_millis(1)); // PLANT
    let _ = SystemTime::UNIX_EPOCH.elapsed(); // PLANT
    let _ = std::os::unix::net::UnixStream::pair(); // PLANT
}

/// The table's rows the 47-entry sample missed, and the timed and machine reads.
pub fn more_std() {
    let _ = std::process::id(); // PLANT
    let _ = Path::new("/etc").exists(); // PLANT
    let f = std::fs::File::open("/etc/hostname"); // PLANT
    let _ = f.map(|f| f.try_clone()); // PLANT
    let _ = std::time::Instant::now().elapsed(); // PLANT
    let _ = std::thread::spawn(|| ()); // PLANT
    let _ = std::thread::Builder::new().spawn(|| ()); // PLANT
}

/// The C binding crates' calls.
pub fn binding_calls() {
    // SAFETY: a plant: never run.
    let _ = unsafe { libc::getpid() }; // PLANT
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: a plant: never run.
    let _ = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) }; // PLANT
    // SAFETY: a plant: never run.
    let _ = unsafe { libc::sched_getcpu() }; // PLANT
    let _ = rustix::fs::open("/etc", rustix::fs::OFlags::RDONLY, rustix::fs::Mode::empty()); // PLANT
    let _ = rustix::process::getpid(); // PLANT
    let _ = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic); // PLANT
    let _ = nix::unistd::getpid(); // PLANT
    let _ = nix::sched::sched_getcpu(); // PLANT
    let _ = tokio::time::sleep(Duration::from_millis(1)); // PLANT
    let _ = tokio::fs::read("/etc/hostname"); // PLANT
}

/// Not world calls: each must pass.
pub fn not_world_calls(status: i32, meta: &std::fs::Metadata, m: &Mutex<u32>) {
    let _ = libc::WIFEXITED(status); // PASS
    let _ = libc::WEXITSTATUS(status); // PASS
    let _ = rustix::param::page_size(); // PASS
    let _ = meta.len(); // PASS
    let _ = Path::new("/a").join("b"); // PASS
    drop(m.lock()); // PASS
    let _ = std::env::args().count(); // PASS
    // SAFETY: a plant: never run; `strlen` reads the caller's buffer.
    let _ = unsafe { libc::strlen(c"x".as_ptr()) }; // PASS
}
