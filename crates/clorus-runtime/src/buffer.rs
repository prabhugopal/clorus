//! Buffers (`rust/buffer`): fixed-size runs of primitive elements whose
//! memory Rust owns, lent to Rust functions without copying.
//!
//! A Clorus array is copied each time a Rust function takes it as a slice
//! (see `clorus_interop::FromArg`), as any Clorus code may write it at any
//! time. A buffer is lent instead: a call taking `&[f32]` borrows its
//! elements shared, one taking `&mut [f32]` borrows them exclusively, as
//! Rust's rules say, checked as the buffer is used. A borrow another
//! thread holds is waited for; one this thread holds that conflicts is an
//! `:illegal-state` error (Rust would not compile it), so a callback that
//! reads a buffer the call lent `&mut` fails at once rather than hang.
//!
//! Clorus code reads a buffer through `count` (its fixed length, no
//! borrow), `nth` (one element, under a short shared borrow), and `seq`,
//! `vec` and the array constructors (`float-array`), which copy it under
//! one shared borrow: a snapshot, never a view that a later write changes.

use crate::array::Kind;
use crate::host::HostObject;
use crate::interfaces::{Counted, ILookup, Indexed, Raises, Seqable, ValueType};
use crate::value::{release_all, Value};
use std::cell::UnsafeCell;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::thread::ThreadId;

pub(crate) struct Buffer {
    kind: Kind,
    len: usize,
    /// The elements, laid out as Rust's `[T]` (see `Array::element_size`),
    /// in words so every element type is aligned. Never moves.
    words: UnsafeCell<Box<[u64]>>,
    borrows: Mutex<Borrows>,
    released: Condvar,
}

#[derive(Default)]
struct Borrows {
    /// One entry per shared borrow, by the thread holding it.
    shared: Vec<ThreadId>,
    exclusive: Option<ThreadId>,
}

/// Why a borrow was not taken (see `clorus_interop::BufferBorrow`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum Conflict {
    /// This thread holds the buffer borrowed exclusively (`&mut`).
    BorrowedMutably = 1,
    /// This thread holds the buffer borrowed shared, and asked for `&mut`.
    Borrowed = 2,
    /// Another thread holds a borrow it conflicts with, and the caller
    /// asked not to wait.
    Busy = 3,
}

// The elements are reached only under the borrows (see `borrow`), plain
// numbers any thread may read or write in turn.
unsafe impl Send for Buffer {}
unsafe impl Sync for Buffer {}

impl Buffer {
    /// `len` zeroed elements of a primitive `kind`.
    fn zeroed(kind: Kind, len: usize) -> Buffer {
        let bytes = len * crate::array::Array::element_size(kind);
        let words = vec![0u64; bytes.div_ceil(8)].into_boxed_slice();
        Buffer { kind, len, words: UnsafeCell::new(words), borrows: Mutex::default(), released: Condvar::new() }
    }

    /// A buffer holding a copy of `array`'s elements; None for an object
    /// array.
    fn of_array(array: &crate::array::Array) -> Option<Buffer> {
        let buffer = Buffer::zeroed(array.kind(), array.len());
        // SAFETY: room for its elements, aligned (words), reached by
        // nothing else yet.
        (unsafe { array.copy_elements_to(buffer.data()) })?;
        Some(buffer)
    }

