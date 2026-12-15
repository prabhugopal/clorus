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
        if (*map_val).header().tag() != ValueTag::HashMap {
            (*map_val).header().retain();
            return map_val;
        }

        let map_ptr = (*map_val).as_ptr() as *mut ClorusHashMap;

        // As in Clojure, removing a declared field of a record leaves a
        // plain map; removing any other key keeps the record.
        let type_info = (*map_ptr).type_info().filter(|t| {
            let field = (*key).header().tag() == ValueTag::Keyword
                && t.fields.iter().any(|f| f == (*key).as_keyword());
            !(t.kind == crate::map::TypeKind::Record && field)
        });
        match ClorusHashMap::dissoc(map_ptr, key, type_info.cloned()) {
            Ok(map) => Value::from_ptr(ValueTag::HashMap, map as *mut u8),
            Err(e) => e,
        }
    }
}

/// Get all keys from a map as a vector
#[no_mangle]
pub extern "C" fn clorus_map_keys(map_val: *mut Value) -> *mut Value {
    if map_val.is_null() {
        return crate::vector::clorus_vector_empty();
    }

    unsafe {
        if (*map_val).header().tag() != ValueTag::HashMap {
            return crate::vector::clorus_vector_empty();
        }

        let map_ptr = (*map_val).as_ptr() as *mut ClorusHashMap;
        let mut vec = PersistentVector::empty();

        for (k, _) in (*map_ptr).entries_iter() {
            vec = PersistentVector::conj(vec, k);
        }

        Value::from_ptr(ValueTag::Vector, vec as *mut u8)
    }
}

/// Get all values from a map as a vector
#[no_mangle]
pub extern "C" fn clorus_map_vals(map_val: *mut Value) -> *mut Value {
    if map_val.is_null() {
        return crate::vector::clorus_vector_empty();
    }

    unsafe {
        if (*map_val).header().tag() != ValueTag::HashMap {
            return crate::vector::clorus_vector_empty();
        }

        let map_ptr = (*map_val).as_ptr() as *mut ClorusHashMap;
        let mut vec = PersistentVector::empty();

        for (_, v) in (*map_ptr).entries_iter() {
            vec = PersistentVector::conj(vec, v);
        }

        Value::from_ptr(ValueTag::Vector, vec as *mut u8)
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
            unsafe { (*not_found).header().retain(); }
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
                (*not_found).header().retain();
                return not_found;
            }
        };

        // Empty key path returns the original value.
        if count == 0 {
            (*map_val).header().retain();
            return map_val;
        }

        let mut current = map_val;
        let mut owns_current = false;

        for i in 0..count {
            let key = clorus_nth(keys, i as i64);
            let contains = clorus_contains(current, key);
            let key_present = !contains.is_null()
                && (*contains).header().tag() == ValueTag::Bool
                && (*contains).as_bool();
            crate::value::clorus_release(contains);

            if !key_present {
                crate::value::clorus_release(key);
                if owns_current {
                    crate::value::clorus_release(current);
                }
                (*not_found).header().retain();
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

    match (*keys).header().tag() {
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

/// Update a value in a map by applying a function (update)
/// Function should be a callable Value
#[no_mangle]
pub extern "C" fn clorus_map_update(
    map_val: *mut Value,
    key: *mut Value,
    func: *mut Value
) -> *mut Value {
    if map_val.is_null() || func.is_null() {
        unsafe {
            if map_val.is_null() {
                return crate::map::clorus_map_empty();
            }
            (*map_val).header().retain();
            return map_val;
        }
    }

    let _current_val = clorus_get(map_val, key);

    // Call the function with the current value
    // This will be implemented when we have function calling in runtime
    // For now, just return the map unchanged
    // TODO: Implement clorus_call_function in runtime
    unsafe {
        if !map_val.is_null() {
            (*map_val).header().retain();
        }
    }
    map_val
}
