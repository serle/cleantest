//! The pools' invariants, checked after every accounting verb in debug builds and by the
//! property tests after any sequence: `Conserved` and the counter bounds.

use thiserror::Error;

use super::{ObjectKey, PoolView, Pools};
use crate::spec::PageSize;

/// An invariant of the pools that does not hold.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum PoolInvariant {
    /// An object's reserved-unused, granted-untouched and touched pages do not sum to its charge.
    #[error("object {key:?}: its terms sum to {terms}, its charge is {charge}")]
    Terms {
        /// The object.
        key: ObjectKey,
        /// The sum of its terms.
        terms: u64,
        /// Its charge.
        charge: u64,
    },
    /// A pool has given out more pages than it holds (`Conserved`).
    #[error("{size} on node {node}: drawn {drawn} > nr {nr}")]
    Overdrawn {
        /// The pool's page size.
        size: PageSize,
        /// The pool's node.
        node: u32,
        /// The pages in use and charged to objects.
        drawn: u64,
        /// The pool's `nr_hugepages`.
        nr: u64,
    },
    /// What the pool says is available is not `nr` less what was drawn.
    #[error("{size} on node {node}: available {shown:?}, but nr less drawn is {computed}")]
    Available {
        /// The pool's page size.
        size: PageSize,
        /// The pool's node.
        node: u32,
        /// What `Pools::available` answers.
        shown: Option<u64>,
        /// `nr` less what was drawn.
        computed: u64,
    },
    /// A counter past its bound: Free above `nr`, or Rsvd above Free.
    #[error("{size} on node {node}: counters out of bounds: {view:?}")]
    Counters {
        /// The pool's page size.
        size: PageSize,
        /// The pool's node.
        node: u32,
        /// The counters, as the kernel would show them; `None` when the pool shows none.
        view: Option<PoolView>,
    },
}

impl Pools {
    /// Checks every pool: each object's terms sum to its charge, no pool gives out more than
    /// it holds, `available` is what is left, and Free ≤ `nr`, Rsvd ≤ Free.
    ///
    /// # Errors
    ///
    /// Returns the first [`PoolInvariant`] that does not hold.
    pub(crate) fn verify(&self) -> Result<(), PoolInvariant> {
        for (&(size, node), pool) in &self.pools {
            let mut drawn = pool.used;
            for (&key, r) in self.objects.iter().filter(|(_, r)| r.page_size == size && r.node == Some(node)) {
                let t = r.touched();
                let reserved_unused = r.reserved - t.min(r.reserved);
                let granted_untouched = r.granted - (t - t.min(r.reserved)).min(r.granted);
                let terms = reserved_unused + granted_untouched + t;
                if terms != r.charge() {
                    return Err(PoolInvariant::Terms { key, terms, charge: r.charge() });
                }
                drawn += r.charge();
            }
            if drawn > pool.nr {
                return Err(PoolInvariant::Overdrawn { size, node, drawn, nr: pool.nr });
            }
            let computed = pool.nr - drawn;
            let shown = self.available(size, Some(node));
            if shown != Some(computed) {
                return Err(PoolInvariant::Available { size, node, shown, computed });
            }
            let view = self.pool(size, Some(node));
            if !view.is_some_and(|v| v.free <= v.nr && v.rsvd <= v.free) {
                return Err(PoolInvariant::Counters { size, node, view });
            }
        }
        Ok(())
    }

    /// Checks, in debug builds, that the verb just run kept every invariant.
    ///
    /// # Panics
    ///
    /// Panics in a debug build when an invariant does not hold: the accounting is wrong.
    pub(super) fn check(&self) {
        if cfg!(debug_assertions)
            && let Err(broken) = self.verify()
        {
            panic!("invariant: the pools' accounting holds after every verb, but {broken}");
        }
    }

    /// Returns `out` after [`check`](Self::check).
    pub(super) fn verified<T>(&self, out: T) -> T {
        self.check();
        out
    }
}
