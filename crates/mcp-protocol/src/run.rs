//! A minimal executor for the tests and examples. A host uses its own.
use std::{
    future::{Future, poll_fn},
    pin::pin,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
    thread::Thread,
};

struct Unpark(Thread);
impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Run one future on the current thread.
pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut Context::from_waker(&waker)) {
            return value;
        }
        std::thread::park();
    }
}

/// Drive a writer beside a reader until the reader ends.
pub fn block_on_both<T>(writer: impl Future<Output = ()>, reader: impl Future<Output = T>) -> T {
    let (mut writer, mut reader) = (pin!(writer), pin!(reader));
    let mut written = false;
    block_on(poll_fn(|cx| {
        written = written || writer.as_mut().poll(cx).is_ready();
        reader.as_mut().poll(cx)
    }))
}
