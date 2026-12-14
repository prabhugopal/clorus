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
