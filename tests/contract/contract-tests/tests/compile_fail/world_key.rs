use cleantest_contract::{Report, sut, verb};
use worldports::World;
use worldports_host::Host;
#[derive(Debug, Report)]
pub struct Desk<W: World = Host> { w: W, n: u32 }
#[sut(world)] impl<W: World> Desk<W> { pub fn in_world(w: W) -> Self { Self { w, n: 0 } } #[verb] pub fn bump(&mut self) { self.n += 1; } }

fn main() {}
