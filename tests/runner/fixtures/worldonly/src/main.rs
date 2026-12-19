//! The quote log as a program links it: on `Host`, recording one mark in the temporary directory.

use std::io;

use worldonly::QuoteLog;
use worldports::{Env, World};
use worldports_host::Host;

fn main() -> io::Result<()> {
    let log = QuoteLog::new(Host, Host.env().temp_dir().join("worldonly-marks"));
    log.record("SPX 5800C", 12.40)
}
