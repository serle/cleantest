//! The end of a context: closed by its program, which let go of what it made on it first, or left
//! by a process that ended, when the kernel closes the device's file and all made through it goes.

use cleantest_sim::device::ProcessId;

use super::{RdmaNic, memory::Bytes, pairs::Pair};

impl RdmaNic {
    /// Closes a context; `Err` says how many objects are still made on the card by it.
    pub(crate) fn close(&mut self, context: usize) -> Result<(), usize> {
        let open = self.pairs.values().filter(|p| p.context == context).count()
            + self.completions.values().filter(|q| q.context == context).count()
            + self.channels.values().filter(|c| c.context == context).count()
            // SAFETY: the card owns the structures, which are live.
            + self.domains.values().filter(|d| unsafe { (*d.object.as_ptr()).context }.addr() == context).count();
        if open > 0 {
            return Err(open);
        }
        self.contexts.remove(&context);
        Ok(())
    }

    /// `process` has ended: its pairs answer no peer any more, and what they were sent in part
    /// stays as it landed.
    pub(super) fn process_ends(&mut self, process: ProcessId) {
        let its: Vec<usize> = self.contexts.iter().filter(|(_, c)| c.process == Some(process)).map(|(at, _)| *at).collect();
        its.into_iter().for_each(|context| self.abandon(context));
    }

    /// Takes away `context` and all that was made on it, each before what it was made with.
    fn abandon(&mut self, context: usize) {
        // Each is there, and nothing made before it uses it any more: none is refused.
        let pairs: Vec<usize> = self.pairs.values().filter(|p| p.context == context).map(Pair::at).collect();
        for pair in pairs {
            let _ = self.destroy_pair(pair);
        }
        let domains: Vec<usize> = self
            .domains
            .iter()
            // SAFETY: the card owns the structures, which are live.
            .filter(|(_, d)| unsafe { (*d.object.as_ptr()).context }.addr() == context)
            .map(|(at, _)| *at)
            .collect();
        let shared: Vec<usize> = self.shared.iter().filter(|(_, s)| domains.contains(&s.domain)).map(|(at, _)| *at).collect();
        for queue in shared {
            let _ = self.destroy_shared(queue);
        }
        let windows: Vec<usize> = self.windows.iter().filter(|(_, w)| domains.contains(&w.domain())).map(|(at, _)| *at).collect();
        for window in windows {
            let _ = self.free_window(window);
        }
        let regions: Vec<usize> = self.regions.iter().filter(|(_, r)| domains.contains(&r.domain())).map(|(at, _)| *at).collect();
        for region in regions {
            if let Ok(Bytes::Program(memory)) = self.deregister(region) {
                memory.release();
            }
        }
        self.domains.retain(|at, _| !domains.contains(at));
        self.completions.retain(|_, q| q.context != context);
        self.channels.retain(|_, c| c.context != context);
        self.contexts.remove(&context);
    }
}
