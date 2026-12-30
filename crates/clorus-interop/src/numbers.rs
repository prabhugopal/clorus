//! Rust numbers as Clojure numbers.

use crate::*;

pub(crate) fn long_of(value: Value<'_>) -> Option<i64> {
    let mut n = 0;
    unsafe { (api().long_of)(value.raw, &mut n) }.then_some(n)
}

/// An integer value's digits: for one too large for a long.
pub(crate) fn integer_text(value: Value<'_>) -> Option<String> {
    let text = unsafe { Owned::from_raw((api().integer_text_of)(value.raw)) };
    text.borrow().as_str().map(str::to_string)
}

macro_rules! integers {
    ($($t:ty),*) => {$(
        impl<'a> FromClorus<'a> for $t {
            fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
                let what = concat!("an integer (", stringify!($t), ")");
                let fits = |text: String| -> Result<$t, Error> {
                    text.parse::<$t>().map_err(|_| Error::new(
                        ErrorKind::IllegalArgument,
                        format!("{text} does not fit in {}", stringify!($t)),
                    ))
                };
                match long_of(value) {
                    Some(n) => <$t>::try_from(n).map_err(|_| Error::new(
                        ErrorKind::IllegalArgument,
                        format!("{n} does not fit in {}", stringify!($t)),
                    )),
                    None => fits(integer_text(value).ok_or_else(|| Error::expected(what, value))?),
                }
            }

            fn array_layout() -> Option<crate::collections::ArrayLayout> {
                crate::collections::array_layout_of::<$t>()
            }
        }
        impl IntoClorus for $t {
            /// A long, or a BigInt when it does not fit in one, as Clojure
            /// reads an integer literal.
            fn into_clorus(self) -> Result<Owned, Error> {
                match i64::try_from(self) {
                    Ok(n) => owned(unsafe { (api().long)(n) }),
                    Err(_) => {
                        let text = self.to_string();
                        owned(unsafe { (api().integer)(text.as_ptr(), text.len()) })
                    }
                }
            }
        }
    )*};
}
integers!(i8, i16, i32, i64, isize, u16, u32, u64, usize, i128, u128);

/// A byte: as the integers are, but that a byte array's item keeps its
/// bits (see [`FromClorus::from_byte`]).
impl<'a> FromClorus<'a> for u8 {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        match long_of(value) {
            Some(n) => u8::try_from(n).map_err(|_| Error::new(ErrorKind::IllegalArgument, format!("{n} does not fit in u8"))),
            None => match integer_text(value) {
                Some(text) => Err(Error::new(ErrorKind::IllegalArgument, format!("{text} does not fit in u8"))),
                None => Err(Error::expected("an integer (u8)", value)),
            },
        }
    }

    fn from_byte(byte: i8) -> Result<Self, Error> {
        Ok(byte as u8)
    }

    fn array_layout() -> Option<crate::collections::ArrayLayout> {
        crate::collections::array_layout_of::<u8>()
    }
}

impl IntoClorus for u8 {
    fn into_clorus(self) -> Result<Owned, Error> {
        owned(unsafe { (api().long)(self as i64) })
    }
}

macro_rules! floats {
    ($($t:ty),*) => {$(
        impl<'a> FromClorus<'a> for $t {
            fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
                let mut d = 0.0;
                if unsafe { (api().double_of)(value.raw, &mut d) } {
                    Ok(d as $t)
                } else {
                    Err(Error::expected("a number", value))
                }
            }

            fn array_layout() -> Option<crate::collections::ArrayLayout> {
                crate::collections::array_layout_of::<$t>()
            }
        }
        impl IntoClorus for $t {
            fn into_clorus(self) -> Result<Owned, Error> {
                owned(unsafe { (api().double)(self as f64) })
            }
        }
    )*};
}
floats!(f32, f64);

impl<'a> FromClorus<'a> for bool {
    /// Clojure's truth: nil and false are false, anything else true.
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        Ok(unsafe { (api().truthy)(value.raw) })
    }

    fn array_layout() -> Option<crate::collections::ArrayLayout> {
        crate::collections::array_layout_of::<bool>()
    }
}

impl IntoClorus for bool {
    fn into_clorus(self) -> Result<Owned, Error> {
        owned(unsafe { (api().boolean)(self) })
    }
}

impl<'a> FromClorus<'a> for char {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        let mut c = 0;
        if unsafe { (api().char_of)(value.raw, &mut c) } {
            char::from_u32(c).ok_or_else(|| Error::expected("a char", value))
        } else {
            Err(Error::expected("a char", value))
        }
    }

    fn array_layout() -> Option<crate::collections::ArrayLayout> {
        crate::collections::array_layout_of::<char>()
    }
}

impl IntoClorus for char {
    fn into_clorus(self) -> Result<Owned, Error> {
        owned(unsafe { (api().character)(self as u32) })
    }
}

impl IntoClorus for () {
    fn into_clorus(self) -> Result<Owned, Error> {
        owned(unsafe { (api().nil)() })
    }
}
