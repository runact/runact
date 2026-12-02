//! The async task executor: worker threads polling runnable futures.
//!
//! Mirrors the compute scheduler's thread-pool shape ([`ComputeScheduler`]),
//! but the unit of work is a [`TaskCell`] whose future is polled until it
//! completes or parks. A live-task registry lets shutdown sweep every
//! outstanding task regardless of whether it is queued, running, or parked.
//!
//! The executor is clonable through an `Arc` so [`RuntimeHandle`] can spawn
//! tasks from other threads without borrowing the owning [`Runtime`].
//!
//! [`ComputeScheduler`]: crate::ComputeScheduler
//! [`Runtime`]: crate::Runtime
//! [`RuntimeHandle`]: crate::RuntimeHandle

use super::cell::{ErasedFuture, TaskCell};
use super::error::TaskError;
use super::handle::TaskHandle;
use super::id::TaskId;
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Live-task registry plus the condvar used by [`Executor::drain`].
#[derive(Default)]
struct Registry {
    tasks: Mutex<HashMap<TaskId, Arc<TaskCell>>>,
    drained: Condvar,
}

/// Polls runnable tasks on a dedicated pool of worker threads.
#[derive(Clone)]
pub(crate) struct Executor {
    inner: Arc<ExecutorInner>,
}

struct ExecutorInner {
    queue: crossbeam_channel::Sender<Arc<TaskCell>>,
    registry: Arc<Registry>,
    handles: Mutex<Vec<std::thread::JoinHandle<()>>>,
    accept: Arc<AtomicBool>,
    worker_count: usize,
}

impl Executor {
    /// Create an executor with `workers` workers.
    ///
    /// `0` means one worker per available parallelism (minimum 1).
    pub(crate) fn new(workers: usize) -> Self {
        let worker_count = if workers == 0 {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
        } else {
            workers
        }
        .max(1);

        let (queue, receiver) = crossbeam_channel::unbounded();
        let registry = Arc::new(Registry::default());
        let accept = Arc::new(AtomicBool::new(true));

        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let rx = receiver.clone();
            let registry = registry.clone();
            let accept = accept.clone();
            let handle = std::thread::Builder::new()
                .name("runact-async-worker".to_string())
                .spawn(move || Self::worker_loop(rx, registry, accept))
                .expect("failed to spawn async worker thread");
            handles.push(handle);
        }

