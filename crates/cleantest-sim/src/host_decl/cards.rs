//! Which device entries are simulated cards: an entry with a `name:` whose kind and driver a
//! linked engine serves is that engine's, and its other keys are the engine's keys.
//!
//! ```yaml
//! world:
//!   host:
//!     devices:
//!       - nic: { name: toy0, driver: toy_nic, latency: [1us, 5us] }
//! ```

use core::mem;
use std::{collections::BTreeMap, format, string::String, vec::Vec};

use cleantest_machine::DeviceKind;
use serde_json::{Map, Value};

use super::{
    DeviceDecl, HostDecl, PortDecl,
    convert::{HostDeclError, value},
};
use crate::{
    device::{CardDecl, CardRow, Declared, PciId},
    fabric::{ETHERNET_FRAMES, LinkEnd},
    points::is_part_name,
    provider::card_rows,
};

impl HostDecl {
    /// The entries a linked engine claims, in their order.
    ///
    /// # Errors
    ///
    /// Keys no engine reads, two engines of one entry that name one key or fault point, or a name
    /// that is missing or not its own.
    pub(crate) fn cards(&self) -> Result<Vec<CardDecl>, HostDeclError> {
        let rows = card_rows();
        let mut out: Vec<CardDecl> = Vec::new();
        let machine = self.machine()?;
        for (i, entry) in self.devices.iter().flatten().enumerate() {
            for (kind, d) in entry {
                let key = format!("devices[{i}].{kind}");
                let gpu = machine.spec().devices.get(i).filter(|s| s.kind == DeviceKind::Gpu).map(|s| s.gpu_uuid());
                let cards = claimed(&key, kind, d, gpu, &rows)?;
                if let Some(name) = cards.first().map(|c| &c.declared.name)
                    && out.iter().any(|c| c.declared.name == *name)
                {
                    return Err(value(format!("{key}.name"), format!("`{name}` names another card")));
                }
                out.extend(cards);
            }
        }
        let ports: Vec<&String> = self.devices.iter().flatten().flat_map(BTreeMap::values).flat_map(|d| &d.ports).map(|p| &p.name).collect();
        let portless = Self::portless(&out);
        for c in out.iter_mut().filter(|c| !c.row.speaks.is_empty()) {
            let port = |name: &String| ports.iter().position(|p| *p == name);
            let own = || portless.iter().position(|name| *name == c.declared.name).map(|at| ports.len() + at);
            let ends: Vec<usize> = if c.declared.ports.is_empty() {
                own().into_iter().collect()
            } else {
                c.declared.ports.iter().filter_map(port).collect()
            };
            c.declared.ends = ends.into_iter().map(LinkEnd).collect();
        }
        Ok(out)
    }

    /// The names of those of `cards` that speak on a link and name no port, in order: each is an
    /// end itself.
    pub(super) fn portless(cards: &[CardDecl]) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for c in cards.iter().filter(|c| c.declared.ports.is_empty() && !c.row.speaks.is_empty()) {
            if names.last() != Some(&c.declared.name) {
                names.push(c.declared.name.clone());
            }
        }
        names
    }
}

impl HostDecl {
    /// Gives the machine, one of several, the ports the links are to find: one named as the card for
    /// a card that has none and takes no Ethernet frames, since the kernel's traffic shares such a
    /// port; and one `eth0` where nothing at all meets a link.
    pub(crate) fn fill_ports(&mut self) -> Result<(), HostDeclError> {
        let cards = self.cards()?;
        let own_whole = |key: &str| cards.iter().any(|c| c.key == key && c.row.speaks.contains(&ETHERNET_FRAMES));
        for (i, entry) in self.devices.iter_mut().flatten().enumerate() {
            for (kind, d) in entry {
                let key = format!("devices[{i}].{kind}");
                let speaks = cards.iter().any(|c| c.key == key && !c.row.speaks.is_empty());
                if let Some(name) = d.name.clone().filter(|_| d.ports.is_empty() && speaks && !own_whole(&key)) {
                    d.ports.push(PortDecl { name, ..PortDecl::default() });
                }
            }
        }
        let has_port = self.devices.iter().flatten().flat_map(BTreeMap::values).any(|d| !d.ports.is_empty());
        if !has_port && Self::portless(&cards).is_empty() {
            let port = PortDecl {
                name: String::from("eth0"),
                ..PortDecl::default()
            };
            let nic = DeviceDecl {
                ports: Vec::from([port]),
                ..DeviceDecl::default()
            };
            self.devices.get_or_insert_default().push(BTreeMap::from([(String::from("nic"), nic)]));
        }
        Ok(())
    }
    /// What a forked child's world is declared with: the devices, when nothing else it would not
    /// see is declared and each is a card that every process has its own of.
    pub(crate) fn for_a_fork(mut self) -> Option<Self> {
        let devices = self.devices.take();
        if self.unseen_by_children().is_some() {
            return None;
        }
        let its = Self { devices, ..Self::default() };
        let cards = its.cards().ok()?;
        let entries = its.devices.iter().flatten().map(|entry| entry.len()).sum::<usize>();
        let each = |n: usize| cards.iter().filter(|c| c.key.starts_with(&format!("devices[{n}]."))).all(|c| c.row.each_process);
        let claimed: std::collections::BTreeSet<&str> = cards.iter().map(|c| c.key.as_str()).collect();
        (claimed.len() == entries && (0..entries).all(each)).then_some(its)
    }
}

