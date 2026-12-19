//! SPDK's own NVMe-over-TCP target as a helper process: one namespace in its memory, behind a
//! port of 127.0.0.1, with no huge pages and no PCI bus. It is stopped, by its pid, when its
//! guard drops.

use std::{
    env, fs,
    net::{Ipv4Addr, TcpListener, TcpStream},
    os::unix::process::CommandExt as _,
    path::{Path, PathBuf},
    process::{self, Child, Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

const NQN: &str = "nqn.2016-06.io.spdk:cleantest";
const SERIAL: &str = "CLEANTEST01";
const BLOCKS: u64 = 32_768;
const PATIENCE: Duration = Duration::from_secs(20);

pub struct Target {
    child: Mutex<Child>,
    port: u16,
    files: PathBuf,
}

impl Target {
    /// Starts `program`, an `nvmf_tgt`, and waits until it listens.
    pub fn start(program: &Path) -> Self {
        let port = {
            let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port of loopback");
            free.local_addr().expect("its address").port()
        };
        let files = env::temp_dir().join(format!("cleantest-nvmf-{}", process::id()));
        fs::create_dir_all(&files).expect("a folder for the target's files");
        let config = format!(
            r#"{{ "subsystems": [
  {{ "subsystem": "bdev", "config": [
    {{ "method": "bdev_malloc_create", "params": {{ "name": "Malloc0", "num_blocks": {BLOCKS}, "block_size": 512 }} }} ] }},
  {{ "subsystem": "nvmf", "config": [
    {{ "method": "nvmf_create_transport", "params": {{ "trtype": "TCP" }} }},
    {{ "method": "nvmf_create_subsystem", "params": {{ "nqn": "{NQN}", "allow_any_host": true, "serial_number": "{SERIAL}", "model_number": "cleantest loopback" }} }},
    {{ "method": "nvmf_subsystem_add_ns", "params": {{ "nqn": "{NQN}", "namespace": {{ "bdev_name": "Malloc0", "nsid": 1 }} }} }},
    {{ "method": "nvmf_subsystem_add_listener", "params": {{ "nqn": "{NQN}", "listen_address": {{ "trtype": "TCP", "adrfam": "IPv4", "traddr": "127.0.0.1", "trsvcid": "{port}" }} }} }},
    {{ "method": "nvmf_subsystem_add_listener", "params": {{ "nqn": "nqn.2014-08.org.nvmexpress.discovery", "listen_address": {{ "trtype": "TCP", "adrfam": "IPv4", "traddr": "127.0.0.1", "trsvcid": "{port}" }} }} }}
  ] }} ] }}"#
        );
        fs::write(files.join("target.json"), config).expect("its configuration");
        let log = fs::File::create(files.join("log")).expect("its log");
        let mut command = Command::new(program);
        command
            .args(["--no-huge", "-s", "512", "-u", "-m", "0x2", "--disable-cpumask-locks", "-r"])
            .arg(files.join("rpc.sock"))
            .arg("--json")
            .arg(files.join("target.json"))
            .stdin(Stdio::null())
            .stdout(log.try_clone().expect("its log, twice"))
            .stderr(log);
        // The target dies with the test, however that ends.
        let dies_with_us = || {
            // SAFETY: one system call, which takes two numbers.
            unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) };
            Ok(())
        };
        // SAFETY: the closure makes one system call, which is safe between fork and exec.
        unsafe { command.pre_exec(dies_with_us) };
        let target = Self {
            child: Mutex::new(command.spawn().expect("the target starts")),
            port,
            files,
        };
        let until = Instant::now() + PATIENCE;
        while TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err() {
            assert!(
                target.runs() && Instant::now() < until,
                "the target does not listen:\n{}",
                fs::read_to_string(target.files.join("log")).unwrap_or_default()
            );
            thread::sleep(Duration::from_millis(20));
        }
        target
    }
    /// The controller of a rig.
    pub fn controller(&self) -> String {
        let at = format!("trtype:TCP adrfam:IPv4 traddr:127.0.0.1 trsvcid:{} subnqn:{NQN}", self.port);
        format!("{{ at: '{at}', name: target, serial: {SERIAL}, block_size: 512, blocks: {BLOCKS}, may_write: true }}")
    }
    fn runs(&self) -> bool {
        matches!(self.child.lock().expect("the child").try_wait(), Ok(None))
    }
    /// Stops it at once, as a machine that loses power does.
    pub fn kill(&self) {
        let mut child = self.child.lock().expect("the child");
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        self.kill();
        let _ = fs::remove_dir_all(&self.files);
    }
}
