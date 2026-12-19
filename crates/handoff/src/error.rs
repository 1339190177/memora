use std::fmt;

/// Structured handoff failures. Display values start with the MCP error code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffError {
    InvalidArgument(String),
    NotFound,
    VersionConflict { expected: i64, actual: i64 },
    StateConflict(String),
    ActorMismatch(String),
    IdempotencyConflict,
    ProviderUnavailable(String),
    SourceStale(String),
    BudgetExceeded(String),
}

impl HandoffError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidArgument(_) => "invalid_argument",
            Self::NotFound => "not_found",
            Self::VersionConflict { .. } => "version_conflict",
            Self::StateConflict(_) => "state_conflict",
            Self::ActorMismatch(_) => "actor_mismatch",
            Self::IdempotencyConflict => "idempotency_conflict",
            Self::ProviderUnavailable(_) => "provider_unavailable",
            Self::SourceStale(_) => "source_stale",
            Self::BudgetExceeded(_) => "budget_exceeded",
        }
    }
}

impl fmt::Display for HandoffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArgument(message)
            | Self::StateConflict(message)
            | Self::ActorMismatch(message)
            | Self::ProviderUnavailable(message)
            | Self::SourceStale(message)
            | Self::BudgetExceeded(message) => write!(f, "{}: {message}", self.code()),
            Self::NotFound => write!(f, "not_found: handoff is not visible in this project"),
            Self::VersionConflict { expected, actual } => write!(
                f,
                "version_conflict: expected_version {expected} does not match {actual}"
            ),
            Self::IdempotencyConflict => write!(
                f,
                "idempotency_conflict: idempotency key already used with different request content"
            ),
        }
    }
}

impl std::error::Error for HandoffError {}

pub fn invalid(message: impl Into<String>) -> anyhow::Error {
    HandoffError::InvalidArgument(message.into()).into()
}

pub fn not_found() -> anyhow::Error {
    HandoffError::NotFound.into()
}

pub fn state_conflict(message: impl Into<String>) -> anyhow::Error {
    HandoffError::StateConflict(message.into()).into()
}

pub fn actor_mismatch(message: impl Into<String>) -> anyhow::Error {
    HandoffError::ActorMismatch(message.into()).into()
}
