//! Minimal std-only logging.
//!
//! Runact no longer depends on `tracing`. Logging is disabled by default so a
//! library user is not surprised by stderr output; call [`init_from_env`] (or
//! [`set_max_level`]) to enable it.
//!
//! ```no_run
//! runact::log::init_from_env(); // reads RUNACT_LOG=error|warn|info|debug|trace
//! ```
//!
//! The output format and sink are intentionally small. Integrations that need
//! structured logs can wrap the public macros or keep their own instrumentation.

use std::fmt;
use std::sync::atomic::{AtomicU8, Ordering};

/// Log verbosity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Level {
    Off = 0,
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
    Trace = 5,
}

impl Level {
    fn from_str(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => Some(Self::Off),
            "error" => Some(Self::Error),
            "warn" | "warning" => Some(Self::Warn),
            "info" => Some(Self::Info),
            "debug" => Some(Self::Debug),
            "trace" => Some(Self::Trace),
            _ => None,
        }
    }
}

static MAX_LEVEL: AtomicU8 = AtomicU8::new(Level::Off as u8);

/// Set the maximum level that will be printed.
pub fn set_max_level(level: Level) {
    MAX_LEVEL.store(level as u8, Ordering::Release);
}

/// Current maximum level.
pub fn max_level() -> Level {
    match MAX_LEVEL.load(Ordering::Acquire) {
        1 => Level::Error,
        2 => Level::Warn,
        3 => Level::Info,
        4 => Level::Debug,
        5 => Level::Trace,
        _ => Level::Off,
    }
}

/// Enable logging from `RUNACT_LOG`. Unset or empty defaults to `warn`.
/// Logging stays off until this is called.
pub fn init_from_env() {
    match std::env::var("RUNACT_LOG") {
        Ok(value) => {
            if value.trim().is_empty() {
                set_max_level(Level::Warn);
            } else if let Some(level) = Level::from_str(&value) {
                set_max_level(level);
            } else {
                set_max_level(Level::Warn);
            }
        }
        Err(_) => set_max_level(Level::Warn),
    }
}

/// Whether `level` would be printed.
pub fn enabled(level: Level) -> bool {
    level != Level::Off && level <= max_level()
}

/// Write one log record. Prefer the macros.
pub fn log(level: Level, args: fmt::Arguments<'_>) {
    if enabled(level) {
        eprintln!("[runact {:?}] {}", level, args);
    }
}

#[macro_export]
macro_rules! log_error {
    ($($arg:tt)*) => {
        $crate::log::log($crate::log::Level::Error, format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => {
        $crate::log::log($crate::log::Level::Warn, format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_info {
    ($($arg:tt)*) => {
        $crate::log::log($crate::log::Level::Info, format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_debug {
    ($($arg:tt)*) => {
        $crate::log::log($crate::log::Level::Debug, format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_trace {
    ($($arg:tt)*) => {
        $crate::log::log($crate::log::Level::Trace, format_args!($($arg)*))
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_ordering() {
        assert!(Level::Error < Level::Warn);
        assert!(Level::Warn < Level::Info);
        assert!(Level::Info < Level::Debug);
        assert!(Level::Debug < Level::Trace);
    }

    #[test]
    fn parse_levels() {
        assert_eq!(Level::from_str("off"), Some(Level::Off));
        assert_eq!(Level::from_str("WARN"), Some(Level::Warn));
        assert_eq!(Level::from_str("nope"), None);
    }
}
