//! The parser's own checks (every subcommand, the cargo prefix, each refusal's exit code), the
//! capture on fixed file texts, and the coverage report on fixed records.

use std::{env, fs, path::PathBuf, process};

use super::{
    cli::{Asked, CAPTURE_HOST_USAGE, COVERAGE_USAGE, Command, USAGE, parse},
    coverage::{CoverageError, Records},
};

fn args(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_owned).collect()
}

#[test]
fn a_subcommand_parses_with_or_without_cargos_prefix() {
    let captured = Command::CaptureHost(Asked::default());
    assert_eq!(parse(args("cleantest capture-host")).ok(), Some(captured.clone()));
    assert_eq!(parse(args("capture-host")).ok(), Some(captured));
    assert_eq!(
        parse(args("capture-host --cmdline --port-names")).ok(),
        Some(Command::CaptureHost(Asked { cmdline: true, port_names: true }))
    );
    assert_eq!(
        parse(args("cleantest coverage --lib desk --target-dir /t")).ok(),
        Some(Command::Coverage {
            lib: Some("desk".into()),
            target_dir: Some(PathBuf::from("/t"))
        })
    );
    assert_eq!(parse(args("coverage")).ok(), Some(Command::Coverage { lib: None, target_dir: None }));
}

#[test]
fn every_subcommand_has_help() {
    for (line, usage) in [
        ("cleantest --help", USAGE),
        ("help", USAGE),
        ("capture-host --help", CAPTURE_HOST_USAGE),
        ("cleantest capture-host -h", CAPTURE_HOST_USAGE),
        ("help capture-host", CAPTURE_HOST_USAGE),
        ("coverage --help", COVERAGE_USAGE),
        ("coverage --lib desk -h", COVERAGE_USAGE),
        ("help coverage", COVERAGE_USAGE),
    ] {
        assert_eq!(parse(args(line)).ok(), Some(Command::Help(usage)), "{line}");
    }
}

#[test]
fn a_command_line_that_does_not_parse_is_a_usage_error() {
    for (line, want) in [
        ("cleantest", "no subcommand given"),
        ("", "no subcommand given"),
        ("cleantest capture-hots", "unknown subcommand `capture-hots`"),
        ("help me", "`help` takes no argument `me`"),
        ("capture-host --nam x", "`capture-host` takes no argument `--nam`"),
        ("coverage --lib", "`--lib` needs a value"),
    ] {
        let e = parse(args(line)).expect_err(line);
        assert!(e.to_string().starts_with(want), "{line}: {e}");
        assert_eq!(e.exit_code(), 2, "{line}");
    }
}

/// The capture, on fixed texts (`capture_host` builds only).
#[cfg(feature = "capture_host")]
mod capture {
    use std::collections::BTreeMap;

    use crate::{
        capture::{block, derived},
        cli::Asked,
    };

    const ALL: Asked = Asked { cmdline: true, port_names: true };

