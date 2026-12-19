//! The build a test binary came from, as its reproduce line carries it: the package's features
//! past its defaults, the rustflags when they set a `--cfg`, the profile and the target. The
//! features and flags are read from cargo's record of the build beside the binary; the profile
//! and the target from where cargo put the binary.

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use serde_yaml_ng::from_str;
use thiserror::Error;

/// Why the build a test binary came from is not known, so its reproduce line cannot carry the
/// run's features and flags.
#[derive(Debug, Error)]
pub(crate) enum UnknownBuild {
    /// Miri's isolation keeps the binary's path and files from the test.
    #[error("Miri's isolation keeps cargo's record of the build from the test")]
    Isolated,
    /// The binary is not where cargo built it (a copied or archived binary).
    #[error("cargo's record of the build is not beside the test binary")]
    NoRecord,
    /// The record is there, in a form this version does not read.
    #[error("cargo's record of the build at {} is not in a form this version reads", path.display())]
    Unreadable {
        /// The record's file.
        path: PathBuf,
    },
    /// A flag holds whitespace, which `RUSTFLAGS` cannot carry.
    #[error("a rustflag holds whitespace, which RUSTFLAGS cannot carry")]
    Spaced,
    /// The binary is beside its record, outside cargo's `<target>/[<triple>/]<profile>/build/`.
    #[error("the test binary is not under a profile's directory of a target directory, so its profile and target are not known")]
    NoProfile,
}

/// What the reproduce line adds to its command: an environment prefix and cargo's feature flags.
#[derive(Debug, Default)]
pub(crate) struct Build {
    /// The package's features the build turned on past its defaults.
    features: Vec<String>,
    /// Whether the build left the package's default features off.
    no_default: bool,
    /// The build's rustflags, kept only when one sets a `--cfg` (they decide which tests exist).
    rustflags: Vec<String>,
    /// The profile's directory: `debug` (the `dev` and `test` profiles), `release`, or a custom
    /// profile's name.
    profile: String,
    /// The target triple, when the build named one (`--target`).
    target: Option<String>,
}

/// Where cargo built a unit: its profile's directory and its target triple, if any.
#[derive(Debug, PartialEq, Eq)]
struct Place {
    profile: String,
    target: Option<String>,
}

impl Place {
    /// Reads `<target>/[<triple>/]<profile>/build/<package>/<unit>` off `unit`'s path: the target
    /// directory is the one holding cargo's `CACHEDIR.TAG`.
    fn of_unit(unit: &Path) -> Option<Self> {
        let build = unit.parent()?.parent()?;
        if build.file_name()? != "build" {
            return None;
        }
        let profile = build.parent()?;
        let name = |p: &Path| p.file_name().and_then(|n| n.to_str()).map(str::to_owned);
        let above = profile.parent()?;
        let target = if above.join("CACHEDIR.TAG").is_file() {
            None
        } else if above.parent()?.join("CACHEDIR.TAG").is_file() {
            Some(name(above)?)
        } else {
            return None;
        };
        Some(Self { profile: name(profile)?, target })
    }
}

/// Cargo's record of one unit's build: `fingerprint/test-<kind>-<target>.json`.
#[derive(Deserialize)]
struct Record {
    /// A JSON list of the unit's features, as a string.
    features: String,
    /// A JSON list of the package's declared features, as a string.
    declared_features: String,
    rustflags: Vec<String>,
}

/// The directory cargo built `exe` in: `<unit>` of `<unit>/out/<bin>-<hash>`.
fn unit_of(exe: &Path) -> Option<&Path> {
    exe.parent().filter(|d| d.ends_with("out"))?.parent()
}

/// The package of the unit built at `unit`, when that is in cargo's layout.
fn package_of(unit: &Path) -> Option<String> {
    Place::of_unit(unit)?;
    Some(unit.parent()?.file_name()?.to_str()?.to_owned())
}

impl Build {
    /// Returns the package of the running test binary, by where cargo put it.
    pub(crate) fn package_by_place() -> Option<String> {
        if cfg!(miri) {
            return None;
        }
        package_of(unit_of(&env::current_exe().ok()?)?)
    }

