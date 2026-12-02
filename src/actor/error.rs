use std::fmt;

/// Actor errors.
#[derive(Debug)]
pub enum ActorError {
    Handler(String),

    Cancelled,

    Timeout,

    Panic(String),
}

impl fmt::Display for ActorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Handler(message) => write!(f, "handler error: {message}"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Timeout => f.write_str("timeout"),
            Self::Panic(message) => write!(f, "panic: {message}"),
        }
    }
}

impl std::error::Error for ActorError {}
