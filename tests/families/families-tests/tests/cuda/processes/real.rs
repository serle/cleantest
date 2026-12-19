//! Two real processes on a real GPU. The test starts one, which starts the other and kills it.

use std::{
    env,
    os::unix::process::ExitStatusExt as _,
    path::{Path, PathBuf},
    process::{Child, Command, id},
    thread,
};

use devlib::test_util::absent;
use devlib_cuda::abi::CUresult;
use worldports::prelude::*;
use worldports_host::Host;

use super::{Card, borrow, lend, quote, registered};
use crate::{
    cuda::real::{RIG, all_end_well},
    support::{LONG, Words},
};

const PART: &str = "CLEANTEST_CUDA_PROCESS";
/// A name of this run's own: a socket's, or shared memory's.
const NAME: &str = "CLEANTEST_CUDA_NAME";

fn start(part: &str, name: &Path) -> Child {
    let mut own = Command::new(env::current_exe().expect("this test's program"));
    own.args(["--exact", "cuda::processes::real::part", "--ignored", "--nocapture"]).env(PART, part).env(NAME, name);
    own.spawn().expect("a process")
}

fn kill(mut child: Child) {
    child.kill().expect("killed");
    assert_eq!(child.wait().expect("ended").signal(), Some(9), "it ended before it was killed");
}

#[test]
#[ignore = "run by the others, each part in a process of its own"]
fn part() {
    let name = PathBuf::from(env::var_os(NAME).expect("a name"));
    let shared = name.to_str().expect("a name in UTF-8");
    match env::var(PART).expect("a part").as_str() {
        "lend" => lend(&Host, &name, || thread::sleep(LONG)),
        "borrow" => {
            let listener = Host.net().unix_seqpacket_listen(&name, 1, &[]).expect("listening");
            let lender = start("lend", &name);
            assert!(borrow(&Host, &listener, || kill(lender)).is_some(), "nothing was lent");
        }
        "quote" => quote(&Words::open_as(&Host, shared)),
        "register" => {
            let words = Words::create_as(&Host, shared);
            let mut child = None;
            registered(&Host, &words, || child = Some(start("quote", &name)));
            all_end_well(child.map(|c| ("quote", c)).into_iter().collect());
        }
        "take" => {
            let card = Card::open(&Host);
            let _current = card.context.current().expect("current");
            let half = card.free() / 2;
            assert_eq!(card.alloc(half).0, CUresult::SUCCESS);
            Words::open_as(&Host, shared).store(0, half as u64);
            thread::sleep(LONG);
        }
        "take back" => {
            let words = Words::create_as(&Host, shared);
            let card = Card::open(&Host);
            let _current = card.context.current().expect("current");
            let before = card.free();
            let child = start("take", &name);
            let half = usize::try_from(words.filled(0, || false).expect("the other takes it")).expect("a length");
            assert!(card.free() <= before - half);
            kill(child);
            // The desktop may take some meanwhile, though not a quarter of the card.
            assert!(card.free() > before - half / 2, "{} of {before} bytes are free", card.free());
        }
        part => panic!("no part {part}"),
    }
}

fn run(part: &'static str, name: &Path) {
    if env::var_os(RIG).is_none() {
        return absent("no rig is named in CLEANTEST_CUDA_RIG");
    }
    all_end_well(vec![(part, start(part, name))]);
}

#[test]
fn memory_a_real_gpu_lent_outlives_its_killed_maker() {
    let socket = env::temp_dir().join(format!("cleantest-lent-{}.sock", id()));
    run("borrow", &socket);
    let _ = std::fs::remove_file(socket);
}

fn over_words(part: &'static str) {
    let name = format!("/cleantest-{}-{}", part.replace(' ', "-"), id());
    run(part, Path::new(&name));
    let _ = Host.shm().unlink(&name);
}

#[test]
fn a_real_gpu_reads_what_another_process_wrote() {
    over_words("register");
}

#[test]
fn a_real_gpu_takes_a_killed_process_s_memory_back() {
    over_words("take back");
}
