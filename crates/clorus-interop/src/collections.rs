//! Rust collections as Clojure's: vectors, maps, sets, tuples.

use crate::*;

/// A Rust type laid out as the elements of one kind of Java primitive
/// array: what a `&mut [T]` parameter is lent from such an array.
///
/// # Safety
/// `T` is laid out as `ELEMENT`'s elements are (see [`ArrayElement`]).
pub unsafe trait ArrayItem: Copy + 'static {
    const ELEMENT: ArrayElement;
    /// How an error names the array: `a byte array`.
    const ARRAY: &'static str;
}

/// A primitive array's element type, as a type laid out as its elements
/// names it (see `FromClorus::array_layout`): made only here, so no other
/// type can claim a layout it does not have.
#[doc(hidden)]
pub struct ArrayLayout(pub(crate) ArrayElement);

/// The layout of `T`, when it is one of the array items.
pub(crate) fn array_layout_of<T: 'static>() -> Option<ArrayLayout> {
    use std::any::TypeId;
    let of = TypeId::of::<T>();
    let element = |id: TypeId, element: ArrayElement| (of == id).then_some(element);
    element(TypeId::of::<bool>(), bool::ELEMENT)
        .or_else(|| element(TypeId::of::<i8>(), i8::ELEMENT))
        .or_else(|| element(TypeId::of::<u8>(), u8::ELEMENT))
        .or_else(|| element(TypeId::of::<char>(), char::ELEMENT))
        .or_else(|| element(TypeId::of::<i16>(), i16::ELEMENT))
        .or_else(|| element(TypeId::of::<i32>(), i32::ELEMENT))
        .or_else(|| element(TypeId::of::<i64>(), i64::ELEMENT))
        .or_else(|| element(TypeId::of::<f32>(), f32::ELEMENT))
        .or_else(|| element(TypeId::of::<f64>(), f64::ELEMENT))
        .map(ArrayLayout)
}

macro_rules! array_items {
    ($($t:ty => $element:ident $array:literal),*) => {$(
        // SAFETY: as `ArrayElement` lays its elements out.
        unsafe impl ArrayItem for $t {
            const ELEMENT: ArrayElement = ArrayElement::$element;
            const ARRAY: &'static str = $array;
        }
    )*};
}
// Rust's bytes are Java's, read unsigned: the bits are the same.
array_items!(
    bool => Boolean "a boolean array", i8 => Byte "a byte array", u8 => Byte "a byte array",
    char => Char "a char array", i16 => Short "a short array", i32 => Int "an int array",
    i64 => Long "a long array", f32 => Float "a float array", f64 => Double "a double array"
);

/// The elements of `value` when it is an array of `element`s, as a raw
/// pointer and their number: valid while `value` is.
pub(crate) fn array_data(value: Value<'_>, element: ArrayElement) -> Option<(*mut std::ffi::c_void, usize)> {
    let mut len = 0;
    // SAFETY: the runtime names an array's elements, or returns null.
    let data = unsafe { (api().array_data)(value.raw, element as u32, &mut len) };
    (!data.is_null()).then_some((data, len))
}

/// A copy of `len` array elements at `data`, each read once, relaxed: the
/// runtime's arrays are atomic cells, so a thread writing one while it is
/// copied races definedly (the copy holds the old value or the new), as a
/// plain copy could not.
///
/// # Safety
///
/// `T` is an array item (see `ArrayItem`), and `data` holds `len` `T`s of
/// an array of them, live for the copy.
pub(crate) unsafe fn read_elements<T>(data: *const std::ffi::c_void, len: usize) -> Vec<T> {
    use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, AtomicU8, Ordering::Relaxed};
    let at = |i: usize| unsafe { (data as *mut T).add(i) };
    // SAFETY (each arm): the element's own atomic cell, of its size and
    // alignment; its bits are a valid `T`, as only `T`s are stored there.
    (0..len)
        .map(|i| unsafe {
            match size_of::<T>() {
                1 => std::mem::transmute_copy(&AtomicU8::from_ptr(at(i) as *mut u8).load(Relaxed)),
                2 => std::mem::transmute_copy(&AtomicU16::from_ptr(at(i) as *mut u16).load(Relaxed)),
                4 => std::mem::transmute_copy(&AtomicU32::from_ptr(at(i) as *mut u32).load(Relaxed)),
                8 => std::mem::transmute_copy(&AtomicU64::from_ptr(at(i) as *mut u64).load(Relaxed)),
                _ => unreachable!("array items are 1, 2, 4 or 8 bytes"),
            }
        })
        .collect()
}

