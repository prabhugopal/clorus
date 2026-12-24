//! Clorus data where Rust takes or gives serde data: a bridge whose crates
//! use serde turns this on (the `serde` feature).
//!
//! - [`Data`] is a Clorus value, serialized as the data it is, and
//!   deserialized from any self-describing format (JSON, TOML...): where
//!   Rust takes `T: Serialize` (`serde_json::to_string`), or gives a `T:
//!   Deserialize` it lets the caller choose (`serde_json::from_str`).
//! - [`read`] makes a Rust type that is `Deserialize` (a `Person` struct)
//!   from Clorus data: a map for a struct, as Clojure code writes a record.
//!
//! The mapping is the one Clojure's JSON libraries use. `nil` is serde's
//! none, a keyword or symbol is its name (`:active` is `"active"`), vectors,
//! lists, sets and seqs are sequences, maps are maps. Read back, a map's
//! keys are what the format says (a JSON object's are strings), as
//! `clojure.data.json` reads them; `keywordize-keys` makes them keywords.
//! A struct's fields are read from keyword or string keys alike.

use crate::{api, integer_text, long_of, Arg, Error, ErrorKind, FromArg, FromClorus, IntoClorus, Kind, Owned, RawValue, Value};
use serde::de::{self, DeserializeOwned, IntoDeserializer, Visitor};
use serde::ser::{self, SerializeMap, SerializeSeq};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// A Clorus value, as serde data.
#[derive(Clone)]
pub struct Data(pub Owned);

impl IntoClorus for Data {
    fn into_clorus(self) -> Result<Owned, Error> {
        Ok(self.0)
    }
}

impl<'a> FromClorus<'a> for Data {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        Ok(Data(value.to_owned()))
    }
}

impl<'b> FromArg<'b> for Data {
    fn from_arg(arg: &'b Arg) -> Result<Self, Error> {
        Data::from_clorus(arg.value())
    }
}

impl fmt::Debug for Data {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.borrow().describe())
    }
}

/// A `T` made from the argument's Clorus data, for a parameter taking a
/// type that is `Deserialize`.
pub fn read<T: DeserializeOwned>(arg: &Arg) -> Result<T, Error> {
    T::deserialize(Reading(arg.value())).map_err(|e| arg.named(Error::new(ErrorKind::Cast, e.0)))
}

/// What a call returning a type its caller chooses (`from_str::<T>`) is
/// settled as: Clorus data, which `settled` fixes, whatever shape the
/// value has around it.
pub trait Settled {}
impl Settled for Data {}
impl<E> Settled for Result<Data, E> {}
impl Settled for Option<Data> {}

/// `value`, its type fixed to one of the shapes [`Settled`] names: `rustc`
/// infers the type a caller chooses from the one shape that fits.
pub fn settled<T: Settled>(value: T) -> T {
    value
}

// --- Serializing --------------------------------------------------------------

impl Serialize for Data {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize(self.0.borrow(), serializer)
    }
}

/// A value an item or entry of a collection borrows, as serde data.
struct Borrowed<'a>(Value<'a>);

impl Serialize for Borrowed<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize(self.0, serializer)
    }
}

/// What an error says, for a format's own error.
fn said(error: Error) -> String {
    match error {
        Error::New { message, .. } | Error::Returned { message, .. } => message,
        Error::Raised(exception) => exception.borrow().describe(),
    }
}

/// A collection's items, realized (a lazy seq raising is an error).
fn items(value: Value<'_>) -> Result<Vec<Owned>, Error> {
    let mut items = Vec::new();
    value.each_item(|item| {
        items.push(item.to_owned());
        Ok(())
    })?;
    Ok(items)
}

/// A map's entries.
fn entries(value: Value<'_>) -> Result<Vec<(Owned, Owned)>, Error> {
    let mut entries = Vec::new();
    value.each_entry(|key, val| {
        entries.push((key.to_owned(), val.to_owned()));
        Ok(())
    })?;
    Ok(entries)
}

/// A keyword's or symbol's name, with its namespace (`ns/name`).
fn name(value: Value<'_>) -> &str {
    let mut len = 0;
    let name = unsafe { (api().name_of)(value.raw(), &mut len) };
    unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(name, len)) }
}

fn double(value: Value<'_>) -> Option<f64> {
    let mut d = 0.0;
    unsafe { (api().double_of)(value.raw(), &mut d) }.then_some(d)
}

