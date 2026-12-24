//! `Option` as nil-or-value and `Result` as a value or an exception.

use crate::*;

impl<'a, T: FromClorus<'a>> FromClorus<'a> for Option<T> {
    /// nil is None, as Clojure's nil is no value.
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        if value.is_nil() {
            Ok(None)
        } else {
            T::from_clorus(value).map(Some)
        }
    }
}

impl<T: IntoClorus> IntoClorus for Option<T> {
    fn into_clorus(self) -> Result<Owned, Error> {
        match self {
            Some(value) => value.into_clorus(),
            None => owned(unsafe { (api().nil)() }),
        }
    }
}

impl<T: IntoClorus, E: std::fmt::Display> IntoClorus for Result<T, E> {
    /// `Ok` is its value; `Err` is an exception thrown, saying the error.
    fn into_clorus(self) -> Result<Owned, Error> {
        match self {
            Ok(value) => value.into_clorus(),
            Err(e) => Err(Error::new(ErrorKind::Runtime, e.to_string())),
        }
    }
}