    /// Returns the build of the running test binary, from cargo's record beside it: the binary
    /// is `<unit>/out/<bin>-<hash>`, and its unit's record `<unit>/fingerprint/test-….json`.
    pub(crate) fn of_this_binary() -> Result<Self, UnknownBuild> {
        if cfg!(miri) {
            return Err(UnknownBuild::Isolated);
        }
        let exe = env::current_exe().map_err(|_| UnknownBuild::NoRecord)?;
        let unit = unit_of(&exe).ok_or(UnknownBuild::NoRecord)?;
        let path = fs::read_dir(unit.join("fingerprint"))
            .map_err(|_| UnknownBuild::NoRecord)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("test-") && n.ends_with(".json")))
            .ok_or(UnknownBuild::NoRecord)?;
        let unreadable = || UnknownBuild::Unreadable { path: path.clone() };
        let text = fs::read_to_string(&path).map_err(|_| unreadable())?;
        let rec: Record = from_str(&text).map_err(|_| unreadable())?;
        let features: Vec<String> = from_str(&rec.features).map_err(|_| unreadable())?;
        let declared: Vec<String> = from_str(&rec.declared_features).map_err(|_| unreadable())?;
        let manifest = env::var_os("CARGO_MANIFEST_DIR").and_then(|d| fs::read_to_string(Path::new(&d).join("Cargo.toml")).ok());
        let place = Place::of_unit(unit).ok_or(UnknownBuild::NoProfile)?;
        Ok(Self {
            profile: place.profile,
            target: place.target,
            ..Self::from_parts(features, &declared, rec.rustflags, &feature_table(manifest.as_deref().unwrap_or_default()))?
        })
    }

    /// The build of `features` (all the unit's, defaults included) under `rustflags`, with the
    /// features `default` reaches through `table` (the manifest's `[features]`) left out.
    fn from_parts(features: Vec<String>, declared: &[String], rustflags: Vec<String>, table: &BTreeMap<String, Vec<String>>) -> Result<Self, UnknownBuild> {
        let on_by_default = features.iter().any(|f| f == "default");
        let mut by_default = vec![];
        if on_by_default {
            let mut todo = vec!["default".to_owned()];
            while let Some(f) = todo.pop() {
                if by_default.contains(&f) {
                    continue;
                }
                todo.extend(table.get(&f).into_iter().flatten().filter(|g| !g.contains(['/', ':'])).cloned());
                by_default.push(f);
            }
        }
        let rustflags = if rustflags.iter().any(|f| f == "--cfg" || f.starts_with("--cfg=")) { rustflags } else { vec![] };
        if rustflags.iter().any(|f| f.contains(char::is_whitespace)) {
            return Err(UnknownBuild::Spaced);
        }
        Ok(Self {
            features: features.into_iter().filter(|f| !by_default.contains(f)).collect(),
            no_default: !on_by_default && declared.iter().any(|f| f == "default"),
            rustflags,
            ..Self::default()
        })
    }

    /// The environment the command runs under: `RUSTFLAGS='…' `, or nothing.
    pub(crate) fn env_prefix(&self) -> String {
        if self.rustflags.is_empty() {
            return String::new();
        }
        format!("RUSTFLAGS='{}' ", self.rustflags.join(" ").replace('\'', r"'\''"))
    }

    /// Cargo's build flags for the command: ` --release`, ` --target <triple>`,
    /// ` --no-default-features --features a,b`, or nothing. A custom profile is
    /// ` --cargo-profile <name>` to nextest and ` --profile <name>` to cargo.
    pub(crate) fn cargo_args(&self, nextest: bool) -> String {
        let mut s = String::new();
        match self.profile.as_str() {
            "" | "debug" => {}
            "release" => s.push_str(" --release"),
            other => s.push_str(&format!(" {} {other}", if nextest { "--cargo-profile" } else { "--profile" })),
        }
        if let Some(t) = &self.target {
            s.push_str(&format!(" --target {t}"));
        }
        if self.no_default {
            s.push_str(" --no-default-features");
        }
        if !self.features.is_empty() {
            s.push_str(&format!(" --features {}", self.features.join(",")));
        }
        s
    }
}

/// The manifest's `[features]` table, each feature with the strings of its list: read line by
/// line, for the names `default` reaches. A form this does not read leaves a feature out, so the
/// line names it although the defaults turn it on: longer, never wrong.
fn feature_table(manifest: &str) -> BTreeMap<String, Vec<String>> {
    let mut table = BTreeMap::new();
    let mut in_features = false;
    let mut open: Option<(String, String)> = None;
    for raw in manifest.lines() {
        let line = raw.split_once('#').map_or(raw, |(code, _)| code).trim();
        if let Some((key, mut list)) = open.take() {
            list.push_str(line);
            if line.contains(']') {
                table.insert(key, quoted(&list));
            } else {
                open = Some((key, list));
            }
            continue;
        }
        if line.starts_with('[') {
            in_features = line == "[features]";
            continue;
        }
        let Some((key, list)) = line.split_once('=').filter(|_| in_features) else { continue };
        let key = key.trim().trim_matches('"').to_owned();
        if list.contains(']') {
            table.insert(key, quoted(list));
        } else {
            open = Some((key, list.to_owned()));
        }
    }
    table
}

