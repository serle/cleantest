//! A test binary run from a unit directory of its own, beside a planted record of its build.

use std::{
    fs,
    path::{Path, PathBuf},
};

/// Returns a link to the binary `me` in a unit of a target directory of its own,
/// `<tmp>/<name>/<place>/build/runner-tests/<unit>/out/`, with `record` in the unit's
/// `fingerprint/`, where cargo keeps a unit's binary and its record. `place` is the profile's
/// directory, under a target triple's when the build named one (`x86_64-unknown-linux-gnu/release`).
pub fn build(me: &Path, name: &str, record: Option<&str>, place: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("goldens").join(name);
    let _ = fs::remove_dir_all(&root);
    let unit = root.join(place).join("build/runner-tests/0123456789abcdef");
    let out = unit.join("out");
    fs::create_dir_all(&out).expect("the planted unit's directory");
    fs::write(root.join("CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55\n").expect("the planted target's tag");
    let exe = out.join(me.file_name().expect("the test binary's file name"));
    if fs::hard_link(me, &exe).is_err() {
        fs::copy(me, &exe).expect("copy the test binary");
    }
    if let Some(r) = record {
        fs::create_dir_all(unit.join("fingerprint")).expect("the planted record's directory");
        fs::write(unit.join("fingerprint/test-integration-test-runner.json"), r).expect("write the planted record");
    }
    exe
}
