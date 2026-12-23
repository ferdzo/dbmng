use dbmng_database::{DbError, StructuredDbError};
use tokio_postgres::error::ErrorPosition;

pub fn map_pg_error(err: tokio_postgres::Error) -> DbError {
    if err.is_closed() {
        return DbError::ConnectionLost(err.to_string());
    }

    if let Some(db_err) = err.as_db_error() {
        let code = db_err.code().code().to_string();
        // 57014 = query_canceled
        if code == "57014" {
            return DbError::Cancelled;
        }
        // 28P01 / 28000 = invalid_password / invalid_authorization_specification
        if code == "28P01" || code == "28000" {
            return DbError::AuthenticationFailed(db_err.message().to_string());
        }

        let position = db_err.position().map(|p| match p {
            ErrorPosition::Original(pos) => *pos as usize,
            ErrorPosition::Internal { position, .. } => *position as usize,
        });

        return DbError::query(StructuredDbError {
            message: db_err.message().to_string(),
            code: Some(code),
            severity: Some(db_err.severity().to_string()),
            detail: db_err.detail().map(ToString::to_string),
            hint: db_err.hint().map(ToString::to_string),
            position,
            table: db_err.table().map(ToString::to_string),
            column: db_err.column().map(ToString::to_string),
            constraint: db_err.constraint().map(ToString::to_string),
        });
    }

    let msg = err.to_string();
    if msg.contains("connection closed")
        || msg.contains("unexpected EOF")
        || msg.contains("broken pipe")
    {
        return DbError::ConnectionLost(msg);
    }
    DbError::ConnectionFailed(msg)
}