    /// The texts of a small two-node machine.
    fn host() -> BTreeMap<String, String> {
        [
            ("/proc/sys/kernel/osrelease", "7.0.0-44-generic\n"),
            ("/proc/cmdline", "BOOT_IMAGE=/vmlinuz root=UUID=4f1c2a9e-0000-4c1d-9e11-1234567890ab ro quiet\n"),
            ("/proc/sys/kernel/io_uring_disabled", "0\n"),
            ("/sys/devices/system/node/online", "0-1\n"),
            ("/sys/devices/system/node/node0/cpulist", "0-3\n"),
            ("/sys/devices/system/node/node0/distance", "10 21\n"),
            ("/sys/devices/system/node/node0/meminfo", "Node 0 MemTotal:       8388608 kB\nNode 0 MemFree: 1 kB\n"),
            ("/sys/devices/system/node/node0/hugepages/hugepages-2048kB/nr_hugepages", "64\n"),
            ("/sys/devices/system/node/node1/cpulist", "4-7\n"),
            ("/sys/devices/system/node/node1/distance", "21 10\n"),
            ("/sys/devices/system/cpu/online", "0-7\n"),
            ("/sys/devices/system/cpu/isolated", "\n"),
            ("/sys/kernel/mm/transparent_hugepage/enabled", "always [madvise] never\n"),
            ("/proc/sys/vm/nr_hugepages", "64\n"),
            ("/proc/sys/vm/swappiness", "60\n"),
            ("/proc/self/status", "Name:\tx\nUid:\t1000\t1000\t1000\t1000\nCapEff:\t0000000000004000\n"),
            (
                "/proc/self/mounts",
                "tmpfs /dev/shm tmpfs rw 0 0\nhugetlbfs /dev/hugepages hugetlbfs rw,pagesize=1024M 0 0\ntmpfs /dev/shm tmpfs rw 0 0\ntmpfs /run tmpfs rw 0 0\n",
            ),
            ("/sys/bus/pci/devices/0000:01:00.0/class", "0x020000\n"),
            ("/sys/bus/pci/devices/0000:01:00.0/vendor", "0x15b3\n"),
            ("/sys/bus/pci/devices/0000:01:00.0/device", "0x101f\n"),
            ("/sys/bus/pci/devices/0000:01:00.0/numa_node", "0\n"),
            ("/sys/bus/pci/devices/0000:01:00.0/driver", "mlx5_core"),
            ("/sys/bus/pci/devices/0000:01:00.0/net", "eth0"),
            ("/sys/bus/pci/devices/0000:00:14.0/class", "0x0c0330\n"),
        ]
        .into_iter()
        .map(|(p, t)| (p.to_owned(), t.to_owned()))
        .collect()
    }