fn serialize<S: Serializer>(value: Value<'_>, serializer: S) -> Result<S::Ok, S::Error> {
    let fail = |error: Error| <S::Error as ser::Error>::custom(said(error));
    match value.kind() {
        Kind::Nil => serializer.serialize_none(),
        Kind::Bool => serializer.serialize_bool(bool::from_clorus(value).map_err(fail)?),
        Kind::Long => serializer.serialize_i64(long_of(value).expect("a long")),
        Kind::Double => serializer.serialize_f64(double(value).expect("a double")),
        Kind::String => serializer.serialize_str(value.as_str().expect("a string")),
        Kind::Char => serializer.serialize_char(char::from_clorus(value).map_err(fail)?),
        Kind::Keyword | Kind::Symbol => serializer.serialize_str(name(value)),
        // A BigInt as the integer it is, when the format takes one so
        // large; a Ratio or BigDecimal as a double, as JSON writes one.
        Kind::OtherNumber => match integer_text(value) {
            Some(text) => match (text.parse::<i128>(), text.parse::<u128>()) {
                (Ok(n), _) => serializer.serialize_i128(n),
                (_, Ok(n)) => serializer.serialize_u128(n),
                _ => Err(<S::Error as ser::Error>::custom(format!("{text} is too large to serialize"))),
            },
            None => serializer.serialize_f64(double(value).expect("a number")),
        },
        Kind::Vector | Kind::Seq | Kind::Set => {
            let items = items(value).map_err(fail)?;
            let mut seq = serializer.serialize_seq(Some(items.len()))?;
            for item in &items {
                seq.serialize_element(&Borrowed(item.borrow()))?;
            }
            seq.end()
        }
        Kind::Map => {
            let entries = entries(value).map_err(fail)?;
            let mut map = serializer.serialize_map(Some(entries.len()))?;
            for (key, val) in &entries {
                map.serialize_entry(&Borrowed(key.borrow()), &Borrowed(val.borrow()))?;
            }
            map.end()
        }
        _ => Err(<S::Error as ser::Error>::custom(format!("{} is not data serde can write", value.describe()))),
    }
}

// --- Deserializing into Clorus data -----------------------------------------------

impl<'de> Deserialize<'de> for Data {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Data, D::Error> {
        deserializer.deserialize_any(Making).map(Data)
    }
}

/// Makes the Clorus value of whatever a format holds.
struct Making;

fn made<E>(raw: RawValue) -> Result<Owned, E> {
    Ok(unsafe { Owned::from_raw(raw) })
}

fn converted<T: IntoClorus, E: de::Error>(value: T) -> Result<Owned, E> {
    value.into_clorus().map_err(|e| E::custom(said(e)))
}

