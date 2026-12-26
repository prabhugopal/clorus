//! Transactions, as Clojure's `dosync`: a body that changes refs, run
//! again until no other transaction changed a ref it read before it
//! commits, then all its changes made at once.
//!
//! A transaction records the value and version of each ref it reads, the
//! value each ref it sets is to have, and the functions it `commute`s.
//! Its commit locks every ref it touched (in one order, so two commits
//! never deadlock), checks that each ref it read is still at the version
//! it read, applies each commuted function again to the value committed
//! by then, checks every new value against its ref's validator, and only
//! then writes them all. Watches are told after the locks are released,
//! and agent actions sent in the transaction are sent once it commits (and
//! dropped if it doesn't), as in Clojure.

use crate::ref_type::{ClorusRef, RefValue};
use crate::reference::Owned;
use crate::value::{clorus_release, Value};
use std::cell::RefCell;
use std::collections::HashMap;

/// A ref, by the address of its lock.
type RefId = usize;

/// How many times a transaction runs before it gives up, as Clojure's.
const RETRY_LIMIT: usize = 10_000;

thread_local! {
    /// The transaction running on this thread.
    static CURRENT: RefCell<Option<Transaction>> = const { RefCell::new(None) };

    /// The refs this thread holds locked while it commits, and their
    /// values: a commuted function or a validator that reads one reads it
    /// here, where locking it again would deadlock.
    static HELD: RefCell<HashMap<RefId, *mut RefValue>> = RefCell::new(HashMap::new());
}

#[derive(Default)]
struct Transaction {
    /// Every ref touched (the ref values, retained).
    refs: HashMap<RefId, Owned>,
    /// The version and value of each ref read, as first read.
    reads: HashMap<RefId, (u64, Owned)>,
    /// The value each ref set is to have.
    writes: HashMap<RefId, Owned>,
    /// The functions (and their other arguments) commuted on each ref not
    /// set, applied again at commit.
    commutes: HashMap<RefId, Vec<(Owned, Vec<Owned>)>>,
    /// Each commuted ref's value here.
    commuted: HashMap<RefId, Owned>,
    /// The agent actions sent, to send once it commits.
    sends: Vec<crate::agent::Dispatch>,
}

/// What a commit did.
enum Commit {
    /// It changed these refs, from the old values to the new: their
    /// watches are to be told. And these actions are to be sent.
    Done(Vec<(Owned, Owned, Owned)>, Vec<crate::agent::Dispatch>),
    /// A ref it read has changed: it is to run again.
    Conflict,
    /// A commuted function or a validator threw: nothing is changed.
    Failed(*mut Value),
}

/// Whether a transaction is running on this thread.
pub(crate) fn running() -> bool {
    CURRENT.with(|tx| tx.borrow().is_some())
}

fn with<R>(f: impl FnOnce(&mut Transaction) -> R) -> Option<R> {
    CURRENT.with(|tx| tx.borrow_mut().as_mut().map(f))
}

/// The value the ref `r` (whose value is `ref_val`) has in this thread's
/// transaction, owned: what it set or commuted, else the value it first
/// read, recorded with its version. None outside a transaction.
pub(crate) unsafe fn read(ref_val: *mut Value, r: &ClorusRef) -> Option<*mut Value> {
    let id = r.id();
    let seen = with(|tx| {
        tx.writes
            .get(&id)
            .or_else(|| tx.commuted.get(&id))
            .or_else(|| tx.reads.get(&id).map(|(_, v)| v))
            .map(|v| v.clone().into_raw())
    })?;
    if seen.is_some() {
        return seen;
    }
    let (value, version) = r.snapshot();
    with(|tx| {
        tx.refs.entry(id).or_insert_with(|| unsafe { Owned::new(ref_val) });
        tx.reads.insert(id, (version, unsafe { Owned::new(value) }));
    });
    Some(value)
}

/// Sets the ref `r` to `value` (borrowed) in this thread's transaction.
pub(crate) unsafe fn write(ref_val: *mut Value, r: &ClorusRef, value: *mut Value) -> Result<(), *mut Value> {
    let id = r.id();
    with(|tx| {
        if tx.commutes.contains_key(&id) {
            return Err(crate::error::raise(crate::error::Kind::IllegalState, "Can't set after commute"));
        }
        tx.refs.entry(id).or_insert_with(|| unsafe { Owned::new(ref_val) });
        tx.writes.insert(id, unsafe { Owned::new(value) });
        Ok(())
    })
    .unwrap_or(Ok(()))
}

