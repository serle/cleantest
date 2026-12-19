//! A world's directories: where worlds go, how a killed test's world is reaped, and how a kept
//! path is shown.

use std::{
    env, format, fs,
    os::unix::fs::{DirBuilderExt as _, symlink},
    path::{Path, PathBuf},
    process,
    string::String,
    vec::Vec,
};

use worldports::StatFs;

use crate::{
    SimWorld,
    dirs::{bases, choose_base, kept_root, labelled, owned_root, reap, shown, target_hash, world_of},
    scheduled::{RunEnded, RunReport, RunSettings},
};

const TMPFS: u64 = 0x0102_1994;
const EXT4: u64 = 0xEF53;

fn statfs(fs_type: u64, free_mib: u64) -> StatFs {
    StatFs {
        fs_type,
        block_size: 4096,
        blocks: free_mib * 256,
        blocks_free: free_mib * 256,
    }
}

#[test]
#[cfg_attr(miri, ignore = "makes and reaps real directories, which Miri's isolation refuses")]
fn a_killed_tests_world_under_any_base_is_reaped_by_the_next_run() {
    // A world planted under a base this run's own world does not use (a fresh directory
    // standing in for the temporary directory), by a process that is gone.
    let base = env::temp_dir().join(format!("cleantest-reap-{}", process::id()));
    let user = base.join("cleantest-test");
    let dead = user.join(format!("999999999-1-{}", target_hash()));
    let world = dead.join("reaped_world_probe-0000000000000000-0");
    fs::DirBuilder::new().mode(0o700).recursive(true).create(&world).expect("plant");
    fs::write(world.join("journal.txt"), "fs.write /x \"1\" @0s\n").expect("plant");
    let root = owned_root(&user).expect("a 0700 directory of this user");
    reap(&root, &target_hash());
    assert!(!dead.exists(), "the dead process's directory is reaped");
    let kept = kept_root().join("reaped_world_probe-0000000000000000-0");
    let note = fs::read_to_string(kept.join("journal.txt")).expect("the evidence is kept");
    assert!(note.contains("killed: the test's process 999999999 ended"), "{note}");
    let _ = fs::remove_dir_all(kept);
    let _ = fs::remove_dir_all(base);
    assert!(bases().contains(&env::temp_dir()) && bases()[0] == Path::new("/dev/shm"));
}

#[test]
fn the_worlds_go_to_dev_shm_then_the_runtime_tmpfs_then_the_temporary_directory() {
    let run = || Some((PathBuf::from("/run/user/1000"), statfs(TMPFS, 1024)));
    let tmp = || PathBuf::from("/tmp");
    assert_eq!(choose_base(Some(statfs(TMPFS, 1024)), run(), tmp()), PathBuf::from("/dev/shm"));
    // a container's 64 MiB /dev/shm: the runtime directory, a tmpfs with room
    assert_eq!(choose_base(Some(statfs(TMPFS, 64)), run(), tmp()), PathBuf::from("/run/user/1000"));
    // a runtime directory that is no tmpfs, or has no room, is passed over
    assert_eq!(choose_base(Some(statfs(TMPFS, 64)), Some((PathBuf::from("/run/user/1000"), statfs(EXT4, 1024))), tmp()), tmp());
    assert_eq!(choose_base(None, Some((PathBuf::from("/run/user/1000"), statfs(TMPFS, 100))), tmp()), tmp());
    assert_eq!(choose_base(None, None, tmp()), tmp());
}

#[test]
fn a_kept_path_is_shown_from_target_whatever_the_target_directory_is_named() {
    let kept = Path::new("/work/u/target-7/cleantest/goldens-world-6cdc758391fafa75-0");
    assert_eq!(shown(kept, Path::new("/work/u/target-7")), "target/cleantest/goldens-world-6cdc758391fafa75-0");
    // a directory named `target` is the common case, and reads the same
    assert_eq!(shown(Path::new("/w/target/cleantest/x-0"), Path::new("/w/target")), "target/cleantest/x-0");
    // a path that sits outside the target directory, even under another `target`, stays absolute
    assert_eq!(shown(Path::new("/elsewhere/target/cleantest/x-0"), Path::new("/w/target")), "/elsewhere/target/cleantest/x-0");
}

#[test]
fn a_label_says_the_world_and_its_seed_and_a_plain_name_says_itself() {
    for seed in [0, 7, u64::MAX] {
        assert_eq!(world_of(&labelled("quotes-6cdc758391fafa75-0", seed)), ("quotes-6cdc758391fafa75-0", Some(seed)));
    }
    for plain in ["quotes-6cdc758391fafa75-0", "quotes-0.seed-0x", "quotes-0.seed-0xzz", "seed-0x7-0"] {
        assert_eq!(world_of(plain), (plain, None));
    }
}

