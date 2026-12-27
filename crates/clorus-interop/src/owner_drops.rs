//! Drops of Rust values that are not `Send`, made on a thread other than
//! theirs. Dropping such a value off its thread is unsound (an `Rc`'s count
//! is not atomic; a GUI object belongs to its event loop's thread), so the
//! drop is handed to the value's own thread, which runs it the next time it
//! enters interop code ([`drain`]: a call into Clorus, a new handle, a drop)
//! or when it ends. A value whose thread has ended is leaked: no thread is
//! left that may drop it.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::ThreadId;

/// A drop to run on another thread: the object and its drop, moved there
/// untouched.
struct Pending {
    object: *mut c_void,
    drop: unsafe fn(*mut c_void),
}

// SAFETY: a `Pending` is only moved between threads; its object is reached
// only by `drop`, run on the thread the object belongs to.
unsafe impl Send for Pending {}

/// One thread's pending drops.
#[derive(Default)]
struct Queue {
    pending: Mutex<Vec<Pending>>,
    /// `pending`'s length, read without the lock on every [`drain`].
    len: AtomicUsize,
}

impl Queue {
    fn run(&self) {
        if self.len.load(Ordering::Acquire) == 0 {
            return;
        }
        // Taken, then run without the lock: a drop may drop other values.
        let pending = std::mem::take(&mut *self.pending.lock().unwrap_or_else(|e| e.into_inner()));
        self.len.fetch_sub(pending.len(), Ordering::AcqRel);
        for Pending { object, drop } in pending {
            // SAFETY: queued for this thread, the one `object` belongs to.
            unsafe { drop(object) };
        }
    }
}

/// The queue of each living thread that owns values that are not `Send`.
/// A thread is listed from its first such value to its end, so a drop sent
/// to a thread that has ended finds no queue.
static QUEUES: LazyLock<Mutex<HashMap<ThreadId, Arc<Queue>>>> = LazyLock::new(Default::default);

fn queues() -> std::sync::MutexGuard<'static, HashMap<ThreadId, Arc<Queue>>> {
    QUEUES.lock().unwrap_or_else(|e| e.into_inner())
}

/// This thread's queue, listed while the thread lives: unlisted, then run,
/// as the thread ends.
struct Mine(Arc<Queue>);

impl Mine {
    fn listed() -> Mine {
        let queue = Arc::new(Queue::default());
        queues().insert(std::thread::current().id(), queue.clone());
        Mine(queue)
    }
}

impl Drop for Mine {
    fn drop(&mut self) {
        // Unlisted first, under the lock `send` takes: a drop sent after
        // this finds no queue, and every one sent before it is run here.
        queues().remove(&std::thread::current().id());
        self.0.run();
    }
}

thread_local! {
    static MINE: Mine = Mine::listed();
}

/// List this thread as owning values that are not `Send`, so another thread
/// can send their drops here. Called as such a value is made.
pub(crate) fn own() {
    let _ = MINE.try_with(|_| ());
}

/// Hand `object`'s drop to `owner`, to run there; false when `owner` has
/// ended, which leaves `object` to be leaked.
///
/// # Safety
/// `drop(object)` is sound on `owner`, and `object` is not used again.
pub(crate) unsafe fn send(owner: ThreadId, object: *mut c_void, drop: unsafe fn(*mut c_void)) -> bool {
    let queues = queues();
    let Some(queue) = queues.get(&owner) else { return false };
    queue.pending.lock().unwrap_or_else(|e| e.into_inner()).push(Pending { object, drop });
    queue.len.fetch_add(1, Ordering::AcqRel);
    true
}

