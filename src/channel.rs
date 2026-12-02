//! A small std-only multi-producer, multi-consumer channel.
//!
//! Runact previously used `crossbeam-channel`. This module keeps the subset of
//! that API the runtime needs (`Sender`, `Receiver`, bounded/unbounded queues,
//! `try_send`, `recv_timeout`) using only `std`:
//!
//! - one `Mutex<VecDeque<T>>` guarded by two condition variables;
//! - `Sender` and `Receiver` are both cloneable (MPMC);
//! - dropping the last sender closes the channel and wakes every waiter;
//! - a bounded channel never exceeds its capacity.
//!
//! The single lock is deliberate: it is simple to audit and avoids carrying a
//! third-party queue implementation. Benchmarks should decide whether a
//! lock-free queue is ever justified.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn wait<'a, T>(condvar: &Condvar, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
    condvar
        .wait(guard)
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn wait_timeout<'a, T>(
    condvar: &Condvar,
    guard: MutexGuard<'a, T>,
    timeout: Duration,
) -> (MutexGuard<'a, T>, bool) {
    let (guard, result) = condvar
        .wait_timeout(guard, timeout)
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    (guard, result.timed_out())
}

struct Queue<T> {
    items: VecDeque<T>,
    senders: usize,
    receivers: usize,
    closed: bool,
}

struct Shared<T> {
    queue: Mutex<Queue<T>>,
    not_empty: Condvar,
    not_full: Condvar,
    capacity: Option<usize>,
}

/// Error returned by [`Sender::send`] when all receivers are gone.
pub struct SendError<T>(pub T);

impl<T> fmt::Debug for SendError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SendError(..)")
    }
}

impl<T> fmt::Display for SendError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("sending on a closed channel")
    }
}

/// Error returned by [`Sender::try_send`].
pub enum TrySendError<T> {
    /// The channel is full; the value is returned.
    Full(T),
    /// All receivers are gone; the value is returned.
    Disconnected(T),
}

impl<T> fmt::Debug for TrySendError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full(_) => f.write_str("Full(..)"),
            Self::Disconnected(_) => f.write_str("Disconnected(..)"),
        }
    }
}

impl<T> fmt::Display for TrySendError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full(_) => f.write_str("channel is full"),
            Self::Disconnected(_) => f.write_str("channel is disconnected"),
        }
    }
}

/// Error returned by [`Receiver::recv`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecvError;

impl fmt::Display for RecvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("receiving on a closed channel")
    }
}

impl std::error::Error for RecvError {}

/// Error returned by [`Receiver::try_recv`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TryRecvError {
    /// The channel is temporarily empty.
    Empty,
    /// All senders are gone and no values remain.
    Disconnected,
}

impl fmt::Display for TryRecvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("channel is empty"),
            Self::Disconnected => f.write_str("channel is disconnected"),
        }
    }
}

impl std::error::Error for TryRecvError {}

/// Error returned by [`Receiver::recv_timeout`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecvTimeoutError {
    /// The timeout elapsed before a value arrived.
    Timeout,
    /// All senders are gone and no values remain.
    Disconnected,
}

impl fmt::Display for RecvTimeoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => f.write_str("timed out waiting for a value"),
            Self::Disconnected => f.write_str("channel is disconnected"),
        }
    }
}

impl std::error::Error for RecvTimeoutError {}

/// Create a channel that holds at most `capacity` queued values.
///
/// # Panics
///
/// Panics if `capacity` is zero. A rendezvous channel is not supported; use a
/// capacity of at least one.
pub fn bounded<T>(capacity: usize) -> (Sender<T>, Receiver<T>) {
    assert!(capacity > 0, "bounded channel capacity must be at least 1");
    let shared = Arc::new(Shared {
        queue: Mutex::new(Queue {
            items: VecDeque::with_capacity(capacity),
            senders: 1,
            receivers: 1,
            closed: false,
        }),
        not_empty: Condvar::new(),
        not_full: Condvar::new(),
        capacity: Some(capacity),
    });
    (
        Sender {
            shared: shared.clone(),
        },
        Receiver { shared },
    )
}

