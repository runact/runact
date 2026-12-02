//! Handle to a spawned async task.

use super::cell::Completion;
use super::error::{TaskError, TaskResult};
use super::id::TaskId;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::task::{Context, Poll};
use std::time::Duration;

/// Handle to a spawned async task.
///
/// Receives the terminal outcome of the task: its output value, a panic
/// message, or the executor shutting down. The outcome is cached on first
/// delivery, so a completed task can be queried more than once (the output
/// must be `Clone` for that reason).
///
/// The handle also implements [`Future`], so it can be awaited:
///
/// ```rust,no_run
/// # use runact::Runtime;
/// # let runtime = Runtime::new().unwrap();
/// # async fn example(runtime: &Runtime) {
/// let handle = runtime.spawn_task(async { 42_u32 }).unwrap();
/// let value = handle.await.unwrap();
/// assert_eq!(value, 42);
/// # }
/// ```
#[must_use]
#[derive(Debug)]
pub struct TaskHandle<T> {
    id: TaskId,
    receiver: crossbeam_channel::Receiver<TaskResult>,
    outcome: Mutex<Option<Result<T, TaskError>>>,
    completion: Arc<Completion>,
    /// Id of this handle's entry in `completion.waiters`, if registered.
    waiter_id: Option<u64>,
}

// The handle never pins its value structurally; it moves results out of a
// Mutex. `Unpin` lets `Future::poll` use `get_mut`.
impl<T> Unpin for TaskHandle<T> {}

impl<T> TaskHandle<T> {
    pub(crate) fn new(
        id: TaskId,
        receiver: crossbeam_channel::Receiver<TaskResult>,
        completion: Arc<Completion>,
    ) -> Self {
        Self {
            id,
            receiver,
            outcome: Mutex::new(None),
            completion,
            waiter_id: None,
        }
    }

    /// The unique identifier of the underlying task.
    pub fn id(&self) -> TaskId {
        self.id
    }

    /// Await the task's terminal outcome.
    ///
    /// Equivalent to `handle.await`. Prefer this over [`recv`](Self::recv) in
    /// async code; `recv` blocks the calling thread.
    pub async fn join(self) -> Result<T, TaskError>
    where
        T: Clone + 'static,
    {
        self.await
    }

    /// Block until the task completes and return its output.
    pub fn recv(&self) -> Result<T, TaskError>
    where
        T: Clone + 'static,
    {
        if let Some(outcome) = self.cached() {
            return outcome;
        }
        match self.receiver.recv() {
            Ok(result) => self.store(result),
            Err(_) => Err(TaskError::ExecutorShutdown),
        }
    }

    /// Receive the task's outcome without blocking.
    ///
    /// Returns `Some(...)` once the task has terminated, `None` while it is
    /// still pending.
    pub fn try_recv(&self) -> Option<Result<T, TaskError>>
    where
        T: Clone + 'static,
    {
        if let Some(outcome) = self.cached() {
            return Some(outcome);
        }
        match self.receiver.try_recv() {
            Ok(result) => Some(self.store(result)),
            Err(crossbeam_channel::TryRecvError::Empty) => None,
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                Some(Err(TaskError::ExecutorShutdown))
            }
        }
    }

    /// Block until the task completes or `timeout` elapses.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<T, TaskError>
    where
        T: Clone + 'static,
    {
        if let Some(outcome) = self.cached() {
            return outcome;
        }
        match self.receiver.recv_timeout(timeout) {
            Ok(result) => self.store(result),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => Err(TaskError::Timeout),
            Err(_) => Err(TaskError::ExecutorShutdown),
        }
    }

    /// Clone of the cached outcome, if the task already terminated.
    fn cached(&self) -> Option<Result<T, TaskError>>
    where
        T: Clone,
    {
        self.outcome
            .lock()
            .expect("task handle outcome mutex poisoned")
            .clone()
    }

    /// Downcast the boxed result into `T` and cache it for later queries.
    fn store(&self, result: TaskResult) -> Result<T, TaskError>
    where
        T: Clone + 'static,
    {
        let outcome = match result {
            TaskResult::Ok(value) => value
                .downcast::<T>()
                .map(|v| *v)
                .map_err(|_| TaskError::Panic("output type mismatch".to_string())),
            TaskResult::Panic(message) => Err(TaskError::Panic(message)),
            TaskResult::Shutdown => Err(TaskError::ExecutorShutdown),
        };
        *self
            .outcome
            .lock()
            .expect("task handle outcome mutex poisoned") = Some(outcome.clone());
        outcome
    }
}

