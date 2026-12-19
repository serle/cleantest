//! Unit tests of the small leaf modules: error numbers, kernel releases, THP modes, events.

use std::error::Error;

use crate::{
    conformance::Mismatch,
    errno::Errno,
    events::{Events, MergeRefusal},
    kernel::KernelRelease,
    numa::CpuList,
    rlimits::Cap,
    spec::{PageSize, SpecError},
    thp::{ThpFile, ThpMode, selected_mode},
};

#[test]
fn errno_names_and_numbers_are_linux_values() {
    assert_eq!(Errno::ENOMEM.raw(), 12);
    assert_eq!(Errno::ENOMEM.name(), "ENOMEM");
    assert_eq!(Errno::EOPNOTSUPP.raw(), 95);
    assert_eq!(Errno::from_raw(999).name(), "E?");
    assert_eq!(Errno::EACCES.to_string(), "EACCES (13)");
    assert_eq!(i32::from(Errno::EINVAL), 22);
}

#[test]
fn a_release_parses_with_or_without_a_suffix() {
    let r: KernelRelease = "7.0.0-44-generic".parse().expect("a release");
    assert_eq!(r.numbers(), (7, 0, 0));
    assert_eq!(r.as_str(), "7.0.0-44-generic");
    assert!(r.at_least(7, 0));
    let old: KernelRelease = "6.12".parse().expect("a release");
    assert_eq!(old.numbers(), (6, 12, 0));
    assert!(!old.at_least(7, 0));
    assert!("6.12.0+".parse::<KernelRelease>().is_ok());
}

#[test]
fn a_release_without_two_numbers_is_refused() {
    for bad in ["", "seven", "7", "7.", ".0", "7.0.0.1", "7..0"] {
        let err = bad.parse::<KernelRelease>().expect_err(bad);
        assert!(err.to_string().contains("kernel release"), "{err}");
    }
}

#[test]
fn thp_files_render_the_kernel_format() {
    assert_eq!(ThpFile::Enabled.render(ThpMode::Madvise), "always [madvise] never\n");
    assert_eq!(ThpFile::Defrag.render(ThpMode::Madvise), "always defer defer+madvise [madvise] never\n");
    assert_eq!(ThpFile::ShmemEnabled.render(ThpMode::Never), "always within_size advise [never] deny force\n");
    assert!(!ThpFile::Enabled.offers(ThpMode::Defer));
}

#[test]
fn the_selected_mode_parses_back() {
    for file in [ThpFile::Enabled, ThpFile::Defrag, ThpFile::ShmemEnabled] {
        for &mode in file.choices() {
            assert_eq!(selected_mode(&file.render(mode)), Some(mode));
        }
    }
    assert_eq!(selected_mode("always madvise never"), None);
    assert_eq!(selected_mode("[always] [madvise] never"), None);
    assert_eq!(selected_mode("[sometimes] never"), None);
}

#[test]
fn a_merge_needs_ksm_running_and_a_mergeable_range() {
    let mut e = Events::default();
    assert_eq!(e.merge(10, 0, true), Err(MergeRefusal::KsmStopped { run: 0 }));
    assert_eq!(e.merge(10, 1, false), Err(MergeRefusal::NotMergeable));
    e.merge(10, 1, true).expect("merges");
    assert_eq!((e.ksm_pages_shared, e.ksm_pages_sharing, e.merges), (1, 9, 1));
    e.oom_kill();
    e.reclaim();
    assert_eq!((e.oom, e.oom_kill, e.memory_high), (1, 1, 1));
}

#[test]
fn every_refusal_reads_as_it_always_has() {
    let shown = |e: &dyn Error| e.to_string();
    assert_eq!(
        shown(&"seven".parse::<KernelRelease>().expect_err("not a release")),
        "`seven` is not a kernel release (expected `7.0.0` or `7.0.0-44-generic`)"
    );
    assert_eq!(shown(&"0-".parse::<CpuList>().expect_err("not a cpulist")), "`0-` is not a cpulist (expected the form `0-3,8-11`)");
    assert_eq!(shown(&"CAP_NOPE".parse::<Cap>().expect_err("not a capability")), "`CAP_NOPE` is not a capability");
    assert_eq!(
        shown(&"3MiB".parse::<PageSize>().expect_err("not a page size")),
        "`3MiB` is not a huge page size (expected `2MiB`, `1GiB` or `2048kB`)"
    );
    assert_eq!(shown(&"sometimes".parse::<ThpMode>().expect_err("not a mode")), "`sometimes` is not a THP mode");
    assert_eq!(shown(&MergeRefusal::KsmStopped { run: 0 }), "KSM is not running (`/sys/kernel/mm/ksm/run` is 0)");
    let duplicate = SpecError::Duplicate {
        key: "mounts".into(),
        what: "/dev/hugepages".into(),
    };
    assert_eq!(shown(&duplicate), "mounts: /dev/hugepages is declared twice");
    let mismatch = |line| Mismatch {
        path: "/proc/meminfo".into(),
        line,
        what: "key",
        model: "a\t".into(),
        real: "b".into(),
    };
    assert_eq!(shown(&mismatch(Some(3))), "/proc/meminfo:3: key: model `a\\t`, real `b`");
    assert_eq!(shown(&mismatch(None)), "/proc/meminfo: key: model `a\\t`, real `b`");
}
