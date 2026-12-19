//! `cargo cleantest`: cleantest's cargo subcommand. `capture-host` writes this machine
//! as a `world: host:` block; `coverage` prints a library's site coverage from the records its test worlds
//! wrote. A command line that does not parse exits 2; a subcommand that cannot do its work exits 1.

#![allow(clippy::print_stdout, clippy::print_stderr, reason = "a command-line tool reports on the terminal")]

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest builds on Linux only");

#[cfg(feature = "capture_host")]
mod capture;
mod cli;
mod coverage;
#[cfg(test)]
mod tests;

use std::{env, process::ExitCode};

fn main() -> ExitCode {
    cli::run(env::args().skip(1))
}