/// Run the drops other threads sent this one. Cheap when there are none:
/// one atomic load.
pub fn drain() {
    let _ = MINE.try_with(|mine| mine.0.run());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;

    /// A value that is not `Send`, saying on which thread it is dropped.
    struct Bound {
        dropped_on: mpsc::Sender<ThreadId>,
        _not_send: std::rc::Rc<()>,
    }

    impl Drop for Bound {
        fn drop(&mut self) {
            let _ = self.dropped_on.send(thread::current().id());
        }
    }

    unsafe fn drop_bound(object: *mut c_void) {
        drop(unsafe { Box::from_raw(object as *mut Bound) });
    }

    /// Made on a thread that then waits for `go` before draining, its
    /// queue's address, and the thread.
    fn owner_thread(dropped_on: mpsc::Sender<ThreadId>) -> (usize, ThreadId, mpsc::Sender<()>, thread::JoinHandle<()>) {
        let (made, made_rx) = mpsc::channel();
        let (go, go_rx) = mpsc::channel::<()>();
        let owner = thread::spawn(move || {
            own();
            let object = Box::into_raw(Box::new(Bound { dropped_on, _not_send: std::rc::Rc::new(()) })) as usize;
            made.send((object, thread::current().id())).unwrap();
            while go_rx.recv().is_ok() {
                drain();
            }
        });
        let (object, id) = made_rx.recv().unwrap();
        (object, id, go, owner)
    }

    #[test]
    fn a_drop_sent_to_its_thread_runs_there_when_it_drains() {
        let (dropped_on, dropped) = mpsc::channel();
        let (object, owner_id, go, owner) = owner_thread(dropped_on);
        assert!(unsafe { send(owner_id, object as *mut c_void, drop_bound) });
        assert!(dropped.try_recv().is_err(), "not dropped before its thread drains");
        go.send(()).unwrap();
        assert_eq!(dropped.recv().unwrap(), owner_id);
        drop(go);
        owner.join().unwrap();
    }

    #[test]
    fn a_drop_sent_to_a_thread_runs_as_it_ends() {
        let (dropped_on, dropped) = mpsc::channel();
        let (object, owner_id, go, owner) = owner_thread(dropped_on);
        assert!(unsafe { send(owner_id, object as *mut c_void, drop_bound) });
        drop(go); // the thread ends without draining again
        owner.join().unwrap();
        assert_eq!(dropped.recv().unwrap(), owner_id);
    }

    /// Through a handle's own drop: a value that is not `Send`, dropped on
    /// another thread, is dropped on its own; one whose value is taken is
    /// freed where it is dropped.
    #[test]
    fn a_handle_dropped_off_its_thread_is_dropped_on_it() {
        use crate::handles::{drop_slot, Slot};
        let (dropped_on, dropped) = mpsc::channel();
        let (made, made_rx) = mpsc::channel();
        let (go, go_rx) = mpsc::channel::<()>();
        let owner = thread::spawn(move || {
            let slot = Slot::bound(Bound { dropped_on, _not_send: std::rc::Rc::new(()) });
            made.send((Box::into_raw(Box::new(slot)) as usize, thread::current().id())).unwrap();
            while go_rx.recv().is_ok() {
                drain();
            }
        });
        let (object, owner_id) = made_rx.recv().unwrap();
        unsafe { drop_slot::<Bound>(object as *mut c_void) };
        assert!(dropped.try_recv().is_err(), "not dropped on this thread");
        go.send(()).unwrap();
        assert_eq!(dropped.recv().unwrap(), owner_id);
        drop(go);
        owner.join().unwrap();
    }

    #[test]
    fn a_drop_sent_to_a_thread_that_has_ended_is_refused() {
        let (dropped_on, dropped) = mpsc::channel();
        let (object, owner_id, go, owner) = owner_thread(dropped_on);
        drop(go);
        owner.join().unwrap();
        assert!(!unsafe { send(owner_id, object as *mut c_void, drop_bound) }, "no queue: the value is leaked");
        assert!(dropped.try_recv().is_err());
        // What interop leaks, the test frees, so Miri finds no leak: no
        // thread but this one reaches the value now its own has ended.
        unsafe { drop_bound(object as *mut c_void) };
    }
}
