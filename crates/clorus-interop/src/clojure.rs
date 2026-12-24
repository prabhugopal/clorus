/// Each of Clojure's functions on Rust values: the name the runtime
/// looks it up by (no Rust method can be called by it), how many
/// arguments it takes beside the value, and the Rust method it calls.
pub const FUNCTIONS: &[(&str, usize, &str)] = &[
    (ADD, 1, "clorus_add"),
    (SUB, 1, "clorus_sub"),
    (MUL, 1, "clorus_mul"),
    (DIV, 1, "clorus_div"),
    (NEGATE, 0, "clorus_neg"),
    (NEXT, 0, "clorus_next"),
    (ITEMS, 0, "clorus_iter"),
    (MOVE_ITEMS, 0, "clorus_iter"),
    (COUNT, 0, "len"),
    (GET, 1, "get"),
    (DATAFY, 0, "clorus_datafy"),
];

/// The functions whose results are always Clorus data (an integer, a
/// map), never a Rust value a method could be called on.
pub const GIVING_DATA: &[&str] = &[COUNT, DATAFY];

pub const ADD: &str = "clojure.core/+";
pub const SUB: &str = "clojure.core/-";
pub const MUL: &str = "clojure.core/*";
pub const DIV: &str = "clojure.core//";
/// `(- x)`.
pub const NEGATE: &str = "clojure.core/negate";
/// One step of `seq` over an iterator.
pub const NEXT: &str = "clojure.core/next-item";
/// The iterator `seq` walks over a collection: of a copy of it.
pub const ITEMS: &str = "clojure.core/items";
/// An iterator that cannot be copied, moved into the seq that walks it
/// (the first time `seq` is called on it; the value keeps that seq).
pub const MOVE_ITEMS: &str = "clojure.core/move-items";
pub const COUNT: &str = "clojure.core/count";
pub const GET: &str = "clojure.core/get";
/// A value as Clorus data, for a type that is `Serialize` (see
/// [`crate::data`]).
pub const DATAFY: &str = "clojure.datafy/datafy";

/// One step of an iterator: an item, or the end.
pub enum Step<T> {
    Item(T),
    End,
}

macro_rules! operator {
    ($trait_:ident, $method:ident, $std:ident, $op:ident) => {
        /// The operator, as Clojure's function of the same name calls it.
        pub trait $trait_<R> {
            type Output;
            fn $method(self, r: R) -> Self::Output;
        }
        impl<T: std::ops::$std<R>, R> $trait_<R> for T {
            type Output = <T as std::ops::$std<R>>::Output;
            fn $method(self, r: R) -> Self::Output {
                std::ops::$std::$op(self, r)
            }
        }
    };
}

operator!(ClorusAdd, clorus_add, Add, add);
operator!(ClorusSub, clorus_sub, Sub, sub);
operator!(ClorusMul, clorus_mul, Mul, mul);
operator!(ClorusDiv, clorus_div, Div, div);

/// `(- x)`: `Neg`.
pub trait ClorusNeg {
    type Output;
    fn clorus_neg(self) -> Self::Output;
}
impl<T: std::ops::Neg> ClorusNeg for T {
    type Output = T::Output;
    fn clorus_neg(self) -> T::Output {
        -self
    }
}

/// The next item of an iterator, as `seq` walks one.
pub trait ClorusNext {
    type Item;
    fn clorus_next(&mut self) -> Step<Self::Item>;
}
impl<T: Iterator> ClorusNext for T {
    type Item = T::Item;
    fn clorus_next(&mut self) -> Step<T::Item> {
        match self.next() {
            Some(item) => Step::Item(item),
            None => Step::End,
        }
    }
}

/// A value as Clorus data, as `clojure.datafy/datafy` gives it: for a
/// type that is `Serialize`, when the bridge's crates use serde.
#[cfg(feature = "serde")]
pub trait ClorusDatafy {
    fn clorus_datafy(&self) -> Result<crate::data::Data, crate::data::Unmade>;
}
#[cfg(feature = "serde")]
impl<T: serde::Serialize + ?Sized> ClorusDatafy for T {
    fn clorus_datafy(&self) -> Result<crate::data::Data, crate::data::Unmade> {
        crate::data::datafy(self)
    }
}

/// An iterator over a collection's items, as `seq` walks one: of a copy
/// of it, as Clojure's `seq` leaves its collection as it was.
pub trait ClorusIter {
    type IntoIter;
    fn clorus_iter(self) -> Self::IntoIter;
}
impl<T: IntoIterator> ClorusIter for T {
    type IntoIter = T::IntoIter;
    fn clorus_iter(self) -> T::IntoIter {
        self.into_iter()
    }
}
