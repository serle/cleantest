//! A test-local SUT whose verb takes a test-local type builds clean under
//! `-D warnings`: the step enum `#[sut]` writes never names a type more private than itself in
//! a warning the author cannot act on.
use cleantest::prelude::*;

mod inner {
    use cleantest::prelude::*;
    use serde::Deserialize;

    /// A quote, private to this module.
    #[derive(Debug, Clone, Deserialize)]
    struct Quote {
        bid: u32,
    }

    #[derive(Default, Report, Deserialize)]
    pub(super) struct Book {
        pub(super) best: u32,
    }

    #[sut]
    impl Book {
        #[verb]
        fn mark(&mut self, quote: Quote) {
            self.best = self.best.max(quote.bid);
        }
    }
}

#[test]
fn a_private_argument_type_builds_clean() {
    inner::Book::scenario("sut: { best: 0 }\nsteps: [ { mark: { bid: 3 } }, { mark: { bid: 2 } } ]\nexpect: { best: 3 }\n").run();
}

/// Two instances of one generic type, each with its own block and default names.
mod generic {
    use std::any::type_name;

    use cleantest::prelude::*;
    use serde::Deserialize;

    #[derive(Default, Report, Deserialize)]
    pub(super) struct Ring<T> {
        pub(super) items: Vec<T>,
    }

    #[sut]
    impl Ring<u64> {
        #[verb]
        fn push(&mut self, v: u64) {
            self.items.push(v);
        }
    }

    #[sut]
    impl Ring<u32> {
        #[verb]
        fn push(&mut self, v: u32) {
            self.items.push(v + 1);
        }
    }

    pub(super) fn names() -> [&'static str; 2] {
        [type_name::<RingU64Step>(), type_name::<RingU32Step>()]
    }
}

#[test]
fn two_instances_of_one_generic_type_need_no_step_name() {
    generic::Ring::<u64>::scenario("sut: { items: [] }\nsteps: [ { push: 7 } ]\nexpect: { items: [7] }\n").run();
    generic::Ring::<u32>::scenario("sut: { items: [] }\nsteps: [ { push: 7 } ]\nexpect: { items: [8] }\n").run();
    let [a, b] = generic::names();
    expect(&a).ends_with("RingU64Step");
    expect(&b).ends_with("RingU32Step");
}
