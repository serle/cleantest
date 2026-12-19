//! The blocks of every stage: the verbs a block has at each stage, its bounds included.

use core::marker::PhantomData;

use cleantest_contract::{sut, verb};
use serde::{Deserialize, Deserializer, de::Error as _};

#[cfg(feature = "device")]
use super::Device;
use super::{AllocError, Block, CpuVisible, ENOENT, Head, HookError, Kind, LinkError, Live, Nameable, Placed, Plan, Populated, PrimeError, Primed, Reachable, Reserved, Stage, StageError};

#[sut(state)]
impl<K: Kind, S, A> Block<K, S, A> {
    /// Returns the block's length in bytes.
    #[must_use]
    #[verb]
    pub const fn len(&self) -> usize {
        self.len
    }
    /// Returns `true` when the block holds no bytes (never: a plan refuses 0).
    #[must_use]
    #[verb]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// Returns the pages resident off the block's node.
    ///
    /// # Errors
    ///
    /// Never, in the stand-in.
    #[verb]
    pub fn pages_off_node(&self) -> Result<usize, AllocError> {
        Ok(0)
    }
}

#[sut(state)]
impl<K: Kind> Block<K, Reserved> {
    /// Reserves the plan's range and backing; nothing is touched.
    ///
    /// # Errors
    ///
    /// [`AllocError::Misaligned`] for a length that is not whole pages.
    pub fn reserve(plan: &Plan<K>) -> Result<Self, AllocError> {
        if plan.len == 0 || !plan.len.is_multiple_of(K::PAGE) {
            return Err(AllocError::Misaligned { len: plan.len, page: K::PAGE });
        }
        Ok(Self {
            kind: K::default(),
            len: plan.len,
            name: None,
            head: Head::default(),
            fail_at: plan.fail_at,
            taken: plan.taken.clone(),
            _s: PhantomData,
        })
    }
    /// Applies the node policy and advice.
    ///
    /// # Errors
    ///
    /// [`AllocError::Os`] for a refused `mbind`; the block comes back.
    #[verb]
    pub fn place(self) -> Result<Block<K, Placed>, StageError<K, Reserved>> {
        self.advance(Stage::Place)
    }
}

/// `sut:` is the plan: the block is reserved from it, as `Block::reserve(&plan)`.
impl<'de, K: Kind> Deserialize<'de> for Block<K, Reserved> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let plan = Plan::<K>::deserialize(d)?;
        Self::reserve(&plan).map_err(D::Error::custom)
    }
}

#[sut(state)]
impl<K: Kind> Block<K, Placed> {
    /// Faults every page in.
    ///
    /// # Errors
    ///
    /// [`AllocError::HugePagesUnavailable`] on hugetlb, [`AllocError::Os`] otherwise; the block
    /// comes back.
    #[verb]
    pub fn populate(self) -> Result<Block<K, Populated>, StageError<K, Placed>> {
        self.advance(Stage::Populate)
    }
}

#[sut(state)]
impl<K: Kind> Block<K, Populated> {
    /// Registers with every target.
    ///
    /// # Errors
    ///
    /// [`AllocError::Os`] for a refused registration; the block comes back.
    #[verb]
    pub fn reach(self) -> Result<Block<K, Reachable>, StageError<K, Populated>> {
        self.advance(Stage::Reach)
    }
}

impl<K: Kind> Block<K, Reachable>
where
    K::Visibility: CpuVisible,
{
    /// Runs `hook` over the bytes: a function, so it is not data, and not a verb.
    ///
    /// # Errors
    ///
    /// [`PrimeError::Hook`] with the block when the hook fails.
    pub fn prime(mut self, hook: impl FnOnce(&mut [u8]) -> Result<(), HookError>) -> Result<Block<K, Primed>, PrimeError<K>> {
        let mut bytes = vec![0u8; self.len.min(64)];
        match hook(&mut bytes) {
            Ok(()) => {
                self.head = Head(bytes);
                Ok(self.into_state())
            }
            Err(error) => Err(PrimeError::Hook { block: self, error }),
        }
    }
}

#[sut(state)]
impl<K: Kind> Block<K, Reachable> {
    /// Primes with zeroes.
    ///
    /// # Errors
    ///
    /// [`AllocError::Os`] when the flush fails; the block comes back.
    #[verb]
    pub fn prime_zeroed(mut self) -> Result<Block<K, Primed>, StageError<K, Reachable>> {
        self.head = Head(vec![0; 8]);
        self.advance(Stage::Prime)
    }
}

/// A device kind's own stage, `impl Block<Device, Reachable>`.
#[cfg(feature = "device")]
#[sut(state, part = 2)]
impl Block<Device, Reachable> {
    /// Primes on the device: the bytes are the device's, so the head stays empty.
    ///
    /// # Errors
    ///
    /// [`AllocError::Os`] when the device refuses; the block comes back.
    #[verb]
    pub fn prime_on_device(self) -> Result<Block<Device, Primed>, StageError<Device, Reachable>> {
        self.advance(Stage::Prime)
    }
}

#[sut(state)]
impl<K: Kind> Block<K, Primed>
where
    K::Visibility: CpuVisible,
{
    /// Returns the bytes, for the owner before it publishes.
    #[must_use]
    #[verb]
    pub fn as_slice(&self) -> &[u8] {
        &self.head.0
    }
    /// Returns the bytes, writable, for the owner before it publishes.
    #[must_use]
    #[verb]
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.head.0
    }
}

#[sut(state, part = 2)]
impl<K: Kind> Block<K, Primed> {
    /// Publishes the block: from now on others may know it.
    #[must_use]
    #[verb]
    pub fn publish(self) -> Block<K, Live> {
        self.into_state()
    }
}

#[sut(state, part = 3)]
impl<K: Kind> Block<K, Primed> {
    /// Links the block under `name` in its kind's directory.
    ///
    /// # Errors
    ///
    /// [`LinkError::Exists`] with the block when the name is taken; [`LinkError::Alloc`] (the block released) when the
    /// link fails.
    #[verb]
    pub fn link_as(mut self, name: &str) -> Result<Block<K, Live>, LinkError<K>>
    where
        K: Nameable,
    {
        if self.taken.iter().any(|t| t == name) {
            return Err(LinkError::Exists { block: self });
        }
        if name.is_empty() {
            return Err(LinkError::Alloc(AllocError::Os { call: "linkat", errno: ENOENT }));
        }
        self.name = Some(name.to_owned());
        Ok(self.into_state())
    }
    /// Links the block under `name`, taking the name over from a dead owner.
    ///
    /// # Errors
    ///
    /// As [`Block::link_as`].
    #[verb]
    pub fn link_or_take_over(self, name: &str) -> Result<Block<K, Live>, LinkError<K>>
    where
        K: Nameable,
    {
        self.link_as(name)
    }
}
