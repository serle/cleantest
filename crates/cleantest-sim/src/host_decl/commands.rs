//! `world.host.commands:`: the commands a test world's `Processes` part starts. None is run: each
//! is a list of runs, the first whose arguments match giving the child's output and its end.
//!
//! ```yaml
//! host:
//!   commands:
//!     spx-snapshot:                    # `/usr/bin/spx-snapshot`, found on the PATH
//!       - { args: ["--underlying=SPXW"], after: 20ms, stdout: "6050.25\n" }
//!       - { exit: 2, stderr: "unknown underlying\n" }
//!     /opt/feed/replay: [ { until: killed, ignores: [TERM] } ]
//! ```

use core::time::Duration;
use std::{collections::BTreeMap, format, path::PathBuf, string::String, vec::Vec};

use cleantest_report::__private::parse_duration;
use serde::Deserialize;
use worldports::{ExitStatus, Signal};

use super::{HostDecl, HostDeclError, convert::value};
use crate::processes::scripts::{Commands, Run, Until};

/// One run of a command.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RunDecl {
    /// The arguments it answers; any when absent.
    args: Option<Vec<String>>,
    /// When its output comes and, unless `until:` says otherwise, it ends.
    after: Option<String>,
    #[serde(default)]
    stdout: String,
    #[serde(default)]
    stderr: String,
    /// Its exit status, 0 when absent.
    exit: Option<u8>,
    /// The signal that ends it, in place of a status.
    signal: Option<String>,
    until: Option<UntilDecl>,
    /// The signals it lives on after.
    #[serde(default)]
    ignores: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum UntilDecl {
    /// It runs until a signal ends it.
    Killed,
    /// It copies its standard input to its standard output, as `cat`, until the input ends.
    StdinEnds,
}

/// A signal by its name, with or without `SIG`.
fn signal(name: &str, key: &str) -> Result<Signal, HostDeclError> {
    let number = match name.strip_prefix("SIG").unwrap_or(name) {
        "HUP" => libc::SIGHUP,
        "INT" => libc::SIGINT,
        "QUIT" => libc::SIGQUIT,
        "ABRT" => libc::SIGABRT,
        "KILL" => libc::SIGKILL,
        "SEGV" => libc::SIGSEGV,
        "BUS" => libc::SIGBUS,
        "PIPE" => libc::SIGPIPE,
        "ALRM" => libc::SIGALRM,
        "TERM" => libc::SIGTERM,
        "USR1" => libc::SIGUSR1,
        "USR2" => libc::SIGUSR2,
        _ => return Err(value(key, format!("`{name}` is none of HUP, INT, QUIT, ABRT, KILL, SEGV, BUS, PIPE, ALRM, TERM, USR1 and USR2"))),
    };
    Ok(Signal::from_raw(number))
}

impl RunDecl {
    fn run(&self, key: &str) -> Result<Run, HostDeclError> {
        let after = match &self.after {
            Some(t) => parse_duration(t.trim()).map_err(|e| value(key, format!("`after: {t}` is no duration: {e}")))?,
            None => Duration::ZERO,
        };
        let end = match (&self.signal, self.exit) {
            (Some(_), Some(_)) => return Err(value(key, "a run ends by `exit:` or by `signal:`, not both")),
            (Some(s), None) => ExitStatus::Signalled(signal(s, key)?),
            (None, code) => ExitStatus::Exited(code.unwrap_or(0)),
        };
        if matches!(self.until, Some(UntilDecl::Killed)) && (self.signal.is_some() || self.exit.is_some()) {
            return Err(value(key, "a run `until: killed` ends by the signal it is sent: it has no `exit:` or `signal:`"));
        }
        let ignores: Vec<Signal> = self.ignores.iter().map(|n| signal(n, key)).collect::<Result<_, _>>()?;
        if ignores.contains(&Signal::KILL) {
            return Err(value(key, "no command ignores KILL"));
        }
        Ok(Run {
            args: self.args.clone(),
            after,
            stdout: self.stdout.clone().into_bytes(),
            stderr: self.stderr.clone().into_bytes(),
            until: match self.until {
                None => Until::Output,
                Some(UntilDecl::Killed) => Until::Killed,
                Some(UntilDecl::StdinEnds) => Until::StdinEnds,
            },
            end,
            ignores,
        })
    }
}

impl HostDecl {
    /// The commands `host.commands` declares, by path: a bare name is in `/usr/bin`.
    pub(crate) fn commands(&self) -> Result<Commands, HostDeclError> {
        let mut commands = BTreeMap::new();
        for (name, runs) in self.commands.iter().flatten() {
            let key = format!("commands.{name}");
            let path = match name.as_str() {
                n if n.starts_with('/') => PathBuf::from(n),
                n if n.contains('/') || n.is_empty() => return Err(value(&key, "a command is a name or an absolute path")),
                n => PathBuf::from("/usr/bin").join(n),
            };
            if runs.is_empty() {
                return Err(value(&key, "a command with no run answers nothing: declare one"));
            }
            let runs = runs.iter().enumerate().map(|(i, r)| r.run(&format!("{key}[{i}]"))).collect::<Result<Vec<_>, _>>()?;
            commands.insert(path, runs);
        }
        Ok(Commands::new(commands))
    }
}
