//! Rust text as Clojure strings and characters.

use crate::*;

impl<'a> FromClorus<'a> for &'a str {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        value.as_str().ok_or_else(|| Error::expected("a string", value))
    }
}

impl<'a> FromClorus<'a> for String {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        <&str>::from_clorus(value).map(str::to_string)
    }
}

impl IntoClorus for &str {
    fn into_clorus(self) -> Result<Owned, Error> {
        owned(unsafe { (api().string)(self.as_ptr(), self.len()) })
    }
}

impl IntoClorus for String {
    fn into_clorus(self) -> Result<Owned, Error> {
        self.as_str().into_clorus()
    }
}

impl IntoClorus for &String {
    fn into_clorus(self) -> Result<Owned, Error> {
        self.as_str().into_clorus()
    }
}

impl IntoClorus for std::borrow::Cow<'_, str> {
    fn into_clorus(self) -> Result<Owned, Error> {
        (&*self).into_clorus()
    }
}

/// A keyword, for Rust code that returns one: `Keyword("ok".into())`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Keyword(pub String);

impl IntoClorus for Keyword {
    fn into_clorus(self) -> Result<Owned, Error> {
        owned(unsafe { (api().keyword)(self.0.as_ptr(), self.0.len()) })
    }
}

impl<'a> FromClorus<'a> for Keyword {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        if value.kind() != Kind::Keyword {
            return Err(Error::expected("a keyword", value));
        }
        let mut len = 0;
        let name = unsafe { (api().name_of)(value.raw, &mut len) };
        let name = unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(name, len)) };
        Ok(Keyword(name.to_string()))
    }
}
