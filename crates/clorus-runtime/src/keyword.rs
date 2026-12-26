//! Keyword support for Clorus
//! Keywords are interned symbols that start with :
//! Same keyword always has the same pointer address for fast equality

use crate::value::{Value, ValueTag};
use std::collections::HashMap;
use std::sync::Mutex;
use std::os::raw::c_char;
use std::ffi::CStr;

/// Global keyword intern table
/// Keywords are never deallocated - they live for the program lifetime
/// Store as usize to make it Send-safe for Mutex
static KEYWORD_TABLE: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);

/// Initialize the keyword table
fn get_keyword_table() -> std::sync::MutexGuard<'static, Option<HashMap<String, usize>>> {
    let mut table = KEYWORD_TABLE.lock().unwrap();
    if table.is_none() {
        *table = Some(HashMap::new());
    }
    table
}

/// Intern a keyword - returns the same pointer for the same keyword string
/// Keywords are stored globally and never deallocated
pub fn intern_keyword(name: &str) -> *mut Value {
    let mut table_guard = get_keyword_table();
    let table = table_guard.as_mut().unwrap();

    if let Some(&existing) = table.get(name) {
        // Keyword already interned, return existing pointer
        existing as *mut Value
    } else {
        // Create new keyword value
        let keyword_val = Value::new_keyword(name);

        // Store in intern table (as usize for Send safety)
        table.insert(name.to_string(), keyword_val as usize);

        keyword_val
    }
}

/// A keyword literal's keyword, kept in `slot`, which compiled code has one
/// of for each literal it holds: the first evaluation interns `name`, every
/// later one reads the slot. Keywords live for the whole program, so the
/// slot needs no reference of its own.
///
/// # Safety
///
/// `slot` points to a slot that lives as long as the program and holds null or what this
/// export stored in it, as compiled code's literal slots do; `name_ptr` is a NUL-terminated
/// string.
#[no_mangle]
pub unsafe extern "C" fn clorus_keyword_literal(slot: *const std::sync::atomic::AtomicPtr<Value>, name_ptr: *const c_char) -> *mut Value {
    use std::sync::atomic::Ordering;
    let slot = unsafe { &*slot };
    let keyword = slot.load(Ordering::Acquire);
    if !keyword.is_null() {
        return keyword;
    }
    let keyword = clorus_keyword(name_ptr);
    slot.store(keyword, Ordering::Release);
    keyword
}

/// FFI function to create a keyword from a C string
///
/// # Safety
///
/// `name_ptr` is null or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn clorus_keyword(name_ptr: *const c_char) -> *mut Value {
    if name_ptr.is_null() {
        return Value::nil();
    }

    unsafe {
        let c_str = CStr::from_ptr(name_ptr);
        let name = c_str.to_str().unwrap_or("");
        intern_keyword(name)
    }
}

/// Check if a Value is a keyword
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_keyword(val: *mut Value) -> bool {
    if val.is_null() {
        return false;
    }

    unsafe {
        crate::value::header_of(val).tag() == crate::value::ValueTag::Keyword
    }
}

/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_is_keyword_i32(val: *mut Value) -> i32 {
    if clorus_is_keyword(val) { 1 } else { 0 }
}

/// Get the keyword name as a C string
/// The returned string must be freed with clorus_free_cstring
///
/// # Safety
///
/// `val` is a live value (`val` may be null), borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_keyword_name(val: *mut Value) -> *mut c_char {
    if val.is_null() {
        return std::ptr::null_mut();
    }

    unsafe {
        if crate::value::header_of(val).tag() == crate::value::ValueTag::Keyword {
            let name = (*val).as_keyword();
            match std::ffi::CString::new(name) {
                Ok(c_str) => c_str.into_raw(),
                Err(_) => std::ptr::null_mut(),
            }
        } else {
            std::ptr::null_mut()
        }
    }
}

/// `(name x)`: the name of a keyword or symbol, without its namespace, or a
/// string itself. Anything else is Clojure's error (nil a `:nil` one).
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_name(val: *mut Value) -> *mut Value {
    unsafe {
        match tag_of(val) {
            ValueTag::Keyword => Value::string(local_part((*val).as_keyword())),
            ValueTag::Symbol => Value::string(local_part((*val).as_symbol())),
            ValueTag::String => {
                crate::value::clorus_retain(val);
                val
            }
            _ => crate::error::expected_but(val, "a keyword, symbol or string"),
        }
    }
}

