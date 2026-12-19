//! The world's test surface in the runner: the `world:` key's schema and the load checks of the
//! keys that check the world (`expect_declined:`, `expect_sites:`). The world itself is
//! `cleantest_contract::SimWorld`; a scenario builds it (`s.world()`).

mod expect;
mod keys;

pub(crate) use self::{
    expect::{check_expect_sites, check_refused_patterns},
    keys::{Written, env_as_written, world_decl, written_into},
};
