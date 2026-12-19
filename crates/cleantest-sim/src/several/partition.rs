//! Machines cut off from all others, and joined to them again.
//!
//! ```text
//!   partition(&["a"])          a │ b ─ c         a hears nobody, and nobody hears a
//!   partition(&["a", "b"])     a ─ b │ c         a and b hear each other
//! ```

use std::vec::Vec;

use super::{SimCluster, now};

impl SimCluster {
    /// Cuts the machines of `side` off from all others, on every link, both ways: what is on its way
    /// between them is lost, and so is what is sent from here on. Nobody is told, and carriers stay.
    ///
    /// # Panics
    ///
    /// When there is no such machine, and when no link joins the side to another machine.
    #[track_caller]
    pub fn partition(&self, side: &[&str]) {
        self.part(side, true);
    }

    /// Joins the machines of `side` to all others again, whatever cut them off: a
    /// [`partition`](Self::partition), or a cut of one link between them. What was lost stays lost.
    ///
    /// # Panics
    ///
    /// As [`partition`](Self::partition).
    #[track_caller]
    pub fn heal_partition(&self, side: &[&str]) {
        self.part(side, false);
    }

    #[track_caller]
    fn part(&self, side: &[&str], cut: bool) {
        let inside: Vec<usize> = side.iter().map(|m| self.place(m)).collect();
        let ways = self.fabric.part(&inside, cut.then(now));
        assert!(ways > 0, "no link joins {side:?} to another machine, so there is nothing to cut or to heal");
    }
}