impl<T> Future for TaskHandle<T>
where
    T: Clone + 'static,
{
    type Output = Result<T, TaskError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();

        // Fast path: already delivered.
        if let Some(outcome) = this.try_recv() {
            return Poll::Ready(outcome);
        }

        // Register before the final check so a completion racing this poll
        // either wakes us or is observed below. The executor produces a fresh
        // waker per poll, so update the existing entry instead of appending.
        match this.waiter_id {
            Some(id) => this.completion.update(id, cx.waker()),
            None => match this.completion.register(cx.waker()) {
                Some(id) => this.waiter_id = Some(id),
                None => {
                    return Poll::Ready(
                        this.try_recv().unwrap_or(Err(TaskError::ExecutorShutdown)),
                    );
                }
            },
        }

        if let Some(outcome) = this.try_recv() {
            return Poll::Ready(outcome);
        }

        Poll::Pending
    }
}

impl<T> Drop for TaskHandle<T> {
    fn drop(&mut self) {
        if let Some(id) = self.waiter_id.take() {
            self.completion.remove(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Runtime;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Condvar, Mutex as StdMutex};
    use std::task::{Context, Poll, Wake, Waker};

    /// Minimal blocking executor for tests: no runtime dependency.
    fn block_on<F: Future>(future: F) -> F::Output {
        struct CondWaker(Arc<(StdMutex<bool>, Condvar)>);
        impl Wake for CondWaker {
            fn wake(self: Arc<Self>) {
                let (ready, cv) = &*self.0;
                *ready.lock().unwrap() = true;
                cv.notify_one();
            }
        }

        let state = Arc::new((StdMutex::new(false), Condvar::new()));
        let waker = Waker::from(Arc::new(CondWaker(state.clone())));
        let mut cx = Context::from_waker(&waker);
        let mut future = Box::pin(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(value) => return value,
                Poll::Pending => {
                    let (ready, cv) = &*state;
                    let mut ready = ready.lock().unwrap();
                    while !*ready {
                        ready = cv.wait(ready).unwrap();
                    }
                    *ready = false;
                }
            }
        }
    }

    #[test]
    fn await_completed_handle() {
        let runtime = Runtime::new().unwrap();
        let handle = runtime.spawn_task(async { 42_u32 }).unwrap();
        // Give the worker time to complete before awaiting; the test also
        // covers the "already done" fast path.
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(block_on(handle).unwrap(), 42);
    }

    #[test]
    fn await_pending_handle() {
        let runtime = Runtime::new().unwrap();
        let handle = runtime
            .spawn_task(async {
                let mut remaining = 10_u32;
                while remaining > 0 {
                    std::thread::sleep(Duration::from_millis(1));
                    remaining -= 1;
                }
                7_u8
            })
            .unwrap();
        assert_eq!(block_on(handle).unwrap(), 7);
    }

    #[test]
    fn join_is_await() {
        let runtime = Runtime::new().unwrap();
        let handle = runtime.spawn_task(async { "ok" }).unwrap();
        assert_eq!(block_on(handle.join()).unwrap(), "ok");
    }

    #[test]
    fn panic_is_reported() {
        let runtime = Runtime::new().unwrap();
        let handle = runtime
            .spawn_task(async {
                panic!("boom");
            })
            .unwrap();
        assert!(matches!(
            handle.recv(),
            Err(TaskError::Panic(message)) if message.contains("boom")
        ));
    }

    #[test]
    fn shutdown_resolves_pending_handle() {
        let mut runtime = Runtime::new().unwrap();
        let handle = runtime.spawn_task(std::future::pending::<u32>()).unwrap();
        runtime.shutdown().unwrap();
        assert!(matches!(handle.recv(), Err(TaskError::ExecutorShutdown)));
    }

    #[test]
    fn awaiting_after_shutdown_resolves() {
        let mut runtime = Runtime::new().unwrap();
        let handle = runtime.spawn_task(std::future::pending::<u32>()).unwrap();
        runtime.shutdown().unwrap();
        assert!(matches!(block_on(handle), Err(TaskError::ExecutorShutdown)));
    }

    #[test]
    fn dropping_handle_detaches() {
        let runtime = Runtime::new().unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let d = done.clone();
        let handle = runtime
            .spawn_task(async move {
                std::thread::sleep(Duration::from_millis(10));
                d.store(true, Ordering::SeqCst);
            })
            .unwrap();
        drop(handle);
        std::thread::sleep(Duration::from_millis(50));
        assert!(done.load(Ordering::SeqCst));
    }
}
