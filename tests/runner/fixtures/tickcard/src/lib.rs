//! A card that stamps quotes: each one posted comes back, in order, after a time drawn from the
//! card's window, or as lost when a fault says so. A test posts and takes with `SimWorld::on_card`.

mod card;

pub use card::{PROVIDERS, Stamped, TickCard};