/// Writes `items` to the array elements at `data`, each stored once,
/// relaxed, as [`read_elements`] reads them.
///
/// # Safety
///
/// `data` holds at least `items.len()` `T`s of an array of them, live for
/// the writes.
pub(crate) unsafe fn write_elements<T: ArrayItem>(data: *mut std::ffi::c_void, items: &[T]) {
    use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, AtomicU8, Ordering::Relaxed};
    for (i, item) in items.iter().enumerate() {
        let at = unsafe { (data as *mut T).add(i) };
        // SAFETY: as in `read_elements`; `T` is as large as the cell.
        unsafe {
            match size_of::<T>() {
                1 => AtomicU8::from_ptr(at as *mut u8).store(std::mem::transmute_copy(item), Relaxed),
                2 => AtomicU16::from_ptr(at as *mut u16).store(std::mem::transmute_copy(item), Relaxed),
                4 => AtomicU32::from_ptr(at as *mut u32).store(std::mem::transmute_copy(item), Relaxed),
                8 => AtomicU64::from_ptr(at as *mut u64).store(std::mem::transmute_copy(item), Relaxed),
                _ => unreachable!("array items are 1, 2, 4 or 8 bytes"),
            }
        }
    }
}

/// A copy of a byte array's bytes; None for any other value.
pub(crate) fn bytes_of(value: Value<'_>) -> Option<Vec<i8>> {
    // SAFETY: i8s, as many as the array holds, live while `value` is.
    array_data(value, ArrayElement::Byte).map(|(data, len)| unsafe { read_elements(data, len) })
}

pub(crate) fn collect<'a, T: FromClorus<'a>>(value: Value<'a>, what: &str) -> Result<Vec<T>, Error> {
    match value.kind() {
        Kind::Vector | Kind::Seq | Kind::Set | Kind::Array | Kind::Nil => {}
        _ => return Err(Error::expected(what, value)),
    }
    // A byte array's bytes, each converted as a byte (a `u8` keeps its
    // bits), read while the array is borrowed.
    if let Some(bytes) = bytes_of(value) {
        return bytes.iter().map(|byte| T::from_byte(*byte)).collect();
    }
    let mut items = Vec::new();
    // Items are borrowed only during the walk: a converted item that
    // borrows its value (a &str) must not outlive it, so items convert to
    // owned Rust values (T: 'a is tied to the collection, which holds them).
    value.each_item(|item| {
        let item: Value<'a> = unsafe { Value::from_raw(item.raw) };
        items.push(T::from_clorus(item)?);
        Ok(())
    })?;
    Ok(items)
}

impl<'a, T: FromClorus<'a>> FromClorus<'a> for Vec<T> {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        collect(value, "a vector, list or set")
    }
}

impl<'a, T: FromClorus<'a> + Eq + Hash, S: BuildHasher + Default> FromClorus<'a> for HashSet<T, S> {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        collect::<T>(value, "a set or collection").map(|items| items.into_iter().collect())
    }
}

impl<'a, T: FromClorus<'a> + Ord> FromClorus<'a> for BTreeSet<T> {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        collect::<T>(value, "a set or collection").map(|items| items.into_iter().collect())
    }
}

pub(crate) fn entries<'a, K: FromClorus<'a>, V: FromClorus<'a>>(value: Value<'a>) -> Result<Vec<(K, V)>, Error> {
    let mut entries = Vec::new();
    value.each_entry(|key, val| {
        let (key, val): (Value<'a>, Value<'a>) = unsafe { (Value::from_raw(key.raw), Value::from_raw(val.raw)) };
        entries.push((K::from_clorus(key)?, V::from_clorus(val)?));
        Ok(())
    })?;
    Ok(entries)
}

impl<'a, K: FromClorus<'a> + Eq + Hash, V: FromClorus<'a>, S: BuildHasher + Default> FromClorus<'a> for HashMap<K, V, S> {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        entries(value).map(|entries| entries.into_iter().collect())
    }
}

impl<'a, K: FromClorus<'a> + Ord, V: FromClorus<'a>> FromClorus<'a> for BTreeMap<K, V> {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        entries(value).map(|entries| entries.into_iter().collect())
    }
}

pub(crate) fn values<T: IntoClorus>(items: impl IntoIterator<Item = T>) -> Result<Vec<Owned>, Error> {
    items.into_iter().map(IntoClorus::into_clorus).collect()
}