/// The value a commute of `r` starts from, owned: what the transaction set
/// or commuted, else the committed value (not recorded as read).
pub(crate) unsafe fn value_for_commute(_ref_val: *mut Value, r: &ClorusRef) -> *mut Value {
    let id = r.id();
    with(|tx| tx.writes.get(&id).or_else(|| tx.commuted.get(&id)).map(|v| v.clone().into_raw()))
        .flatten()
        .unwrap_or_else(|| r.deref())
}

/// Records `(commute r f args...)`, whose value here is `value`
/// (borrowed); takes `args`. A ref the transaction set keeps the value as
/// set; else `f` is applied again at commit.
pub(crate) unsafe fn commute(ref_val: *mut Value, r: &ClorusRef, f: *mut Value, args: Vec<*mut Value>, value: *mut Value) {
    let id = r.id();
    let args: Vec<Owned> = args.into_iter().map(Owned::take).collect();
    with(|tx| {
        tx.refs.entry(id).or_insert_with(|| unsafe { Owned::new(ref_val) });
        if let std::collections::hash_map::Entry::Occupied(mut e) = tx.writes.entry(id) {
            e.insert(unsafe { Owned::new(value) });
        } else {
            tx.commutes.entry(id).or_default().push((unsafe { Owned::new(f) }, args));
            tx.commuted.insert(id, unsafe { Owned::new(value) });
        }
    });
}

/// Holds an agent action sent in this thread's transaction until it
/// commits; gives it back when none is running.
pub(crate) fn hold_send(send: crate::agent::Dispatch) -> Result<(), crate::agent::Dispatch> {
    CURRENT.with(|tx| match tx.borrow_mut().as_mut() {
        Some(tx) => {
            tx.sends.push(send);
            Ok(())
        }
        None => Err(send),
    })
}

/// The value and version of the ref `id` when this thread holds it locked
/// to commit; the value borrowed.
pub(crate) fn held(id: RefId) -> Option<(*mut Value, u64)> {
    HELD.with(|held| held.borrow().get(&id).map(|v| unsafe { ((**v).value, (**v).version) }))
}

unsafe fn ref_at<'a>(ref_val: &Owned) -> &'a ClorusRef {
    unsafe { &*((*ref_val.get()).as_ptr() as *const ClorusRef) }
}

/// `(f value args...)` (all borrowed).
unsafe fn apply(f: &Owned, value: *mut Value, args: &[Owned]) -> Result<*mut Value, *mut Value> {
    let mut call = Vec::with_capacity(args.len() + 1);
    call.push(value);
    call.extend(args.iter().map(|a| a.get()));
    let result = unsafe { crate::function::clorus_function_call(f.get(), call.as_ptr(), call.len() as i32) };
    if crate::error::is_exception(result) {
        Err(result)
    } else {
        Ok(result)
    }
}

impl Transaction {
    /// Commit: lock its refs, check and write them, unlock. Nothing is
    /// freed while the locks are held: freeing a ref's last reference
    /// locks that ref, so the transaction's own references to its refs and
    /// the values the commit replaced are released after the unlock.
    unsafe fn commit(mut self) -> Commit {
        let mut ids: Vec<RefId> = self.refs.keys().copied().collect();
        ids.sort_unstable();
        let mut guards = Vec::with_capacity(ids.len());
        for id in &ids {
            guards.push((*id, unsafe { ref_at(&self.refs[id]) }.lock()));
        }
        HELD.with(|held| {
            let mut held = held.borrow_mut();
            for (id, guard) in guards.iter_mut() {
                held.insert(*id, &mut **guard as *mut RefValue);
            }
        });
        let mut replaced = Vec::new();
        let outcome = unsafe { self.commit_held(&mut guards, &mut replaced) };
        HELD.with(|held| held.borrow_mut().clear());
        drop(guards);
        drop(replaced);
        drop(self);
        outcome
    }

