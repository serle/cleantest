//! `world.host.kernel.io_uring:`: when the simulated ring's operations execute and complete. Each
//! key is a duration (`8us`) or a least and a most (`[2us, 200us]`); an undeclared key takes the
//! world's rules' value (adversarial ranges in a stage's scenario, measured medians in a family's
//! conformance suite).

use core::time::Duration;
use std::{format, string::String, vec::Vec};

use cleantest_report::__private::parse_duration;
use serde::Deserialize;

use super::{HostDecl, convert::value};
use crate::{
    host_decl::HostDeclError,
    os::ring::{Class, RingTiming, Span},
};

/// A duration, or a least and a most.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum SpanDecl {
    /// One: `8us`.
    One(String),
    /// The least and the most.
    Range(Vec<String>),
}

impl From<&str> for SpanDecl {
    fn from(one: &str) -> Self {
        Self::One(one.into())
    }
}

impl From<[&str; 2]> for SpanDecl {
    fn from(range: [&str; 2]) -> Self {
        Self::Range(range.map(String::from).into())
    }
}

/// `io_uring:` under `kernel:`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RingDecl {
    #[serde(default)]
    exec: Option<SpanDecl>,
    #[serde(default)]
    latency: LatencyDecl,
}

/// `latency:`, per class of operation.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LatencyDecl {
    #[serde(default)]
    nop: Option<SpanDecl>,
    #[serde(default)]
    file: Option<SpanDecl>,
    #[serde(default)]
    sync: Option<SpanDecl>,
    #[serde(default)]
    socket: Option<SpanDecl>,
    #[serde(default)]
    nvme: Option<SpanDecl>,
}

pub(super) fn span(d: &SpanDecl, key: &str) -> Result<Span, HostDeclError> {
    let one = |t: &str| parse_duration(t.trim()).map_err(|e| value(key, format!("`{t}` is no duration: {e}")));
    match d {
        SpanDecl::One(t) => one(t).map(Span::exactly),
        SpanDecl::Range(v) => match v.as_slice() {
            [least, most] => {
                let (least, most): (Duration, Duration) = (one(least)?, one(most)?);
                if least > most {
                    return Err(value(key, format!("the least, {least:?}, is past the most, {most:?}")));
                }
                Ok(Span { least, most })
            }
            _ => Err(value(key, "a range is two durations, `[least, most]`")),
        },
    }
}

impl HostDecl {
    /// The ring's timing: `kernel.io_uring`'s keys over `rules`.
    pub(crate) fn ring_timing(&self, rules: RingTiming) -> Result<RingTiming, HostDeclError> {
        let Some(d) = self.kernel.as_ref().and_then(|k| k.io_uring.as_ref()) else { return Ok(rules) };
        let mut t = rules;
        if let Some(e) = &d.exec {
            t.exec = Some(span(e, "kernel.io_uring.exec")?);
        }
        let l = &d.latency;
        for (class, decl) in Class::ALL.into_iter().zip([&l.nop, &l.file, &l.sync, &l.socket, &l.nvme]) {
            if let Some(decl) = decl {
                let i = Class::ALL.iter().position(|c| *c == class).unwrap_or(0);
                t.latency[i] = span(decl, &format!("kernel.io_uring.latency.{}", class.key()))?;
            }
        }
        Ok(t)
    }
}
