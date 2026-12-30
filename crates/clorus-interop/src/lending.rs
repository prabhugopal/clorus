//! Buffers (`rust/buffer`) lent to a Rust call: a `&[T]` or `&mut [T]`
//! parameter given a buffer of `T`s is its own elements, borrowed shared
//! or exclusively until the call ends, not a copy as an array's is.
//!
//! Each Rust call ([`crate::call`]) keeps the borrows its arguments took,
//! and ends them when it returns, fails or panics. A borrow conflicting
//! with one this thread holds (the same buffer as `&mut` and `&`, a
//! callback reading a buffer its caller lent `&mut`) is an `:illegal-state`
//! error at once, as Rust would not compile it and waiting would never
//! end. One another thread holds is waited for, holding none of the call's
//! own meanwhile: the call gives back what it took, then takes it all
//! again with the new one in the buffers' order, so two calls lending the
//! same buffers in different orders never wait for each other forever.
//! The slices already made are unused until the call runs, so giving
//! their borrows back for a while is safe.

use crate::*;
use std::cell::RefCell;

/// A buffer an argument borrowed for the call.
struct Lent {
    value: RawValue,
    id: usize,
    exclusive: bool,
}

thread_local! {
    /// The borrows of each Rust call this thread is in, innermost last.
    static CALLS: RefCell<Vec<Vec<Lent>>> = const { RefCell::new(Vec::new()) };
}

/// A Rust call's borrows, ended when it is dropped.
pub(crate) struct Call(());

impl Call {
    pub(crate) fn enter() -> Call {
        CALLS.with(|calls| calls.borrow_mut().push(Vec::new()));
        Call(())
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let lent = CALLS.with(|calls| calls.borrow_mut().pop()).unwrap_or_default();
        release(&lent);
    }
}

fn release(lent: &[Lent]) {
    for l in lent.iter().rev() {
        // SAFETY: a borrow this thread took of a buffer the call's
        // argument holds, live until the call ends.
        unsafe { (api().buffer_release)(l.value, l.exclusive) };
    }
}

/// The buffer `value` is, when it holds `element`s.
pub(crate) fn buffer_of(value: RawValue, element: ArrayElement) -> Option<BufferInfo> {
    let mut info = BufferInfo { id: 0, data: std::ptr::null_mut(), len: 0, element: 0 };
    // SAFETY: a live value; the runtime fills `info` for a buffer.
    (unsafe { (api().buffer_info)(value, &mut info) } && info.element == element as u32).then_some(info)
}

/// Borrow a buffer: Ok(true) when taken, Ok(false) when another thread's
/// borrow is in the way and `wait` is false.
fn borrow(value: RawValue, exclusive: bool, wait: bool) -> Result<bool, Error> {
    let mut error = RawValue(std::ptr::null_mut());
    // SAFETY: a live value; on a conflict the runtime sets `error` to an
    // exception, owned.
    match unsafe { (api().buffer_borrow)(value, exclusive, wait, &mut error) } {
        b if b == BufferBorrow::Borrowed as u32 => Ok(true),
        b if b == BufferBorrow::Busy as u32 && !wait => Ok(false),
        _ if !error.0.is_null() => Err(Error::Raised(unsafe { Owned::from_raw(error) })),
        _ => Err(Error::new(ErrorKind::IllegalState, "a buffer could not be borrowed")),
    }
}

/// Lend the buffer `value` (described by `info`) to the Rust call this
/// thread is in, shared or exclusively, until it ends.
pub(crate) fn lend(value: RawValue, info: &BufferInfo, exclusive: bool) -> Result<(), Error> {
    if CALLS.with(|calls| calls.borrow().is_empty()) {
        return Err(Error::new(ErrorKind::IllegalState, "a buffer is lent only to a Rust call's arguments"));
    }
    let new = Lent { value, id: info.id, exclusive };
    if borrow(value, exclusive, false)? {
        CALLS.with(|calls| calls.borrow_mut().last_mut().expect("in a call").push(new));
        return Ok(());
    }
    // Another thread holds it: give back this call's borrows, then take
    // them all again, the new one too, in the buffers' order.
    let mut lent = CALLS.with(|calls| std::mem::take(calls.borrow_mut().last_mut().expect("in a call")));
    release(&lent);
    lent.push(new);
    lent.sort_by_key(|l| l.id);
    let mut taken = Vec::with_capacity(lent.len());
    let mut failed = None;
    for l in lent {
        match borrow(l.value, l.exclusive, true) {
            Ok(_) => taken.push(l),
            Err(error) => {
                failed = Some(error);
                break;
            }
        }
    }
    // What was taken is the call's, ended with it, failed or not.
    CALLS.with(|calls| *calls.borrow_mut().last_mut().expect("in a call") = taken);
    failed.map_or(Ok(()), Err)
}