pub(crate) fn raws(items: Vec<Owned>) -> Vec<RawValue> {
    items.into_iter().map(Owned::into_raw).collect()
}

impl<T: IntoClorus> IntoClorus for Vec<T> {
    fn into_clorus(self) -> Result<Owned, Error> {
        let items = raws(values(self)?);
        owned(unsafe { (api().vector)(items.as_ptr(), items.len()) })
    }
}

impl<T: IntoClorus + Clone> IntoClorus for &[T] {
    fn into_clorus(self) -> Result<Owned, Error> {
        self.to_vec().into_clorus()
    }
}

impl<T: IntoClorus, const N: usize> IntoClorus for [T; N] {
    fn into_clorus(self) -> Result<Owned, Error> {
        Vec::from(self).into_clorus()
    }
}

impl<T: IntoClorus, S> IntoClorus for HashSet<T, S> {
    fn into_clorus(self) -> Result<Owned, Error> {
        let items = raws(values(self)?);
        owned(unsafe { (api().set)(items.as_ptr(), items.len()) })
    }
}

impl<T: IntoClorus> IntoClorus for BTreeSet<T> {
    fn into_clorus(self) -> Result<Owned, Error> {
        let items = raws(values(self)?);
        owned(unsafe { (api().set)(items.as_ptr(), items.len()) })
    }
}

pub(crate) fn map_of<K: IntoClorus, V: IntoClorus>(entries: impl IntoIterator<Item = (K, V)>) -> Result<Owned, Error> {
    let mut keys = Vec::new();
    let mut vals = Vec::new();
    for (key, val) in entries {
        keys.push(key.into_clorus()?);
        vals.push(val.into_clorus()?);
    }
    let (keys, vals) = (raws(keys), raws(vals));
    owned(unsafe { (api().map)(keys.as_ptr(), vals.as_ptr(), keys.len()) })
}

impl<K: IntoClorus, V: IntoClorus, S> IntoClorus for HashMap<K, V, S> {
    fn into_clorus(self) -> Result<Owned, Error> {
        map_of(self)
    }
}

impl<K: IntoClorus, V: IntoClorus> IntoClorus for BTreeMap<K, V> {
    fn into_clorus(self) -> Result<Owned, Error> {
        map_of(self)
    }
}

macro_rules! tuples {
    ($(($($name:ident $index:tt),+)),*) => {$(
        impl<$($name: IntoClorus),+> IntoClorus for ($($name,)+) {
            /// A tuple is a vector, as Clojure code writes a pair.
            fn into_clorus(self) -> Result<Owned, Error> {
                let items = raws(vec![$(self.$index.into_clorus()?),+]);
                owned(unsafe { (api().vector)(items.as_ptr(), items.len()) })
            }
        }
        impl<'a, $($name: FromClorus<'a>),+> FromClorus<'a> for ($($name,)+) {
            fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
                const LEN: usize = [$(stringify!($name)),+].len();
                if !matches!(value.kind(), Kind::Vector | Kind::Seq | Kind::Array) {
                    return Err(Error::expected(&format!("a vector of {LEN}"), value));
                }
                // Each item converted during the walk, which is as long as
                // the items of a seq made as it is walked live (as `collect`).
                let mut converted: ($(Option<$name>,)+) = ($(None::<$name>,)+);
                let mut count = 0usize;
                value.each_item(|item| {
                    let item: Value<'a> = unsafe { Value::from_raw(item.raw) };
                    match count {
                        $($index => converted.$index = Some($name::from_clorus(item)?),)+
                        _ => {}
                    }
                    count += 1;
                    Ok(())
                })?;
                if count != LEN {
                    return Err(Error::expected(&format!("a vector of {LEN}"), value));
                }
                // As many items as the tuple has, each converted once.
                Ok(($(converted.$index.expect("each item is converted"),)+))
            }
        }
    )*};
}
tuples!((A 0), (A 0, B 1), (A 0, B 1, C 2), (A 0, B 1, C 2, D 3), (A 0, B 1, C 2, D 3, E 4), (A 0, B 1, C 2, D 3, E 4, F 5));

/// A Clorus value, passed to or returned from Rust as it is.
impl<'a> FromClorus<'a> for Owned {
    fn from_clorus(value: Value<'a>) -> Result<Self, Error> {
        Ok(value.to_owned())
    }
}

impl IntoClorus for Owned {
    fn into_clorus(self) -> Result<Owned, Error> {
        Ok(self)
    }
}
