//! Async functions that need tokio's runtime: its timer, and tasks spawned
//! on it. Outside a tokio runtime each panics.
use std::time::Duration;

pub async fn nap(ms: u64) -> u64 {
    tokio::time::sleep(Duration::from_millis(ms)).await;
    ms
}

/// The sum of the squares of 1..=n, each squared by a task of its own.
pub async fn fan_out(n: u64) -> u64 {
    let tasks: Vec<_> = (1..=n).map(|i| tokio::spawn(async move { i * i })).collect();
    let mut total = 0;
    for task in tasks {
        total += task.await.expect("a task panicked");
    }
    total
}

/// A future that is not `Send`: run to its end where it is called.
pub async fn local(n: u64) -> String {
    let shared = std::rc::Rc::new(n);
    tokio::time::sleep(Duration::from_millis(10)).await;
    format!("local {shared}")
}
