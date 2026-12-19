//! The document of a cluster, read.
//!
//! ```text
//!   text ─▶ document ─▶ .set(..) ─▶ sweep      `threads:` and the time rule
//!                              └─▶ declared   `all` merged into each machine, each machine's
//!                                             `world:` keys and its `clock:`, the links
//! ```

use std::{collections::BTreeMap, iter, time::Duration};

use cleantest_contract::{
    __private::WorldDecl,
    WorldError,
    scheduled::Sweep,
    several::{ClockDecl, ClusterDecl, Drift, LinkDecl, MachineDecl, WallStep},
};
use serde::{Deserialize, Serialize};
use serde_yaml_ng::{Mapping, Value as Y};
use worldports::WallTime;

use crate::{
    error::Error,
    scenario::{CLOCK_KEYS, sweep_of},
    value::{Seg, parse_duration, parse_path, render_path, yaml_text},
    world::{Written, env_as_written, world_decl, written_into},
};

const KEYS: [&str; 6] = ["all", "machines", "links", "clock", "threads", "duplicate_identity"];
const MACHINE_KEYS: [&str; 6] = ["host", "libraries", "fs", "env", "faults", "clock"];

/// Reads `text`, whose one key is `cluster:`.
pub(super) fn document(text: &str) -> Result<Mapping, Error> {
    let doc: Y = serde_yaml_ng::from_str(text)?;
    let Y::Mapping(mut doc) = doc else {
        return Err(refusal("a cluster is a mapping with the key `cluster:`"));
    };
    if let Some(k) = doc.keys().find(|k| k.as_str() != Some("cluster")) {
        return Err(refusal(format!("`{}:` is not a key of a cluster's document, whose one key is `cluster:`", yaml_text(k))));
    }
    if !matches!(doc.get("cluster"), Some(Y::Mapping(_))) {
        return Err(refusal("`cluster:` is a mapping, with the `machines:` and the `links:` between them"));
    }
    envs_as_written(text, &mut doc)?;
    Ok(doc)
}

/// Writes the environment's values back as the text has them, where YAML read a number.
fn envs_as_written(text: &str, doc: &mut Mapping) -> Result<(), Error> {
    #[derive(Deserialize)]
    struct Doc {
        cluster: Parts,
    }
    #[derive(Deserialize)]
    struct Parts {
        #[serde(default)]
        all: Option<Part>,
        #[serde(default)]
        machines: BTreeMap<String, Option<Part>>,
    }
    #[derive(Deserialize)]
    struct Part {
        #[serde(default)]
        env: BTreeMap<String, Written>,
    }
    // What is no such document is refused later, with its place.
    let Ok(Doc { cluster }) = serde_yaml_ng::from_str(text) else { return Ok(()) };
    let Some(doc) = doc.get_mut("cluster") else { return Ok(()) };
    let put = |part: Option<&mut Y>, raw: Option<Part>| {
        if let (Some(Y::Mapping(env)), Some(raw)) = (part.and_then(|p| p.get_mut("env")), raw) {
            written_into(env, &raw.env);
        }
    };
    put(doc.get_mut("all"), cluster.all);
    for (name, raw) in cluster.machines {
        put(doc.get_mut("machines").and_then(|m| m.get_mut(&name)), raw);
    }
    Ok(())
}

