use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Strongly-typed database cell value preserving native database semantics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DbValue {
    Null,
    Bool(bool),
    Int16(i16),
    Int32(i32),
    Int64(i64),
    UInt64(u64),
    Float32(f32),
    Float64(f64),
    Decimal(Decimal),
    Text(String),
    Bytes(Vec<u8>),
    Uuid(Uuid),
    Json(serde_json::Value),
    Date(NaiveDate),
    Time(NaiveTime),
    DateTime(NaiveDateTime),
    DateTimeTz(DateTime<Utc>),
    Array(Vec<DbValue>),
    Enum { type_name: String, value: String },
    Custom { type_name: String, text: String },
}

impl DbValue {
    pub fn is_null(&self) -> bool {
        matches!(self, DbValue::Null)
    }

    pub fn is_numeric(&self) -> bool {
        matches!(
            self,
            DbValue::Int16(_)
                | DbValue::Int32(_)
                | DbValue::Int64(_)
                | DbValue::UInt64(_)
                | DbValue::Float32(_)
                | DbValue::Float64(_)
                | DbValue::Decimal(_)
        )
    }

    pub fn type_label(&self) -> &str {
        match self {
            DbValue::Null => "NULL",
            DbValue::Bool(_) => "bool",
            DbValue::Int16(_) => "int2",
            DbValue::Int32(_) => "int4",
            DbValue::Int64(_) => "int8",
            DbValue::UInt64(_) => "uint8",
            DbValue::Float32(_) => "float4",
            DbValue::Float64(_) => "float8",
            DbValue::Decimal(_) => "decimal",
            DbValue::Text(_) => "text",
            DbValue::Bytes(_) => "bytes",
            DbValue::Uuid(_) => "uuid",
            DbValue::Json(_) => "json",
            DbValue::Date(_) => "date",
            DbValue::Time(_) => "time",
            DbValue::DateTime(_) => "datetime",
            DbValue::DateTimeTz(_) => "timestamptz",
            DbValue::Array(_) => "array",
            DbValue::Enum { type_name, .. } => type_name.as_str(),
            DbValue::Custom { type_name, .. } => type_name.as_str(),
        }
    }

    /// Human-readable representation suitable for display or comparison.
    pub fn to_display_string(&self) -> String {
        match self {
            DbValue::Null => "NULL".to_string(),
            DbValue::Bool(b) => b.to_string(),
            DbValue::Int16(n) => n.to_string(),
            DbValue::Int32(n) => n.to_string(),
            DbValue::Int64(n) => n.to_string(),
            DbValue::UInt64(n) => n.to_string(),
            DbValue::Float32(f) => f.to_string(),
            DbValue::Float64(f) => f.to_string(),
            DbValue::Decimal(d) => d.to_string(),
            DbValue::Text(s) => s.clone(),
            DbValue::Bytes(bytes) => {
                if bytes.len() <= 32 {
                    let hex: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
                    format!("0x{hex}")
                } else {
                    let hex: String = bytes[..16].iter().map(|b| format!("{b:02X}")).collect();
                    format!("0x{hex}… ({} bytes)", bytes.len())
                }
            }
            DbValue::Uuid(u) => u.to_string(),
            DbValue::Json(v) => v.to_string(),
            DbValue::Date(d) => d.format("%Y-%m-%d").to_string(),
            DbValue::Time(t) => t.format("%H:%M:%S%.f").to_string(),
            DbValue::DateTime(dt) => dt.format("%Y-%m-%d %H:%M:%S%.f").to_string(),
            DbValue::DateTimeTz(dt) => dt.to_rfc3339(),
            DbValue::Array(items) => {
                let inner: Vec<String> = items.iter().map(|i| i.to_display_string()).collect();
                format!("{{{}}}", inner.join(", "))
            }
            DbValue::Enum { value, .. } => value.clone(),
            DbValue::Custom { text, .. } => text.clone(),
        }
    }
}

/// Metadata for a single column in a query result set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnMeta {
    pub name: String,
    pub native_type: String,
    pub nullable: Option<bool>,
    pub ordinal: usize,
}

/// Streaming events emitted during query execution.
#[derive(Debug, Clone)]
pub enum QueryEvent {
    /// Emitted once columns are known for a result-producing query.
    Columns(Vec<ColumnMeta>),
    /// A batch of decoded rows (chunked for low channel overhead + backpressure).
    RowsBatch(Vec<Vec<DbValue>>),
    /// Execution completed successfully.
    Complete {
        rows_affected: Option<u64>,
        total_rows_streamed: usize,
        duration_ms: u64,
    },
    /// Execution failed or was cancelled.
    Error(crate::DbError),
}

/// Current transaction state of a persistent database session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TransactionState {
    #[default]
    Idle,
    InTransaction,
    FailedTransaction,
}

impl TransactionState {
    pub fn label(&self) -> &'static str {
        match self {
            TransactionState::Idle => "Auto-commit",
            TransactionState::InTransaction => "In Transaction",
            TransactionState::FailedTransaction => "Failed Tx (Rollback Required)",
        }
    }

    /// Update transaction state from a newly completed SQL statement (`BEGIN` / `START TRANSACTION`
    /// vs `COMMIT` / `END` / non-savepoint `ROLLBACK`).
    pub fn update_for_sql(&mut self, sql: &str) {
        let trimmed = sql.trim_start().to_ascii_uppercase();
        if trimmed.starts_with("BEGIN") || trimmed.starts_with("START TRANSACTION") {
            *self = TransactionState::InTransaction;
        } else if trimmed.starts_with("COMMIT")
            || trimmed.starts_with("END")
            || (trimmed.starts_with("ROLLBACK")
                && !trimmed.contains("TO SAVEPOINT")
                && !trimmed.contains("TO "))
        {
            *self = TransactionState::Idle;
        }
    }
}

/// Live session status metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub server_version: String,
    pub current_database: Option<String>,
    pub current_namespace: Option<String>,
    pub transaction_state: TransactionState,
    pub backend_pid: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transaction_state_updates_for_sql_statements() {
        let mut state = TransactionState::Idle;
        state.update_for_sql("  begin transaction");
        assert_eq!(state, TransactionState::InTransaction);

        // Savepoint rollback must keep the outer transaction active.
        state.update_for_sql("ROLLBACK TO SAVEPOINT sp1");
        assert_eq!(state, TransactionState::InTransaction);
        state.update_for_sql("ROLLBACK TO sp1");
        assert_eq!(state, TransactionState::InTransaction);

        state.update_for_sql("ROLLBACK");
        assert_eq!(state, TransactionState::Idle);

        state.update_for_sql("START TRANSACTION");
        assert_eq!(state, TransactionState::InTransaction);
        state.update_for_sql("COMMIT;");
        assert_eq!(state, TransactionState::Idle);
    }
}