/// Create an unbounded channel.
pub fn unbounded<T>() -> (Sender<T>, Receiver<T>) {
    let shared = Arc::new(Shared {
        queue: Mutex::new(Queue {
            items: VecDeque::new(),
            senders: 1,
            receivers: 1,
            closed: false,
        }),
        not_empty: Condvar::new(),
        not_full: Condvar::new(),
        capacity: None,
    });
    (
        Sender {
            shared: shared.clone(),
        },
        Receiver { shared },
    )
}

/// The sending half of a channel.
pub struct Sender<T> {
    shared: Arc<Shared<T>>,
}

impl<T> fmt::Debug for Sender<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sender { .. }")
    }
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        let mut queue = lock(&self.shared.queue);
        queue.senders += 1;
        drop(queue);
        Self {
            shared: self.shared.clone(),
        }
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        let mut queue = lock(&self.shared.queue);
        queue.senders -= 1;
        if queue.senders == 0 {
            queue.closed = true;
            drop(queue);
            self.shared.not_empty.notify_all();
            self.shared.not_full.notify_all();
        }
    }
}

impl<T> Sender<T> {
    /// Send a value, blocking while a bounded channel is full.
    pub fn send(&self, value: T) -> Result<(), SendError<T>> {
        let mut value = Some(value);
        let mut queue = lock(&self.shared.queue);
        loop {
            if queue.closed {
                return Err(SendError(value.take().expect("value present")));
            }
            let has_space = self
                .shared
                .capacity
                .is_none_or(|capacity| queue.items.len() < capacity);
            if has_space {
                queue.items.push_back(value.take().expect("value present"));
                drop(queue);
                self.shared.not_empty.notify_one();
                return Ok(());
            }
            queue = wait(&self.shared.not_full, queue);
        }
    }

    /// Send without blocking.
    pub fn try_send(&self, value: T) -> Result<(), TrySendError<T>> {
        let mut queue = lock(&self.shared.queue);
        if queue.closed {
            return Err(TrySendError::Disconnected(value));
        }
        let has_space = self
            .shared
            .capacity
            .is_none_or(|capacity| queue.items.len() < capacity);
        if !has_space {
            return Err(TrySendError::Full(value));
        }
        queue.items.push_back(value);
        drop(queue);
        self.shared.not_empty.notify_one();
        Ok(())
    }

    /// Number of queued values.
    pub fn len(&self) -> usize {
        lock(&self.shared.queue).items.len()
    }

    /// Whether the queue is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Capacity, or `None` for an unbounded channel.
    pub fn capacity(&self) -> Option<usize> {
        self.shared.capacity
    }
}

/// The receiving half of a channel.
pub struct Receiver<T> {
    shared: Arc<Shared<T>>,
}

impl<T> fmt::Debug for Receiver<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Receiver { .. }")
    }
}

impl<T> Clone for Receiver<T> {
    fn clone(&self) -> Self {
        let mut queue = lock(&self.shared.queue);
        queue.receivers += 1;
        drop(queue);
        Self {
            shared: self.shared.clone(),
        }
    }
}

impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        let mut queue = lock(&self.shared.queue);
        queue.receivers -= 1;
        if queue.receivers == 0 {
            queue.closed = true;
            drop(queue);
            self.shared.not_empty.notify_all();
            self.shared.not_full.notify_all();
        }
    }
}

impl<T> Receiver<T> {
    /// Receive a value, blocking until one arrives or all senders are gone.
    pub fn recv(&self) -> Result<T, RecvError> {
        let mut queue = lock(&self.shared.queue);
        loop {
            if let Some(value) = queue.items.pop_front() {
                drop(queue);
                self.shared.not_full.notify_one();
                return Ok(value);
            }
            if queue.closed {
                return Err(RecvError);
            }
            queue = wait(&self.shared.not_empty, queue);
        }
    }

    /// Receive without blocking.
    pub fn try_recv(&self) -> Result<T, TryRecvError> {
        let mut queue = lock(&self.shared.queue);
        if let Some(value) = queue.items.pop_front() {
            drop(queue);
            self.shared.not_full.notify_one();
            return Ok(value);
        }
        if queue.closed {
            Err(TryRecvError::Disconnected)
        } else {
            Err(TryRecvError::Empty)
        }
    }

