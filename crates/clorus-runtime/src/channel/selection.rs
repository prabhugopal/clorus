//! Single-winner channel registrations used by native parking select.
//!
//! Channel locks precede selection locks. Pairing two selects acquires their
//! selection locks by ID. Cleanup runs only after the channel lock is released
//! and holds at most one channel lock, preventing cross-channel lock cycles.

use super::*;
use crate::value::clorus_release;
use std::sync::atomic::AtomicBool;

pub(super) enum Waiter {
    Direct(Option<ParkedTask>),
    Selected {
        selection: Arc<Selection>,
        index: usize,
    },
}

impl From<ParkedTask> for Waiter {
    fn from(task: ParkedTask) -> Self {
        Self::Direct(Some(task))
    }
}

/// Owns a committed continuation. Resume must happen outside channel locks.
pub(super) struct Claimed {
    task: ParkedTask,
    selected: Option<(Arc<Selection>, usize)>,
}

impl Waiter {
    pub fn is_active(&self) -> bool {
        match self {
            Self::Direct(task) => task.is_some(),
            Self::Selected { selection, .. } => selection.active.load(Ordering::Acquire),
        }
    }

    pub fn belongs_to(&self, selection: &Selection) -> bool {
        matches!(self, Self::Selected { selection: ours, .. } if std::ptr::eq(ours.as_ref(), selection))
    }

    pub fn claim(&mut self) -> Option<Claimed> {
        match self {
            Self::Direct(task) => Some(Claimed {
                task: task.take()?,
                selected: None,
            }),
            Self::Selected { selection, index } => {
                let task = selection.task.lock().unwrap().take()?;
                selection.active.store(false, Ordering::Release);
                Some(Claimed {
                    task,
                    selected: Some((selection.clone(), *index)),
                })
            }
        }
    }

    /// Commit both endpoints, or neither. Two alternatives of the same
    /// selection must never satisfy one another on a rendezvous channel.
    pub fn claim_pair(left: &mut Self, right: &mut Self) -> Option<(Claimed, Claimed)> {
        if let (
            Self::Selected {
                selection: a,
                index: ai,
            },
            Self::Selected {
                selection: b,
                index: bi,
            },
        ) = (&*left, &*right)
        {
            if Arc::ptr_eq(a, b) {
                return None;
            }
            let (first, second) = if a.id < b.id { (a, b) } else { (b, a) };
            let mut first_task = first.task.lock().unwrap();
            let mut second_task = second.task.lock().unwrap();
            if first_task.is_none() || second_task.is_none() {
                return None;
            }
            let one = first_task.take().unwrap();
            let two = second_task.take().unwrap();
            let (a_task, b_task) = if a.id < b.id { (one, two) } else { (two, one) };
            a.active.store(false, Ordering::Release);
            b.active.store(false, Ordering::Release);
            return Some((
                Claimed {
                    task: a_task,
                    selected: Some((a.clone(), *ai)),
                },
                Claimed {
                    task: b_task,
                    selected: Some((b.clone(), *bi)),
                },
            ));
        }
        // A direct waiter is exclusively owned by the channel lock. Claim
        // the possibly-selected endpoint first so a failed select claim
        // leaves the direct endpoint untouched.
        match (&*left, &*right) {
            (Self::Direct(Some(_)), _) => {
                let b = right.claim()?;
                Some((left.claim().unwrap(), b))
            }
            (_, Self::Direct(Some(_))) => {
                let a = left.claim()?;
                Some((a, right.claim().unwrap()))
            }
            _ => None,
        }
    }
}

impl Claimed {
    pub unsafe fn resume(self, value: *mut Value) {
        if let Some((selection, index)) = self.selected {
            selection.remove_registrations();
            let empty = crate::vector::clorus_vector_empty();
            let with_value = unsafe { crate::vector::clorus_vector_conj(empty, value) };
            let pair =
                unsafe { crate::vector::clorus_vector_conj(with_value, selection.operations[index].channel) };
            unsafe { clorus_release(empty) };
            unsafe { clorus_release(with_value) };
            unsafe { clorus_release(value) };
            unsafe { self.task.resume(pair) };
        } else {
            unsafe { self.task.resume(value) };
        }
    }
}

