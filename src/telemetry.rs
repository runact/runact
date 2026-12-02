//! Internal telemetry facade.
//!
//! Runact's core dependencies are curated, not zero: `tracing` is the
//! ecosystem-standard observability layer, but it is optional so a minimal
//! build can omit it. With the `tracing` feature disabled these macros are
//! no-ops and `info_span!` returns an inert guard.
//!
//! Call sites use `crate::telemetry::info!` rather than `crate::telemetry::info!` so the
//! dependency is never exposed in the public API.

#[cfg(feature = "tracing")]
pub(crate) use tracing::{debug, error, info, info_span, trace, warn};

#[cfg(not(feature = "tracing"))]
#[derive(Debug, Default)]
pub(crate) struct Span;

#[cfg(not(feature = "tracing"))]
pub(crate) struct SpanGuard;

#[cfg(not(feature = "tracing"))]
impl Span {
    pub(crate) fn entered(self) -> SpanGuard {
        SpanGuard
    }
}

#[cfg(not(feature = "tracing"))]
macro_rules! noop_event {
    ($($tt:tt)*) => {{}};
}

#[cfg(not(feature = "tracing"))]
macro_rules! noop_span {
    ($($tt:tt)*) => {
        $crate::telemetry::Span
    };
}

#[cfg(not(feature = "tracing"))]
pub(crate) use noop_event as debug;
#[cfg(not(feature = "tracing"))]
pub(crate) use noop_event as error;
#[cfg(not(feature = "tracing"))]
pub(crate) use noop_event as info;
#[cfg(not(feature = "tracing"))]
pub(crate) use noop_event as trace;
#[cfg(not(feature = "tracing"))]
pub(crate) use noop_event as warn;
#[cfg(not(feature = "tracing"))]
pub(crate) use noop_span as info_span;
