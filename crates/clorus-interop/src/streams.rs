use futures_core::Stream;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

pub struct Streamed<S> {
    stream: Arc<Mutex<Option<Pin<Box<S>>>>>,
}

/// Another handle on the same stream.
impl<S> Clone for Streamed<S> {
    fn clone(&self) -> Self {
        Streamed { stream: self.stream.clone() }
    }
}

impl<S: Stream> Streamed<S> {
    pub fn new(stream: S) -> Self {
        Streamed { stream: Arc::new(Mutex::new(Some(Box::pin(stream)))) }
    }

    /// The next item as a future: None at the end, or once closed.
    pub fn next(&self) -> impl std::future::Future<Output = Option<S::Item>> + Send + 'static
    where
        S: Send + 'static,
        S::Item: Send,
    {
        let stream = self.stream.clone();
        std::future::poll_fn(move |cx| poll_item(&stream, cx))
    }

    /// Drop the stream: what it holds goes, and it has no more items.
    pub fn close(&self) {
        let stream = self.stream.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(stream);
    }
}

/// Poll the stream once, holding its lock only while it is polled.
fn poll_item<S: Stream>(stream: &Mutex<Option<Pin<Box<S>>>>, cx: &mut Context<'_>) -> Poll<Option<S::Item>> {
    match stream.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        Some(stream) => stream.as_mut().poll_next(cx),
        None => Poll::Ready(None),
    }
}

impl<S: Stream> Iterator for Streamed<S> {
    type Item = S::Item;
    /// The next item, pulled on the executor (tokio's when the crates
    /// use tokio), the calling thread waiting for it.
    fn next(&mut self) -> Option<S::Item> {
        let mut item = None;
        let stream = &self.stream;
        (super::executor().block_on)(Box::pin(async {
            item = std::future::poll_fn(|cx| poll_item(stream, cx)).await;
        }));
        item
    }
}
