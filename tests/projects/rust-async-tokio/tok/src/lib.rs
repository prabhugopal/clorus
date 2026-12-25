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

/// A handler as async APIs keep one: boxed, returning its future boxed.
pub type Handler = Box<dyn Fn(i64) -> std::pin::Pin<Box<dyn std::future::Future<Output = i64> + Send>> + Send + Sync>;

/// What `handle` gives for each of `xs`, awaited in turn.
pub async fn serve(handle: Handler, xs: Vec<i64>) -> Vec<i64> {
    let mut out = Vec::new();
    for x in xs {
        out.push(handle(x).await);
    }
    out
}

/// The same, generic over a callback returning a boxed future.
pub async fn serve_generic<F>(handle: F, x: i64) -> i64
where
    F: Fn(i64) -> std::pin::Pin<Box<dyn std::future::Future<Output = i64> + Send>>,
{
    handle(x).await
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

/// How many items the streams below have produced.
static PULLED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn pulled() -> u64 {
    PULLED.load(std::sync::atomic::Ordering::SeqCst)
}

/// 1 to `n`, one every `ms` milliseconds, on tokio's timer.
pub struct Ticks {
    next: u64,
    n: u64,
    ms: u64,
    sleep: std::pin::Pin<Box<tokio::time::Sleep>>,
    _guard: Option<Guard>,
}

impl futures_core::Stream for Ticks {
    type Item = u64;
    fn poll_next(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<u64>> {
        if self.next > self.n {
            return std::task::Poll::Ready(None);
        }
        if self.sleep.as_mut().poll(cx).is_pending() {
            return std::task::Poll::Pending;
        }
        let item = self.next;
        self.next += 1;
        let ms = self.ms;
        self.sleep.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(ms));
        PULLED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::task::Poll::Ready(Some(item))
    }
}

use std::future::Future as _;

fn ticking(n: u64, ms: u64, guard: Option<Guard>) -> Ticks {
    Ticks { next: 1, n, ms, sleep: Box::pin(tokio::time::sleep(Duration::from_millis(ms))), _guard: guard }
}

pub fn ticks(n: u64, ms: u64) -> Ticks {
    ticking(n, ms, None)
}

/// Endless, holding a guard: closing it drops the guard.
pub fn forever() -> Ticks {
    ticking(u64::MAX, 5, Some(Guard))
}

/// Each string parsed as a number, one an item: an `Err` for one that is
/// not, the stream going on after it.
pub struct Parsed(std::vec::IntoIter<String>);

impl futures_core::Stream for Parsed {
    type Item = Result<i64, String>;
    fn poll_next(mut self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<Option<Self::Item>> {
        std::task::Poll::Ready(self.0.next().map(|s| s.parse::<i64>().map_err(|_| format!("not a number: {s}"))))
    }
}

pub fn parsed(items: Vec<String>) -> Parsed {
    Parsed(items.into_iter())
}
