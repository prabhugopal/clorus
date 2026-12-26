//! Running out of stack, as the JVM: a `StackOverflowError` the program can
//! catch, not a crash. Native code cannot throw from the signal a guard page
//! raises, so (as LuaJIT and Go do) each compiled function checks on entry
//! that the stack has room: when what is left of its thread's stack falls
//! below a reserve, the call raises instead of running, and the error
//! unwinds through returns, which need no more stack.

use crate::value::Value;
use std::cell::Cell;

thread_local! {
    /// The lowest stack address a call may start at on this thread: the
    /// stack's end plus the reserve; 0 until it is first read.
    static LIMIT: Cell<usize> = const { Cell::new(0) };
}

/// The reserve kept below the limit, for the runtime's own frames (the
/// printer, hashing, freeing) and unwinding: an eighth of the stack, from
/// 64 KiB to 1 MiB.
fn reserve(size: usize) -> usize {
    (size / 8).clamp(64 * 1024, 1024 * 1024)
}

#[cfg(target_os = "macos")]
fn bounds() -> Option<(usize, usize)> {
    extern "C" {
        fn pthread_self() -> usize;
        fn pthread_get_stackaddr_np(thread: usize) -> *mut u8;
        fn pthread_get_stacksize_np(thread: usize) -> usize;
    }
    unsafe {
        let thread = pthread_self();
        let top = pthread_get_stackaddr_np(thread) as usize;
        let size = pthread_get_stacksize_np(thread);
        (top > size && size > 0).then(|| (top - size, size))
    }
}

#[cfg(target_os = "linux")]
fn bounds() -> Option<(usize, usize)> {
    // pthread_attr_t is 56 bytes on 64-bit glibc and musl; 64 is enough.
    #[repr(C, align(8))]
    struct Attr([u8; 64]);
    extern "C" {
        fn pthread_self() -> usize;
        fn pthread_getattr_np(thread: usize, attr: *mut Attr) -> i32;
        fn pthread_attr_getstack(attr: *const Attr, addr: *mut *mut u8, size: *mut usize) -> i32;
        fn pthread_attr_destroy(attr: *mut Attr) -> i32;
    }
    unsafe {
        let mut attr = Attr([0; 64]);
        if pthread_getattr_np(pthread_self(), &mut attr) != 0 {
            return None;
        }
        let (mut low, mut size) = (std::ptr::null_mut(), 0usize);
        let ok = pthread_attr_getstack(&attr, &mut low, &mut size) == 0;
        pthread_attr_destroy(&mut attr);
        (ok && size > 0).then_some((low as usize, size))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn bounds() -> Option<(usize, usize)> {
    None
}

/// This thread's limit, found once.
fn limit() -> usize {
    LIMIT.with(|limit| {
        if limit.get() == 0 {
            // Unknown bounds: no limit (1, below every address).
            limit.set(bounds().map_or(1, |(low, size)| low + reserve(size)));
        }
        limit.get()
    })
}

/// Called on entry to every compiled function: nil (null) when the stack
/// has room for it, else a StackOverflowError to raise.
#[no_mangle]
pub extern "C" fn clorus_stack_check() -> *mut Value {
    let here = 0u8;
    if (&here as *const u8 as usize) > limit() {
        return std::ptr::null_mut();
    }
    crate::error::raise_without_message(crate::error::Kind::StackOverflow)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_room_at_the_top_of_a_thread() {
        assert!(clorus_stack_check().is_null());
        std::thread::spawn(|| assert!(clorus_stack_check().is_null())).join().unwrap();
    }

    #[test]
    fn finds_this_threads_stack() {
        let (low, size) = bounds().expect("bounds on this platform");
        let here = 0u8;
        let here = &here as *const u8 as usize;
        assert!(low < here && here < low + size, "{low:x} < {here:x} < {:x}", low + size);
    }
}
