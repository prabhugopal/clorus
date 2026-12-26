// The C ABI that compiled code calls: these exports take raw value pointers
// but are not yet marked `unsafe`. Temporary, until the audit in
// https://github.com/prabhugopal/clorus/issues/12 settles each contract.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use crate::value::{Value, ValueTag};
use crate::vector::PersistentVector;
use crate::list::PersistentList;
use crate::map::ClorusHashMap;
use crate::collections::{clorus_contains, clorus_get, clorus_nth};

/// Remove a key from a map (dissoc)
#[no_mangle]
pub extern "C" fn clorus_map_dissoc(map_val: *mut Value, key: *mut Value) -> *mut Value {
    if map_val.is_null() {
        return crate::map::clorus_map_empty();
    }

    unsafe {
        // nil stays nil; anything but a map (a type's instance is not one)
        // is Clojure's error.
        match crate::value::header_of(map_val).tag() {
            ValueTag::Nil => return Value::nil(),
            ValueTag::HashMap if !crate::map::is_object(map_val) => {}
            _ => return crate::error::cast(map_val, "clojure.lang.IPersistentMap"),
        }

        let map_ptr = (*map_val).as_ptr() as *mut ClorusHashMap;

        // As in Clojure, removing a declared field of a record leaves a
        // plain map; removing any other key keeps the record.
        let type_info = (*map_ptr).type_info().filter(|t| {
            let field = crate::value::header_of(key).tag() == ValueTag::Keyword
                && t.fields.iter().any(|f| f == (*key).as_keyword());
            !(t.kind == crate::map::TypeKind::Record && field)
        });
        match ClorusHashMap::dissoc(map_ptr, key, type_info.cloned()) {
            Ok(map) => crate::value::keeping_meta(map_val, Value::from_ptr(ValueTag::HashMap, map as *mut u8)),
            Err(e) => e,
        }
    }
}

/// Get nested value from a map using a path of keys (get-in)
#[no_mangle]
pub extern "C" fn clorus_map_get_in(map_val: *mut Value, keys: *mut Value) -> *mut Value {
    clorus_map_get_in_or(map_val, keys, Value::nil())
}

/// Get nested value from a map using a path of keys, with explicit not-found.
pub extern "C" fn clorus_map_get_in_or(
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

    unsafe {
        let count = match path_count(keys) {
            Some(c) => c,
            None => {
                crate::value::header_of(not_found).retain();
                return not_found;
            }
        };

        // Empty key path returns the original value.
        if count == 0 {
            crate::value::header_of(map_val).retain();
            return map_val;
        }

        let mut current = map_val;
        let mut owns_current = false;

        for i in 0..count {
            let key = clorus_nth(keys, i as i64);
            let contains = clorus_contains(current, key);
            let key_present = !contains.is_null()
                && crate::value::header_of(contains).tag() == ValueTag::Bool
                && (*contains).as_bool();
            crate::value::clorus_release(contains);

            if !key_present {
                crate::value::clorus_release(key);
                if owns_current {
                    crate::value::clorus_release(current);
                }
                crate::value::header_of(not_found).retain();
                return not_found;
            }

            let next = clorus_get(current, key);
            crate::value::clorus_release(key);

            if owns_current {
                crate::value::clorus_release(current);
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

    match crate::value::header_of(keys).tag() {
        ValueTag::Nil => Some(0),
        ValueTag::Vector => {
            let vec_ptr = (*keys).as_ptr() as *mut PersistentVector;
            Some((*vec_ptr).count())
        }
        ValueTag::List => {
            let list_ptr = (*keys).as_ptr() as *mut PersistentList;
            Some((*list_ptr).count())
        }
        _ => None,
    }
}