        Self {
            inner: Arc::new(ExecutorInner {
                queue,
                registry,
                handles: Mutex::new(handles),
                accept,
                worker_count,
            }),
        }
    }

    /// Spawn a future, polled to completion by the worker pool.
    ///
    /// Registration and the acceptance check happen under the registry lock,
    /// so a spawn racing a shutdown either registers and is swept, or fails
    /// with [`TaskError::ExecutorShutdown`] — never orphaned.
    pub(crate) fn spawn<F, T>(&self, future: F) -> Result<TaskHandle<T>, TaskError>
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        let id = TaskId::new();
        let (result_tx, result_rx) = crossbeam_channel::bounded(1);

        // Type-erase the output: the cell is non-generic, the handle knows T.
        let erased: ErasedFuture =
            Box::pin(async move { Box::new(future.await) as Box<dyn std::any::Any + Send> });

        let cell = Arc::new(TaskCell::new(
            id,
            erased,
            result_tx,
            self.inner.queue.clone(),
        ));

        let mut tasks = self
            .inner
            .registry
            .tasks
            .lock()
            .expect("task registry mutex poisoned");
        if !self.inner.accept.load(Ordering::Acquire) {
            return Err(TaskError::ExecutorShutdown);
        }
        tasks.insert(id, cell.clone());
        drop(tasks);

        cell.enqueue();

        Ok(TaskHandle::new(id, result_rx, cell.completion()))
    }

    /// Number of live (registered) tasks.
    pub(crate) fn live_task_count(&self) -> usize {
        self.inner
            .registry
            .tasks
            .lock()
            .expect("task registry mutex poisoned")
            .len()
    }

    /// Wait for live tasks to reach zero, or until `timeout` elapses.
    ///
    /// Returns the number of tasks still live. Used by graceful shutdown and
    /// by applications that want to drain background work before exiting.
    pub(crate) fn drain(&self, timeout: Duration) -> usize {
        // `Instant + Duration` can overflow for absurd caller-supplied values;
        // treat that as "no deadline" rather than panicking.
        let deadline = Instant::now().checked_add(timeout);
        let mut tasks = self
            .inner
            .registry
            .tasks
            .lock()
            .expect("task registry mutex poisoned");
        while !tasks.is_empty() {
            match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    let (guard, _) = self
                        .inner
                        .registry
                        .drained
                        .wait_timeout(tasks, deadline - now)
                        .expect("task registry mutex poisoned while draining");
                    tasks = guard;
                }
                None => {
                    tasks = self
                        .inner
                        .registry
                        .drained
                        .wait(tasks)
                        .expect("task registry mutex poisoned while draining");
                }
            }
        }
        tasks.len()
    }

    /// Number of worker threads.
    pub(crate) fn worker_count(&self) -> usize {
        self.inner.worker_count
    }

    /// Shut the executor down.
    ///
    /// Rejects new work, sweeps every live task so pending handles resolve
    /// to [`TaskError::ExecutorShutdown`], then joins the workers.
    ///
    /// Idempotent and safe to call through a [`RuntimeHandle`] clone: the
    /// shared flag and handle list make the second call a no-op.
    pub(crate) fn shutdown(&self) {
        self.inner.accept.store(false, Ordering::Release);

        let live: Vec<Arc<TaskCell>> = {
            let mut tasks = self
                .inner
                .registry
                .tasks
                .lock()
                .expect("task registry mutex poisoned");
            let live = tasks.drain().map(|(_, cell)| cell).collect();
            self.inner.registry.drained.notify_all();
            live
        };
        for cell in &live {
            cell.sweep();
        }

        let handles = {
            let mut handles = self
                .inner
                .handles
                .lock()
                .expect("executor handles mutex poisoned");
            std::mem::take(&mut *handles)
        };
        for handle in handles {
            let _ = handle.join();
        }
    }

    fn worker_loop(
        receiver: crossbeam_channel::Receiver<Arc<TaskCell>>,
        registry: Arc<Registry>,
        accept: Arc<AtomicBool>,
    ) {
        loop {
            if !accept.load(Ordering::Relaxed) {
                break;
            }
            match receiver.recv_timeout(Duration::from_millis(10)) {
                Ok(cell) => {
                    if cell.run_once() {
                        let mut tasks =
                            registry.tasks.lock().expect("task registry mutex poisoned");
                        tasks.remove(&cell.id());
                        drop(tasks);
                        registry.drained.notify_all();
                    }
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn worker_count_is_configurable() {
        let executor = Executor::new(2);
        assert_eq!(executor.worker_count(), 2);
    }

    #[test]
    fn zero_workers_uses_at_least_one() {
        let executor = Executor::new(0);
        assert!(executor.worker_count() >= 1);
    }

    #[test]
    fn live_count_and_drain() {
        let executor = Executor::new(2);
        let handle = executor.spawn(async { 1_u32 }).unwrap();
        assert_eq!(handle.recv().unwrap(), 1);
        // The registry removal races the channel result; drain waits for it.
        let remaining = executor.drain(Duration::from_secs(1));
        assert_eq!(remaining, 0);
        assert_eq!(executor.live_task_count(), 0);
    }

    #[test]
    fn drain_times_out_with_pending_task() {
        let executor = Executor::new(1);
        let _pending = executor.spawn(std::future::pending::<u32>()).unwrap();
        assert_eq!(executor.live_task_count(), 1);
        let remaining = executor.drain(Duration::from_millis(20));
        assert_eq!(remaining, 1);
        executor.shutdown();
    }

    #[test]
    fn drain_accepts_huge_timeout() {
        let executor = Executor::new(1);
        assert_eq!(executor.drain(Duration::MAX), 0);
        executor.shutdown();
    }

    #[test]
    fn shutdown_rejects_new_work() {
        let executor = Executor::new(1);
        executor.shutdown();
        assert!(executor.spawn(async { 1_u32 }).is_err());
    }

    #[test]
    fn clone_shares_state() {
        let executor = Executor::new(2);
        let clone = executor.clone();
        let started = Arc::new(AtomicUsize::new(0));
        let s = started.clone();
        let handle = clone
            .spawn(async move {
                s.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();
        handle.recv().unwrap();
        assert_eq!(started.load(Ordering::SeqCst), 1);
        assert_eq!(executor.drain(Duration::from_secs(1)), 0);
        executor.shutdown();
    }
}
