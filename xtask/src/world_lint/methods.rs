//! The world contract as data: every method of every part, the catalogue's entries, the real
//! calls each of `Host`'s typed calls may make, and the conformance suite's listed cases.
//!
//! [`Contract::pinned`] reads all four from the release this workspace builds on: worldports'
//! `Part::methods()` (generated there from the traits, and checked against them by its own
//! lanes), `Resource::methods()` (the methods of `World` and of what a part hands out),
//! `CallFacts::system_entries()`, worldports-host's `RAW_CALLS` and the conformance suite's three
//! lists (each case with the calls it requires and the calls it was measured to make). Nothing
//! here names a method: a method the contract adds is a row the
//! day the pin moves. The plants read a planted contract from a YAML file of the same shape.

use std::collections::BTreeMap;

use serde::Deserialize;
use worldports::{CallFacts, MethodBody, Part, Resource, conformance};
use worldports_host::{Host, RAW_CALLS, RawCall};

/// What a part's trait gives a method a world does not write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Given {
    /// Nothing: every world writes it.
    Required,
    /// The default that answers `ErrorKind::Unsupported`.
    Unsupported,
    /// A body that answers, mostly from the part's other methods.
    Provided,
}

/// One method of a part's trait: a door.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Method {
    /// Its entry name, `<part>.<method>` (`os.mmap_anon`).
    pub(crate) entry: String,
    pub(crate) given: Given,
}

impl Method {
    /// The part's name: the word before the dot.
    pub(crate) fn part(&self) -> &str {
        self.entry.split_once('.').map_or(self.entry.as_str(), |(p, _)| p)
    }
    /// The method's name in its trait.
    pub(crate) fn name(&self) -> &str {
        self.entry.split_once('.').map_or("", |(_, m)| m)
    }
}

/// One part: its name and its trait's.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PartName {
    /// The word before the dot of its entries (`os`).
    pub(crate) part: String,
    /// The trait (`Os`), which is also the name of the world's associated type for it.
    #[serde(rename = "trait")]
    pub(crate) trait_name: String,
}

/// One case of the conformance suite's own list.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Listed {
    pub(crate) name: String,
    /// The calls it cannot do without, by entry name: one of them unserved, and it ends there.
    pub(crate) requires: Vec<String>,
    /// Every call it makes, as the suite measured it: the required ones, and with them the
    /// calls that cannot fail and the ones whose answers it does not read.
    #[serde(default)]
    pub(crate) exercises: Vec<String>,
    /// It needs the world's clock to move while its thread waits.
    #[serde(default)]
    pub(crate) waits: bool,
    /// It forks.
    #[serde(default)]
    pub(crate) forks: bool,
    /// It needs the process to itself.
    #[serde(default)]
    pub(crate) alone: bool,
    /// It looks at something its caller makes (a library the loader holds).
    #[serde(default)]
    pub(crate) probe: bool,
}

/// The contract the door check reads.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Contract {
    pub(crate) parts: Vec<PartName>,
    pub(crate) methods: Vec<Method>,
    /// The catalogue's entries: the calls a kernel is told of.
    #[serde(default)]
    pub(crate) catalogue: Vec<String>,
    /// `RAW_CALLS`: a typed call's entry, or a release, and the real calls it may make, by name.
    #[serde(default)]
    pub(crate) raw_calls: BTreeMap<String, Vec<String>>,
    /// The name of each real call, by the name its kernel admits it under (`Clone3` -> `clone3`).
    #[serde(default)]
    pub(crate) raw_names: BTreeMap<String, String>,
    /// The conformance suite's listed cases.
    #[serde(default)]
    pub(crate) listed: Vec<Listed>,
    /// The methods of `World` and of what a part hands out, by entry name (`mapping.zero`): no
    /// door, but what a test's `Resources:` line may name.
    #[serde(default)]
    pub(crate) resources: Vec<String>,
}

impl Contract {
    /// Returns the contract of the release this workspace builds on.
    pub(crate) fn pinned() -> Self {
        let given = |body: MethodBody| match body {
            MethodBody::Required => Given::Required,
            MethodBody::Unsupported => Given::Unsupported,
            // `MethodBody` is open: a kind added later is a body of some sort, and a world that
            // leaves the method out is reported as keeping it.
            _ => Given::Provided,
        };
        let owned = |calls: &[&str]| calls.iter().map(|call| (*call).to_owned()).collect();
        let plain = conformance::cases::<Host>().chain(conformance::fork_cases::<Host>()).chain(conformance::link_cases::<Host>());
        // The conformance run gives every world a card whose two ports are cabled, so a case
        // that takes a link is run as a plain one is.
        let listed = plain.map(|c| (c, false)).chain(conformance::probe_cases::<Host>().map(|c| (c, true))).map(|(c, probe)| Listed {
            name: c.name().to_owned(),
            requires: owned(c.requires()),
            exercises: owned(c.exercises()),
            waits: c.waits(),
            forks: c.forks(),
            alone: c.needs_own_process(),
            probe,
        });
        Self {
            parts: Part::ALL
                .iter()
                .map(|p| PartName {
                    part: p.name().to_owned(),
                    trait_name: p.trait_name().to_owned(),
                })
                .collect(),
            methods: Part::ALL
                .iter()
                .flat_map(|p| p.methods())
                .map(|m| Method {
                    entry: m.entry().to_owned(),
                    given: given(m.body()),
                })
                .collect(),
            catalogue: CallFacts::system_entries().map(str::to_owned).collect(),
            raw_calls: RAW_CALLS.iter().map(|r| (r.entry.to_owned(), r.calls.iter().map(|c| c.name().to_owned()).collect())).collect(),
            raw_names: RawCall::ALL.iter().map(|c| (format!("{c:?}"), c.name().to_owned())).collect(),
            listed: listed.collect(),
            resources: Resource::ALL.iter().flat_map(|r| r.methods()).map(|m| m.entry().to_owned()).collect(),
        }
    }

    /// Returns the method with the entry name `entry`.
    pub(crate) fn method(&self, entry: &str) -> Option<&Method> {
        self.methods.iter().find(|m| m.entry == entry)
    }

    /// Returns whether a kernel is told of the call `entry`: it is a catalogue entry.
    pub(crate) fn is_told(&self, entry: &str) -> bool {
        self.catalogue.iter().any(|e| e == entry)
    }

    /// Returns the name of the real call a kernel admits as `variant` (`Clone3`): the variant
    /// itself where the contract gives no other.
    pub(crate) fn raw_name<'a>(&'a self, variant: &'a str) -> &'a str {
        self.raw_names.get(variant).map_or(variant, String::as_str)
    }
}
