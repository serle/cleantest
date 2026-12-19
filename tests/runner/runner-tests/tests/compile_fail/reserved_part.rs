//! A composite whose parts take the names of reserved families of steps.

use cleantest::prelude::*;

#[derive(serde::Deserialize, Report)]
struct Feed {
    sent: u32,
}
#[sut]
impl Feed {
    #[verb]
    fn send(&mut self, n: u32) {
        self.sent += n;
    }
}

macro_rules! desks {
    ($($desk:ident { $part:ident })*) => { $(
        #[sut]
        struct $desk {
            $part: Feed,
        }
    )* };
}
desks! {
    Child { child }
    Clock { clock }
    Device { device }
    Disk { disk }
    Link { link }
    Machine { machine }
    Network { network }
    Port { port }
    Process { process }
    Program { program }
    Service { service }
    Thread { thread }
}

fn main() {}
