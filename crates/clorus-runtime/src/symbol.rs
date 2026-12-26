//! Symbol support for Clorus
//! Symbols are interned named identifiers (without leading `:`).

use crate::value::Value;
use std::collections::HashMap;
use std::sync::Mutex;

/// Global symbol intern table.
/// Symbols are interned for pointer-stable identity.
/// Store as usize to keep the table Send-safe behind Mutex.
static SYMBOL_TABLE: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);

fn get_symbol_table() -> std::sync::MutexGuard<'static, Option<HashMap<String, usize>>> {
    let mut table = SYMBOL_TABLE.lock().unwrap();
    if table.is_none() {
        *table = Some(HashMap::new());
    }
    table
}

/// Intern a symbol: the same pointer for the same name. The table keeps
/// one reference of its own, and the caller owns the reference returned.
pub fn intern_symbol(name: &str) -> *mut Value {
    let mut table_guard = get_symbol_table();
    let table = table_guard.as_mut().unwrap();
    // The table keeps every interned symbol for the whole program.
    let symbol = *table.entry(name.to_string()).or_insert_with(|| {
        let symbol = Value::symbol(name);
        unsafe { crate::value::make_permanent(symbol) };
        symbol as usize
    }) as *mut Value;
    unsafe { crate::value::clorus_retain(symbol) };
    symbol
}

/// A quoted symbol's symbol, kept in `slot`, which compiled code has one of
/// for each quoted symbol it holds: interned on first evaluation, then read
/// from the slot (see `intern_symbol`). Owned.
///
/// # Safety
///
/// `slot` points to a slot that lives as long as the program and holds null or what this
/// export stored in it, as compiled code's literal slots do; `name_ptr` is a NUL-terminated
/// string.
#[no_mangle]
pub unsafe extern "C" fn clorus_symbol_literal(slot: *const std::sync::atomic::AtomicPtr<Value>, name_ptr: *const std::os::raw::c_char) -> *mut Value {
    use std::sync::atomic::Ordering;
    let slot = unsafe { &*slot };
    let mut symbol = slot.load(Ordering::Acquire);
    if symbol.is_null() {
        // The slot's reference is the one interning returns.
        symbol = unsafe { crate::value::clorus_symbol(name_ptr) };
        slot.store(symbol, Ordering::Release);
    }
    unsafe { crate::value::clorus_retain(symbol) };
    symbol
}

/// A symbol: it takes metadata, and nothing else of the interfaces.
pub(crate) struct SymbolType;
pub(crate) static SYMBOL: SymbolType = SymbolType;

impl crate::interfaces::ValueType for SymbolType {
    fn iobj(&self) -> Option<&dyn crate::interfaces::IObj> {
        Some(self)
    }
}

/// A symbol with metadata is a symbol of its own, equal to the interned
/// one (symbols are equal by name), as Clojure's.
impl crate::interfaces::IObj for SymbolType {
    unsafe fn share(&self, this: *mut Value) -> crate::interfaces::Raises<*mut Value> {
        Ok(Value::symbol(unsafe { (*this).as_symbol() }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::clorus_release;

    #[test]
    fn interned_symbols_live_as_long_as_the_program() {
        let a = intern_symbol("interned-test-symbol");
        let b = intern_symbol("interned-test-symbol");
        assert_eq!(a, b);
        // Permanent, as a string literal is: releasing the references
        // handed out leaves it whole, and interning again finds it.
        assert!(unsafe { crate::value::header_of(a).is_literal() });
        unsafe { clorus_release(a) };
        unsafe { clorus_release(b) };
        assert_eq!(unsafe { (*a).as_symbol() }, "interned-test-symbol");
        assert_eq!(intern_symbol("interned-test-symbol"), a);
    }
}
