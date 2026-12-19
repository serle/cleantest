//! What a simulated device is built on: the world's device memory, the program's registered
//! memory, and the visibility log that says which agent sees which bytes.
//!
//! A simulated card is an [`Engine`]: code with no clock and no thread inside, which the world
//! steps and which answers with work and effects through its [`Outbox`].
//!
//! A family's fakes reach it through [`DeviceMemories`], from a
//! [`Provider`](crate::provider::Provider) or a [`SimWorld`](crate::SimWorld).

mod cards;
mod engine;
mod fault;
mod memory;
mod outbox;
mod row;
mod watch;

pub use self::memory::{
    Agent, AgentView, Bar1Charge, Bar1Error, DeviceMemories, DeviceMemory, Exported, Fence, Flush, Health, MapOptions, Origin, PinnedPages, ProgramMemory, Route, Scope, Shared, SharedKind,
    SharedSemaphore,
};
pub(crate) use self::{
    cards::{CardDecl, CardEvents, Cards, armed, card_of},
    memory::{CardWrites, Gpu, Memories, Rules},
};
pub use self::{
    engine::{AddressKind, Declared, Engine, PciId, ProcessId, Turn, Window, duration},
    fault::{FaultPoint, PointRow},
    outbox::{Card, Outbox, Stream, WorkId},
    row::CardRow,
    watch::{Want, Watch},
};
