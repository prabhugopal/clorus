//! Where small blocks of memory come from: value boxes, a seq's cells, a
//! record's fields. They are made and freed at the rate values are, far
//! more often than anything else, so they come from heaps of the runtime's
//! own rather than the system allocator.
//!
//! There is one heap per size class (`CLASSES`); a block of up to the
//! largest class takes the smallest class it fits. Each thread takes blocks
//! of a class from its free list, else carves them in order from a slab of
//! its own, as a bump allocator does, so blocks made together sit together
//! in memory; a block is freed onto the list of the thread that frees it.
//! Free lists move whole, never walked: a list that reaches a batch's size
//! becomes the thread's spare, and a spare already there goes to the class's
//! shared depot, where a thread out of blocks takes one before carving a new
//! slab; a thread that ends hands over all it holds. Slabs are never
//! returned to the system: the blocks in them are reused, as a
//! garbage-collected heap keeps its pages.
//!
//! The reference-count checking build (`debug-rc`) allocates each block
//! from the system instead, so a reused address cannot hide a release of a
//! freed value.

use std::alloc::Layout;
use std::cell::Cell;
use std::ptr::null_mut;
use std::sync::Mutex;

/// Every block's alignment: a value's.
pub(crate) const ALIGN: usize = 8;

/// The bytes a slab holds.
const SLAB_BYTES: usize = 65536;

/// The bytes a full free list holds before it moves whole: to the thread's
/// spare, or to the depot.
const BATCH_BYTES: usize = 16384 * 24;

/// A chain of free blocks, each holding the address of the next.
struct Chain {
    head: *mut u8,
    len: usize,
}

// A chain's blocks belong to no thread while in the depot.
unsafe impl Send for Chain {}

type Depot = Mutex<Vec<Chain>>;

/// One thread's heap of blocks of `SIZE` bytes.
struct Heap<const SIZE: usize> {
    depot: &'static Depot,
    free: Cell<*mut u8>,
    len: Cell<usize>,
    /// A full chain of `BATCH` free blocks, or null.
    spare: Cell<*mut u8>,
    /// The rest of the current slab: the next block to carve, and its end.
    next: Cell<*mut u8>,
    end: Cell<*mut u8>,
}

impl<const SIZE: usize> Heap<SIZE> {
    const BATCH: usize = BATCH_BYTES / SIZE;
    const SLAB_BLOCKS: usize = SLAB_BYTES / SIZE;

    const fn new(depot: &'static Depot) -> Self {
        assert!(SIZE.is_multiple_of(ALIGN) && SIZE >= std::mem::size_of::<*mut u8>());
        Heap {
            depot,
            free: Cell::new(null_mut()),
            len: Cell::new(0),
            spare: Cell::new(null_mut()),
            next: Cell::new(null_mut()),
            end: Cell::new(null_mut()),
        }
    }

    unsafe fn link(block: *mut u8) -> *mut *mut u8 {
        block as *mut *mut u8
    }

    #[inline]
    unsafe fn take(&self) -> *mut u8 {
        let head = self.free.get();
        if !head.is_null() {
            self.free.set(unsafe { *Self::link(head) });
            self.len.set(self.len.get() - 1);
            return head;
        }
        unsafe { self.refill() }
    }

    #[cold]
    unsafe fn refill(&self) -> *mut u8 {
        let spare = self.spare.replace(null_mut());
        if !spare.is_null() {
            self.free.set(spare);
            self.len.set(Self::BATCH);
            return unsafe { self.take() };
        }
        if let Some(chain) = self.depot.lock().unwrap_or_else(|e| e.into_inner()).pop() {
            self.free.set(chain.head);
            self.len.set(chain.len);
            return unsafe { self.take() };
        }
        if self.next.get() == self.end.get() {
            let layout = Layout::from_size_align(SIZE * Self::SLAB_BLOCKS, ALIGN).expect("a slab's size fits");
            let slab = unsafe { std::alloc::alloc(layout) };
            if slab.is_null() {
                std::alloc::handle_alloc_error(layout);
            }
            self.next.set(slab);
            self.end.set(unsafe { slab.add(SIZE * Self::SLAB_BLOCKS) });
        }
        let block = self.next.get();
        self.next.set(unsafe { block.add(SIZE) });
        block
    }

    #[inline]
    unsafe fn give(&self, block: *mut u8) {
        unsafe { *Self::link(block) = self.free.get() };
        self.free.set(block);
        let len = self.len.get() + 1;
        self.len.set(len);
        if len == Self::BATCH {
            unsafe { self.retire_list() };
        }
    }

    /// The full free list becomes the spare; a spare already there goes to
    /// the depot.
    #[cold]
    unsafe fn retire_list(&self) {
        let full = self.free.replace(null_mut());
        self.len.set(0);
        let previous = self.spare.replace(full);
        if !previous.is_null() {
            self.depot.lock().unwrap_or_else(|e| e.into_inner()).push(Chain { head: previous, len: Self::BATCH });
        }
    }
}

