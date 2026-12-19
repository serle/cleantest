//! `SimEnv`: the environment a test declares, and nothing else.

use core::fmt;
use std::{borrow::ToOwned, collections::BTreeMap, ffi::OsString, format, string::String, vec::Vec};

use serde::{Deserialize, Deserializer, de};
use worldports::Env;

use super::{Journal, alloc_depth::WorldCall};

/// A test's environment variables: the map under `world: env:`, nothing from the process.
/// Reads are journaled (`env.var DESK_REGION "us-east"`).
#[derive(Clone, Debug)]
pub struct SimEnv {
    vars: BTreeMap<String, String>,
    journal: Journal,
}
impl SimEnv {
    pub(crate) fn new(decl: EnvDecl, journal: Journal) -> Self {
        Self { vars: decl.0, journal }
    }
    /// The same declared variables, read by the process whose handle of the record is `journal`.
    pub(crate) fn of_process(&self, journal: Journal) -> Self {
        Self { vars: self.vars.clone(), journal }
    }
    /// The declared variables, unjournaled: what a child's real environment starts from.
    pub(crate) fn declared(&self) -> Vec<(String, String)> {
        self.vars.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }
}

/// `world: env:`: each variable's value as the environment holds it, text. A number or a
/// boolean is written as YAML writes it (`PORT: 8080` is `"8080"`), as a shell would.
#[derive(Debug, Default)]
pub(crate) struct EnvDecl(BTreeMap<String, String>);

impl<'de> Deserialize<'de> for EnvDecl {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Text(String);
        impl<'de> Deserialize<'de> for Text {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl de::Visitor<'_> for V {
                    type Value = Text;
                    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                        f.write_str("a variable's value: text, a number or a boolean")
                    }
                    fn visit_str<E: de::Error>(self, v: &str) -> Result<Text, E> {
                        Ok(Text(v.to_owned()))
                    }
                    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Text, E> {
                        Ok(Text(format!("{v}")))
                    }
                    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Text, E> {
                        Ok(Text(format!("{v}")))
                    }
                    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Text, E> {
                        Ok(Text(format!("{v}")))
                    }
                    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Text, E> {
                        Ok(Text(format!("{v}")))
                    }
                }
                d.deserialize_any(V)
            }
        }
        let m = BTreeMap::<String, Text>::deserialize(d)?;
        Ok(Self(m.into_iter().map(|(k, v)| (k, v.0)).collect()))
    }
}

impl Env for SimEnv {
    fn args_os(&self) -> Vec<OsString> {
        // A test world's program was started with no arguments of its own.
        Vec::new()
    }
    fn var(&self, key: &str) -> Option<String> {
        let _world = WorldCall::enter();
        let v = self.vars.get(key).cloned();
        self.journal
            .record_text("env", "var", format!("{key} {}", v.as_ref().map_or_else(|| "unset".to_owned(), |v| format!("{v:?}"))));
        v
    }
    fn var_os(&self, key: &str) -> Option<OsString> {
        let _world = WorldCall::enter();
        self.var(key).map(OsString::from)
    }
    fn vars(&self) -> Vec<(OsString, OsString)> {
        let _world = WorldCall::enter();
        self.journal.record_text("env", "vars", String::new());
        self.vars.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))).collect()
    }
}