    pub(crate) fn kind(&self) -> Kind {
        self.kind
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Where its elements are: read or written only under a borrow.
    pub(crate) fn data(&self) -> *mut u8 {
        // SAFETY: the box never moves or changes size; only its address
        // is taken here.
        unsafe { (*self.words.get()).as_mut_ptr() as *mut u8 }
    }

    fn lock(&self) -> MutexGuard<'_, Borrows> {
        self.borrows.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Borrow its elements, exclusively or shared: a conflict with this
    /// thread's own borrow is an error, as waiting for it would never end;
    /// another thread's is waited for when `wait`, else `Busy`.
    pub(crate) fn borrow(&self, exclusive: bool, wait: bool) -> Result<(), Conflict> {
        let me = std::thread::current().id();
        let mut borrows = self.lock();
        loop {
            if borrows.exclusive == Some(me) {
                return Err(Conflict::BorrowedMutably);
            }
            if exclusive && borrows.shared.contains(&me) {
                return Err(Conflict::Borrowed);
            }
            let free = borrows.exclusive.is_none() && (!exclusive || borrows.shared.is_empty());
            if free {
                if exclusive {
                    borrows.exclusive = Some(me);
                } else {
                    borrows.shared.push(me);
                }
                return Ok(());
            }
            if !wait {
                return Err(Conflict::Busy);
            }
            borrows = self.released.wait(borrows).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// End a borrow `borrow` gave this thread.
    pub(crate) fn release(&self, exclusive: bool) {
        let me = std::thread::current().id();
        let mut borrows = self.lock();
        if exclusive {
            if borrows.exclusive == Some(me) {
                borrows.exclusive = None;
            }
        } else if let Some(at) = borrows.shared.iter().position(|t| *t == me) {
            borrows.shared.swap_remove(at);
        }
        drop(borrows);
        self.released.notify_all();
    }

    /// `f` of its elements, borrowed shared for the call (Clorus code's
    /// reads): an `:illegal-state` error when this thread holds them
    /// borrowed `&mut`, as in a callback of the Rust call that does.
    fn reading<T>(&self, f: impl FnOnce(*const u8) -> T) -> Raises<T> {
        match self.borrow(false, true) {
            Ok(()) => {
                let result = f(self.data());
                self.release(false);
                Ok(result)
            }
            Err(conflict) => Err(crate::error::raise(crate::error::Kind::IllegalState, &self.conflict_message(conflict))),
        }
    }

    /// What a conflicting borrow says.
    pub(crate) fn conflict_message(&self, conflict: Conflict) -> String {
        match conflict {
            Conflict::BorrowedMutably => format!("the {} is lent as &mut to a Rust call this thread is in", self.describe()),
            Conflict::Borrowed => format!("the {} is borrowed by a Rust call this thread is in, and cannot be lent as &mut", self.describe()),
            Conflict::Busy => format!("the {} is borrowed by another thread", self.describe()),
        }
    }

    /// `a buffer of 3 floats`.
    fn describe(&self) -> String {
        format!("buffer of {} {}s", self.len, self.kind.name())
    }

    /// Element `i` as a value, read at `data`.
    ///
    /// # Safety
    ///
    /// `data` is its elements, borrowed, and `i < len`.
    unsafe fn element(&self, data: *const u8, i: usize) -> *mut Value {
        unsafe {
            match self.kind {
                Kind::Boolean => Value::boolean(*data.add(i) != 0),
                Kind::Byte => Value::long(i64::from(*(data as *const i8).add(i))),
                Kind::Char => Value::char(char::from_u32(*(data as *const u32).add(i)).unwrap_or('\0')),
                Kind::Short => Value::long(i64::from(*(data as *const i16).add(i))),
                Kind::Int => Value::long(i64::from(*(data as *const i32).add(i))),
                Kind::Long => Value::long(*(data as *const i64).add(i)),
                // As an array's float: the double it widens to exactly.
                Kind::Float => Value::double(f64::from(*(data as *const f32).add(i))),
                Kind::Double => Value::double(*(data as *const f64).add(i)),
                Kind::Object => unreachable!("a buffer holds a primitive kind"),
            }
        }
    }

    /// A copy of it as an array of its kind, made under one shared borrow.
    pub(crate) fn to_array(&self) -> Raises<crate::array::Array> {
        // SAFETY: its elements, borrowed for the copy.
        self.reading(|data| unsafe { crate::array::Array::from_elements(self.kind, data, self.len) })
    }

    /// Its elements as values, copied under one shared borrow.
    fn items(&self) -> Raises<Vec<*mut Value>> {
        // SAFETY: its elements, borrowed for the reads; each `i < len`.
        self.reading(|data| (0..self.len).map(|i| unsafe { self.element(data, i) }).collect())
    }
}

impl HostObject for Buffer {
    fn class(&self) -> &'static str {
        "Buffer"
    }

    unsafe fn method(&self, _this: *mut Value, _name: &str, _args: &[*mut Value]) -> Option<*mut Value> {
        None
    }

    fn text(&self) -> Option<String> {
        Some(self.describe())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The buffer `val` is, borrowed.
pub(crate) unsafe fn buffer_of<'a>(val: *mut Value) -> Option<&'a Buffer> {
    unsafe { crate::host::downcast::<Buffer>(val) }
}

/// What `val` is to Clojure's `RT` when it is a buffer.
pub(crate) unsafe fn value_type(val: *mut Value) -> Option<&'static dyn ValueType> {
    (unsafe { buffer_of(val) }).map(|_| &BUFFER as &'static dyn ValueType)
}

static BUFFER: BufferType = BufferType;

/// What a buffer is to Clojure's `RT`, as an array is: it counts, has
/// items by index and as a seq, and `get` looks up an index.
struct BufferType;

unsafe fn buffer<'a>(this: *mut Value) -> &'a Buffer {
    (unsafe { buffer_of(this) }).expect("a buffer")
}

impl ValueType for BufferType {
    fn seqable(&self) -> Option<&dyn Seqable> {
        Some(self)
    }
    fn counted(&self) -> Option<&dyn Counted> {
        Some(self)
    }
    fn indexed(&self) -> Option<&dyn Indexed> {
        Some(self)
    }
    fn lookup(&self) -> Option<&dyn ILookup> {
        Some(self)
    }
}

impl Seqable for BufferType {
    /// A snapshot: its items copied now, so neither a later write nor a
    /// borrow held by an unrealized seq.
    unsafe fn seq(&self, this: *mut Value) -> Raises<*mut Value> {
        let b = unsafe { buffer(this) };
        if b.len() == 0 {
            return Ok(Value::nil());
        }
        let items = b.items()?;
        let seq = unsafe { crate::interfaces::list_seq(&items) };
        release_all(items);
        Ok(seq)
    }
}

impl Counted for BufferType {
    /// Its length, which never changes: no borrow.
    unsafe fn count(&self, this: *mut Value) -> Raises<i64> {
        Ok(unsafe { buffer(this) }.len() as i64)
    }
}

impl Indexed for BufferType {
    unsafe fn nth(&self, this: *mut Value, index: i64) -> Raises<Option<*mut Value>> {
        let b = unsafe { buffer(this) };
        if index < 0 || index as usize >= b.len() {
            return Ok(None);
        }
        // SAFETY: its elements, borrowed for the read; the index is in bounds.
        b.reading(|data| Some(unsafe { b.element(data, index as usize) }))
    }
}

impl ILookup for BufferType {
    unsafe fn val_at(&self, this: *mut Value, key: *mut Value) -> Raises<Option<*mut Value>> {
        match unsafe { crate::host::int_arg(key) } {
            Some(i) => unsafe { self.nth(this, i) },
            None => Ok(None),
        }
    }
}

fn error(message: impl Into<String>) -> *mut Value {
    crate::error::raise(crate::error::Kind::IllegalArgument, &message.into())
}

/// The primitive kind a keyword names, as `vector-of` names them (`:float`).
unsafe fn kind_named(kind: *mut Value) -> Result<Kind, *mut Value> {
    let is_keyword = !kind.is_null() && unsafe { crate::value::tag_of(kind) } == crate::value::ValueTag::Keyword;
    // SAFETY: a keyword, borrowed for the call.
    let named = is_keyword.then(|| Kind::named(unsafe { (*kind).as_keyword() }));
    match named {
        Some(kind) if kind != Kind::Object => Ok(kind),
        _ => Err(error(format!(
            "rust/buffer's type is one of :boolean :byte :char :short :int :long :float :double, not {}",
            crate::error::described(kind)
        ))),
    }
}

/// `(rust/buffer array)`: a buffer holding a copy of a primitive array's
/// elements, of its type.
///
/// # Safety
///
/// `array` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_buffer_of(array: *mut Value) -> *mut Value {
    match (unsafe { crate::array::array_of(array) }).and_then(Buffer::of_array) {
        Some(buffer) => crate::host::host_value(buffer),
        None => error(format!(
            "rust/buffer takes a primitive array, or a type and a size or collection, not {}",
            crate::error::described(array)
        )),
    }
}

/// `(rust/buffer type size-or-coll)`: `size` zeroed elements of `type`
/// (`:float`), or the items of a collection converted as `float-array`
/// converts them.
///
/// # Safety
///
/// `kind` and `size_or_coll` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_buffer_new(kind: *mut Value, size_or_coll: *mut Value) -> *mut Value {
    let kind = match unsafe { kind_named(kind) } {
        Ok(kind) => kind,
        Err(raised) => return raised,
    };
    if let Some(n) = unsafe { crate::host::int_arg(size_or_coll) } {
        if n < 0 {
            return error(format!("negative buffer size: {n}"));
        }
        return crate::host::host_value(Buffer::zeroed(kind, n as usize));
    }
    // Converted as an array of the type converts it, then copied.
    let name = Value::string(kind.name());
    let array = unsafe { crate::array::clorus_array_new(name, size_or_coll) };
    unsafe { crate::value::clorus_release(name) };
    if crate::error::is_exception(array) {
        return array;
    }
    let buffer = unsafe { clorus_buffer_of(array) };
    unsafe { crate::value::clorus_release(array) };
    buffer
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn borrows_follow_rusts_rules_on_one_thread() {
        let b = Buffer::zeroed(Kind::Float, 3);
        assert_eq!(b.borrow(false, false), Ok(()));
        assert_eq!(b.borrow(false, false), Ok(()), "shared twice");
        assert_eq!(b.borrow(true, false), Err(Conflict::Borrowed), "&mut while shared");
        b.release(false);
        b.release(false);
        assert_eq!(b.borrow(true, false), Ok(()));
        assert_eq!(b.borrow(false, true), Err(Conflict::BorrowedMutably), "never waits for itself");
        assert_eq!(b.borrow(true, true), Err(Conflict::BorrowedMutably));
        b.release(true);
        assert_eq!(b.borrow(true, false), Ok(()), "usable again");
        b.release(true);
    }

    #[test]
    fn another_threads_borrow_is_waited_for() {
        let b = Arc::new(Buffer::zeroed(Kind::Double, 2));
        assert_eq!(b.borrow(true, false), Ok(()));
        let other = Arc::clone(&b);
        let busy = std::thread::spawn(move || other.borrow(false, false)).join().unwrap();
        assert_eq!(busy, Err(Conflict::Busy));
        let other = Arc::clone(&b);
        let waiter = std::thread::spawn(move || {
            let r = other.borrow(false, true);
            other.release(false);
            r
        });
        std::thread::sleep(std::time::Duration::from_millis(20));
        b.release(true);
        assert_eq!(waiter.join().unwrap(), Ok(()));
    }

    #[test]
    fn elements_are_laid_out_as_a_slice() {
        let b = Buffer::zeroed(Kind::Int, 5);
        assert_eq!(b.len(), 5);
        assert_eq!(b.data() as usize % std::mem::align_of::<i64>(), 0);
        let empty = Buffer::zeroed(Kind::Long, 0);
        assert_eq!(empty.len(), 0);
        assert!(!empty.data().is_null());
    }
}
