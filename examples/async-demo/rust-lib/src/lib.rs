//! Async Rust on the smol runtime, called from Clorus through plain
//! functions that run it to completion (see docs/RUST_INTEROP.md).
use smol::Timer;
use std::time::Duration;

/// Simple async hello world
pub async fn async_hello() -> String {
    Timer::after(Duration::from_millis(100)).await;
    "Hello from async world!".to_string()
}

/// async_hello, run to completion: what Clorus calls.
pub fn hello_blocking() -> String {
    smol::block_on(async_hello())
}

/// One smol task per delay, all at once; the delays, in the order given,
/// once every task is done.
pub fn sleep_all(delays_ms: Vec<u64>) -> Vec<u64> {
    smol::block_on(async {
        let tasks: Vec<_> = delays_ms
            .into_iter()
            .map(|ms| {
                smol::spawn(async move {
                    Timer::after(Duration::from_millis(ms)).await;
                    ms
                })
            })
            .collect();
        let mut done = Vec::new();
        for task in tasks {
            done.push(task.await);
        }
        done
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_run_at_once() {
        let started = std::time::Instant::now();
        assert_eq!(sleep_all(vec![300, 100, 200]), vec![300, 100, 200]);
        // One by one would take 600 ms.
        assert!(started.elapsed() < Duration::from_millis(550));
    }
}