struct Operation {
    channel: *mut Value,
    put_value: Option<*mut Value>,
}

impl Drop for Operation {
    fn drop(&mut self) {
        unsafe { clorus_release(self.channel) };
        if let Some(value) = self.put_value {
            unsafe { clorus_release(value) };
        }
    }
}

pub(super) struct Selection {
    id: u64,
    active: AtomicBool,
    task: Mutex<Option<ParkedTask>>,
    operations: Vec<Operation>,
}

// The vector of operations is immutable, owns its Values, and all channel
// mutation is synchronized by channel locks. The task moves under its mutex.
unsafe impl Send for Selection {}
unsafe impl Sync for Selection {}

impl Selection {
    fn remove_registrations(&self) {
        for operation in &self.operations {
            let channel = unsafe { &*((*operation.channel).as_ptr() as *mut ClorusChannel) };
            let (removed_takes, removed_puts) = {
                let mut state = channel.state.lock().unwrap();
                let mut removed_takes = Vec::new();
                let mut removed_puts = Vec::new();
                let mut i = 0;
                while i < state.parked_takers.len() {
                    if state.parked_takers[i].belongs_to(self) {
                        removed_takes.push(state.parked_takers.remove(i).unwrap());
                    } else {
                        i += 1;
                    }
                }
                let mut i = 0;
                while i < state.parked_putters.len() {
                    if state.parked_putters[i].task.belongs_to(self) {
                        removed_puts.push(state.parked_putters.remove(i).unwrap());
                    } else {
                        i += 1;
                    }
                }
                (removed_takes, removed_puts)
            };
            // Releasing Values may destroy channels. Do so outside the lock.
            drop(removed_takes);
            drop(removed_puts);
        }
    }
}

fn invalid_select(task: ParkedTask, message: &str) {
    let error = crate::error::raise(crate::error::Kind::IllegalArgument, message);
    unsafe {
        task.resume(error);
    }
}