impl<'de> Visitor<'de> for Making {
    type Value = Owned;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("data Clorus can hold")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Owned, E> {
        made(unsafe { (api().boolean)(v) })
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Owned, E> {
        made(unsafe { (api().long)(v) })
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Owned, E> {
        converted(v)
    }
    fn visit_i128<E: de::Error>(self, v: i128) -> Result<Owned, E> {
        converted(v)
    }
    fn visit_u128<E: de::Error>(self, v: u128) -> Result<Owned, E> {
        converted(v)
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Owned, E> {
        made(unsafe { (api().double)(v) })
    }
    fn visit_char<E: de::Error>(self, v: char) -> Result<Owned, E> {
        made(unsafe { (api().character)(v as u32) })
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<Owned, E> {
        made(unsafe { (api().string)(v.as_ptr(), v.len()) })
    }
    /// Bytes, as a vector of their values.
    fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Owned, E> {
        converted(v.iter().map(|b| *b as i64).collect::<Vec<_>>())
    }
    fn visit_none<E: de::Error>(self) -> Result<Owned, E> {
        made(unsafe { (api().nil)() })
    }
    fn visit_unit<E: de::Error>(self) -> Result<Owned, E> {
        made(unsafe { (api().nil)() })
    }
    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Owned, D::Error> {
        deserializer.deserialize_any(Making)
    }
    fn visit_newtype_struct<D: Deserializer<'de>>(self, deserializer: D) -> Result<Owned, D::Error> {
        deserializer.deserialize_any(Making)
    }
    fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Owned, A::Error> {
        let mut items = Vec::new();
        while let Some(Data(item)) = seq.next_element::<Data>()? {
            items.push(item.into_raw());
        }
        made(unsafe { (api().vector)(items.as_ptr(), items.len()) })
    }
    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Owned, A::Error> {
        let (mut keys, mut vals) = (Vec::new(), Vec::new());
        while let Some((Data(key), Data(val))) = map.next_entry::<Data, Data>()? {
            keys.push(key.into_raw());
            vals.push(val.into_raw());
        }
        made(unsafe { (api().map)(keys.as_ptr(), vals.as_ptr(), keys.len()) })
    }
}

// --- Deserializing Rust types from Clorus data ------------------------------------

/// Why Clorus data does not make the Rust type wanted.
#[derive(Debug)]
pub struct Unreadable(String);

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unreadable {}

impl de::Error for Unreadable {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Unreadable(message.to_string())
    }
}

/// Clorus data, read as a format: what a `Deserialize` type is made from.
struct Reading<'a>(Value<'a>);

impl<'de> Deserializer<'de> for Reading<'_> {
    type Error = Unreadable;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unreadable> {
        let value = self.0;
        let fail = |error: Error| Unreadable(said(error));
        match value.kind() {
            Kind::Nil => visitor.visit_unit(),
            Kind::Bool => visitor.visit_bool(bool::from_clorus(value).map_err(fail)?),
            Kind::Long => visitor.visit_i64(long_of(value).expect("a long")),
            Kind::Double => visitor.visit_f64(double(value).expect("a double")),
            Kind::String => visitor.visit_str(value.as_str().expect("a string")),
            Kind::Char => visitor.visit_char(char::from_clorus(value).map_err(fail)?),
            Kind::Keyword | Kind::Symbol => visitor.visit_str(name(value)),
            Kind::OtherNumber => match integer_text(value) {
                Some(text) => match (text.parse::<i128>(), text.parse::<u128>()) {
                    (Ok(n), _) => visitor.visit_i128(n),
                    (_, Ok(n)) => visitor.visit_u128(n),
                    _ => Err(Unreadable(format!("{text} is too large for any Rust integer"))),
                },
                None => visitor.visit_f64(double(value).expect("a number")),
            },
            Kind::Vector | Kind::Seq | Kind::Set => {
                visitor.visit_seq(Items(items(value).map_err(fail)?.into_iter()))
            }
            Kind::Map => visitor.visit_map(Entries { entries: entries(value).map_err(fail)?.into_iter(), value: None }),
            _ => Err(Unreadable(format!("{} is not data a Rust type can be read from", value.describe()))),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unreadable> {
        if self.0.is_nil() {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _name: &'static str, visitor: V) -> Result<V::Value, Unreadable> {
        visitor.visit_newtype_struct(self)
    }

    /// An enum: a unit variant from its name (a keyword or string, `:red`),
    /// another from a map of one entry, its name and its content (`{:rgb
    /// [1 2 3]}`), as serde writes one.
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Unreadable> {
        let value = self.0;
        match value.kind() {
            Kind::Keyword | Kind::Symbol => visitor.visit_enum(name(value).into_deserializer()),
            Kind::String => visitor.visit_enum(value.as_str().expect("a string").into_deserializer()),
            Kind::Map => {
                let mut entries = entries(value).map_err(|e| Unreadable(said(e)))?;
                if entries.len() != 1 {
                    return Err(Unreadable(format!("an enum's variant is a map of one entry, not {}", value.describe())));
                }
                let (variant, content) = entries.pop().expect("one entry");
                visitor.visit_enum(Variant { variant, content })
            }
            _ => Err(Unreadable(format!("an enum's variant is a keyword, or a map of one entry, not {}", value.describe()))),
        }
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf unit
        unit_struct seq tuple tuple_struct map struct identifier ignored_any
    }
}

/// A collection's items, read in turn.
struct Items(std::vec::IntoIter<Owned>);

impl<'de> de::SeqAccess<'de> for Items {
    type Error = Unreadable;

    fn next_element_seed<T: de::DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>, Unreadable> {
        self.0.next().map(|item| seed.deserialize(Reading(item.borrow()))).transpose()
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.0.len())
    }
}

/// A map's entries, read in turn: the value of the key last read waits.
struct Entries {
    entries: std::vec::IntoIter<(Owned, Owned)>,
    value: Option<Owned>,
}

impl<'de> de::MapAccess<'de> for Entries {
    type Error = Unreadable;

    fn next_key_seed<K: de::DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, Unreadable> {
        let Some((key, value)) = self.entries.next() else { return Ok(None) };
        self.value = Some(value);
        seed.deserialize(Reading(key.borrow())).map(Some)
    }

    fn next_value_seed<V: de::DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Unreadable> {
        let value = self.value.take().expect("a key was read");
        seed.deserialize(Reading(value.borrow()))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.entries.len())
    }
}

/// An enum's variant written as a map of one entry.
struct Variant {
    variant: Owned,
    content: Owned,
}

impl<'de> de::EnumAccess<'de> for Variant {
    type Error = Unreadable;
    type Variant = Content;

    fn variant_seed<V: de::DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Content), Unreadable> {
        let variant = seed.deserialize(Reading(self.variant.borrow()))?;
        Ok((variant, Content(self.content)))
    }
}

/// A variant's content.
struct Content(Owned);

impl<'de> de::VariantAccess<'de> for Content {
    type Error = Unreadable;

    fn unit_variant(self) -> Result<(), Unreadable> {
        Ok(())
    }

    fn newtype_variant_seed<T: de::DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, Unreadable> {
        seed.deserialize(Reading(self.0.borrow()))
    }

    fn tuple_variant<V: Visitor<'de>>(self, _len: usize, visitor: V) -> Result<V::Value, Unreadable> {
        Reading(self.0.borrow()).deserialize_any(visitor)
    }

    fn struct_variant<V: Visitor<'de>>(self, _fields: &'static [&'static str], visitor: V) -> Result<V::Value, Unreadable> {
        Reading(self.0.borrow()).deserialize_any(visitor)
    }
}
