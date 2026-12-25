//! A project's Rust dependency, as `Clorus.toml` declares it.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// A Rust dependency: a Cargo dependency spec, as `Cargo.toml` writes one
/// (`"1.0"`, or a table with `version`, `path`, `git`, `branch`, `tag`,
/// `rev`, `features`, `default-features`, `package`...), passed to Cargo as
/// it is. Clorus adds one key of its own, `interface`: the crate's `.clri`
/// contract, what a program may call of it (a path), `true` for
/// `interfaces/<name>.clri`, or `false` for none; Cargo never sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct RustDependency {
    spec: toml::Value,
}

#[derive(Debug, Clone)]
pub enum InterfaceSpec {
    Path(String),
    Auto,
    Disabled,
}

impl<'de> Deserialize<'de> for RustDependency {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let spec = toml::Value::deserialize(deserializer)?;
        Self::from_spec(spec).map_err(serde::de::Error::custom)
    }
}

impl Serialize for RustDependency {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.spec.serialize(serializer)
    }
}

impl RustDependency {
    /// The dependency `spec` declares: a version string, or a table.
    pub fn from_spec(spec: toml::Value) -> Result<Self, String> {
        match &spec {
            toml::Value::String(_) => {}
            toml::Value::Table(table) => match table.get("interface") {
                None | Some(toml::Value::Boolean(_)) | Some(toml::Value::String(_)) => {}
                Some(other) => {
                    return Err(format!(
                        "`interface` is a .clri path, true or false, not {}",
                        other.type_str()
                    ))
                }
            },
            other => {
                return Err(format!(
                    "a Rust dependency is a version string or a table, as in Cargo.toml, not {}",
                    other.type_str()
                ))
            }
        }
        Ok(Self { spec })
    }

    fn table(&self) -> Option<&toml::Table> {
        self.spec.as_table()
    }

    fn string_key(&self, key: &str) -> Option<&str> {
        self.table()?.get(key)?.as_str()
    }

    pub fn get_path(&self) -> Option<&str> {
        self.string_key("path")
    }

    pub fn get_version(&self) -> Option<&str> {
        match &self.spec {
            toml::Value::String(version) => Some(version),
            _ => self.string_key("version"),
        }
    }

    pub fn get_git(&self) -> Option<&str> {
        self.string_key("git")
    }

    /// The `.clri` interface it names, or `true` asks for; `false` or no
    /// `interface` key means none.
    pub fn get_interface(&self) -> Option<InterfaceSpec> {
        match self.table()?.get("interface")? {
            toml::Value::Boolean(true) => Some(InterfaceSpec::Auto),
            toml::Value::String(path) => Some(InterfaceSpec::Path(path.clone())),
            _ => None,
        }
    }

    /// The spec as Cargo takes it: without Clorus's own `interface` key.
    pub fn cargo_spec(&self) -> toml::Value {
        match &self.spec {
            toml::Value::Table(table) => {
                let mut table = table.clone();
                table.remove("interface");
                toml::Value::Table(table)
            }
            other => other.clone(),
        }
    }

    /// The spec with its `path` and `interface` path read from `base`, for
    /// a dependency declared by a project in another directory.
    pub fn rebased(&self, base: &Path) -> Self {
        let mut spec = self.spec.clone();
        if let toml::Value::Table(table) = &mut spec {
            for key in ["path", "interface"] {
                if let Some(toml::Value::String(path)) = table.get_mut(key) {
                    *path = base.join(&*path).to_string_lossy().into_owned();
                }
            }
        }
        Self { spec }
    }
}
