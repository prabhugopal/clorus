/// Symbol support for Clorus
/// Symbols are interned named identifiers (without leading `:`).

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
    let symbol = *table
        .entry(name.to_string())
        .or_insert_with(|| Value::symbol(name) as usize) as *mut Value;
    crate::value::clorus_retain(symbol);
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
        Ok(Value::symbol((*this).as_symbol()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{clorus_refcount, clorus_release};

    #[test]
    fn interned_symbols_hand_out_owned_references() {
        let a = intern_symbol("interned-test-symbol");
        let b = intern_symbol("interned-test-symbol");
        assert_eq!(a, b);
        let held = clorus_refcount(a);
        clorus_release(a);
        clorus_release(b);
        // The table's own reference keeps the symbol alive.
        assert_eq!(clorus_refcount(a), held - 2);
        assert!(clorus_refcount(a) >= 1);
    }
}