/// Sets the key at `path`.
pub(super) fn set(doc: &mut Mapping, path: &str, value: impl Serialize) -> Result<(), Error> {
    let value = serde_yaml_ng::to_value(value)?;
    let segs = parse_path(path)?;
    let Some((Seg::Key(top), rest)) = segs.split_first() else {
        return Err(refusal("a path starts with a key"));
    };
    if top != "cluster" || rest.is_empty() {
        return Err(refusal("a cluster's path starts with `cluster.`"));
    }
    let mut at = doc.get_mut("cluster").ok_or_else(|| refusal("no `cluster:`"))?;
    for (i, seg) in rest.iter().enumerate() {
        let here = render_path(&segs[..=i]);
        at = match (at, seg) {
            (Y::Mapping(m), Seg::Key(k)) => m.entry(Y::from(k.as_str())).or_insert(Y::Null),
            (at @ Y::Null, Seg::Key(k)) => {
                *at = Y::Mapping(Mapping::new());
                let Y::Mapping(m) = at else { unreachable!("it was made one") };
                m.entry(Y::from(k.as_str())).or_insert(Y::Null)
            }
            (Y::Sequence(all), Seg::Index(n)) => {
                let len = all.len();
                all.get_mut(*n).ok_or_else(|| refusal(format!("`{here}` has {len} items")))?
            }
            (other, _) => return Err(refusal(format!("`{here}` is {}, which has no such part", yaml_text(other)))),
        };
    }
    *at = value;
    Ok(())
}

/// Reads how the runs are swept: `threads:`, and the time rule in `clock:`.
pub(super) fn sweep(doc: &Mapping) -> Result<Sweep, Error> {
    let cluster = cluster(doc)?;
    let parts = ["threads", "clock"].iter().filter_map(|k| Some((Y::from(*k), cluster.get(*k)?.clone())));
    let world = Mapping::from_iter([(Y::from("world"), Y::Mapping(parts.collect()))]);
    let text = serde_yaml_ng::to_string(doc)?;
    sweep_of(&world, text, false).map_err(|e| moved(&e, "cluster"))
}

/// Reads the machines and the links.
pub(super) fn declared(doc: &Mapping) -> Result<ClusterDecl, Error> {
    let cluster = cluster(doc)?;
    if let Some(k) = cluster.keys().find(|k| !k.as_str().is_some_and(|k| KEYS.contains(&k))) {
        return Err(refusal(format!("`cluster.{}:` is not a key of a cluster; expected one of {}", yaml_text(k), KEYS.join(", "))));
    }
    let Some(Y::Mapping(machines)) = cluster.get("machines") else {
        return Err(refusal("cluster.machines: a mapping, with each machine under its name: `{ feed: {}, desk: {} }`"));
    };
    let all = part(cluster.get("all"), "cluster.all")?;
    let links = cluster.get("links").unwrap_or(&Y::Null);
    Ok(ClusterDecl {
        machines: machines.iter().map(|(name, own)| machine(name, own, &all)).collect::<Result<_, _>>()?,
        links: links_of(links)?,
        at: date(cluster.get("clock"))?,
        duplicate_identity: match cluster.get("duplicate_identity") {
            None => false,
            Some(v) if v.as_str() == Some("allowed") => true,
            Some(_) => return Err(refusal("cluster.duplicate_identity: `allowed`, or leave the key out")),
        },
    })
}

/// Reads one machine's world, as under `world:`.
pub(super) fn world(yaml: &str) -> Result<WorldDecl, Error> {
    let text: String = iter::once("world:\n".to_owned()).chain(yaml.lines().map(|l| format!("  {l}\n"))).collect();
    let mut doc: Mapping = serde_yaml_ng::from_str(&text)?;
    env_as_written(&text, &mut doc)?;
    world_decl(&part(doc.get("world"), "world")?)
}

/// Why the machines cannot be built.
pub(super) fn refused(e: &WorldError) -> Error {
    match e {
        WorldError::Machine { machine, error } => moved(error, &format!("cluster.machines.{machine}")),
        WorldError::Refused { .. } => refusal(format!("cluster.{e}")),
        other => refusal(other.to_string()),
    }
}

fn refusal(why: impl Into<String>) -> Error {
    Error::World(why.into())
}

/// `e`, which names a key under `world`, naming the one under `at`.
fn moved(e: &impl ToString, at: &str) -> Error {
    let said = e.to_string();
    let said = said.replace("`world: {", &format!("`{at}: {{")).replace("`world.", &format!("`{at}."));
    refusal(match said.strip_prefix("world.") {
        Some(rest) => format!("{at}.{rest}"),
        None => said,
    })
}