/// The entry as each engine that serves it has it.
fn claimed(key: &str, kind: &str, d: &DeviceDecl, gpu: Option<String>, rows: &[&'static CardRow]) -> Result<Vec<CardDecl>, HostDeclError> {
    let extra: Vec<&str> = d.rest.keys().chain(d.ports.iter().flat_map(|p| p.rest.keys())).map(String::as_str).collect();
    let fits: Vec<_> = rows.iter().filter(|r| r.serves(kind, d.driver.as_deref())).collect();
    let name = match (&d.name, fits.as_slice()) {
        (None, _) | (_, []) if extra.is_empty() => return Ok(Vec::new()),
        (_, []) => return Err(value(key, unread(kind, d, &extra, rows))),
        (None, _) => return Err(value(format!("{key}.name"), "a simulated card needs a name: reports, faults and its library find it by one")),
        (Some(name), _) => name,
    };
    let plain = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !plain || is_part_name(name) {
        let why = format!("`{name}` is no card's name: letters, digits, `_` and `-`, and not the name of a part of the world, since `world.faults: {{ <card>.<point>: .. }}` starts with it");
        return Err(value(format!("{key}.name"), why));
    }
    let mut keys: Map<String, Value> = d.rest.clone().into_iter().collect();
    if d.ports.iter().any(|p| !p.rest.is_empty()) {
        let ports = d.ports.iter().map(|p| Value::Object(p.rest.clone().into_iter().collect())).collect();
        keys.insert("ports".into(), Value::Array(ports));
    }
    let declared = Declared {
        name: name.clone(),
        pci: d.pci.clone(),
        pci_id: d.pci_id.as_ref().map(|p| PciId::new(p.vendor, p.device)),
        numa: d.numa,
        model: d.model.clone(),
        driver: d.driver.clone(),
        ports: d.ports.iter().map(|p| p.name.clone()).collect(),
        ends: Vec::new(),
        gpu,
    };
    let card = |row: &CardRow, keys, shared| CardDecl {
        key: String::from(key),
        declared: declared.clone(),
        keys: Value::Object(keys),
        row: *row,
        shared,
    };
    if let [one] = fits.as_slice() {
        return Ok(Vec::from([card(one, keys, false)]));
    }
    let keys = share(key, &fits, keys)?;
    Ok(fits.iter().zip(keys).map(|(row, keys)| card(row, keys, true)).collect())
}

/// Gives each engine of one entry the keys it reads.
fn share(key: &str, fits: &[&&'static CardRow], mut keys: Map<String, Value>) -> Result<Vec<Map<String, Value>>, HostDeclError> {
    let mut read: Vec<(&str, &[&str])> = Vec::new();
    for row in fits {
        let engine = (row.engine)();
        let Some(fields) = (row.keys)() else {
            let why = format!("several linked engines serve it, and `{engine}` does not say which keys it reads: its `Keys` is a struct with no `#[serde(flatten)]`");
            return Err(value(key, why));
        };
        read.push((engine, fields));
    }
    for (i, (row, (engine, fields))) in fits.iter().zip(&read).enumerate() {
        for (other, (its_engine, its_fields)) in fits.iter().zip(&read).take(i) {
            if let Some(twice) = fields.iter().find(|f| its_fields.contains(f)) {
                return Err(value(key, format!("`{its_engine}` and `{engine}` both serve it, and both read the key `{twice}`")));
            }
            if let Some(twice) = row.points.iter().find(|p| other.points.iter().any(|o| o.name() == p.name())) {
                return Err(value(key, format!("`{its_engine}` and `{engine}` both serve it, and both have the fault point `{}`", twice.name())));
            }
        }
    }
    let each = read.iter().map(|(_, fields)| {
        let (its, rest) = mem::take(&mut keys).into_iter().partition(|(k, _)| fields.contains(&k.as_str()));
        keys = rest;
        its
    });
    let each: Vec<Map<String, Value>> = each.collect();
    if let Some(unknown) = keys.keys().next() {
        return Err(value(key, format!("no engine of it reads the key `{unknown}`: {read:?}")));
    }
    Ok(each)
}

/// Why an entry with keys of an engine's is refused: what is linked, and what to write.
fn unread(kind: &str, d: &DeviceDecl, extra: &[&str], rows: &[&'static CardRow]) -> String {
    let of_kind: Vec<String> = rows.iter().filter(|r| r.kind == kind).map(|r| format!("`{}` (driver: {:?})", (r.engine)(), r.drivers)).collect();
    let driver = d.driver.as_deref().unwrap_or("none");
    if of_kind.is_empty() {
        return format!("no engine of kind `{kind}` is linked, so its keys {extra:?} are read by nothing: name the crate that simulates it in the test (`use <the crate> as _;`)");
    }
    format!("has keys no engine reads, {extra:?}: its driver is {driver}. Linked engines of kind `{kind}`: {}", of_kind.join(", "))
}
