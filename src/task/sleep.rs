//! A single-threaded timer driver for async sleeps and timeouts.
//!
//! The previous implementation spawned one OS thread per sleep and busy-polled
//! its waker (`wake_by_ref` on every `Pending`), which burns a core while a
//! timer is pending. This driver keeps all pending deadlines in one heap and
//! one thread, waking only the futures whose deadline has passed.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use super::error::TaskError;

struct Entry {
    deadline: Instant,
    waker: Waker,
}

#[derive(Default)]
struct DriverState {
    entries: HashMap<u64, Entry>,
    queue: BinaryHeap<Reverse<(Instant, u64)>>,
    next_id: u64,
}

struct TimerDriver {
    state: Mutex<DriverState>,
    wake_driver: Condvar,
}

impl TimerDriver {
    fn start() -> Arc<Self> {
        let driver = Arc::new(Self {
            state: Mutex::new(DriverState::default()),
            wake_driver: Condvar::new(),
        });
        let for_thread = driver.clone();
        std::thread::Builder::new()
            .name("runact-timer-driver".to_string())
            .spawn(move || for_thread.run())
            .expect("failed to spawn timer driver thread");
        driver
    }

    fn run(&self) {
        loop {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = Instant::now();

            // Pop every due entry, skipping stale heap records left by
            // cancelled timers.
            let mut due = Vec::new();
            while let Some(&Reverse((deadline, id))) = state.queue.peek() {
                if deadline > now {
                    break;
                }
                state.queue.pop();
                if let Some(entry) = state.entries.remove(&id) {
                    due.push(entry.waker);
                }
            }

            if !due.is_empty() {
                drop(state);
                for waker in due {
                    waker.wake();
                }
                continue;
            }

            match state.queue.peek().map(|Reverse((deadline, _))| *deadline) {
                Some(deadline) => {
                    let wait = deadline.saturating_duration_since(now);
                    drop(
                        self.wake_driver
                            .wait_timeout(state, wait)
                            .unwrap_or_else(|poisoned| poisoned.into_inner()),
                    );
                }
                None => {
                    drop(
                        self.wake_driver
                            .wait(state)
                            .unwrap_or_else(|poisoned| poisoned.into_inner()),
                    );
                }
            }
        }
    }

    fn register(&self, deadline: Instant, waker: Waker) -> u64 {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let id = state.next_id;
        state.next_id += 1;
        state.entries.insert(id, Entry { deadline, waker });
        state.queue.push(Reverse((deadline, id)));
        drop(state);
        self.wake_driver.notify_one();
        id
    }

    fn update(&self, id: u64, waker: &Waker) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = state.entries.get_mut(&id) {
            if !entry.waker.will_wake(waker) {
                entry.waker = waker.clone();
            }
        }
    }

    fn cancel(&self, id: u64) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let notify = match state.entries.remove(&id) {
            Some(entry) => match state.queue.peek() {
                Some(Reverse((next, _))) => entry.deadline <= *next,
                None => true,
            },
            None => false,
        };
        drop(state);
        // Only the earliest deadline affects the driver's wait. Waking for
        // every cancellation churns the driver under timeout-heavy load.
        if notify {
            self.wake_driver.notify_one();
        }
    }

    #[cfg(test)]
    fn contains(&self, id: u64) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entries
            .contains_key(&id)
    }
}

/// Process-lifetime timer driver.
///
/// One thread serves every runtime in the process. Lock poisoning is
/// recovered, so a panic in unrelated code cannot poison timer delivery; the
/// driver itself is not supervised, so a logic panic in this module would stop
/// timers for the process. This is deliberately a single global: `Runtime::sleep`
/// is an associated function and cannot borrow a per-runtime driver.
static DRIVER: OnceLock<Arc<TimerDriver>> = OnceLock::new();

fn driver() -> &'static Arc<TimerDriver> {
    DRIVER.get_or_init(TimerDriver::start)
}

/// Saturate absurd durations instead of firing immediately.
fn deadline_after(duration: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(duration)
        .or_else(|| now.checked_add(Duration::from_secs(60 * 60 * 24 * 365 * 100)))
        .unwrap_or(now)
}

/// Future that completes after a specified duration.
#[derive(Debug)]
pub struct SleepFuture {
    deadline: Instant,
    registered: Option<u64>,
}

impl SleepFuture {
    pub fn new(duration: Duration) -> Self {
        Self {
            deadline: deadline_after(duration),
            registered: None,
        }
    }
}

impl Future for SleepFuture {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        if Instant::now() >= this.deadline {
            if let Some(id) = this.registered.take() {
                driver().cancel(id);
            }
            return Poll::Ready(());
        }

        match this.registered {
            Some(id) => driver().update(id, cx.waker()),
            None => this.registered = Some(driver().register(this.deadline, cx.waker().clone())),
        }