    /// The commit with its refs locked; the values it replaces (and does
    /// not hand to watches) are put in `replaced`, to be released unlocked.
    unsafe fn commit_held(
        &mut self,
        guards: &mut [(RefId, std::sync::MutexGuard<'_, RefValue>)],
        replaced: &mut Vec<Owned>,
    ) -> Commit {
        for (id, guard) in guards.iter() {
            if self.reads.get(id).is_some_and(|(version, _)| *version != guard.version) {
                return Commit::Conflict;
            }
        }
        // The new value of each ref changed: as set, or each commuted
        // function applied again to the committed value.
        let mut changes: Vec<(RefId, Owned)> = Vec::new();
        for (id, guard) in guards.iter() {
            if let Some(value) = self.writes.get(id) {
                changes.push((*id, value.clone()));
            } else if let Some(fns) = self.commutes.get(id) {
                let mut value = unsafe { Owned::new(guard.value) };
                for (f, args) in fns {
                    match unsafe { apply(f, value.get(), args) } {
                        Ok(next) => value = Owned::take(next),
                        Err(e) => return Commit::Failed(e),
                    }
                }
                changes.push((*id, value));
            }
        }
        for (id, value) in &changes {
            if let Err(e) = unsafe { ref_at(&self.refs[id]).reference.validate(value.get()) } {
                return Commit::Failed(e);
            }
        }
        let mut notify = Vec::with_capacity(changes.len());
        for (id, value) in changes {
            let guard = &mut guards.iter_mut().find(|(i, _)| *i == id).expect("a held ref").1;
            let old = Owned::take(std::mem::replace(&mut guard.value, value.clone().into_raw()));
            guard.version += 1;
            if unsafe { ref_at(&self.refs[&id]) }.reference.has_watches() {
                notify.push((self.refs[&id].clone(), old, value));
            } else {
                replaced.push(old);
            }
        }
        Commit::Done(notify, std::mem::take(&mut self.sends))
    }
}

/// `(sync nil body)` and `dosync`: `(f)` in a transaction, run again when
/// it conflicts; in a transaction already running, `(f)` joins it. Returns
/// what `f` returns, or the exception it, a commuted function, a
/// validator or a watch threw (nothing it changed is committed, but for a
/// watch's, which is told after). Borrows `f`.
///
/// # Safety
///
/// `f` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_run_in_transaction(f: *mut Value) -> *mut Value {
    if running() {
        return unsafe { crate::function::clorus_function_call(f, std::ptr::null(), 0) };
    }
    for attempt in 0..RETRY_LIMIT {
        if attempt > 0 {
            std::thread::yield_now();
        }
        CURRENT.with(|tx| *tx.borrow_mut() = Some(Transaction::default()));
        let result = unsafe { crate::function::clorus_function_call(f, std::ptr::null(), 0) };
        let tx = CURRENT.with(|tx| tx.borrow_mut().take()).expect("the transaction it began");
        if crate::error::is_exception(result) {
            return result;
        }
        match unsafe { tx.commit() } {
            Commit::Done(notify, sends) => {
                let mut thrown = None;
                for (ref_val, old, new) in notify {
                    let told = unsafe { ref_at(&ref_val).reference.notify(ref_val.get(), old.get(), new.get()) };
                    if let Err(e) = told {
                        thrown.get_or_insert(e);
                    }
                }
                sends.into_iter().for_each(crate::agent::Dispatch::dispatch);
                return match thrown {
                    Some(e) => {
                        unsafe { clorus_release(result) };
                        e
                    }
                    None => result,
                };
            }
            Commit::Conflict => unsafe { clorus_release(result) },
            Commit::Failed(e) => {
                unsafe { clorus_release(result) };
                return e;
            }
        }
    }
    crate::error::raise(crate::error::Kind::Runtime, "Transaction failed after reaching retry limit")
}

/// Whether a transaction is running on this thread, as a boolean value
/// (for `io!`).
#[no_mangle]
pub extern "C" fn clorus_in_transaction() -> *mut Value {
    Value::boolean(running())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ref_type::{clorus_alter, clorus_commute, clorus_ref, clorus_ref_deref, clorus_ref_set};

    /// A function value calling `code`, which takes no arguments.
    fn thunk(code: unsafe extern "C" fn(*mut i8) -> *mut Value, env: *const *mut Value, n: u32) -> *mut Value {
        unsafe { crate::function::clorus_function_new(code as *const u8, 0, env, n) }
    }

    extern "C" fn inc(x: *mut Value, _env: *mut i8) -> *mut Value {
        unsafe { Value::long(crate::value::long_of(x) + 1) }
    }

    unsafe fn long_of(ref_val: *mut Value) -> i64 {
        let v = unsafe { clorus_ref_deref(ref_val) };
        let n = unsafe { crate::value::long_of(v) };
        unsafe { clorus_release(v) };
        n
    }

    static mut TEST_REF: *mut Value = std::ptr::null_mut();
    static mut TEST_INC: *mut Value = std::ptr::null_mut();

    extern "C" fn alter_test_ref(_env: *mut i8) -> *mut Value {
        unsafe {
            let result = clorus_alter(TEST_REF, TEST_INC, Value::nil());
            clorus_release(result);
            Value::nil()
        }
    }

    #[test]
    fn a_transaction_commits_and_a_change_outside_one_is_refused() {
        unsafe { TEST_REF = clorus_ref(Value::long(1)) };
        unsafe { TEST_INC = crate::function::clorus_function_new(inc as *const u8, 1, std::ptr::null(), 0) };
        let body = thunk(alter_test_ref, std::ptr::null(), 0);
        let result = unsafe { clorus_run_in_transaction(body) };
        unsafe { clorus_release(result) };
        unsafe { assert_eq!(long_of(TEST_REF), 2); }
        assert!(!running());
        let outside = unsafe { clorus_ref_set(TEST_REF, Value::long(5)) };
        assert!(crate::error::is_exception(outside));
        unsafe { clorus_release(outside) };
        unsafe { assert_eq!(long_of(TEST_REF), 2); }
        crate::value::release_all([body, unsafe { TEST_INC }, unsafe { TEST_REF }]);
    }

    #[test]
    fn a_commute_is_applied_again_to_the_value_committed_meanwhile() {
        let ref_val = unsafe { clorus_ref(Value::long(1)) };
        let f = unsafe { crate::function::clorus_function_new(inc as *const u8, 1, std::ptr::null(), 0) };
        CURRENT.with(|tx| *tx.borrow_mut() = Some(Transaction::default()));
        let here = unsafe { clorus_commute(ref_val, f, Value::nil()) };
        unsafe { assert_eq!(crate::value::long_of(here), 2); }
        unsafe { clorus_release(here) };
        // Another transaction commits 5 meanwhile.
        let r = unsafe { crate::ref_type::ref_of(ref_val) }.unwrap();
        let five = Value::long(5);
        unsafe { clorus_release(r.set_versioned(five)) };
        unsafe { clorus_release(five) };
        let tx = CURRENT.with(|tx| tx.borrow_mut().take()).unwrap();
        unsafe { assert!(matches!(tx.commit(), Commit::Done(..))); }
        unsafe { assert_eq!(long_of(ref_val), 6); }
        crate::value::release_all([f, ref_val]);
    }

    #[test]
    fn a_read_ref_changed_meanwhile_is_a_conflict() {
        let ref_val = unsafe { clorus_ref(Value::long(1)) };
        CURRENT.with(|tx| *tx.borrow_mut() = Some(Transaction::default()));
        unsafe { clorus_release(clorus_ref_deref(ref_val)) };
        let r = unsafe { crate::ref_type::ref_of(ref_val) }.unwrap();
        let two = Value::long(2);
        unsafe { clorus_release(r.set_versioned(two)) };
        unsafe { clorus_release(two) };
        let tx = CURRENT.with(|tx| tx.borrow_mut().take()).unwrap();
        unsafe { assert!(matches!(tx.commit(), Commit::Conflict)); }
        unsafe { clorus_release(ref_val) };
    }

    /// Many threads move amounts between two refs, each transfer one
    /// transaction: if a commit were not atomic across both refs, the
    /// total would drift.
    #[test]
    fn concurrent_transfers_keep_the_total() {
        const START: i64 = 500;
        const THREADS: usize = 8;
        const TRANSFERS: usize = 300;
        {
            let a = unsafe { clorus_ref(Value::long(START)) } as usize;
            let b = unsafe { clorus_ref(Value::long(START)) } as usize;
            let handles: Vec<_> = (0..THREADS)
                .map(|t| {
                    std::thread::spawn(move || {
                        let (a, b) = (a as *mut Value, b as *mut Value);
                        let mut seed: u64 = 0x9E3779B97F4A7C15u64.wrapping_add(t as u64);
                        for _ in 0..TRANSFERS {
                            seed ^= seed << 13;
                            seed ^= seed >> 7;
                            seed ^= seed << 17;
                            let amount = 1 + (seed % 5) as i64;
                            loop {
                                CURRENT.with(|tx| *tx.borrow_mut() = Some(Transaction::default()));
                                let (x, y) = (unsafe { long_of(a) }, unsafe { long_of(b) });
                                let (nx, ny) = (Value::long(x - amount), Value::long(y + amount));
                                unsafe { clorus_release(clorus_ref_set(a, nx)) };
                                unsafe { clorus_release(clorus_ref_set(b, ny)) };
                                unsafe { clorus_release(nx) };
                                unsafe { clorus_release(ny) };
                                let tx = CURRENT.with(|tx| tx.borrow_mut().take()).unwrap();
                                if unsafe { matches!(tx.commit(), Commit::Done(..)) } {
                                    break;
                                }
                            }
                        }
                    })
                })
                .collect();
            handles.into_iter().for_each(|h| h.join().unwrap());
            let (a, b) = (a as *mut Value, b as *mut Value);
            unsafe { assert_eq!(long_of(a) + long_of(b), 2 * START); }
            unsafe { clorus_release(a) };
            unsafe { clorus_release(b) };
        }
    }
}
