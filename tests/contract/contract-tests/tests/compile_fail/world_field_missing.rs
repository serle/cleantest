use cleantest_contract::{Report, Sink, sut, verb};
use worldports::World;
use worldports_host::Host;
/// A counter whose `Report` is written by hand, and which does not name its world field.
pub struct Hand<W: World = Host> { w: W, n: u32 }
impl<W: World> Report for Hand<W> {
    fn report(&self, out: Sink<'_>) { out.map(|m| { m.entry("n", &self.n); }); }
}
#[sut]
impl<W: World> Hand<W> {
    #[verb]
    pub fn bump(&mut self) { let _ = &self.w; self.n += 1; }
}

fn main() {}
