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
        tokio::time::sleep(Duration::from_millis(ms)).await;
        ms
    }
}

pub fn dropped() -> u64 {
    DROPPED.load(std::sync::atomic::Ordering::SeqCst)
}

/// One more than what `f` gives for `x`, awaited: a callback returning a
/// future.
pub async fn then_inc<F, Fut>(f: F, x: i64) -> i64
where
    F: Fn(i64) -> Fut,
    Fut: std::future::Future<Output = i64>,
{
    f(x).await + 1
}

/// The same, taking an async closure.
pub async fn then_double(f: impl AsyncFn(i64) -> i64, x: i64) -> i64 {
    f(x).await * 2
}

/// `f` of each of `xs`, each on a tokio task of its own, all at once.
pub async fn spawn_each<F, Fut>(f: F, xs: Vec<i64>) -> Vec<i64>
where
    F: Fn(i64) -> Fut,
    Fut: std::future::Future<Output = i64> + Send + 'static,
{
    let tasks: Vec<_> = xs.into_iter().map(|x| tokio::spawn(f(x))).collect();
    let mut out = Vec::new();
    for task in tasks {
        out.push(task.await.expect("a task panicked"));
    }
    out
}
