use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use dbmng_core::{DbmngCore, ExecutionId, SessionId};
use dbmng_database::MutexExt;
use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, Notify};

use crate::mcp::McpConfig;

/// Cancellation handle tracked per in-flight JSON-RPC request.
pub struct InFlightRequest {
    cancelled: AtomicBool,
    notify: Notify,
    execution_id: StdMutex<Option<ExecutionId>>,
}

impl InFlightRequest {
    pub(super) fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            notify: Notify::new(),
            execution_id: StdMutex::new(None),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub async fn cancelled(&self) {
        let notified = self.notify.notified();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }

    pub(super) fn set_execution_id(&self, id: ExecutionId) {
        let mut slot = self.execution_id.lock_ignore_poison();
        *slot = Some(id);
    }

    fn mark_cancelled(&self) -> Option<ExecutionId> {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
        let slot = self.execution_id.lock_ignore_poison();
        *slot
    }
}

/// Stateful per-process MCP context holding lazy reusable sessions and in-flight requests.
pub struct McpContext {
    pub(super) core: Arc<DbmngCore>,
    pub(super) config: McpConfig,
    pub(super) sessions: AsyncMutex<HashMap<(String, Option<String>), SessionId>>,
    in_flight: StdMutex<HashMap<String, Arc<InFlightRequest>>>,
}

impl McpContext {
    pub fn new(core: Arc<DbmngCore>, config: McpConfig) -> Self {
        Self {
            core,
            config,
            sessions: AsyncMutex::new(HashMap::new()),
            in_flight: StdMutex::new(HashMap::new()),
        }
    }

    pub fn register_request(&self, req_id: &Value) -> Option<Arc<InFlightRequest>> {
        let key = req_id.to_string();
        let mut map = self.in_flight.lock_ignore_poison();
        if map.contains_key(&key) {
            return None;
        }
        let handle = Arc::new(InFlightRequest::new());
        map.insert(key, Arc::clone(&handle));
        Some(handle)
    }

    pub fn finish_request(&self, req_id: &Value) {
        let mut map = self.in_flight.lock_ignore_poison();
        map.remove(&req_id.to_string());
    }

    /// Cancel a specific in-flight request by JSON-RPC `requestId`, or all if `None`.
    pub async fn cancel_request(&self, request_id: Option<&Value>) {
        let exec_ids: Vec<ExecutionId> = {
            let map = self.in_flight.lock_ignore_poison();
            match request_id {
                Some(id) => map
                    .get(&id.to_string())
                    .and_then(|req| req.mark_cancelled())
                    .into_iter()
                    .collect(),
                None => map
                    .values()
                    .filter_map(|req| req.mark_cancelled())
                    .collect(),
            }
        };

        for exec_id in exec_ids {
            let _ = self.core.cancel(exec_id).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn new_ctx(cfg: McpConfig) -> McpContext {
        let core = Arc::new(DbmngCore::open_in_memory().unwrap());
        McpContext::new(core, cfg)
    }

    #[test]
    fn register_request_rejects_duplicate_in_flight_id() {
        let ctx = new_ctx(McpConfig::default());
        let id = json!(42);
        let first = ctx
            .register_request(&id)
            .expect("first registration succeeds");
        assert!(
            ctx.register_request(&id).is_none(),
            "duplicate in-flight id must be rejected"
        );
        assert!(!first.is_cancelled());
        ctx.finish_request(&id);
        assert!(ctx.register_request(&id).is_some());
    }
}