/// The double-quoted strings of `list`, in order.
fn quoted(list: &str) -> Vec<String> {
    list.split('"').skip(1).step_by(2).map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use std::{env, fs, path::PathBuf, process};

    use super::{Build, Place, UnknownBuild, feature_table};

    const MANIFEST: &str = r#"
[package]
name = "desk"

[features]
default = ["device"] # on as in the programs' build
device = [
    "probe",   # the probe reads the device
    "programs/device",
]
probe = []
gated = []
"#;

    fn build(features: &[&str], rustflags: &[&str]) -> Result<Build, UnknownBuild> {
        let own = |v: &[&str]| v.iter().map(|f| (*f).to_owned()).collect::<Vec<_>>();
        Build::from_parts(own(features), &own(&["default", "device", "gated", "probe"]), own(rustflags), &feature_table(MANIFEST))
    }

    #[test]
    fn the_line_names_the_features_past_the_defaults_and_the_cfg_flags() {
        let b = build(&["default", "device", "gated", "probe"], &["--cfg", "dst"]).expect("flags with no whitespace");
        assert_eq!(b.cargo_args(true), " --features gated");
        assert_eq!(b.env_prefix(), "RUSTFLAGS='--cfg dst' ");
    }

    #[test]
    fn a_build_without_its_defaults_says_so() {
        let b = build(&["probe"], &[]).expect("no flags");
        assert_eq!(b.cargo_args(true), " --no-default-features --features probe");
    }

    #[test]
    fn flags_that_set_no_cfg_are_left_out() {
        let b = build(&["default", "device", "probe"], &["-D", "warnings"]).expect("flags with no whitespace");
        assert_eq!((b.cargo_args(true), b.env_prefix()), (String::new(), String::new()));
    }

    #[test]
    fn a_flag_with_whitespace_is_not_carried() {
        assert!(matches!(build(&["default"], &["--cfg", "feature=\"a b\""]), Err(UnknownBuild::Spaced)));
    }

    /// A target directory under the system's temporary directory, with cargo's tag, holding the
    /// unit directory `rel`.
    fn unit_at(name: &str, rel: &str) -> PathBuf {
        let root = env::temp_dir().join(format!("cleantest-place-{name}-{}", process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(rel)).expect("the unit's directory");
        fs::write(root.join("CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55").expect("the tag");
        root
    }

    #[test]
    fn the_profile_and_target_are_read_off_the_units_path() {
        let root = unit_at("triple", "x86_64-unknown-linux-gnu/fast/build/desk/0a1b/out");
        let p = Place::of_unit(&root.join("x86_64-unknown-linux-gnu/fast/build/desk/0a1b"));
        let _ = fs::remove_dir_all(&root);
        assert_eq!(
            p,
            Some(Place {
                profile: "fast".to_owned(),
                target: Some("x86_64-unknown-linux-gnu".to_owned())
            })
        );
        let root = unit_at("host", "release/build/desk/0a1b/out");
        let p = Place::of_unit(&root.join("release/build/desk/0a1b"));
        let _ = fs::remove_dir_all(&root);
        assert_eq!(
            p,
            Some(Place {
                profile: "release".to_owned(),
                target: None
            })
        );
        let root = unit_at("elsewhere", "goldens/x/out");
        let p = Place::of_unit(&root.join("goldens/x"));
        let _ = fs::remove_dir_all(&root);
        assert_eq!(p, None);
    }

    #[test]
    fn the_line_carries_the_profile_and_target() {
        let b = Build {
            profile: "fast".to_owned(),
            target: Some("aarch64-unknown-linux-gnu".to_owned()),
            ..Build::default()
        };
        assert_eq!(b.cargo_args(true), " --cargo-profile fast --target aarch64-unknown-linux-gnu");
        assert_eq!(b.cargo_args(false), " --profile fast --target aarch64-unknown-linux-gnu");
        let b = Build {
            profile: "release".to_owned(),
            ..Build::default()
        };
        assert_eq!(b.cargo_args(true), " --release");
    }
}