    #[test]
    fn a_capture_writes_each_key_the_texts_give() {
        let c = block(ALL, &host());
        let id = derived("kernel.cmdline.1");
        assert_eq!(
            c.yaml,
            format!(
                "world:
  host:
    kernel:
      version: \"7.0.0-44-generic\"
      cmdline: \"BOOT_IMAGE=/vmlinuz root=UUID={id} ro quiet\"
      options: {{ io_uring_disabled: 0 }}
    numa:
      - cpus: \"0-3\"
        memory: 8589934592
        distances: [10, 21]
        hugepages: {{ 2MiB: {{ nr: 64 }} }}
      - cpus: \"4-7\"
        distances: [21, 10]
    cpus:
      online: \"0-7\"
    thp:
      enabled: madvise
    vm:
      swappiness: 60
    user:
      uid: 1000
      caps: [CAP_IPC_LOCK]
    mounts:
      /dev/hugepages: {{ type: hugetlbfs, pagesize: 1GiB }}
      /dev/shm: {{ type: tmpfs }}
    devices:
      - nic: {{ pci: \"0000:01:00.0\", pci_id: {{ vendor: 5555, device: 4127 }}, numa: 0, driver: \"mlx5_core\", ports: [{{ name: \"eth0\" }}] }}
"
            )
        );
        assert_eq!(c.replaced, ["kernel.cmdline: the identity in `root…` (word 1)"]);
    }

    /// The names an administrator chose are the machine's own business: a capture says that it
    /// left them out, and how to have them.
    #[test]
    fn what_was_not_asked_for_is_left_out_and_named() {
        let c = block(Asked::default(), &host());
        for kept in ["cmdline", "quiet", "eth0", "ports:"] {
            assert!(!c.yaml.contains(kept), "`{kept}` in:\n{}", c.yaml);
        }
        assert!(c.replaced.is_empty(), "{:?}", c.replaced);
        assert_eq!(
            c.left_out[..5],
            [
                "the kernel command line: `--cmdline` writes it",
                "the names of the network ports (1): `--port-names` writes them",
                "the PCI devices that are no network card and no GPU (1)",
                "the mounts (2) that are no huge page file system, are not `/dev/shm`, or are hidden by a later one",
                "what is in /proc/version_signature, /sys/kernel/mm/transparent_hugepage/defrag, /sys/kernel/mm/transparent_hugepage/shmem_enabled, /sys/kernel/mm/ksm/run, /proc/self/limits: not here, or not readable",
            ]
        );
        let asked = block(ALL, &host()).left_out;
        assert!(!asked.iter().any(|l| l.contains("--")), "{asked:?}");
    }

    /// Every identity a command line carries is replaced, whatever its case or form: a LUKS
    /// volume's `rd.luks.uuid`, a `PARTUUID=`, and the stable disk paths.
    #[test]
    fn every_identity_on_the_command_line_is_replaced() {
        let mut host = host();
        host.insert(
            "/proc/cmdline".to_owned(),
            "root=/dev/disk/by-uuid/4f1c2a9e-0000 rd.luks.uuid=luks-77aa0000-1111 resume=PARTUUID=9b2c0000-02 swap=/dev/disk/by-partuuid/5e5e0000-03 \
             data=/dev/disk/by-id/nvme-Samsung_SSD_S4EVNX0N123-part2 /dev/disk/by-id/wwn-0x5000c500a1b2 quiet\n"
                .to_owned(),
        );
        let c = block(ALL, &host);
        for secret in ["4f1c2a9e", "77aa0000", "9b2c0000", "5e5e0000", "S4EVNX0N123", "0x5000c500a1b2"] {
            assert!(!c.yaml.contains(secret), "{secret} left in:\n{}", c.yaml);
        }
        assert!(c.yaml.contains(" rd.luks.uuid="), "{}", c.yaml);
        assert!(c.yaml.contains(" quiet\""), "{}", c.yaml);
        assert_eq!(
            c.replaced,
            [
                "kernel.cmdline: the identity in `root…` (word 0)",
                "kernel.cmdline: the identity in `rd.luks.uuid…` (word 1)",
                "kernel.cmdline: the identity in `resume…` (word 2)",
                "kernel.cmdline: the identity in `swap…` (word 3)",
                "kernel.cmdline: the identity in `data…` (word 4)",
                "kernel.cmdline: the identity in `/dev/disk/by-id/…` (word 5)",
            ]
        );
    }

    #[test]
    fn an_identity_is_replaced_by_a_value_of_its_place() {
        let a = block(ALL, &host()).yaml;
        assert!(!a.contains("4f1c2a9e"), "{a}");
        assert_eq!(a, block(ALL, &host()).yaml, "two captures of one machine are one text");
        assert_ne!(derived("kernel.cmdline.1"), derived("kernel.cmdline.2"));
    }
}

/// A coverage directory holding `files`, made fresh under the system's temporary directory.
fn records(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = env::temp_dir().join(format!("cargo-cleantest-{name}-{}", process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (path, text) in files {
        let p = dir.join(path);
        fs::create_dir_all(p.parent().expect("a parent")).expect("a directory");
        fs::write(&p, text).expect("written");
    }
    dir
}

#[test]
fn the_report_counts_the_union_of_every_binarys_records() {
    let dir = records(
        "union",
        &[
            (
                "desk/unit/sites.tables",
                "desk.load fs.read_to_string EIO ENOENT\ndesk.mark point\ndesk.save fs.sync_all EIO\nother.x fs.read EIO\n",
            ),
            ("desk/unit/a.hits", "hit desk.load\nreached desk.load EIO\n"),
            ("desk/e2e/sites.tables", "desk.load fs.read_to_string EIO ENOENT\ndesk.mark point\ndesk.save fs.sync_all EIO\n"),
            ("desk/e2e/b.hits", "hit desk.mark\nhit desk.load\n"),
        ],
    );
    let r = Records::read(&dir).expect("the records");
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(
        r.report("desk", &[], &[]).expect("desk's sites"),
        "library: desk
binaries: [desk/e2e, desk/unit]
sites:
  declared: { count: 3, calls: 2, points: 1 }
  hit: { count: 2, of: 3, never: [desk.save] }
  armed: { count: 1, of: 2, never: [desk.save] }
pairs:
  reached: { count: 1, of: 3 }
  not reached:
    desk.load: [ENOENT]
    desk.save: [EIO]
"
    );
    let e = r.report("quote", &[], &[]).expect_err("no sites");
    assert!(matches!(e, CoverageError::NoSites { .. }), "{e}");
    assert!(e.to_string().ends_with("the libraries and drivers found: desk, other"), "{e}");
}

/// A driver's entries are counted apart from sites: declared, hit, and armed among those that
/// can fail.
#[test]
fn the_report_counts_a_drivers_entries() {
    let dir = records(
        "entries",
        &[
            (
                "contract-tests/contract/sites.tables",
                "quote.cq_count driver\nquote.cq_open driver ENOMEM\nquote.cq_post driver EAGAIN\n",
            ),
            ("contract-tests/contract/a.hits", "hit quote.cq_open\nhit quote.cq_post\nreached quote.cq_post EAGAIN\n"),
        ],
    );
    let r = Records::read(&dir).expect("the records");
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(
        r.report("quote", &[], &[]).expect("quote's entries"),
        "library: quote
binaries: [contract-tests/contract]
entries:
  declared: { count: 3, can fail: 2 }
  hit: { count: 2, of: 3, never: [quote.cq_count] }
  armed: { count: 1, of: 2, never: [quote.cq_open] }
pairs:
  reached: { count: 1, of: 2 }
  not reached:
    quote.cq_open: [ENOMEM]
"
    );
}

#[test]
fn a_missing_or_malformed_record_is_refused() {
    let missing = env::temp_dir().join(format!("cargo-cleantest-none-{}", process::id()));
    assert!(matches!(Records::read(&missing), Err(CoverageError::NoRecord(_))));
    let dir = records("bad", &[("desk/unit/a.hits", "hit desk.load\narmed desk.load\n")]);
    let e = Records::read(&dir).expect_err("a bad line");
    let _ = fs::remove_dir_all(&dir);
    assert!(e.to_string().ends_with("line 2 is not a coverage record line: `armed desk.load`"), "{e}");
}

/// A test that runs beside the report may be in the middle of a write.
#[test]
fn a_record_still_being_written_is_not_read() {
    let dir = records("unended", &[("desk/unit/sites.tables", "desk.load fs.read EIO\n"), ("desk/unit/a.hits", "hit desk.load\nhit de")]);
    let r = Records::read(&dir).expect("the whole lines");
    let _ = fs::remove_dir_all(&dir);
    assert!(r.report("desk", &[], &[]).expect("desk's sites").contains("hit: { count: 1, of: 1"));
}

/// A filtered re-run after a rebuild: the hits of a test only the earlier build ran are stale,
/// so they are not counted; the build that wrote the tables is.
#[test]
fn only_the_tables_build_is_counted() {
    let dir = records(
        "stale",
        &[
            ("desk/unit/sites.tables", "build 2\ndesk.load fs.read_to_string EIO\ndesk.save fs.sync_all EIO\n"),
            ("desk/unit/ran.hits", "build 2\nhit desk.load\n"),
            ("desk/unit/filtered_out.hits", "build 1\nhit desk.save\nreached desk.save EIO\n"),
        ],
    );
    let r = Records::read(&dir).expect("the records");
    let _ = fs::remove_dir_all(&dir);
    let report = r.report("desk", &[], &[]).expect("desk's sites");
    assert!(report.contains("stale: 1 hits files of another build, not counted\n"), "{report}");
    assert!(report.contains("  hit: { count: 1, of: 2, never: [desk.save] }\n"), "{report}");
    assert!(report.contains("  reached: { count: 0, of: 2 }\n"), "{report}");
}

/// Two packages' `tests/main.rs` are both binary `main`: each keeps its own tables, so neither
/// hides the other's sites.
#[test]
fn two_packages_binaries_of_one_name_keep_apart() {
    let dir = records(
        "packages",
        &[
            ("desk/main/sites.tables", "build 7\ndesk.load fs.read_to_string EIO\n"),
            ("desk/main/a.hits", "build 7\nhit desk.load\n"),
            ("feed/main/sites.tables", "build 9\nfeed.poll fs.read EIO\nquote.cq_open driver ENOMEM\n"),
            ("feed/main/b.hits", "build 9\nhit feed.poll\nhit quote.cq_open\n"),
        ],
    );
    let r = Records::read(&dir).expect("the records");
    let _ = fs::remove_dir_all(&dir);
    let desk = r.report("desk", &[], &[]).expect("desk's sites");
    assert!(desk.contains("binaries: [desk/main, feed/main]\n"), "{desk}");
    assert!(desk.contains("  hit: { count: 1, of: 1, never: [] }\n"), "{desk}");
    let feed = r.report("feed", &[], &[]).expect("feed's sites");
    assert!(feed.contains("  hit: { count: 1, of: 1, never: [] }\n"), "{feed}");
    assert!(!feed.contains("entries:"), "{feed}");
}

/// Run in a package, the report also covers the drivers its tests link.
#[test]
fn a_packages_report_covers_the_drivers_its_tests_link() {
    let dir = records(
        "drivers",
        &[
            ("feed/main/sites.tables", "build 9\nfeed.poll fs.read EIO\nquote.cq_open driver ENOMEM\n"),
            ("feed/main/b.hits", "build 9\nhit feed.poll\nhit quote.cq_open\n"),
        ],
    );
    let r = Records::read(&dir).expect("the records");
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(r.drivers_of("feed"), vec!["quote".to_owned()]);
    let report = r.report("feed", &r.drivers_of("feed"), &r.others_of("feed")).expect("feed's sites and quote's entries");
    assert!(report.contains("drivers: [quote]\n"), "{report}");
    assert!(report.contains("entries:\n  declared: { count: 1, can fail: 1 }\n"), "{report}");
}

/// A site the package's tests link under another name than the package's is listed, apart: a
/// misspelt library name would otherwise hide it.
#[test]
fn a_site_not_named_after_the_package_is_listed_apart() {
    let dir = records(
        "others",
        &[
            (
                "feed/main/sites.tables",
                "build 9\nfeed.poll fs.read EIO\nfeeds.save fs.sync_all EIO\nqueue.full point\nquote.cq_open driver ENOMEM\n",
            ),
            ("feed/main/b.hits", "build 9\nhit feed.poll\nhit queue.full\n"),
            ("desk/main/sites.tables", "build 3\ndesk.load fs.read EIO\n"),
        ],
    );
    let r = Records::read(&dir).expect("the records");
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(r.others_of("feed"), ["feeds.save", "queue.full"]);
    let report = r.report("feed", &r.drivers_of("feed"), &r.others_of("feed")).expect("feed's sites");
    assert!(report.contains("sites:\n  declared: { count: 1, calls: 1, points: 0 }\n"), "{report}");
    assert!(
        report.contains(
            "sites not named `feed.<site>`:
  declared: { count: 2, calls: 1, points: 1, names: [feeds.save, queue.full] }
  hit: { count: 1, of: 2, never: [feeds.save] }
  armed: { count: 0, of: 1, never: [feeds.save] }
"
        ),
        "{report}"
    );
    assert!(report.contains("    feeds.save: [EIO]\n"), "{report}");
    assert!(!report.contains("desk."), "another package's sites: {report}");
}

/// A package none of whose sites carry its name still gets its report.
#[test]
fn a_package_with_only_other_sites_has_a_report() {
    let dir = records("only-others", &[("feed/main/sites.tables", "build 9\nqueue.full point\n")]);
    let r = Records::read(&dir).expect("the records");
    let _ = fs::remove_dir_all(&dir);
    let report = r.report("feed", &[], &r.others_of("feed")).expect("the other sites");
    assert!(report.contains("sites not named `feed.<site>`:\n"), "{report}");
    assert!(!report.contains("\nsites:\n"), "{report}");
}