        // Close the race where the deadline passes between the first check and
        // registration. The driver also wakes us, so this is an optimization
        // and a correctness backstop.
        if Instant::now() >= this.deadline {
            if let Some(id) = this.registered.take() {
                driver().cancel(id);
            }
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

impl Drop for SleepFuture {
    fn drop(&mut self) {
        if let Some(id) = self.registered.take() {
            driver().cancel(id);
        }
    }
}

/// Future that completes with a timeout.
#[derive(Debug)]
pub struct TimeoutFuture<F> {
    future: F,
    sleep: SleepFuture,
}

impl<F> TimeoutFuture<F> {
    pub fn new(duration: Duration, future: F) -> Self {
        Self {
            future,
            sleep: SleepFuture::new(duration),
        }
    }
}

impl<F: Future> Future for TimeoutFuture<F> {
    type Output = Result<F::Output, TaskError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // SAFETY: `future` is structurally pinned in place; we never move it.
        let this = unsafe { self.get_unchecked_mut() };
        let future = unsafe { Pin::new_unchecked(&mut this.future) };

        match future.poll(cx) {
            Poll::Ready(output) => Poll::Ready(Ok(output)),
            Poll::Pending => match Pin::new(&mut this.sleep).poll(cx) {
                Poll::Ready(()) => Poll::Ready(Err(TaskError::Timeout)),
                Poll::Pending => Poll::Pending,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Runtime;
    use std::sync::Arc;
    use std::task::{Context, Wake, Waker};

    #[test]
    fn sleep_completes() {
        let runtime = Runtime::new().unwrap();
        let handle = runtime
            .spawn_task(Runtime::sleep(Duration::from_millis(5)))
            .unwrap();
        handle
            .recv_timeout(Duration::from_secs(1))
            .expect("sleep must complete");
    }

    #[test]
    fn zero_sleep_is_ready_immediately() {
        let mut sleep = SleepFuture::new(Duration::ZERO);
        let mut cx = Context::from_waker(Waker::noop());
        assert!(Pin::new(&mut sleep).poll(&mut cx).is_ready());
    }

    #[test]
    fn huge_sleep_does_not_fire_immediately() {
        let mut sleep = SleepFuture::new(Duration::MAX);
        let mut cx = Context::from_waker(Waker::noop());
        assert!(Pin::new(&mut sleep).poll(&mut cx).is_pending());
    }

    #[test]
    fn timeout_fires() {
        let runtime = Runtime::new().unwrap();
        let handle = runtime
            .spawn_task(Runtime::timeout(
                Duration::from_millis(5),
                std::future::pending::<u32>(),
            ))
            .unwrap();
        let outcome = handle
            .recv_timeout(Duration::from_secs(1))
            .expect("timeout task must complete");
        assert!(matches!(outcome, Err(TaskError::Timeout)));
    }

    #[test]
    fn inner_future_wins_when_faster() {
        let runtime = Runtime::new().unwrap();
        let handle = runtime
            .spawn_task(Runtime::timeout(Duration::from_secs(1), async { 7_u32 }))
            .unwrap();
        let outcome = handle
            .recv_timeout(Duration::from_secs(2))
            .expect("task must complete");
        assert_eq!(outcome.unwrap(), 7);
    }

    #[test]
    fn drop_unregisters_pending_timer() {
        let mut sleep = SleepFuture::new(Duration::from_secs(60));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(Pin::new(&mut sleep).poll(&mut cx).is_pending());
        let id = sleep.registered.expect("timer must be registered");
        assert!(driver().contains(id));
        drop(sleep);
        assert!(!driver().contains(id));
    }

    #[test]
    fn many_concurrent_timers() {
        let runtime = Runtime::new().unwrap();
        let mut handles = Vec::new();
        for _ in 0..64 {
            handles.push(
                runtime
                    .spawn_task(Runtime::sleep(Duration::from_millis(5)))
                    .unwrap(),
            );
        }
        for handle in handles {
            handle
                .recv_timeout(Duration::from_secs(2))
                .expect("timer must complete");
        }
    }

    #[test]
    fn timer_wakes_a_parked_thread() {
        use std::sync::mpsc;

        struct ChannelWaker(mpsc::Sender<()>);
        impl Wake for ChannelWaker {
            fn wake(self: Arc<Self>) {
                let _ = self.0.send(());
            }
        }

        let (tx, rx) = mpsc::channel();
        let waker = Waker::from(Arc::new(ChannelWaker(tx)));
        let mut sleep = SleepFuture::new(Duration::from_millis(5));
        let mut cx = Context::from_waker(&waker);
        assert!(Pin::new(&mut sleep).poll(&mut cx).is_pending());
        rx.recv_timeout(Duration::from_secs(1))
            .expect("timer driver must wake the waker");
        assert!(Pin::new(&mut sleep).poll(&mut cx).is_ready());
    }
}
