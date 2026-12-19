//! The command line: `cargo cleantest <subcommand>`, parsed into a [`Command`] and run.

use std::{path::PathBuf, process::ExitCode};

use thiserror::Error;

#[cfg(feature = "capture_host")]
use crate::capture;
use crate::coverage::{CoverageError, Records, locate};

/// What `--help` prints, and what a usage error prints after its reason.
pub(crate) const USAGE: &str = "usage: cargo cleantest <subcommand>

subcommands:
  capture-host   describe this machine as a scenario's `world: host:`
  coverage       say which sites the tests reached, and which of them failed in some test
  help           print this message

`cargo cleantest <subcommand> --help` says what each takes.";

/// What `capture-host --help` prints.
pub(crate) const CAPTURE_HOST_USAGE: &str = "usage: cargo cleantest capture-host [--cmdline] [--port-names]

Writes this machine to standard output as a `world: host:` block, to paste at the top level of a
scenario, and to standard error what it left out.

options:
  --cmdline      write the kernel command line too, each disk's identity in it replaced
  --port-names   write the names of the network ports too
  -h, --help     print this message";

/// What `coverage --help` prints.
pub(crate) const COVERAGE_USAGE: &str = "usage: cargo cleantest coverage [--lib <name>] [--target-dir <dir>]

Prints which sites the last tests reached, and which of them failed in some test. Run the tests
first. Without `--lib` it covers every site and every library call that the tests of the package
in this directory link.

options:
  --lib <name>         cover the sites whose name begins with `<name>.`, whichever tests link them
  --target-dir <dir>   read the records under this target directory, not the workspace's
  -h, --help           print this message";

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    /// The request to write this machine as a `world: host:` block, with what `asked` names.
    CaptureHost(Asked),
    /// The request to print a library's coverage.
    Coverage {
        /// The library; the package in the current directory when absent.
        lib: Option<String>,
        /// The target directory; the workspace's when absent.
        target_dir: Option<PathBuf>,
    },
    /// The request to print this usage.
    Help(&'static str),
}

/// What `capture-host` leaves out unless it is asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Asked {
    /// Whether to write the kernel command line.
    pub(crate) cmdline: bool,
    /// Whether to write the names of the network ports.
    pub(crate) port_names: bool,
}