    /// Receive, waiting at most `timeout`.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<T, RecvTimeoutError> {
        let deadline = Instant::now().checked_add(timeout);
        let mut queue = lock(&self.shared.queue);
        loop {
            if let Some(value) = queue.items.pop_front() {
                drop(queue);
                self.shared.not_full.notify_one();
                return Ok(value);
            }
            if queue.closed {
                return Err(RecvTimeoutError::Disconnected);
            }
            let Some(deadline) = deadline else {
                // Duration overflow: treat as an unbounded wait.
                queue = wait(&self.shared.not_empty, queue);
                continue;
            };
            let now = Instant::now();
            if now >= deadline {
                return Err(RecvTimeoutError::Timeout);
            }
            let (next, timed_out) = wait_timeout(&self.shared.not_empty, queue, deadline - now);
            queue = next;
            if timed_out && queue.items.is_empty() && !queue.closed {
                return Err(RecvTimeoutError::Timeout);
            }
        }
    }

    /// Number of queued values.
    pub fn len(&self) -> usize {
        lock(&self.shared.queue).items.len()
    }

    /// Whether the queue is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    #[test]
    fn bounded_send_recv() {
        let (tx, rx) = bounded(2);
        tx.send(1).unwrap();
        tx.send(2).unwrap();
        assert_eq!(rx.recv().unwrap(), 1);
        assert_eq!(rx.recv().unwrap(), 2);
    }

    #[test]
    fn try_send_reports_full() {
        let (tx, _rx) = bounded(1);
        tx.try_send(1).unwrap();
        assert!(matches!(tx.try_send(2), Err(TrySendError::Full(2))));
    }

    #[test]
    fn recv_timeout_reports_timeout() {
        let (_tx, rx) = bounded::<u8>(1);
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(5)).unwrap_err(),
            RecvTimeoutError::Timeout
        );
    }

    #[test]
    fn dropping_senders_disconnects() {
        let (tx, rx) = bounded::<u8>(1);
        drop(tx);
        assert!(matches!(rx.recv(), Err(RecvError)));
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Disconnected)));
    }

    #[test]
    fn dropping_receivers_disconnects_senders() {
        let (tx, rx) = bounded::<u8>(1);
        drop(rx);
        assert!(matches!(tx.send(1), Err(SendError(1))));
        assert!(matches!(tx.try_send(2), Err(TrySendError::Disconnected(2))));
    }

    #[test]
    fn receiver_clone_is_mpmc() {
        let (tx, rx) = unbounded::<usize>();
        for i in 0..100 {
            tx.send(i).unwrap();
        }
        let rx2 = rx.clone();
        let a = thread::spawn(move || {
            let mut sum = 0;
            while let Ok(v) = rx.recv() {
                sum += v;
            }
            sum
        });
        let b = thread::spawn(move || {
            let mut sum = 0;
            while let Ok(v) = rx2.recv() {
                sum += v;
            }
            sum
        });
        drop(tx);
        assert_eq!(a.join().unwrap() + b.join().unwrap(), 4950);
    }

    #[test]
    fn senders_are_mpmc() {
        let (tx, rx) = unbounded::<usize>();
        let count = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let tx = tx.clone();
            let count = count.clone();
            handles.push(thread::spawn(move || {
                for i in 0..25 {
                    tx.send(i).unwrap();
                    count.fetch_add(1, Ordering::SeqCst);
                }
            }));
        }
        drop(tx);
        let mut received = 0;
        while rx.recv().is_ok() {
            received += 1;
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(received, 100);
        assert_eq!(count.load(Ordering::SeqCst), 100);
    }

    #[test]
    fn capacity_is_observable() {
        let (tx, _rx) = bounded::<u8>(4);
        assert_eq!(tx.capacity(), Some(4));
        let (tx, _rx) = unbounded::<u8>();
        assert_eq!(tx.capacity(), None);
    }
}
