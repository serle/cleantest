//! A world is reached through `&impl World`, never `&dyn World`: `World` requires `Sized`, so a
//! world is never a trait object. (That `Os` requires it too is `every_system_call_part_is_sized`'s,
//! which needs no message that quotes the contract's own source.)
use worldports::World;

fn tick(_w: &dyn World) {} //~ not dyn compatible

fn main() {}
