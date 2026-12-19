//! An access to device memory as one agent: what the visibility log rules.

use super::{Agent, DeviceMemory, Scope};

/// An access to one device memory as `agent`, at a scope ([`DeviceMemory::by`]).
///
/// ```text
///  memory.by(Agent::Card).write_bytes(0, &packet)       a card's DMA write: hidden from the
///                                                         GPU's kernels until a flush
///  memory.by(Agent::Gpu).scoped(Scope::Relaxed)          a weak store: the host may see it
///        .write_u64(8, head)                               after a later one
///  memory.by(Agent::Gpu).read_bytes(0, &mut out)         what a kernel reads
/// ```
#[derive(Clone, Copy, Debug)]
pub struct AgentView<'m> {
    memory: &'m DeviceMemory,
    agent: Agent,
    scope: Scope,
}

impl<'m> AgentView<'m> {
    pub(super) const fn new(memory: &'m DeviceMemory, agent: Agent) -> Self {
        Self { memory, agent, scope: Scope::System }
    }
    /// Returns the access with its stores made at `scope`.
    #[must_use]
    pub const fn scoped(self, scope: Scope) -> Self {
        Self { scope, ..self }
    }
    /// Reads one 32-bit word as this agent sees it.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[must_use]
    #[track_caller]
    pub fn read_u32(&self, offset: usize) -> u32 {
        self.memory.load(offset, Some(self.agent))
    }
    /// Reads one 64-bit word as this agent sees it.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[must_use]
    #[track_caller]
    pub fn read_u64(&self, offset: usize) -> u64 {
        self.memory.load(offset, Some(self.agent))
    }
    /// Copies bytes out as this agent sees them.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn read_bytes(&self, offset: usize, into: &mut [u8]) {
        self.memory.copy_out(offset, into, Some(self.agent));
    }
    /// Writes one 32-bit word as this agent.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn write_u32(&self, offset: usize, value: u32) {
        self.memory.store(offset, value, Some((self.agent, self.scope)));
    }
    /// Writes one 64-bit word as this agent.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn write_u64(&self, offset: usize, value: u64) {
        self.memory.store(offset, value, Some((self.agent, self.scope)));
    }
    /// Copies bytes in as this agent, as one access.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn write_bytes(&self, offset: usize, from: &[u8]) {
        self.memory.copy_in(offset, from, Some((self.agent, self.scope)));
    }
}