/// `(namespace x)`: the namespace of a keyword or symbol, or nil when it
/// has none. Anything else is Clojure's error.
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_namespace(val: *mut Value) -> *mut Value {
    unsafe {
        let qualified = match tag_of(val) {
            ValueTag::Keyword => (*val).as_keyword(),
            ValueTag::Symbol => (*val).as_symbol(),
            _ => return crate::error::cast(val, "clojure.lang.Named"),
        };
        qualified.rsplit_once('/').filter(|(ns, _)| !ns.is_empty()).map_or_else(Value::nil, |(ns, _)| Value::string(ns))
    }
}

/// `(symbol x)`: a symbol itself; the symbol a string names; a keyword's
/// symbol (`:a/b` is `a/b`); a var's qualified name. Anything else is
/// Clojure's `:illegal-argument` error.
///
/// # Safety
///
/// `val` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_symbol_of(val: *mut Value) -> *mut Value {
    unsafe {
        match tag_of(val) {
            ValueTag::Symbol => {
                crate::value::clorus_retain(val);
                val
            }
            ValueTag::String => crate::symbol::intern_symbol((*val).as_string()),
            ValueTag::Keyword => crate::symbol::intern_symbol((*val).as_keyword()),
            ValueTag::Var => crate::symbol::intern_symbol(&(*(*val).as_var()).name),
            _ => crate::error::raise(
                crate::error::Kind::IllegalArgument,
                &format!("no conversion to symbol from {}", crate::error::described(val)),
            ),
        }
    }
}

/// `(symbol ns name)`: the symbol `ns/name`, or `name` when `ns` is nil.
/// Both are strings, as in Clojure.
///
/// # Safety
///
/// `ns` and `name` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_symbol_in(ns: *mut Value, name: *mut Value) -> *mut Value {
    unsafe {
        if tag_of(name) != ValueTag::String {
            return crate::error::cast(name, "java.lang.String");
        }
        match tag_of(ns) {
            ValueTag::Nil => crate::symbol::intern_symbol((*name).as_string()),
            ValueTag::String => crate::symbol::intern_symbol(&format!("{}/{}", (*ns).as_string(), (*name).as_string())),
            _ => crate::error::cast(ns, "java.lang.String"),
        }
    }
}

unsafe fn tag_of(val: *mut Value) -> ValueTag {
    if val.is_null() { ValueTag::Nil } else { crate::value::tag_of(val) }
}

/// `a/b` is `b`; `/` (the division symbol) is itself.
fn local_part(qualified: &str) -> &str {
    match qualified.rsplit_once('/') {
        Some((ns, name)) if !ns.is_empty() && !name.is_empty() => name,
        _ => qualified,
    }
}

/// `(find-keyword name)`: the keyword named `name` (a string or symbol,
/// borrowed) if one has been made, else nil; it makes none.
///
/// # Safety
///
/// `name` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_find_keyword(name: *mut Value) -> *mut Value {
    unsafe {
        let text = match (!name.is_null()).then(|| crate::value::tag_of(name)) {
            Some(ValueTag::String) => (*name).as_string().to_string(),
            Some(ValueTag::Symbol) => (*name).as_symbol().to_string(),
            _ => return crate::protocols::cast_error(name, "java.lang.String"),
        };
        let table = get_keyword_table();
        match table.as_ref().and_then(|t| t.get(&text)) {
            Some(&existing) => existing as *mut Value,
            None => Value::nil(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_keyword_interning() {
        let k1 = intern_keyword("name");
        let k2 = intern_keyword("name");
        let k3 = intern_keyword("age");

        // Same keyword = same pointer
        assert_eq!(k1, k2);

        // Different keywords = different pointers
        assert_ne!(k1, k3);

        unsafe {
            assert_eq!((*k1).as_keyword(), "name");
            assert_eq!((*k3).as_keyword(), "age");
        }
    }

    #[test]
    fn test_keyword_ffi() {
        let c_name = std::ffi::CString::new("test").unwrap();
        let k1 = unsafe { clorus_keyword(c_name.as_ptr()) };
        let k2 = unsafe { clorus_keyword(c_name.as_ptr()) };

        assert_eq!(k1, k2);
        assert!(unsafe { clorus_is_keyword(k1) });

        let name_ptr = unsafe { clorus_keyword_name(k1) };
        unsafe {
            let name = CStr::from_ptr(name_ptr).to_str().unwrap();
            assert_eq!(name, "test");
            crate::value::clorus_free_cstring(name_ptr);
        }
    }
}
