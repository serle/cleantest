//! The file-length lane's own check: the limit, at and over it.

use std::{env, fs, process};

use super::{LIMIT, run};
use crate::error::Error;

#[test]
fn a_file_over_the_limit_is_refused_and_one_at_it_passes() {
    let root = env::temp_dir().join(format!("xtask-file-length-{}", process::id()));
    let crate_src = root.join("crates/demo/src");
    fs::create_dir_all(&crate_src).unwrap();
    fs::write(crate_src.join("lib.rs"), "//\n".repeat(LIMIT)).unwrap();
    // Build output and other folders are not sources.
    fs::create_dir_all(root.join("crates/demo/target")).unwrap();
    fs::write(root.join("crates/demo/target/long.rs"), "//\n".repeat(LIMIT + 1)).unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("docs/long.rs"), "//\n".repeat(LIMIT + 1)).unwrap();
    let at_limit = run(&root);

    fs::write(crate_src.join("long.rs"), "//\n".repeat(LIMIT + 1)).unwrap();
    let over = run(&root);
    fs::remove_dir_all(&root).unwrap();

    assert!(at_limit.is_ok(), "{at_limit:?}");
    assert!(matches!(over, Err(Error::TooLong(1))), "{over:?}");
}
