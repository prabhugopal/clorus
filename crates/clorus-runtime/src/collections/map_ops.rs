use crate::value::{Value, ValueTag};
use crate::vector::PersistentVector;
use crate::list::PersistentList;
use crate::map::ClorusHashMap;
use crate::collections::{clorus_contains, clorus_get, clorus_nth};

/// Remove a key from a map (dissoc)
///
/// # Safety
///
/// `map_val` and `key` are live values (`map_val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_map_dissoc(map_val: *mut Value, key: *mut Value) -> *mut Value {
    if unsafe { crate::record::is_record(map_val) } {
        return unsafe { crate::record::dissoc(map_val, key) }.unwrap_or_else(|e| e);
    }
    if map_val.is_null() {
        return crate::map::clorus_map_empty();
    }

    {
        // nil stays nil; anything but a map (a type's instance is not one)
        // is Clojure's error.
        match unsafe { crate::value::header_of(map_val) }.tag() {
            ValueTag::Nil => return Value::nil(),
            ValueTag::HashMap if !unsafe { crate::map::is_object(map_val) } => {}
            _ => return crate::error::cast(map_val, "clojure.lang.IPersistentMap"),
        }

        let map_ptr = unsafe { (*map_val).as_ptr() } as *mut ClorusHashMap;

        // As in Clojure, removing a declared field of a record leaves a
        // plain map; removing any other key keeps the record.
        let type_info = unsafe { (*map_ptr).type_info() }.filter(|t| {
            let field = unsafe { crate::value::header_of(key) }.tag() == ValueTag::Keyword
                && t.fields.iter().any(|f| f == unsafe { (*key).as_keyword() });
            !(t.kind == crate::map::TypeKind::Record && field)
        });
        match unsafe { ClorusHashMap::dissoc(map_ptr, key, type_info.cloned()) } {
            Ok(map) => crate::value::keeping_meta(map_val, Value::from_ptr(ValueTag::HashMap, map as *mut u8)),
            Err(e) => e,
        }
    }
}

/// Get nested value from a map using a path of keys (get-in)
///
/// # Safety
///
/// `map_val` and `keys` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_map_get_in(map_val: *mut Value, keys: *mut Value) -> *mut Value {
    let nil = Value::nil();
    let found = unsafe { clorus_map_get_in_or(map_val, keys, nil) };
    unsafe { crate::value::clorus_release(nil) };
    found
}

/// Get nested value from a map using a path of keys, with explicit not-found.
///
/// # Safety
///
/// `map_val`, `keys` and `not_found` are live values (`map_val` may be null), borrowed: see
/// the [calling convention](crate#calling-convention).
pub unsafe extern "C" fn clorus_map_get_in_or(
    map_val: *mut Value,
    keys: *mut Value,
    not_found: *mut Value,
) -> *mut Value {
    if map_val.is_null() {
        if !not_found.is_null() {
            unsafe { crate::value::header_of(not_found).retain(); }
            return not_found;
        }
        return Value::nil();
    }

    let not_found = if not_found.is_null() {
        Value::nil()
    } else {
        not_found
    };

    {
        let count = match unsafe { path_count(keys) } {
            Some(c) => c,
            None => {
                (unsafe { crate::value::header_of(not_found) }).retain();
                return not_found;
            }
        };

        // Empty key path returns the original value.
        if count == 0 {
            (unsafe { crate::value::header_of(map_val) }).retain();
            return map_val;
        }

        let mut current = map_val;
        let mut owns_current = false;

        for i in 0..count {
            let key = clorus_nth(keys, i as i64);
            let contains = unsafe { clorus_contains(current, key) };
            let key_present = !contains.is_null()
                && unsafe { crate::value::header_of(contains) }.tag() == ValueTag::Bool
                && unsafe { (*contains).as_bool() };
            unsafe { crate::value::clorus_release(contains) };

            if !key_present {
                unsafe { crate::value::clorus_release(key) };
                if owns_current {
                    unsafe { crate::value::clorus_release(current) };
                }
                (unsafe { crate::value::header_of(not_found) }).retain();
                return not_found;
            }

            let next = unsafe { clorus_get(current, key) };
            unsafe { crate::value::clorus_release(key) };

            if owns_current {
                unsafe { crate::value::clorus_release(current) };
            }
            current = next;
            owns_current = true;
        }

        current
    }
}

unsafe fn path_count(keys: *mut Value) -> Option<u64> {
    if keys.is_null() {
        return Some(0);
    }

    match unsafe { crate::value::header_of(keys) }.tag() {
        ValueTag::Nil => Some(0),
        ValueTag::Vector => {
            let vec_ptr = unsafe { (*keys).as_ptr() } as *mut PersistentVector;
            Some(unsafe { (*vec_ptr).count() })
        }
        ValueTag::List => {
            let list_ptr = unsafe { (*keys).as_ptr() } as *mut PersistentList;
            Some(unsafe { (*list_ptr).count() })
        }
        _ => None,
    }
}

