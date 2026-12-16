use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Structured error metadata returned by a database server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredDbError {
    pub message: String,
    pub code: Option<String>,
    pub severity: Option<String>,
    pub detail: Option<String>,
    pub hint: Option<String>,
    pub position: Option<usize>,
    pub table: Option<String>,
    pub column: Option<String>,
    pub constraint: Option<String>,
}

impl StructuredDbError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: None,
            severity: None,
            detail: None,
            hint: None,
            position: None,
            table: None,
            column: None,
            constraint: None,
        }
    }
}

impl std::fmt::Display for StructuredDbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(code) = &self.code {
            write!(f, "[{code}] {}", self.message)?;
        } else {
            write!(f, "{}", self.message)?;
        }
        if let Some(detail) = &self.detail {
            write!(f, "\nDetail: {detail}")?;
        }
        if let Some(hint) = &self.hint {
            write!(f, "\nHint: {hint}")?;
        }
        if let Some(pos) = self.position {
            write!(f, " (at position {pos})")?;
        }
        Ok(())
    }
}

/// Unified database error type across all providers.
#[derive(Debug, Error, Clone)]
pub enum DbError {
    #[error("Connection failed: {0}")]
    ConnectionFailed(String),

    #[error("Connection lost: {0}")]
    ConnectionLost(String),

    #[error("Authentication failed: {0}")]
    AuthenticationFailed(String),

    #[error("TLS error: {0}")]
    TlsError(String),

    #[error("Database error: {0}")]
    QueryError(Box<StructuredDbError>),

    #[error("Query cancelled")]
    Cancelled,

    #[error("Timeout: {0}")]
    Timeout(String),

    #[error("Unsupported operation: {0}")]
    Unsupported(String),

    #[error("Internal error: {0}")]
    Internal(String),
}

impl DbError {
    pub fn query(err: StructuredDbError) -> Self {
        Self::QueryError(Box::new(err))
    }

    pub fn query_message(message: impl Into<String>) -> Self {
        Self::QueryError(Box::new(StructuredDbError::new(message)))
    }

    pub fn is_connection_lost(&self) -> bool {
        matches!(self, DbError::ConnectionLost(_))
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, DbError::Cancelled)
    }
}

pub type DbResult<T> = Result<T, DbError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_error_stays_compact_on_stack() {
        assert!(
            std::mem::size_of::<DbError>() <= 48,
            "DbError grew too large: {} bytes",
            std::mem::size_of::<DbError>()
        );
    }
}
