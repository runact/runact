use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

#[derive(Debug, Clone)]
pub struct CancellationToken {
    inner: Arc<CancellationTokenInner>,
}

#[derive(Debug)]
struct CancellationTokenInner {
    cancelled: AtomicBool,
    parent: Mutex<Option<CancellationToken>>,
    children: Mutex<Vec<CancellationToken>>,
    /// Futures currently awaiting `cancelled()`. Each waiter carries an id so
    /// a dropped future can unregister without comparing wakers.
    waiters: Mutex<Vec<Waiter>>,
    next_waiter_id: AtomicU64,
}

#[derive(Debug)]
struct Waiter {
    id: u64,
    waker: Waker,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(CancellationTokenInner {
                cancelled: AtomicBool::new(false),
                parent: Mutex::new(None),
                children: Mutex::new(Vec::new()),
                waiters: Mutex::new(Vec::new()),
                next_waiter_id: AtomicU64::new(0),
            }),
        }
    }

    /// Cancel this token, wake every waiter, and cancel all children.
    ///
    /// Idempotent: a second call performs no work. The flag is published before
    /// waiters are woken, so a waiter that registers concurrently either sees
    /// the flag or is drained by this call — never lost.
    pub fn cancel(&self) {
        if self.inner.cancelled.swap(true, Ordering::SeqCst) {
            return;
        }

        let waiters: Vec<Waker> = {
            let mut waiters = self.inner.waiters.lock().unwrap();
            waiters.drain(..).map(|waiter| waiter.waker).collect()
        };
        for waker in waiters {
            waker.wake();
        }

        let children: Vec<CancellationToken> = {
            let children = self.inner.children.lock().unwrap();
            children.clone()
        };
        for child in children {
            child.cancel();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    pub fn child_token(&self) -> Self {
        let child = Self::new();
        *child.inner.parent.lock().unwrap() = Some(self.clone());
        {
            let mut children = self.inner.children.lock().unwrap();
            children.push(child.clone());
        }
        // Close the race where the parent was cancelled between our flag check
        // and pushing the child: either the parent's cancel saw the child, or
        // this re-check does.
        if self.is_cancelled() {
            child.cancel();
        }
        child
    }

    pub fn cancelled(&self) -> CancelledFuture {
        CancelledFuture {
            token: self.clone(),
            waiter_id: None,
        }
    }

    /// Register `waker`; returns `None` if the token is already cancelled.
    fn register_waiter(&self, waker: &Waker) -> Option<u64> {
        let mut waiters = self.inner.waiters.lock().unwrap();
        // Check under the lock so a concurrent cancel cannot miss us after we
        // observe `false`.
        if self.inner.cancelled.load(Ordering::SeqCst) {
            return None;
        }
        let id = self.inner.next_waiter_id.fetch_add(1, Ordering::Relaxed);
        waiters.push(Waiter {
            id,
            waker: waker.clone(),
        });
        Some(id)
    }

    fn update_waiter(&self, id: u64, waker: &Waker) {
        let mut waiters = self.inner.waiters.lock().unwrap();
        if let Some(waiter) = waiters.iter_mut().find(|waiter| waiter.id == id) {
            if !waiter.waker.will_wake(waker) {
                waiter.waker = waker.clone();
            }
        }
    }

    fn remove_waiter(&self, id: u64) {
        let mut waiters = self.inner.waiters.lock().unwrap();
        waiters.retain(|waiter| waiter.id != id);
    }
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug)]
pub struct CancelledFuture {
    token: CancellationToken,
    waiter_id: Option<u64>,
}

impl Future for CancelledFuture {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        if this.token.is_cancelled() {
            return Poll::Ready(());
        }

        match this.waiter_id {
            Some(id) => this.token.update_waiter(id, cx.waker()),
            None => this.waiter_id = this.token.register_waiter(cx.waker()),
        }

        if this.token.is_cancelled() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

impl Drop for CancelledFuture {
    fn drop(&mut self) {
        if let Some(id) = self.waiter_id {
            self.token.remove_waiter(id);
        }
    }
}

#[derive(Debug, Clone)]
pub struct TaskGroup {
    token: CancellationToken,
}

impl TaskGroup {
    pub fn new() -> Self {
        Self {
            token: CancellationToken::new(),
        }
    }

    pub fn spawn<F>(
        &self,
        runtime: &crate::Runtime,
        future: F,
    ) -> crate::task::handle::TaskHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let token = self.token.clone();
        let wrapped = CancellableFuture::new(future, token);
        runtime.spawn_task(wrapped).expect("failed to spawn task")
    }

