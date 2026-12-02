//! Runact — a Rust-native actor runtime.
//!
//! Runact combines BEAM-style lightweight processes, messaging, scheduling
//! and supervision with Rust's ownership model.
//!
//! # Quick Start
//!
//! ```rust
//! use runact::{Actor, ActorId, ActorContext, ActorError, Runtime};
//!
//! struct Greeter;
//!
//! impl Actor for Greeter {
//!     type Message = String;
//!
//!     fn handle(&mut self, msg: String, ctx: &mut ActorContext) -> Result<(), ActorError> {
//!         println!("Hello, {}!", msg);
//!         Ok(())
//!     }
//! }
//!
//! let mut runtime = Runtime::new().unwrap();
//! let id = runtime.spawn(Greeter).unwrap();
//! runtime.send(id, "world".to_string()).unwrap();
//! ```
//!
//! # Core Concepts
//!
//! - **Actors** — isolated units of state and behavior that communicate via messages.
//! - **Runtime** — the top-level coordinator that spawns actors and routes messages.
//! - **Supervision** — fault tolerance via configurable restart strategies.
//! - **Compute** — a thread pool for CPU-intensive work off the actor scheduler.
//! - **Async tasks** — a native executor for standard Rust `Futures` with task handles.
//! - **Timers** — scheduled one-shot and periodic message delivery.
//! - **Resources** — type-safe capability-based resource management.
//! - **Hot code loading** — upgrade running actors without stopping the runtime (feature-gated).
//!
pub mod actor;
pub mod error;
#[cfg(feature = "hot_code_loading")]
pub mod hotswap;
#[cfg(any(target_os = "linux", target_os = "android"))]
pub mod net;
pub mod process;
pub mod resource;
pub(crate) mod telemetry;
pub mod timer;

mod compute;
mod mailbox;
mod runtime;
mod scheduler;
mod task;

#[cfg(feature = "hot_code_loading")]
pub use actor::context::SpawnRequest;
pub use actor::{Actor, ActorContext, ActorError, ActorId};
pub use compute::{ComputeConfig, ComputeError, ComputeHandle, ComputeScheduler};
pub use error::RuntimeError;

#[cfg(feature = "hot_code_loading")]
pub use hotswap::dynamic_supervisor::{DynamicSupervisor, WorkPayload};
#[cfg(feature = "hot_code_loading")]
pub use hotswap::types::{
    ActorSpec, ActorVTable, DeserializeFn, DropFn, MessageHandler, MigrateFn, SerializeFn,
    VersionedActorRef, WorkItem, WorkerError, WorkerMessage, WorkerResponder,
};
#[cfg(feature = "hot_code_loading")]
pub use hotswap::{
    ActorFactory, CodeChangeResult, CodeManager, CodePath, DynamicLibrary, HotSwappable,
    LibraryLoader, MigrationFn, MigrationRegistry, StateMigration,
};

pub use resource::{Capability, ResourceHandle, ResourceRegistry};
pub use runtime::{
    ActorInfo, RequestHandle, Runtime, RuntimeConfig, RuntimeHandle, RuntimeSender, RuntimeStats,
    SleepFuture, TimeoutFuture,
};
pub use scheduler::Scheduler;
pub use supervision::{ChildSpec, RestartPolicy, RestartStrategy, Supervisor};
pub use task::{CancellationToken, TaskError, TaskGroup, TaskHandle, TaskId};
pub use timer::{Timer, TimerConfig, TimerId};

mod supervision;
