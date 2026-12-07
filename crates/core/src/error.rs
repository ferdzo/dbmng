use dbmng_database::DbError;
use dbmng_storage::StorageError;
use thiserror::Error;

use crate::SessionId;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("Database error: {0}")]
    Database(Box<DbError>),
    #[error("Storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("Connection not found: {0}")]
    ConnectionNotFound(String),
    #[error("Ambiguous connection name '{0}' matches multiple profiles; specify its UUID instead")]
    AmbiguousConnection(String),
    #[error("Session not found: {0}")]
    SessionNotFound(SessionId),
    #[error("Invalid SQL or empty input: {0}")]
    InvalidInput(String),
    #[error("Read-only mode blocked statement: {0}")]
    ReadOnlyViolation(String),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<DbError> for CoreError {
    fn from(err: DbError) -> Self {
        Self::Database(Box::new(err))
    }
}

pub type CoreResult<T> = Result<T, CoreError>;