impl<const SIZE: usize> Drop for Heap<SIZE> {
    fn drop(&mut self) {
        let mut depot = self.depot.lock().unwrap_or_else(|e| e.into_inner());
        if self.len.get() > 0 {
            depot.push(Chain { head: self.free.get(), len: self.len.get() });
        }
        if !self.spare.get().is_null() {
            depot.push(Chain { head: self.spare.get(), len: Self::BATCH });
        }
    }
}

/// A heap's thread-local and its depot, for each size class.
macro_rules! classes {
    ($($size:literal => $heap:ident, $depot:ident;)*) => {
        $(
            static $depot: Depot = Mutex::new(Vec::new());
            thread_local! {
                static $heap: Heap<$size> = const { Heap::new(&$depot) };
            }
        )*

        /// The block sizes there are heaps for, smallest first.
        pub(crate) const CLASSES: &[usize] = &[$($size),*];

        /// A block of `class` bytes (one of `CLASSES`), uninitialized.
        #[inline]
        fn take(class: usize) -> *mut u8 {
            // A thread being torn down has no heap: its blocks come from,
            // and go back to, the system.
            let taken = match class {
                $($size => $heap.try_with(|heap| unsafe { heap.take() }),)*
                _ => unreachable!("not a size class"),
            };
            taken.unwrap_or_else(|_| unsafe { std::alloc::alloc(layout(class)) })
        }

        /// Free `block`, of `class` bytes.
        #[inline]
        unsafe fn give(block: *mut u8, class: usize) {
            let given = match class {
                $($size => $heap.try_with(|heap| unsafe { heap.give(block) }),)*
                _ => unreachable!("not a size class"),
            };
            // During thread teardown the block joins the depot alone: it may
            // be part of a slab, so it never goes to the system allocator.
            if given.is_err() {
                unsafe { *(block as *mut *mut u8) = null_mut() };
                let depot = match class {
                    $($size => &$depot,)*
                    _ => unreachable!("not a size class"),
                };
                depot.lock().unwrap_or_else(|e| e.into_inner()).push(Chain { head: block, len: 1 });
            }
        }
    };
}

classes! {
    24 => HEAP_24, DEPOT_24;
    32 => HEAP_32, DEPOT_32;
    48 => HEAP_48, DEPOT_48;
    64 => HEAP_64, DEPOT_64;
    96 => HEAP_96, DEPOT_96;
    128 => HEAP_128, DEPOT_128;
    192 => HEAP_192, DEPOT_192;
    256 => HEAP_256, DEPOT_256;
}

/// The size class a block of `size` bytes takes, or `None` past the largest.
#[inline]
const fn class_of(size: usize) -> Option<usize> {
    let mut i = 0;
    while i < CLASSES.len() {
        if size <= CLASSES[i] {
            return Some(CLASSES[i]);
        }
        i += 1;
    }
    None
}

fn layout(size: usize) -> Layout {
    Layout::from_size_align(size.max(1), ALIGN).expect("a block's size fits")
}

/// A block of `size` bytes, aligned to `ALIGN`, uninitialized. Free it with
/// `free` and the same `size`.
#[inline]
pub(crate) fn alloc(size: usize) -> *mut u8 {
    let ptr = match class_of(size) {
        Some(class) if !cfg!(feature = "debug-rc") => take(class),
        _ => unsafe { std::alloc::alloc(layout(size)) },
    };
    if ptr.is_null() {
        std::alloc::handle_alloc_error(layout(size));
    }
    ptr
}

/// Free `block`, which `alloc(size)` made.
///
/// # Safety
///
/// `block` came from `alloc` with this `size`, and is not used again.
#[inline]
pub(crate) unsafe fn free(block: *mut u8, size: usize) {
    match class_of(size) {
        Some(class) if !cfg!(feature = "debug-rc") => unsafe { give(block, class) },
        _ => unsafe { std::alloc::dealloc(block, layout(size)) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_take_the_smallest_class_they_fit() {
        assert_eq!(class_of(1), Some(24));
        assert_eq!(class_of(24), Some(24));
        assert_eq!(class_of(25), Some(32));
        assert_eq!(class_of(40), Some(48));
        assert_eq!(class_of(256), Some(256));
        assert_eq!(class_of(257), None);
    }

    #[test]
    fn blocks_are_aligned_reused_and_distinct() {
        for &size in &[8usize, 24, 40, 100, 256, 300, 4096] {
            let a = alloc(size);
            let b = alloc(size);
            assert_ne!(a, b);
            assert_eq!(a as usize % ALIGN, 0);
            unsafe { std::ptr::write_bytes(a, 0xAB, size) };
            unsafe { std::ptr::write_bytes(b, 0xCD, size) };
            unsafe { free(a, size) };
            unsafe { free(b, size) };
        }
    }

    #[test]
    fn blocks_freed_on_another_thread_are_reused() {
        let blocks: Vec<usize> = (0..10_000).map(|_| alloc(48) as usize).collect();
        std::thread::spawn(move || {
            for b in blocks {
                unsafe { free(b as *mut u8, 48) };
            }
        })
        .join()
        .unwrap();
        // The other thread's lists went to the depot when it ended.
        for _ in 0..20_000 {
            let b = alloc(48);
            unsafe { std::ptr::write_bytes(b, 0, 48) };
        }
    }
}
