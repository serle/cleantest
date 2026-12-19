//! What a report of a stopped run says of the links between its machines: what is still on its way,
//! and where nothing gets through.

use core::{fmt, time::Duration};

use super::State;
use cleantest_report::duration::show;

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.due.len() {
            0 => f.write_str("nothing is on its way")?,
            n => write!(f, "{n} on their way")?,
        }
        let name = |end: usize| &self.ends[end].spec.name;
        for ((from, to), cut) in self.links.iter().flat_map(|l| &l.cuts) {
            if let Some(since) = cut.since {
                write!(f, "; {} to {} is cut since {}", name(*from), name(*to), show(Duration::from_nanos(since)))?;
            }
        }
        for end in self.ends.iter().filter(|e| !e.plugged) {
            write!(f, "; the cable of {} is out", end.spec.name)?;
        }
        Ok(())
    }
}
