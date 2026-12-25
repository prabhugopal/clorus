//! Types a Clorus program gives as data: Clojure's kebab-case keys, as
//! serde renames them.
use serde::{de::DeserializeOwned, Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub struct Person {
    pub name: String,
    pub age: u32,
    #[serde(default)]
    pub tags: Vec<String>,
    pub role: Role,
    pub nick_name: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    Admin,
    Guest,
    Custom(String),
}

/// A struct by value, from a map.
pub fn greet(p: Person) -> String {
    let nick = p.nick_name.map(|n| format!(" aka {n}")).unwrap_or_default();
    format!("{} ({}){nick} is {:?} with {} tags", p.name, p.age, p.role, p.tags.len())
}

/// Structs in a collection.
pub fn oldest(people: Vec<Person>) -> String {
    people.into_iter().max_by_key(|p| p.age).map(|p| p.name).unwrap_or_default()
}

/// Any data, as `T: Serialize`.
pub fn describe<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap()
}

/// A type its caller chooses, as `T: Deserialize`.
pub fn parse<T: DeserializeOwned>(text: &str) -> Result<T, String> {
    serde_json::from_str(text).map_err(|e| e.to_string())
}

/// A struct back, as a Rust value: `clojure.datafy/datafy` makes it data.
pub fn person(name: &str, age: u32) -> Person {
    Person { name: name.to_string(), age, tags: vec!["new".to_string()], role: Role::Custom("ops".to_string()), nick_name: None }
}

/// Data of every shape: nested structs, a map, a tuple, variants.
#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "kebab-case")]
pub struct Team {
    pub name: String,
    pub lead: Person,
    pub sizes: std::collections::BTreeMap<String, u32>,
    pub corner: (i32, i32),
    pub kind: Kind,
    pub roles: Vec<Role>,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Remote { zone: String },
}

pub fn team() -> Team {
    Team {
        name: "core".to_string(),
        lead: person("Di", 30),
        sizes: [("a".to_string(), 1), ("b".to_string(), 2)].into_iter().collect(),
        corner: (-1, 2),
        kind: Kind::Remote { zone: "utc".to_string() },
        roles: vec![Role::Admin, Role::Guest],
    }
}

/// A type that is not `Serialize`: `datafy` leaves it as it is.
#[derive(Debug, Clone)]
pub struct Secret(pub u32);

pub fn secret() -> Secret {
    Secret(7)
}
