//! Async Rust on the smol runtime, called from Clorus as it is: an `async
//! fn` returns a Clorus future, which `deref` waits for (see
//! docs/RUST_INTEROP.md).
use smol::Timer;
use std::time::Duration;

/// Simple async hello world
pub async fn async_hello() -> String {
    Timer::after(Duration::from_millis(100)).await;
    "Hello from async world!".to_string()
}

/// Waits `ms` milliseconds, then returns them.
pub async fn sleep_ms(ms: u64) -> u64 {
    Timer::after(Duration::from_millis(ms)).await;
    ms
}

/// One smol task per delay, all at once; the delays, in the order given,
/// once every task is done.
pub async fn sleep_all(delays_ms: Vec<u64>) -> Vec<u64> {
    let tasks: Vec<_> = delays_ms.into_iter().map(|ms| smol::spawn(sleep_ms(ms))).collect();
    let mut done = Vec::new();
    for task in tasks {
        done.push(task.await);
    }
    done
}

/// Twice `n`, or an error for a negative one.
pub async fn checked_double(n: i64) -> Result<i64, String> {
    Timer::after(Duration::from_millis(10)).await;
    if n < 0 {
        Err(format!("negative: {n}"))
    } else {
        Ok(n * 2)
    }
}

/// Someone to greet, by an async method taking it by value.
pub struct Greeter {
    name: String,
}

impl Greeter {
    pub fn new(name: String) -> Greeter {
        Greeter { name }
    }

    pub async fn greet(self) -> String {
        Timer::after(Duration::from_millis(10)).await;
        format!("hello, {}", self.name)
    }
}

/// A stream of greeters, one per name: each item is an owned `Greeter`,
/// with the methods a `Greeter` returned directly has.
pub fn greeters(names: Vec<String>) -> impl smol::stream::Stream<Item = Greeter> + Send + 'static {
    smol::stream::iter(names.into_iter().map(Greeter::new))
}

/// A total Clorus threads add to at once: `&mut self` borrows it for each
/// call.
#[derive(Debug, Default)]
pub struct Tally {
    total: u64,
    adds: u64,
}

impl Tally {
    pub fn new() -> Tally {
        Tally::default()
    }

    pub fn add(&mut self, n: u64) -> u64 {
        self.total += n;
        self.adds += 1;
        self.total
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn adds(&self) -> u64 {
        self.adds
    }
}

/// How many `guarded_sleep` futures were dropped, done or not.
static DROPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        DROPPED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Waits `ms` milliseconds holding a guard from the call on: cancelling it
/// drops the guard at once, as Rust cancels a future.
pub fn guarded_sleep(ms: u64) -> impl std::future::Future<Output = u64> {
    let guard = Guard;
    async move {
        let _guard = guard;
        Timer::after(Duration::from_millis(ms)).await;
        ms
    }
}

pub fn dropped() -> u64 {
    DROPPED.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello() {
        assert_eq!(smol::block_on(async_hello()), "Hello from async world!");
    }

    #[test]
    fn tasks_run_at_once() {
        let start = std::time::Instant::now();
        assert_eq!(smol::block_on(sleep_all(vec![200, 100, 150])), vec![200, 100, 150]);
        assert!(start.elapsed() < Duration::from_millis(400));
    }
}
