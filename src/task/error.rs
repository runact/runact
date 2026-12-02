//! Error types for asynchronous tasks.

use std::fmt;

/// Errors that can occur while running or retrieving an async task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskError {
    /// The task's future panicked while being polled. Contains the panic
    /// message if one could be extracted.
    Panic(String),

    /// The executor has been shut down before the task could complete.
    ExecutorShutdown,

    /// The task did not complete before the receive timeout elapsed.
    Timeout,
}

impl fmt::Display for TaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Panic(message) => write!(f, "task panicked: {message}"),
            Self::ExecutorShutdown => f.write_str("executor shut down"),
            Self::Timeout => f.write_str("task did not complete before the timeout"),
        }
    }
}

impl std::error::Error for TaskError {}

/// Result of an async task execution, sent from the executor worker to the
/// [`TaskHandle`](crate::TaskHandle).
#[derive(Debug)]
pub(crate) enum TaskResult {
    /// Task completed successfully with a boxed output value.
    Ok(Box<dyn std::any::Any + Send>),
    /// Task panicked while being polled. Contains the panic message.
    Panic(String),
    /// Executor shut down before the task completed.
    Shutdown,
}
