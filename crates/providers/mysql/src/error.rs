use dbmng_database::{DbError, StructuredDbError};

pub fn map_mysql_error(err: mysql_async::Error) -> DbError {
    match &err {
        mysql_async::Error::Server(srv) => {
            // 1317 = ER_QUERY_INTERRUPTED
            if srv.code == 1317 {
                return DbError::Cancelled;
            }
            // 1045 = ER_ACCESS_DENIED_ERROR
            if srv.code == 1045 {
                return DbError::AuthenticationFailed(srv.message.clone());
            }
            DbError::QueryError(StructuredDbError {
                message: srv.message.clone(),
                code: Some(format!("{} / {}", srv.code, srv.state)),
                severity: Some("ERROR".to_string()),
                detail: None,
                hint: None,
                position: None,
                table: None,
                column: None,
                constraint: None,
            })
        }
        mysql_async::Error::Io(io_err) => {
            let msg = io_err.to_string();
            if msg.contains("connection refused") || msg.contains("timed out") {
                DbError::ConnectionFailed(msg)
            } else {
                DbError::ConnectionLost(msg)
            }
        }
        mysql_async::Error::Driver(drv) => {
            let msg = drv.to_string();
            if msg.contains("Connection closed") || msg.contains("Packet out of order") {
                DbError::ConnectionLost(msg)
            } else {
                DbError::ConnectionFailed(msg)
            }
        }
        other => DbError::Internal(other.to_string()),
    }
}
