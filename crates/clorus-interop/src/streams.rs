use futures_core::Stream;
use std::cell::OnceCell;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

pub struct Streamed<S> {
    state: Arc<Mutex<State<S>>>,
}

/// The stream, while open, and the readers waiting for its next item.
struct State<S> {
    stream: Option<Pin<Box<S>>>,
    /// Woken by `close`: a stream dropped drops the wakers it holds without
    /// waking them, which would leave a waiting read waiting for ever.
    waiting: Vec<Waker>,
}

/// Another handle on the same stream.
impl<S> Clone for Streamed<S> {
    fn clone(&self) -> Self {
        Streamed { state: self.state.clone() }
    }
}

impl<S: Stream> Streamed<S> {
    pub fn new(stream: S) -> Self {
        Streamed { state: Arc::new(Mutex::new(State { stream: Some(Box::pin(stream)), waiting: Vec::new() })) }
    }

    /// The next item as a future: None at the end, or once closed.
    pub fn next(&self) -> impl std::future::Future<Output = Option<S::Item>> + Send + 'static
    where
        S: Send + 'static,
        S::Item: Send,
    {
        let state = self.state.clone();
        std::future::poll_fn(move |cx| poll_item(&state, cx))
    }

    /// Drop the stream: what it holds goes, it has no more items, and a
    /// read waiting for one ends with none.
    pub fn close(&self) {
        let (stream, waiting) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (state.stream.take(), std::mem::take(&mut state.waiting))
        };
        // Outside the lock: dropping the stream may run code of its own.
        drop(stream);
        waiting.into_iter().for_each(Waker::wake);
    }
}

/// A stream value as a method is called on it: its own methods (`next`,
/// `close`), and through it its stream's (`recv` of a channel's receiver),
/// the stream locked from the first such call until the view goes, at the
/// end of the call. A stream closed has no methods of its own left.
pub struct StreamMethods<'a, S> {
    streamed: &'a Streamed<S>,
    held: OnceCell<MutexGuard<'a, State<S>>>,
}

impl<'a, S> StreamMethods<'a, S> {
    pub fn new(streamed: &'a Streamed<S>) -> Self {
        StreamMethods { streamed, held: OnceCell::new() }
    }

    fn held(&self) -> &MutexGuard<'a, State<S>> {
        self.held.get_or_init(|| self.streamed.state.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

impl<S: Stream> StreamMethods<'_, S> {
    /// [`Streamed::next`].
    pub fn next(&self) -> impl std::future::Future<Output = Option<S::Item>> + Send + 'static
    where
        S: Send + 'static,
        S::Item: Send,
    {
        self.streamed.next()
    }

    /// [`Streamed::close`]: the stream dropped, as `with-open` does.
    pub fn close(&self) {
        self.streamed.close()
    }
}

impl<S> std::ops::Deref for StreamMethods<'_, S> {
    type Target = S;
    fn deref(&self) -> &S {
        match self.held().stream.as_ref() {
            Some(stream) => stream,
            None => panic!("the stream was closed, and what it was is gone"),
        }
    }
}

impl<S: Unpin> std::ops::DerefMut for StreamMethods<'_, S> {
    fn deref_mut(&mut self) -> &mut S {
        self.held();
        let held = self.held.get_mut().expect("held above");
        match held.stream.as_mut() {
            Some(stream) => Pin::get_mut(stream.as_mut()),
            None => panic!("the stream was closed, and what it was is gone"),
        }
    }
}

/// Poll the stream once, holding its lock only while it is polled; a read
/// left waiting is remembered, to be woken should the stream be closed.
fn poll_item<S: Stream>(state: &Mutex<State<S>>, cx: &mut Context<'_>) -> Poll<Option<S::Item>> {
    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
    let State { stream, waiting } = &mut *state;
    let Some(stream) = stream.as_mut() else { return Poll::Ready(None) };
    let polled = stream.as_mut().poll_next(cx);
    let known = waiting.iter().position(|w| w.will_wake(cx.waker()));
    match (&polled, known) {
        (Poll::Pending, None) => waiting.push(cx.waker().clone()),
        (Poll::Ready(_), Some(at)) => drop(waiting.swap_remove(at)),
        _ => {}
    }
    polled
}

impl<S: Stream> Iterator for Streamed<S> {
    type Item = S::Item;
    /// The next item, pulled on the executor (tokio's when the crates
    /// use tokio), the calling thread waiting for it.
    fn next(&mut self) -> Option<S::Item> {
        let mut item = None;
        let state = &self.state;
        (super::executor().block_on)(Box::pin(async {
            item = std::future::poll_fn(|cx| poll_item(state, cx)).await;
        }));
        item
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Wake;

    /// A stream with no item yet and no way to wake anyone: an idle socket.
    struct Idle;
    impl Stream for Idle {
        type Item = i64;
        fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<i64>> {
            Poll::Pending
        }
    }

    struct Count(AtomicUsize);
    impl Wake for Count {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn closing_a_stream_ends_the_read_waiting_on_it() {
        let streamed = Streamed::new(Idle);
        let woken = Arc::new(Count(AtomicUsize::new(0)));
        let waker = Waker::from(woken.clone());
        let mut cx = Context::from_waker(&waker);
        let mut next = Box::pin(streamed.next());
        assert!(next.as_mut().poll(&mut cx).is_pending());
        // Polled again by the same reader, it is remembered once.
        assert!(next.as_mut().poll(&mut cx).is_pending());
        streamed.close();
        assert_eq!(woken.0.load(Ordering::SeqCst), 1, "close wakes the waiting read, once");
        assert_eq!(next.as_mut().poll(&mut cx), Poll::Ready(None));
    }

    #[test]
    fn a_read_that_ends_is_forgotten() {
        let streamed = Streamed::new(ready_stream([1, 2]));
        let waker = Waker::from(Arc::new(Count(AtomicUsize::new(0))));
        let mut cx = Context::from_waker(&waker);
        assert_eq!(Box::pin(streamed.next()).as_mut().poll(&mut cx), Poll::Ready(Some(1)));
        assert!(streamed.state.lock().unwrap().waiting.is_empty());
    }

    /// A stream of `items`, ready at once.
    fn ready_stream<const N: usize>(items: [i64; N]) -> impl Stream<Item = i64> + Unpin {
        struct Ready<const N: usize>(std::array::IntoIter<i64, N>);
        impl<const N: usize> Stream for Ready<N> {
            type Item = i64;
            fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<i64>> {
                Poll::Ready(self.0.next())
            }
        }
        Ready(items.into_iter())
    }

}