fn cluster(doc: &Mapping) -> Result<&Mapping, Error> {
    doc.get("cluster").and_then(Y::as_mapping).ok_or_else(|| refusal("`cluster:` is a mapping"))
}

/// The mapping at `key`; what is left empty is an empty one.
fn part(v: Option<&Y>, key: &str) -> Result<Mapping, Error> {
    match v {
        None | Some(Y::Null) => Ok(Mapping::new()),
        Some(Y::Mapping(m)) => Ok(m.clone()),
        Some(other) => Err(refusal(format!("{key}: a mapping, not {}", yaml_text(other)))),
    }
}

fn machine(name: &Y, own: &Y, all: &Mapping) -> Result<MachineDecl, Error> {
    let name = name.as_str().ok_or_else(|| refusal(format!("cluster.machines: `{}` is no name: quote it", yaml_text(name))))?;
    let at = format!("cluster.machines.{name}");
    let mut world = all.clone();
    merge(&mut world, part(Some(own), &at)?);
    for k in world.keys() {
        let k = yaml_text(k);
        let why = match k.as_str() {
            known if MACHINE_KEYS.contains(&known) => continue,
            "links" => "is the cluster's: write it under `cluster.links:`, whose ends name their machine",
            "threads" => "is the cluster's: all machines run in one order, which `cluster.threads:` says",
            _ => return Err(refusal(format!("`{at}.{k}:` is not a key of a machine; expected one of {}", MACHINE_KEYS.join(", ")))),
        };
        return Err(refusal(format!("{at}.{k}: {why}")));
    }
    let clock = world.remove("clock").map_or_else(|| Ok(ClockDecl::default()), |c| clock(&c, &at))?;
    if let Some(Y::Mapping(env)) = world.get_mut("env") {
        // What `.set(..)` put there as a number.
        for v in env.values_mut().filter(|v| matches!(v, Y::Number(_) | Y::Bool(_))) {
            *v = Y::String(yaml_text(v));
        }
    }
    Ok(MachineDecl {
        name: name.to_owned(),
        world: world_decl(&world).map_err(|e| moved(&e, &at))?,
        clock,
    })
}

/// Lays `own` over `base`: a map key by key, anything else in its place.
fn merge(base: &mut Mapping, own: Mapping) {
    for (k, v) in own {
        match (base.get_mut(&k), v) {
            (Some(Y::Mapping(under)), Y::Mapping(over)) => merge(under, over),
            (_, v) => {
                base.insert(k, v);
            }
        }
    }
}

fn links_of(v: &Y) -> Result<Vec<LinkDecl>, Error> {
    let links = match v {
        Y::Null => return Ok(Vec::new()),
        Y::Sequence(links) => links,
        _ => return Err(refusal("cluster.links: a list, each a `cable: [a, b]` or a `switch: [a, b, c]`")),
    };
    let link = |(i, l): (usize, &Y)| serde_yaml_ng::from_value(l.clone()).map_err(|e| refusal(format!("cluster.links[{i}]: {e}")));
    links.iter().enumerate().map(link).collect()
}

/// The date the run begins at: `cluster.clock.at`.
fn date(clock: Option<&Y>) -> Result<WallTime, Error> {
    let clock = part(clock, "cluster.clock")?;
    if let Some(k) = clock.keys().map(yaml_text).find(|k| k != "at" && !CLOCK_KEYS.contains(&k.as_str())) {
        let why = format!("`cluster.clock.{k}:` is not a key of the run's clock; expected at, {}", CLOCK_KEYS.join(", "));
        return Err(refusal(match k.as_str() {
            "drift" | "wall" => format!("{why}. It is a machine's: `cluster.machines.<name>.clock.{k}`"),
            _ => why,
        }));
    }
    match clock.get("at") {
        None => Ok(WallTime::EPOCH),
        Some(v) if v.as_u64() == Some(0) => Ok(WallTime::EPOCH),
        Some(v) => {
            let text = v.as_str().ok_or_else(|| refusal("cluster.clock.at: a date such as `2026-12-18T14:30:00Z`, or 0"))?;
            WallTime::parse_rfc3339(text).map_err(|e| refusal(format!("cluster.clock.at: `{text}` is {e}")))
        }
    }
}

