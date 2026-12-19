//! `cargo xtask device-names`: no file under `crates/` names a device family's software stack,
//! but those of the family's own crate.
//!
//! What a device's library is called, which software device stands in for its hardware and how
//! the host shows either belongs to the crate that simulates that family, which links a probe
//! for it. The shipping crates know a library file only as a name a scenario wrote.

use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::{error::Error, layercheck::is_family};

/// The names no file under `crates/` holds, outside the `cleantest-sim-<family>` crates: the software devices, the libraries that run over
/// them, and the places of the host a probe of theirs reads. Lower case; the search ignores case.
pub(crate) const NAMES: [&str; 22] = [
    "rxe",
    "lavapipe",
    "libibverbs",
    "libvulkan",
    "librte_",
    "dpdk",
    "lvp_icd",
    "vk_icd",
    "infiniband",
    "sriov",
    "nvidiactl",
    "renderd",
    "libcuda",
    "libnvcuvid",
    "libnvidia",
    "nvmlinit",
    "libmlx5",
    "mlx5dv",
    "libbpf",
    "libxdp",
    "libspdk",
    "libwayland",
];

/// One line that names a device.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) file: PathBuf,
    pub(crate) line: usize,
    pub(crate) name: &'static str,
}

/// Checks every text file under the root's `crates/` but the device families' own.
pub(crate) fn run(root: &Path) -> Result<(), Error> {
    let mut files = Vec::new();
    collect(&root.join("crates"), &mut files)?;
    let mut found = Vec::new();
    for file in &files {
        // A file that is not text holds no name a reader would meet.
        let Ok(text) = fs::read_to_string(file) else { continue };
        found.extend(names_in(file.strip_prefix(root).unwrap_or(file), &text));
    }
    for f in &found {
        println!("device-names: {}:{} names `{}`", f.file.display(), f.line, f.name);
    }
    if found.is_empty() {
        println!("device-names: {} files under crates/, none names a device", files.len());
        Ok(())
    } else {
        Err(Error::DeviceNames(found.len()))
    }
}

/// The lines of `text` that hold one of [`NAMES`] as a word or the start of one: `rxe0` and
/// `librte_eal` count, `praxe` does not.
pub(crate) fn names_in(file: &Path, text: &str) -> Vec<Found> {
    let mut found = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let lower = line.to_ascii_lowercase();
        let hit = NAMES
            .iter()
            .find(|name| lower.match_indices(**name).any(|(at, _)| !lower[..at].chars().next_back().is_some_and(|c| c.is_ascii_alphanumeric())));
        if let Some(name) = hit {
            found.push(Found {
                file: file.to_owned(),
                line: i + 1,
                name,
            });
        }
    }
    found
}

/// Collects the files under `dir`, skipping build output and hidden folders.
fn collect(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), Error> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir).map_err(Error::io(dir))? {
        let path = entry.map_err(Error::io(dir))?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if path.is_dir() {
            if name != "target" && !name.starts_with('.') && !is_family(name) {
                collect(&path, files)?;
            }
        } else {
            files.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{collect, names_in};

    #[test]
    fn a_name_is_found_as_a_word_or_the_start_of_one() {
        let text = "let d = \"rxe0\";\n// praxes are fine\nopen(c\"librte_eal.so.26\")\nconst K: &str = \"VK_ICD_FILENAMES\";\n";
        let found: Vec<(usize, &str)> = names_in(Path::new("x.rs"), text).into_iter().map(|f| (f.line, f.name)).collect();
        assert_eq!(found, [(1, "rxe"), (3, "librte_"), (4, "vk_icd")]);
    }

    #[test]
    fn the_libraries_of_every_family_are_known() {
        for library in [
            "libcuda.so.1",
            "libnvidia-ml.so.1",
            "nvmlInit_v2",
            "libmlx5.so.1",
            "mlx5dv_open_device",
            "libbpf.so.1",
            "libxdp.so.1",
            "libspdk_nvme.so",
            "libwayland-client.so.0",
        ] {
            assert_eq!(names_in(Path::new("x.rs"), library).len(), 1, "{library}");
        }
    }

    #[test]
    fn a_familys_own_crate_is_not_searched() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates");
        let mut files = Vec::new();
        collect(&crates, &mut files).expect("the crates' files");
        let of = |name: &str| files.iter().filter(|f| f.starts_with(crates.join(name))).count();
        assert_eq!(of("cleantest-sim-ibverbs"), 0);
        assert!(of("cleantest-sim") > 0 && of("cleantest-conformance") > 0, "{} files", files.len());
    }

    #[test]
    fn a_file_that_names_none_is_clean() {
        assert_eq!(names_in(Path::new("x.rs"), "libraries: { libtoy.so.1: { backend: software } }\n"), []);
    }
}