    pub fn cancel(&self) {
        self.token.cancel();
    }

    pub fn cancellation_token(&self) -> CancellationToken {
        self.token.clone()
    }

    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }
}

impl Default for TaskGroup {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug)]
pub struct CancellableFuture<F> {
    future: F,
    token: CancellationToken,
}

impl<F> CancellableFuture<F> {
    pub fn new(future: F, token: CancellationToken) -> Self {
        Self { future, token }
    }
}

impl<F: Future> Future for CancellableFuture<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.token.is_cancelled() {
            panic!("task cancelled");
        }
        let this = unsafe { self.get_unchecked_mut() };
        let future = unsafe { Pin::new_unchecked(&mut this.future) };
        future.poll(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::task::Wake;
    use std::time::Duration;

    #[derive(Default)]
    struct CountingWaker {
        count: AtomicUsize,
    }

    impl Wake for CountingWaker {
        fn wake(self: Arc<Self>) {
            self.count.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn poll_once<F: Future + Unpin>(future: &mut F, waker: &Waker) -> Poll<F::Output> {
        let mut cx = Context::from_waker(waker);
        Pin::new(future).poll(&mut cx)
    }

    #[test]
    fn cancel_before_await_completes_immediately() {
        let token = CancellationToken::new();
        token.cancel();
        let mut future = token.cancelled();
        let waker = Waker::from(Arc::new(CountingWaker::default()));
        assert!(poll_once(&mut future, &waker).is_ready());
    }

    #[test]
    fn cancel_wakes_all_waiters() {
        let token = CancellationToken::new();
        let mut a = token.cancelled();
        let mut b = token.cancelled();
        let waker = Waker::from(Arc::new(CountingWaker::default()));
        assert!(poll_once(&mut a, &waker).is_pending());
        assert!(poll_once(&mut b, &waker).is_pending());

        token.cancel();

        assert!(poll_once(&mut a, &waker).is_ready());
        assert!(poll_once(&mut b, &waker).is_ready());
    }

    #[test]
    fn cancel_from_another_thread_wakes() {
        let token = CancellationToken::new();
        let waiter_token = token.clone();

        struct ChannelWaker {
            tx: std::sync::mpsc::Sender<()>,
        }
        impl Wake for ChannelWaker {
            fn wake(self: Arc<Self>) {
                let _ = self.tx.send(());
            }
        }

        let (tx, rx) = std::sync::mpsc::channel();
        let waker = Waker::from(Arc::new(ChannelWaker { tx }));
        let mut future = waiter_token.cancelled();
        let mut cx = Context::from_waker(&waker);
        assert!(Pin::new(&mut future).poll(&mut cx).is_pending());

        let canceller = {
            let token = token.clone();
            std::thread::spawn(move || token.cancel())
        };

        rx.recv_timeout(Duration::from_secs(1))
            .expect("cancel must wake the waiter");
        assert!(Pin::new(&mut future).poll(&mut cx).is_ready());
        canceller.join().unwrap();
    }

    #[test]
    fn child_is_cancelled_with_parent() {
        let parent = CancellationToken::new();
        let child = parent.child_token();
        parent.cancel();
        assert!(child.is_cancelled());
    }

    #[test]
    fn child_created_after_cancel_is_cancelled() {
        let parent = CancellationToken::new();
        parent.cancel();
        let child = parent.child_token();
        assert!(child.is_cancelled());
    }

    #[test]
    fn dropped_waiter_is_removed() {
        let token = CancellationToken::new();
        let waker = Waker::from(Arc::new(CountingWaker::default()));
        {
            let mut future = token.cancelled();
            assert!(poll_once(&mut future, &waker).is_pending());
        }
        let waiters = token.inner.waiters.lock().unwrap();
        assert!(waiters.is_empty());
    }

    #[test]
    fn cancel_is_idempotent() {
        let token = CancellationToken::new();
        token.cancel();
        token.cancel();
        assert!(token.is_cancelled());
    }

    #[test]
    fn dropping_one_waiter_does_not_remove_another() {
        let token = CancellationToken::new();
        let waker = Waker::from(Arc::new(CountingWaker::default()));
        let mut a = token.cancelled();
        let mut b = token.cancelled();
        assert!(poll_once(&mut a, &waker).is_pending());
        assert!(poll_once(&mut b, &waker).is_pending());
        drop(a);
        token.cancel();
        assert!(poll_once(&mut b, &waker).is_ready());
    }
}