/// Why `cargo cleantest` did not do what it was asked.
#[derive(Debug, Error)]
pub(crate) enum CliError {
    /// The command line names no subcommand.
    #[error("no subcommand given")]
    Missing,
    /// The command line names a subcommand this binary does not have.
    #[error("unknown subcommand `{0}`")]
    Unknown(String),
    /// A subcommand was given an argument it does not take.
    #[error("`{0}` takes no argument `{1}`")]
    Unexpected(&'static str, String),
    /// An option was given without its value.
    #[error("`{0}` needs a value")]
    NoValue(&'static str),
    /// The subcommand's feature was not compiled in.
    #[cfg(not(feature = "capture_host"))]
    #[error("`cargo cleantest {0}` needs `cargo-cleantest`'s feature `{1}`, which this build lacks: nothing was written")]
    NotCompiled(&'static str, &'static str),
    /// `coverage` could not print the numbers.
    #[error(transparent)]
    Coverage(#[from] CoverageError),
}

impl CliError {
    /// Returns the process exit code: 2 for a command line that does not parse, 1 for a
    /// subcommand that cannot do its work.
    pub(crate) const fn exit_code(&self) -> u8 {
        match self {
            Self::Missing | Self::Unknown(_) | Self::Unexpected(..) | Self::NoValue(_) => 2,
            Self::Coverage(_) => 1,
            #[cfg(not(feature = "capture_host"))]
            Self::NotCompiled(..) => 1,
        }
    }

    /// Returns whether the usage should follow the message.
    const fn is_usage(&self) -> bool {
        self.exit_code() == 2
    }
}

/// Parses the arguments after the program name.
///
/// Cargo runs `cargo cleantest <args>` as `cargo-cleantest cleantest <args>`, so a leading
/// `cleantest` is skipped; run directly, the binary sees `<args>`.
///
/// # Errors
///
/// Returns a usage error (exit code 2) when the arguments name no subcommand or an unknown one, or
/// give one an argument it does not take or an option without its value.
pub(crate) fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, CliError> {
    let mut args = args.into_iter().peekable();
    args.next_if(|a| a == "cleantest");
    let sub = args.next().ok_or(CliError::Missing)?;
    let mut value = |flag: &'static str| args.next().ok_or(CliError::NoValue(flag));
    match sub.as_str() {
        "help" | "-h" | "--help" => match value("help") {
            Ok(of) => usage_of(&of).map(Command::Help).ok_or(CliError::Unexpected("help", of)),
            Err(_) => Ok(Command::Help(USAGE)),
        },
        "capture-host" => {
            let mut asked = Asked::default();
            while let Ok(flag) = value("capture-host") {
                match flag.as_str() {
                    "--cmdline" => asked.cmdline = true,
                    "--port-names" => asked.port_names = true,
                    "-h" | "--help" => return Ok(Command::Help(CAPTURE_HOST_USAGE)),
                    _ => return Err(CliError::Unexpected("capture-host", flag)),
                }
            }
            Ok(Command::CaptureHost(asked))
        }
        "coverage" => {
            let (mut lib, mut target_dir) = (None, None);
            while let Ok(flag) = value("coverage") {
                match flag.as_str() {
                    "--lib" => lib = Some(value("--lib")?),
                    "--target-dir" => target_dir = Some(PathBuf::from(value("--target-dir")?)),
                    "-h" | "--help" => return Ok(Command::Help(COVERAGE_USAGE)),
                    _ => return Err(CliError::Unexpected("coverage", flag)),
                }
            }
            Ok(Command::Coverage { lib, target_dir })
        }
        _ => Err(CliError::Unknown(sub)),
    }
}

/// Returns the usage of the subcommand `name`, if it is one.
fn usage_of(name: &str) -> Option<&'static str> {
    match name {
        "capture-host" => Some(CAPTURE_HOST_USAGE),
        "coverage" => Some(COVERAGE_USAGE),
        _ => None,
    }
}

/// Does what `command` asks: what it writes goes to standard output, what a reviewer should know
/// about it to standard error.
///
/// # Errors
///
/// Returns [`CliError::Coverage`] when `coverage` finds no record or none of the library's sites,
/// and [`CliError::NotCompiled`] for `capture-host` in a build without its feature.
pub(crate) fn execute(command: Command) -> Result<(), CliError> {
    match command {
        Command::Help(usage) => {
            println!("{usage}");
            Ok(())
        }
        Command::CaptureHost(asked) => capture_host(asked),
        Command::Coverage { lib, target_dir } => {
            let named = lib.is_some();
            let (target, lib) = locate(target_dir, lib)?;
            let records = Records::read(&target.join("cleantest").join("coverage"))?;
            // Run in a package, the report covers every site and every driver its tests link.
            let (drivers, others) = if named { (Vec::new(), Vec::new()) } else { (records.drivers_of(&lib), records.others_of(&lib)) };
            print!("{}", records.report(&lib, &drivers, &others)?);
            Ok(())
        }
    }
}

/// Writes this machine's block, then what it replaced and what it left out.
#[cfg(feature = "capture_host")]
#[expect(clippy::unnecessary_wraps, reason = "the build without the feature refuses here")]
fn capture_host(asked: Asked) -> Result<(), CliError> {
    let c = capture::block(asked, &capture::read_host());
    print!("{}", c.yaml);
    for r in &c.replaced {
        eprintln!("cargo-cleantest: replaced by a value derived from its place: {r}");
    }
    for l in &c.left_out {
        eprintln!("cargo-cleantest: left out: {l}");
    }
    Ok(())
}

/// Refuses: this build has no `capture_host` feature.
#[cfg(not(feature = "capture_host"))]
fn capture_host(_asked: Asked) -> Result<(), CliError> {
    Err(CliError::NotCompiled("capture-host", "capture_host"))
}

/// Parses and runs the command line, reporting a refusal on standard error.
pub(crate) fn run(args: impl IntoIterator<Item = String>) -> ExitCode {
    match parse(args).and_then(execute) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cargo-cleantest: {e}");
            if e.is_usage() {
                eprintln!("{USAGE}");
            }
            ExitCode::from(e.exit_code())
        }
    }
}
