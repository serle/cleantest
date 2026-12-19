//! The one-block rule is by type: two types of one name in two modules, and two instances of
//! one generic type, are each an ordinary SUT with its own block (the same type twice is the
//! compile-fail fixtures `two_blocks` and `two_blocks_two_modules`).
use cleantest::prelude::*;
use serde::Deserialize;

mod a {
    use cleantest::prelude::*;
    use serde::Deserialize;

    #[derive(Debug, Default, Deserialize, Report)]
    pub struct Tally {
        pub n: u32,
    }

    #[sut(step = ATallyStep)]
    impl Tally {
        #[verb]
        pub fn record(&mut self, k: u32) {
            self.n += k;
        }
    }
}

mod b {
    use cleantest::prelude::*;
    use serde::Deserialize;

    #[derive(Debug, Default, Deserialize, Report)]
    pub struct Tally {
        pub n: u64,
    }

    #[sut(step = BTallyStep)]
    impl Tally {
        #[verb]
        pub fn double(&mut self) {
            self.n *= 2;
        }
    }
}

#[derive(Debug, Default, Deserialize, Report)]
pub struct Ring<T> {
    items: Vec<T>,
}

#[sut(step = Ring64Step)]
impl Ring<u64> {
    #[verb]
    pub fn push(&mut self, x: u64) {
        self.items.push(x);
    }
}

#[sut(step = Ring32Step)]
impl Ring<u32> {
    #[verb]
    pub fn push(&mut self, x: u32) {
        self.items.push(x);
    }
}

#[test]
fn two_types_of_one_name_are_two_suts() {
    a::Tally::scenario("{ sut: { n: 1 }, steps: [ record: 4 ], expect: { n: 5 } }").run();
    b::Tally::scenario("{ sut: { n: 3 }, steps: [ double ], expect: { n: 6 } }").run();
}

#[test]
fn two_instances_of_one_generic_type_are_two_suts() {
    Ring::<u64>::scenario("{ sut: { items: [] }, steps: [ push: 5000000000 ], expect: { items: [5000000000] } }").run();
    Ring::<u32>::scenario("{ sut: { items: [] }, steps: [ push: 7, push: 8 ], expect: { items: [7, 8] } }").run();
}