/// Reads a machine's `clock:`, whose place is under `machine`.
fn clock(v: &Y, machine: &str) -> Result<ClockDecl, Error> {
    let at = format!("{machine}.clock");
    let clock = part(Some(v), &at)?;
    let mut out = ClockDecl::default();
    for (k, v) in &clock {
        match yaml_text(k).as_str() {
            "drift" => out.drift = drift(v).ok_or_else(|| refusal(format!("{at}.drift: `{}` is no drift: write `40ppm`, or `[-100ppm, 100ppm]` for a range", yaml_text(v))))?,
            "wall" => wall(&part(Some(v), &format!("{at}.wall"))?, &format!("{at}.wall"), &mut out)?,
            k if k == "at" || CLOCK_KEYS.contains(&k) => {
                return Err(refusal(format!("{at}.{k}: one value holds for all machines: write it under `cluster.clock:`")));
            }
            k => return Err(refusal(format!("`{at}.{k}:` is not a key of a machine's clock; expected drift, wall"))),
        }
    }
    Ok(out)
}

fn drift(v: &Y) -> Option<Drift> {
    let one = |v: &Y| v.as_str()?.trim().strip_suffix("ppm")?.trim().parse::<f64>().ok().filter(|d| d.is_finite());
    match v {
        Y::Sequence(range) => match range.as_slice() {
            [least, most] => Some(Drift::between(one(least)?..=one(most)?)),
            _ => None,
        },
        v => one(v).map(Drift::ppm),
    }
}

/// Reads `wall: { offset: { ahead: 300ms }, steps: [ { at: 2s, back: 200ms } ] }`.
fn wall(wall: &Mapping, at: &str, out: &mut ClockDecl) -> Result<(), Error> {
    for (k, v) in wall {
        match yaml_text(k).as_str() {
            "offset" => out.offset = step(v, &format!("{at}.offset"), None)?.1,
            "steps" => {
                let steps = v.as_sequence().ok_or_else(|| refusal(format!("{at}.steps: a list, each `{{ at: 2s, back: 200ms }}`")))?;
                for (i, v) in steps.iter().enumerate() {
                    out.steps.push(step(v, &format!("{at}.steps[{i}]"), Some("at"))?);
                }
            }
            k => return Err(refusal(format!("`{at}.{k}:` is not a key of a machine's date; expected offset, steps"))),
        }
    }
    Ok(())
}

/// Reads one step of a date, and when it is made, which is under `when`.
fn step(v: &Y, at: &str, when: Option<&str>) -> Result<(Duration, WallStep), Error> {
    let shape = || {
        let time = when.map_or(String::new(), |k| format!("{k}: 2s, "));
        refusal(format!("{at}: `{{ {time}ahead: 1s }}` or `{{ {time}back: 200ms }}`"))
    };
    let Y::Mapping(m) = v else { return Err(shape()) };
    let read = |key: &str| -> Result<Duration, Error> {
        let text = m.get(key).and_then(Y::as_str).ok_or_else(shape)?;
        parse_duration(text).map_err(|e| refusal(format!("{at}.{key}: {e}")))
    };
    if m.len() != 1 + usize::from(when.is_some()) {
        return Err(shape());
    }
    let by = if m.contains_key("back") { WallStep::Back(read("back")?) } else { WallStep::Ahead(read("ahead")?) };
    Ok((when.map_or(Ok(Duration::ZERO), read)?, by))
}