/// Validate all choices before registering any of them. Vector indexing
/// returns owned references; Operations keep them alive until cleanup finishes.
pub(super) unsafe fn register(ports: *mut Value, task: ParkedTask) {
    if ports.is_null() || unsafe { crate::value::tag_of(ports) } != ValueTag::Vector {
        invalid_select(
            task,
            "alts! requires a vector of channels or [channel value] puts",
        );
        return;
    }
    let count = unsafe { crate::vector::clorus_vector_count(ports) };
    if count == 0 {
        invalid_select(task, "alts! requires at least one operation");
        return;
    }
    let mut operations = Vec::new();
    for i in 0..count {
        let item = unsafe { crate::vector::clorus_vector_nth(ports, i) };
        if item.is_null() {
            invalid_select(task, "alts! choice must be a channel or [channel value]");
            return;
        }
        let operation = if unsafe { crate::value::tag_of(item) } == ValueTag::Channel {
            Operation {
                channel: item,
                put_value: None,
            }
        } else if unsafe { crate::value::tag_of(item) } == ValueTag::Vector && unsafe { crate::vector::clorus_vector_count(item) } == 2
        {
            let channel = unsafe { crate::vector::clorus_vector_nth(item, 0) };
            let value = unsafe { crate::vector::clorus_vector_nth(item, 1) };
            unsafe { clorus_release(item) };
            Operation {
                channel,
                put_value: Some(value),
            }
        } else {
            unsafe { clorus_release(item) };
            invalid_select(task, "alts! choice must be a channel or [channel value]");
            return;
        };
        if operation.channel.is_null() || unsafe { crate::value::tag_of(operation.channel) } != ValueTag::Channel {
            invalid_select(task, "alts! choice requires a channel");
            return;
        }
        if operation
            .put_value
            .is_some_and(|v| v.is_null() || unsafe { crate::value::tag_of(v) } == ValueTag::Nil)
        {
            invalid_select(task, "alts! cannot put nil on a channel");
            return;
        }
        operations.push(operation);
    }

    static NEXT_SELECTION: AtomicU64 = AtomicU64::new(0);
    let id = NEXT_SELECTION.fetch_add(1, Ordering::Relaxed);
    let selection = Arc::new(Selection {
        id,
        active: AtomicBool::new(true),
        task: Mutex::new(Some(task)),
        operations,
    });
    // Rotate the initial choice to avoid permanently favoring the first
    // channel. A later options layer can request explicit priority ordering.
    let count = selection.operations.len();
    for offset in 0..count {
        let index = (id as usize % count + offset) % count;
        let operation = &selection.operations[index];
        let channel = unsafe { &*((*operation.channel).as_ptr() as *mut ClorusChannel) };
        let waiter = Waiter::Selected {
            selection: selection.clone(),
            index,
        };
        if let Some(value) = operation.put_value {
            channel.park_put_waiter(waiter, value);
        } else {
            channel.park_take_waiter(waiter);
        }
        if !selection.active.load(Ordering::Acquire) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vector::{
        clorus_vector_conj, clorus_vector_count, clorus_vector_empty, clorus_vector_nth,
    };
    use std::sync::Barrier;
    use std::thread;
    use std::time::Instant;

    // Test-local owned references keep asynchronous callbacks independent of
    // shared static probes. Only channel references cross thread boundaries.
    struct Owned(*mut Value);

    impl Drop for Owned {
        fn drop(&mut self) {
            unsafe { clorus_release(self.0) };
        }
    }

    impl Owned {
        fn channel(capacity: i64) -> Self {
            Self(clorus_chan(capacity))
        }
        fn long(value: i64) -> Self {
            Self(Value::long(value))
        }
        fn vector(items: &[&Self]) -> Self {
            let mut vector = Self(clorus_vector_empty());
            for item in items {
                vector = Self(unsafe { clorus_vector_conj(vector.0, item.0) });
            }
            vector
        }
        fn chan(&self) -> &ClorusChannel {
            unsafe {
                assert_eq!(crate::value::tag_of(self.0), ValueTag::Channel);
                &*((*self.0).as_ptr() as *mut ClorusChannel)
            }
        }
        fn nth(&self, index: u64) -> Self {
            Self(unsafe { clorus_vector_nth(self.0, index) })
        }
        fn tag(&self) -> ValueTag {
            unsafe { crate::value::tag_of(self.0) }
        }
        fn as_long(&self) -> i64 {
            unsafe { crate::value::long_of(self.0) }
        }
        fn as_bool(&self) -> bool {
            unsafe { (*self.0).as_bool() }
        }
        fn receive(&self) -> Self {
            Self(self.chan().take_timeout(5_000))
        }
        fn refcount(&self) -> u64 {
            unsafe { crate::value::header_of(self.0).refcount() }
        }
    }

    unsafe extern "C" fn forward_result(
        _captures: *mut Value,
        value: *mut Value,
        result: *mut Value,
    ) -> *mut Value {
        let channel = unsafe { &*((*result).as_ptr() as *mut ClorusChannel) };
        // Unbounded test result channels let duplicate delivery fail an
        // assertion, instead of blocking a shared scheduler worker forever.
        channel.put(value);
        std::ptr::null_mut()
    }

    fn select(ports: &Owned) -> Owned {
        let result = Owned::channel(-1);
        unsafe {
            register(
                ports.0,
                ParkedTask::new(forward_result, std::ptr::null_mut(), result.0),
            );
        }
        result
    }

    fn pair(result: &Owned, channel: &Owned) -> Owned {
        let pair = result.receive();
        assert_eq!(
            pair.tag(),
            ValueTag::Vector,
            "selection did not return a pair"
        );
        assert_eq!(unsafe { clorus_vector_count(pair.0) }, 2);
        assert_eq!(pair.nth(1).0, channel.0, "incorrect winning channel");
        pair.nth(0)
    }

    fn assert_no_waiters(channel: &Owned) {
        let state = channel.chan().state.lock().unwrap();
        assert!(state.parked_takers.is_empty(), "stale take registration");
        assert!(state.parked_putters.is_empty(), "stale put registration");
    }

    fn wait_until_released(values: &[&Owned]) {
        let deadline = Instant::now() + Duration::from_secs(5);
        // A long held in its pointer is never counted: nothing to release.
        while values.iter().any(|v| !crate::value::is_immediate(v.0) && v.refcount() != 1) {
            assert!(
                Instant::now() < deadline,
                "selection retained an owned reference after completion: {:?}",
                values.iter().map(|v| v.refcount()).collect::<Vec<_>>()
            );
            thread::yield_now();
        }
    }

    #[test]
    fn pending_take_cancels_losers_and_releases_channels() {
        let a = Owned::channel(1);
        let b = Owned::channel(1);
        let result = select(&Owned::vector(&[&a, &b]));
        // Past the shared small longs, so its references are counted.
        let value = Owned::long(1_000_042);
        assert!(b.chan().put(value.0));
        assert_eq!(pair(&result, &b).as_long(), 1_000_042);
        assert_no_waiters(&a);
        assert_no_waiters(&b);
        assert!(a.chan().put(value.0));
        assert_eq!(a.receive().as_long(), 1_000_042, "loser consumed a later message");
        wait_until_released(&[&a, &b, &result, &value]);
        assert!(result.chan().try_take().is_none(), "continuation ran twice");
    }

    #[test]
    fn ready_alternatives_consume_only_one_value() {
        let a = Owned::channel(1);
        let b = Owned::channel(1);
        assert!(a.chan().put(Owned::long(10).0));
        assert!(b.chan().put(Owned::long(20).0));
        let result = select(&Owned::vector(&[&a, &b]));
        let selected = result.receive();
        assert_eq!(selected.tag(), ValueTag::Vector);
        let winner = selected.nth(1);
        let (chosen, other, remaining) = if winner.0 == a.0 {
            (&a, &b, 20)
        } else {
            assert_eq!(winner.0, b.0);
            (&b, &a, 10)
        };
        assert!(chosen.chan().try_take().is_none());
        assert_eq!(other.receive().as_long(), remaining);
        assert_no_waiters(&a);
        assert_no_waiters(&b);
    }

    #[test]
    fn duplicate_take_alternatives_resume_once() {
        let channel = Owned::channel(0);
        let result = select(&Owned::vector(&[&channel, &channel]));
        assert!(channel.chan().put_timeout(Owned::long(19).0, 5_000));
        assert_eq!(pair(&result, &channel).as_long(), 19);
        assert_no_waiters(&channel);
        wait_until_released(&[&channel, &result]);
        assert!(result.chan().try_take().is_none());
    }

    #[test]
    fn pending_put_cancels_losing_value_and_releases_captures() {
        let a = Owned::channel(0);
        let b = Owned::channel(0);
        // Past the shared small longs, so their references are counted.
        let av = Owned::long(1_000_011);
        let bv = Owned::long(1_000_022);
        let captures = Owned(Value::string("selection capture"));
        let result = Owned::channel(-1);
        let ports = Owned::vector(&[&Owned::vector(&[&a, &av]), &Owned::vector(&[&b, &bv])]);
        unsafe {
            register(
                ports.0,
                ParkedTask::new(forward_result, captures.0, result.0),
            );
        }
        drop(ports);
        assert_eq!(b.receive().as_long(), 1_000_022);
        assert!(pair(&result, &b).as_bool());
        assert_no_waiters(&a);
        assert_no_waiters(&b);
        assert!(
            a.chan().try_take().is_none(),
            "cancelled put left a value behind"
        );
        wait_until_released(&[&a, &b, &av, &bv, &captures, &result]);
    }

    #[test]
    fn buffered_take_admits_only_the_winning_queued_put() {
        let a = Owned::channel(1);
        let b = Owned::channel(1);
        assert!(a.chan().put(Owned::long(1).0));
        assert!(b.chan().put(Owned::long(2).0));
        let result = select(&Owned::vector(&[
            &Owned::vector(&[&a, &Owned::long(11)]),
            &Owned::vector(&[&b, &Owned::long(22)]),
        ]));
        assert_eq!(b.receive().as_long(), 2);
        assert!(pair(&result, &b).as_bool());
        assert_eq!(b.receive().as_long(), 22);
        assert_eq!(a.receive().as_long(), 1);
        assert!(a.chan().try_take().is_none());
        assert_no_waiters(&a);
        assert_no_waiters(&b);
        wait_until_released(&[&a, &b, &result]);
    }

    #[test]
    fn closed_buffered_channel_drains_before_selected_nil() {
        let channel = Owned::channel(1);
        assert!(channel.chan().put(Owned::long(17).0));
        channel.chan().close();
        let ports = Owned::vector(&[&channel]);
        assert_eq!(pair(&select(&ports), &channel).as_long(), 17);
        assert_eq!(pair(&select(&ports), &channel).tag(), ValueTag::Nil);
        assert_no_waiters(&channel);
    }

    #[test]
    fn close_selects_nil_take_or_delivers_pending_put_and_cleans_losers() {
        for put in [false, true] {
            for already_closed in [false, true] {
                let a = Owned::channel(0);
                let b = Owned::channel(0);
                if already_closed {
                    b.chan().close();
                }
                let ports = if put {
                    Owned::vector(&[
                        &Owned::vector(&[&a, &Owned::long(1)]),
                        &Owned::vector(&[&b, &Owned::long(2)]),
                    ])
                } else {
                    Owned::vector(&[&a, &b])
                };
                let result = select(&ports);
                drop(ports);
                if !already_closed {
                    b.chan().close();
                }
                // A put waiting when its channel closes is still delivered,
                // as core.async's: taking it completes the selection with
                // true. A put to a channel already closed is false.
                let delivered = put && !already_closed;
                if delivered {
                    assert_eq!(b.receive().as_long(), 2);
                }
                let value = pair(&result, &b);
                if put {
                    assert_eq!(value.tag(), ValueTag::Bool);
                    assert_eq!(value.as_bool(), delivered);
                } else {
                    assert_eq!(value.tag(), ValueTag::Nil);
                }
                assert_no_waiters(&a);
                assert_no_waiters(&b);
                wait_until_released(&[&a, &b, &result]);
            }
        }
    }

    #[test]
    fn select_cannot_rendezvous_with_its_own_alternative() {
        for external_put in [false, true] {
            let channel = Owned::channel(0);
            let result = select(&Owned::vector(&[
                &channel,
                &Owned::vector(&[&channel, &Owned::long(33)]),
            ]));
            assert!(result.chan().try_take().is_none(), "select matched itself");
            {
                let state = channel.chan().state.lock().unwrap();
                assert_eq!(state.parked_takers.len(), 1);
                assert_eq!(state.parked_putters.len(), 1);
            }
            if external_put {
                assert!(channel.chan().put_timeout(Owned::long(44).0, 5_000));
                assert_eq!(pair(&result, &channel).as_long(), 44);
            } else {
                assert_eq!(channel.receive().as_long(), 33);
                assert!(pair(&result, &channel).as_bool());
            }
            assert_no_waiters(&channel);
            wait_until_released(&[&channel, &result]);
            assert!(result.chan().try_take().is_none());
        }
    }

    #[test]
    fn two_selects_commit_both_rendezvous_endpoints() {
        for _ in 0..64 {
            let channel = Owned::channel(0);
            let ports = Owned::vector(&[&channel, &Owned::vector(&[&channel, &Owned::long(37)])]);
            let first = select(&ports);
            let second = select(&ports);
            let a = pair(&first, &channel);
            let b = pair(&second, &channel);
            match (a.tag(), b.tag()) {
                (ValueTag::Long, ValueTag::Bool) => {
                    assert_eq!(a.as_long(), 37);
                    assert!(b.as_bool());
                }
                (ValueTag::Bool, ValueTag::Long) => {
                    assert!(a.as_bool());
                    assert_eq!(b.as_long(), 37);
                }
                other => panic!("endpoints did not commit together: {:?}", other),
            }
            assert_no_waiters(&channel);
            drop(ports);
            wait_until_released(&[&channel, &first, &second]);
        }
    }

    #[test]
    fn concurrent_selects_on_opposite_channels_commit_without_lock_cycles() {
        for _ in 0..64 {
            let a = Owned::channel(0);
            let b = Owned::channel(0);
            let first = Owned::channel(-1);
            let second = Owned::channel(-1);
            let barrier = Barrier::new(2);
            thread::scope(|scope| {
                for (take, put, result, value) in [
                    (a.0 as usize, b.0 as usize, first.0 as usize, 51),
                    (b.0 as usize, a.0 as usize, second.0 as usize, 52),
                ] {
                    let barrier = &barrier;
                    scope.spawn(move || {
                        unsafe { crate::value::clorus_retain(take as *mut Value) };
                        unsafe { crate::value::clorus_retain(put as *mut Value) };
                        let take = Owned(take as *mut Value);
                        let put = Owned(put as *mut Value);
                        let ports =
                            Owned::vector(&[&take, &Owned::vector(&[&put, &Owned::long(value)])]);
                        let task = unsafe { ParkedTask::new(
                            forward_result,
                            std::ptr::null_mut(),
                            result as *mut Value,
                        ) };
                        barrier.wait();
                        unsafe { register(ports.0, task) };
                    });
                }
            });
            let first_pair = first.receive();
            let second_pair = second.receive();
            assert_eq!(first_pair.tag(), ValueTag::Vector);
            assert_eq!(second_pair.tag(), ValueTag::Vector);
            assert_eq!(first_pair.nth(1).0, second_pair.nth(1).0);
            let one = first_pair.nth(0);
            let two = second_pair.nth(0);
            match (one.tag(), two.tag()) {
                (ValueTag::Long, ValueTag::Bool) => {
                    assert_eq!(one.as_long(), 52);
                    assert!(two.as_bool());
                }
                (ValueTag::Bool, ValueTag::Long) => {
                    assert!(one.as_bool());
                    assert_eq!(two.as_long(), 51);
                }
                other => panic!("selects did not commit both endpoints: {:?}", other),
            }
            drop(first_pair);
            drop(second_pair);
            assert_no_waiters(&a);
            assert_no_waiters(&b);
            wait_until_released(&[&a, &b, &first, &second]);
        }
    }

    #[test]
    fn close_racing_with_put_selects_once_and_preserves_unselected_message() {
        for _ in 0..64 {
            let a = Owned::channel(0);
            let b = Owned::channel(1);
            let result = select(&Owned::vector(&[&a, &b]));
            let barrier = Barrier::new(2);
            let aa = a.0 as usize;
            let ba = b.0 as usize;
            thread::scope(|scope| {
                scope.spawn(|| unsafe {
                    let channel = &*((*(aa as *mut Value)).as_ptr() as *mut ClorusChannel);
                    barrier.wait();
                    channel.close();
                });
                scope.spawn(|| unsafe {
                    let channel = &*((*(ba as *mut Value)).as_ptr() as *mut ClorusChannel);
                    barrier.wait();
                    assert!(channel.put(Owned::long(62).0));
                });
            });
            let selected = result.receive();
            assert_eq!(selected.tag(), ValueTag::Vector);
            let winner = selected.nth(1);
            if winner.0 == a.0 {
                assert_eq!(selected.nth(0).tag(), ValueTag::Nil);
                assert_eq!(b.receive().as_long(), 62);
            } else {
                assert_eq!(winner.0, b.0);
                assert_eq!(selected.nth(0).as_long(), 62);
                assert!(b.chan().try_take().is_none());
            }
            drop(winner);
            drop(selected);
            assert_no_waiters(&a);
            assert_no_waiters(&b);
            wait_until_released(&[&a, &b, &result]);
            assert!(result.chan().try_take().is_none());
        }
    }

    #[test]
    fn racing_producers_deliver_once_without_losing_other_message() {
        for _ in 0..64 {
            let a = Owned::channel(1);
            let b = Owned::channel(1);
            let result = select(&Owned::vector(&[&a, &b]));
            let barrier = Barrier::new(3);
            // Scoped threads borrow the channels; integer addresses only
            // adapt the runtime's existing raw-pointer representation.
            let aa = a.0 as usize;
            let ba = b.0 as usize;
            thread::scope(|scope| {
                for (address, value) in [(aa, 61), (ba, 62)] {
                    let barrier = &barrier;
                    scope.spawn(move || unsafe {
                        let channel = &*((*(address as *mut Value)).as_ptr() as *mut ClorusChannel);
                        let value = Owned::long(value);
                        barrier.wait();
                        assert!(channel.put_timeout(value.0, 5_000));
                    });
                }
                barrier.wait();
            });
            let selected = result.receive();
            assert_eq!(selected.tag(), ValueTag::Vector);
            let winner = selected.nth(1);
            if winner.0 == a.0 {
                assert_eq!(selected.nth(0).as_long(), 61);
                assert_eq!(b.receive().as_long(), 62);
            } else {
                assert_eq!(winner.0, b.0);
                assert_eq!(selected.nth(0).as_long(), 62);
                assert_eq!(a.receive().as_long(), 61);
            }
            drop(winner);
            drop(selected);
            assert_no_waiters(&a);
            assert_no_waiters(&b);
            wait_until_released(&[&a, &b, &result]);
            assert!(result.chan().try_take().is_none());
        }
    }

    #[test]
    fn invalid_choices_have_no_channel_side_effects() {
        let channel = Owned::channel(1);
        assert!(channel.chan().put(Owned::long(87).0));
        let invalid = [
            Owned::long(1),
            Owned::vector(&[]),
            Owned::vector(&[&channel, &Owned::long(1)]),
            Owned::vector(&[
                &channel,
                &Owned::vector(&[&Owned::long(1), &Owned::long(2)]),
            ]),
            Owned::vector(&[&channel, &Owned::vector(&[&channel, &Owned(Value::nil())])]),
            Owned::vector(&[&channel, &Owned::vector(&[&channel])]),
        ];
        for ports in invalid {
            let result = select(&ports);
            assert_eq!(result.receive().tag(), ValueTag::Exception);
            assert_eq!(channel.chan().state.lock().unwrap().buffer.len(), 1);
            assert_no_waiters(&channel);
        }
        assert_eq!(channel.receive().as_long(), 87);
    }

    #[test]
    fn many_pending_selects_clean_up_all_losers() {
        let input = Owned::channel(0);
        let unused = Owned::channel(0);
        let tasks: Vec<_> = (0..1024)
            .map(|_| select(&Owned::vector(&[&input, &unused])))
            .collect();
        assert_eq!(
            unused.chan().state.lock().unwrap().parked_takers.len(),
            1024
        );
        for index in 0..1024 {
            assert!(input.chan().put_timeout(Owned::long(index).0, 5_000));
        }
        let sum: i64 = tasks
            .iter()
            .map(|result| pair(result, &input).as_long())
            .sum();
        assert_eq!(sum, 1023 * 1024 / 2);
        assert_no_waiters(&input);
        assert_no_waiters(&unused);
        wait_until_released(&[&input, &unused]);
    }
}
