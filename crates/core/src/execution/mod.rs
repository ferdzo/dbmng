mod cancellation;
mod history;
mod runner;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use dbmng_database::{MutexExt, QueryEvent, QueryOptions};
use dbmng_sql_engine::split_statements;

use crate::{CoreResult, DbmngCore, ExecutionId, ManagedSession, SessionId};

pub use cancellation::ExecutionStream;
pub(crate) use runner::{
    run_single_statement, spawn_statements_execution, spawn_transactional_execution,
};

/// Options controlling SQL execution in `DbmngCore`.
#[derive(Debug, Clone, Default)]
pub struct ExecutionOptions {
    pub query: QueryOptions,
    pub read_only: bool,
}

/// High-level execution events streamed from `DbmngCore::execute_sql` and `execute_file`.
#[derive(Debug, Clone)]
pub enum ExecutionEvent {
    StatementStarted {
        index: usize,
        sql: String,
    },
    Query(QueryEvent),
    StatementFinished {
        index: usize,
        duration_ms: u64,
        rows: usize,
        rows_affected: Option<u64>,
        success: bool,
    },
    ScriptCompleted {
        total_statements: usize,
        duration_ms: u64,
    },
}

impl DbmngCore {
    /// Execute one or more SQL statements on `session_id` with default read/write options.
    pub async fn execute_sql(
        &self,
        session_id: SessionId,
        sql: &str,
        options: QueryOptions,
    ) -> CoreResult<ExecutionStream> {
        self.execute_sql_with_options(
            session_id,
            sql,
            ExecutionOptions {
                query: options,
                read_only: false,
            },
        )
        .await
    }

    /// Execute one or more SQL statements with explicit `ExecutionOptions` (including `read_only`).
    pub async fn execute_sql_with_options(
        &self,
        session_id: SessionId,
        sql: &str,
        options: ExecutionOptions,
    ) -> CoreResult<ExecutionStream> {
        let managed = self.managed_session(session_id)?;
        let statements: Vec<String> = split_statements(sql, managed.config.engine)
            .into_iter()
            .map(|s| s.sql.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        self.execute_statements_on_managed(managed, Some(session_id), statements, options)
    }

    /// Execute pre-split statements sequentially on a managed session through the
    /// unified core policy (read-only enforcement, history recording, and cancellation).
    pub async fn execute_statements(
        &self,
        session_id: SessionId,
        statements: Vec<String>,
        options: ExecutionOptions,
    ) -> CoreResult<ExecutionStream> {
        let managed = self.managed_session(session_id)?;
        let cleaned: Vec<String> = statements
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        self.execute_statements_on_managed(managed, Some(session_id), cleaned, options)
    }

    /// Execute pre-split statements atomically inside a single transaction
    /// (`BEGIN` -> statements -> `COMMIT`, or `ROLLBACK` on any failure/cancellation).
    pub async fn execute_statements_transactional(
        &self,
        session_id: SessionId,
        statements: Vec<String>,
        options: ExecutionOptions,
    ) -> CoreResult<ExecutionStream> {
        let managed = self.managed_session(session_id)?;
        let cleaned: Vec<String> = statements
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let effective_read_only = options.read_only || managed.config.read_only;
        spawn_transactional_execution(
            managed,
            Some(session_id),
            cleaned,
            ExecutionOptions {
                query: options.query,
                read_only: effective_read_only,
            },
            Arc::clone(&self.store),
            Arc::clone(&self.active_executions),
        )
    }

    fn execute_statements_on_managed(
        &self,
        managed: Arc<ManagedSession>,
        session_id: Option<SessionId>,
        statements: Vec<String>,
        options: ExecutionOptions,
    ) -> CoreResult<ExecutionStream> {
        let effective_read_only = options.read_only || managed.config.read_only;
        spawn_statements_execution(
            managed,
            session_id,
            statements,
            ExecutionOptions {
                query: options.query,
                read_only: effective_read_only,
            },
            Arc::clone(&self.store),
            Arc::clone(&self.active_executions),
        )
    }

    /// Cancel an in-flight execution by ID.
    pub async fn cancel(&self, execution_id: ExecutionId) -> CoreResult<()> {
        let entry = {
            let map = self.active_executions.lock_ignore_poison();
            map.get(&execution_id).cloned()
        };
        if let Some(entry) = entry {
            cancellation::trigger_cancel(&entry).await;
        }
        Ok(())
    }
}
