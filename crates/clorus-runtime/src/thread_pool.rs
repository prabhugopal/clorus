//! Threads that run Clorus code off the caller's thread.
//!
//! [`ThreadPool`]: a fixed number of threads, for `send` (as many as
//! processors, Clojure's agent pool). [`run_detached`]: Clojure's cached
//! pool, for work that may block (`future`, `send-off`, the Rust callbacks
//! and async calls the bridge runs): an idle thread takes a job, or a new
//! one starts when none is idle, so a job waiting on another never waits
//! for a thread; a thread idle for [`IDLE`] ends.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::Duration;

type Detached = Box<dyn FnOnce() + Send + 'static>;

/// How long a thread of the cached pool waits for a job before it ends:
/// Clojure's (its executors' keep-alive).
pub const IDLE: Duration = Duration::from_secs(60);

/// The cached pool's jobs not yet taken, and how many of its threads wait
/// for one.
#[derive(Default)]
struct Cached {
    jobs: VecDeque<Detached>,
    idle: usize,
    started: usize,
}

struct CachedPool {
    state: Mutex<Cached>,
    ready: Condvar,
}

static CACHED: CachedPool = CachedPool {
    state: Mutex::new(Cached { jobs: VecDeque::new(), idle: 0, started: 0 }),
    ready: Condvar::new(),
};

fn cached() -> std::sync::MutexGuard<'static, Cached> {
    CACHED.state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Run `job` on a thread of the cached pool: one idle, or a new one when
/// every one has a job (each idle thread may take one of the jobs queued).
/// A job that panics ends its thread's job alone; the thread goes on.
pub fn run_detached(job: impl FnOnce() + Send + 'static) {
    let mut state = cached();
    state.jobs.push_back(Box::new(job));
    if state.idle >= state.jobs.len() {
        CACHED.ready.notify_one();
        return;
    }
    state.started += 1;
    let id = state.started;
    drop(state);
    thread::Builder::new()
        .name(format!("clorus-pool-{id}"))
        .spawn(cached_worker)
        .expect("could not start a thread for the pool");
}

/// A thread of the cached pool: runs jobs until none comes for [`IDLE`].
fn cached_worker() {
    let mut state = cached();
    loop {
        if let Some(job) = state.jobs.pop_front() {
            drop(state);
            // A panic is the job's: printed by the panic hook, as on a
            // thread of its own, and the thread is kept.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
            state = cached();
            continue;
        }
        state.idle += 1;
        let (woken, waited) = CACHED.ready.wait_timeout(state, IDLE).unwrap_or_else(|e| e.into_inner());
        state = woken;
        state.idle -= 1;
        if waited.timed_out() && state.jobs.is_empty() {
            return;
        }
    }
}

/// How many threads of the cached pool wait for a job, for tests.
pub fn idle_detached() -> usize {
    cached().idle
}

type Job = Box<dyn FnOnce() + Send + 'static>;

/// A simple thread pool
pub struct ThreadPool {
    workers: Vec<Worker>,
    sender: Option<mpsc::Sender<Job>>,
}

impl ThreadPool {
    /// Create a new ThreadPool with a fixed number of threads
    pub fn new(size: usize, name_prefix: &str) -> ThreadPool {
        assert!(size > 0);

        let (sender, receiver) = mpsc::channel();
        let receiver = Arc::new(Mutex::new(receiver));

        let mut workers = Vec::with_capacity(size);

        for id in 0..size {
            workers.push(Worker::new(id, Arc::clone(&receiver), name_prefix.to_string()));
        }

        ThreadPool {
            workers,
            sender: Some(sender),
        }
    }

    /// Execute a closure on the thread pool
    pub fn execute<F>(&self, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let job = Box::new(f);
        if let Some(sender) = &self.sender {
            sender.send(job).expect("Thread pool sender failed");
        }
    }

    /// Get the number of workers
    pub fn size(&self) -> usize {
        self.workers.len()
    }
}

impl Drop for ThreadPool {
    fn drop(&mut self) {
        // Drop the sender to signal workers to stop
        drop(self.sender.take());

        // Wait for all workers to finish
        for worker in &mut self.workers {
            if let Some(thread) = worker.thread.take() {
                thread.join().ok();
            }
        }
    }
}

struct Worker {
    thread: Option<thread::JoinHandle<()>>,
}

impl Worker {
    fn new(id: usize, receiver: Arc<Mutex<mpsc::Receiver<Job>>>, name_prefix: String) -> Worker {
        let thread = thread::Builder::new()
            .name(format!("{}-{}", name_prefix, id))
            .spawn(move || loop {
                let job = receiver.lock().unwrap().recv();

                match job {
                    Ok(job) => {
                        job();
                    }
                    Err(_) => {
                        // Channel closed, exit
                        break;
                    }
                }
            })
            .expect("Failed to spawn worker thread");

        Worker {
            thread: Some(thread),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            thread.join().ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    #[test]
    fn test_thread_pool_basic() {
        let pool = ThreadPool::new(4, "test");
        let counter = Arc::new(AtomicU64::new(0));

        for _ in 0..10 {
            let counter = counter.clone();
            pool.execute(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            });
        }

        // Give workers time to process
        thread::sleep(Duration::from_millis(50));

        assert_eq!(counter.load(Ordering::SeqCst), 10);
    }

    /// A job may wait on a job queued after it: the pool starts a thread
    /// rather than wait for one, so waits nested 200 deep end.
    #[test]
    fn cached_jobs_waiting_on_jobs_never_wait_for_a_thread() {
        fn nested(depth: usize) -> usize {
            if depth == 0 {
                return 0;
            }
            let (tx, rx) = mpsc::channel();
            run_detached(move || tx.send(nested(depth - 1) + 1).unwrap());
            rx.recv_timeout(Duration::from_secs(30)).expect("a nested job ran")
        }
        assert_eq!(nested(200), 200);
    }

    /// Jobs run once each, many at a time, and threads left idle are
    /// reused rather than more started.
    #[test]
    fn cached_threads_are_reused() {
        let ran = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::channel();
        for _ in 0..1000 {
            let (ran, tx) = (ran.clone(), tx.clone());
            run_detached(move || {
                ran.fetch_add(1, Ordering::SeqCst);
                tx.send(()).unwrap();
            });
        }
        for _ in 0..1000 {
            rx.recv_timeout(Duration::from_secs(30)).expect("every job ran");
        }
        assert_eq!(ran.load(Ordering::SeqCst), 1000);
        // Sequential jobs, each started once the last is done, reuse one
        // idle thread instead of starting another.
        let started = cached().started;
        for _ in 0..200 {
            let (tx, rx) = mpsc::channel();
            while idle_detached() == 0 {
                thread::sleep(Duration::from_millis(1));
            }
            run_detached(move || tx.send(()).unwrap());
            rx.recv_timeout(Duration::from_secs(30)).unwrap();
        }
        assert!(cached().started - started < 200, "idle threads are reused");
        // A panicking job leaves its thread to run the next.
        run_detached(|| panic!("a job's own panic"));
        let (tx, rx) = mpsc::channel();
        run_detached(move || tx.send(7).unwrap());
        assert_eq!(rx.recv_timeout(Duration::from_secs(30)).unwrap(), 7);
    }

    #[test]
    fn test_thread_pool_size() {
        let pool = ThreadPool::new(8, "test");
        assert_eq!(pool.size(), 8);
    }
}
