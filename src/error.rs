use std::fmt;

/// Runtime errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeError {
    ActorNotFound(crate::actor::ActorId),

    MailboxFull(crate::actor::ActorId),

    ActorExists(crate::actor::ActorId),

    ShutdownTimeout,

    RuntimeStopped,

    /// Dynamic loading failed (hot code loading).
    DynamicLoad(String),
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ActorNotFound(id) => write!(f, "actor not found: {id}"),
            Self::MailboxFull(id) => write!(f, "mailbox full for actor: {id}"),
            Self::ActorExists(id) => write!(f, "actor already exists: {id}"),
            Self::ShutdownTimeout => f.write_str("shutdown timeout"),
            Self::RuntimeStopped => f.write_str("runtime stopped"),
            Self::DynamicLoad(message) => write!(f, "dynamic load failed: {message}"),
        }
    }
}

impl std::error::Error for RuntimeError {}
