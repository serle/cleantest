//! What a derived `Report` writes into a sink, the derive reached through this crate.

mod derived {
    use std::{format, string::String, vec::Vec};

    use crate::{Report, Sink};

    /// The events `v` writes, each as its `Debug` text.
    fn events(v: &(impl Report + ?Sized)) -> Vec<String> {
        let mut out = Vec::new();
        v.report(Sink::new(&mut |e| out.push(format!("{e:?}"))));
        out
    }

    #[derive(Report)]
    struct Quote {
        bid: u32,
        ask: u32,
    }

    #[derive(Report)]
    enum Leg {
        Flat,
        Long(u32),
    }

    #[derive(Report)]
    struct Strike(u32);

    #[test]
    fn a_struct_is_a_map_of_its_fields() {
        assert_eq!(
            events(&Quote { bid: 1240, ask: 1245 }),
            ["MapStart", "Str(\"bid\")", "Uint(1240)", "Str(\"ask\")", "Uint(1245)", "MapEnd"]
        );
    }

    #[test]
    fn an_enum_is_a_word_or_a_one_key_map() {
        assert_eq!(events(&Leg::Flat), ["Word(\"Flat\")"]);
        assert_eq!(events(&Leg::Long(3)), ["MapStart", "Str(\"Long\")", "Uint(3)", "MapEnd"]);
        assert_eq!(events(&[Strike(5100)]), ["ListStart", "Uint(5100)", "ListEnd"]);
    }
}
