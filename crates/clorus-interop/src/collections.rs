//! Rust collections as Clojure's: vectors, maps, sets, tuples.

use crate::*;

pub(crate) fn collect<'a, T: FromClorus<'a>>(value: Value<'a>, what: &str) -> Result<Vec<T>, Error> {
    match value.kind() {
        Kind::Vector | Kind::Seq | Kind::Set | Kind::Nil => {}
        _ => return Err(Error::expected(what, value)),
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
                if value.kind() != Kind::Vector && value.kind() != Kind::Seq {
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