/// The names in `dir` that stand for the world `name`.
fn named(dir: &Path, name: &str) -> Vec<String> {
    let mut all: Vec<_> = fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| world_of(n).0 == name).collect())
        .unwrap_or_default();
    all.sort();
    all
}

/// Runs `steps` under `seed` in a world of its own: the run, the world's directory, and what
/// stood for it while it ran.
fn run(seed: u64, steps: fn(SimWorld)) -> (RunReport, PathBuf, Vec<String>) {
    let w = SimWorld::new();
    let ran = w.run_scheduled(&RunSettings::seeded(seed), steps);
    let dir = w.process().machine.run().expect("made at the world's build").to_path_buf();
    let names = named(dir.parent().expect("a parent"), &name_of(&dir));
    (ran, dir, names)
}

fn name_of(dir: &Path) -> String {
    dir.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

#[test]
#[cfg_attr(miri, ignore = "makes real directories and links, which Miri's isolation refuses")]
fn a_seeds_world_is_labelled_and_the_plain_name_finds_it() {
    let (ran, dir, names) = run(0x2a, |w| {
        use worldports::{Fs as _, World as _};
        w.fs().write(Path::new("/quote"), b"SPX").expect("written");
        let real = w.fs().real_path("/quote").expect("a real path");
        // What the program reads of its own directory says no seed.
        let seen = fs::canonicalize(&real).expect("it is there");
        assert_eq!((seen.as_path(), fs::read(&real).expect("read")), (real.as_path(), b"SPX".to_vec()));
        assert!(!seen.to_string_lossy().contains("seed-"), "{seen:?}");
    });
    assert_eq!(ran.end, RunEnded::Finished);
    let name = name_of(&dir);
    assert_eq!(names, [name.clone(), labelled(&name, 0x2a)]);
    // The world ended and its test passed: the directory and its label are gone.
    assert_eq!(named(dir.parent().expect("a parent"), &name), [""; 0]);
}

#[test]
#[cfg_attr(miri, ignore = "makes real directories and links, which Miri's isolation refuses")]
fn two_seeds_that_behave_the_same_are_told_the_same() {
    let steps = |_: SimWorld| panic!("the quote is stale");
    let ((a, ..), (b, ..)) = (run(0x11, steps), run(0x22, steps));
    assert_eq!((&a.end, a.points, &a.notes), (&b.end, b.points, &b.notes));
    // The recordings differ in the header's seed and nowhere else, and hold no name of a directory.
    let differ: Vec<_> = a.schedule.iter().zip(&b.schedule).filter(|(a, b)| a != b).collect();
    assert_eq!((a.schedule.len(), differ), (b.schedule.len(), std::vec![(&0x11, &0x22)]));
    assert!(!a.schedule.windows(6).any(|w| w == b".seed-"));
}

#[test]
#[cfg_attr(miri, ignore = "makes real directories and links, which Miri's isolation refuses")]
fn a_kept_world_keeps_its_label_and_the_next_one_kept_there_replaces_it() {
    let base = env::temp_dir().join(format!("cleantest-label-{}", process::id()));
    let user = base.join("cleantest-test");
    let name = "labelled_world_probe-0000000000000000-0";
    let kept = kept_root().join(name);
    // A killed process's world, with a label and, as before labels, with none.
    for (pid, seed) in [(999_999_998, Some(7)), (999_999_997, Some(8)), (999_999_996, None)] {
        let dead = user.join(format!("{pid}-1-{}", target_hash()));
        fs::DirBuilder::new().mode(0o700).recursive(true).create(dead.join(name)).expect("plant");
        fs::write(dead.join(name).join("journal.txt"), format!("seed {seed:?}\n")).expect("plant");
        if let Some(seed) = seed {
            symlink(name, dead.join(labelled(name, seed))).expect("plant");
        }
        reap(&owned_root(&user).expect("a 0700 directory of this user"), &target_hash());
        assert!(!dead.exists(), "both forms are cleaned up");
        let want: Vec<_> = [Some(name.into()), seed.map(|s| labelled(name, s))].into_iter().flatten().collect();
        assert_eq!(named(&kept_root(), name), want);
        for found in want {
            let journal = fs::read_to_string(kept_root().join(found).join("journal.txt")).expect("either name opens it");
            assert!(journal.starts_with(&format!("seed {seed:?}\n")), "{journal}");
        }
    }
    let _ = fs::remove_dir_all(kept);
    let _ = fs::remove_dir_all(base);
}
