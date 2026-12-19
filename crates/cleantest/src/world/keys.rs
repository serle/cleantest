//! The `world:` key read as the world's declarations: each part's keys type-checked at load,
//! with the key an error is about in front, and `world.env`'s values as written.

use core::fmt;
use std::collections::BTreeMap;

use cleantest_contract::__private::WorldDecl;
use serde::{Deserialize, Deserializer, de, de::Visitor};
use serde_yaml_ng::{Mapping, Value as Y};

use crate::error::Error;

/// `world:` read as its parts' declarations.
pub(crate) fn world_decl(w: &Mapping) -> Result<WorldDecl, Error> {
    serde_yaml_ng::from_value(Y::Mapping(w.clone())).map_err(|e| Error::World(format!("world.{}", at_key(w, &e.to_string()))))
}

/// A `world:` error with the key it is about in front (`random.seed: invalid type: …`): serde
/// names a key it does not know, but not the key whose value it could not read. The key is
/// found by reading each part alone, then each key of that part alone, for the same error.
fn at_key(w: &Mapping, e: &str) -> String {
    let alone = |m: Mapping| serde_yaml_ng::from_value::<WorldDecl>(Y::Mapping(m)).err().is_some_and(|x| x.to_string() == e);
    for (k, v) in w {
        let Some(k) = k.as_str() else { continue };
        if !alone(Mapping::from_iter([(Y::from(k), v.clone())])) {
            continue;
        }
        if let Y::Mapping(inner) = v {
            for (k2, v2) in inner {
                let one = Mapping::from_iter([(k2.clone(), v2.clone())]);
                if let Some(k2) = k2.as_str()
                    && alone(Mapping::from_iter([(Y::from(k), Y::Mapping(one))]))
                {
                    return format!("{k}.{k2}: {e}");
                }
            }
        }
        return format!("{k}: {e}");
    }
    e.to_owned()
}

/// `world.env`'s values as the scenario writes them: YAML would read `1.10` as the number 1.1
/// and `0x1F` as 31, but an environment holds text, so each number or boolean becomes its
/// source text (`1.10`, `0x1F`, `1e3`, `true`). A value that is not a scalar is an error naming
/// its key.
pub(crate) fn env_as_written(text: &str, doc: &mut Mapping) -> Result<(), Error> {
    let Some(Y::Mapping(env)) = doc.get_mut("world").and_then(|w| w.get_mut("env")) else {
        return Ok(());
    };
    for (k, v) in env.iter() {
        let kind = match v {
            Y::Null => "null",
            Y::Sequence(_) => "a list",
            Y::Mapping(_) => "a map",
            _ => continue,
        };
        let k = k.as_str().unwrap_or_default();
        return Err(Error::World(format!(
            "world.env.{k}: a variable's value is text, a number or a boolean (as written, it reaches the SUT as text); got {kind}"
        )));
    }
    if !env.values().any(|v| matches!(v, Y::Number(_) | Y::Bool(_))) {
        return Ok(());
    }
    #[derive(Deserialize)]
    struct Doc {
        world: World,
    }
    #[derive(Deserialize)]
    struct World {
        env: BTreeMap<String, Written>,
    }
    let raw: Doc = serde_yaml_ng::from_str(text).map_err(|e| format!("world.env: {e}")).map_err(Error::World)?;
    written_into(env, &raw.world.env);
    Ok(())
}

/// Puts the source text of each number and boolean of `env` in its place.
pub(crate) fn written_into(env: &mut Mapping, raw: &BTreeMap<String, Written>) {
    for (k, v) in env.iter_mut() {
        if matches!(v, Y::Number(_) | Y::Bool(_))
            && let Some(w) = k.as_str().and_then(|k| raw.get(k))
        {
            *v = Y::String(w.0.clone());
        }
    }
}

/// A scalar's source text: what YAML wrote, before it is read as a number or a boolean.
pub(crate) struct Written(String);
impl<'de> Deserialize<'de> for Written {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Scalar;
        impl Visitor<'_> for Scalar {
            type Value = Written;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a scalar")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Written, E> {
                Ok(Written(v.to_owned()))
            }
        }
        d.deserialize_str(Scalar)
    }
}
