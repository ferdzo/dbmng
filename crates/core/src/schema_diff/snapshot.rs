use std::sync::Arc;

use dbmng_database::TableKind;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::{SchemaDiff, SchemaScope, SchemaSnapshot, SnapshotTable, compute_schema_diff};
use crate::{CoreError, CoreResult, DbmngCore, SessionId};

impl DbmngCore {
    /// Capture a deterministic schema snapshot (tables, views, columns, indexes,
    /// foreign keys, constraints, and triggers) for one `(database, namespace)` scope.
    pub async fn capture_schema_snapshot(
        &self,
        session_id: SessionId,
        database: &str,
        namespace: &str,
        refresh: bool,
    ) -> CoreResult<SchemaSnapshot> {
        let managed = self.managed_session(session_id)?;
        let engine = managed.config.engine;
        let tables = self
            .list_tables(session_id, database, namespace, refresh)
            .await?;

        let mut objects: Vec<_> = tables
            .into_iter()
            .filter(|t| {
                matches!(
                    t.kind,
                    TableKind::Table | TableKind::View | TableKind::MaterializedView
                )
            })
            .collect();
        objects.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.name.cmp(&b.name))
        });

        let sem = Arc::new(Semaphore::new(8));
        let mut join_set: JoinSet<CoreResult<(usize, SnapshotTable)>> = JoinSet::new();

        for (idx, tbl) in objects.into_iter().enumerate() {
            let sem = Arc::clone(&sem);
            let managed = Arc::clone(&managed);
            let db = database.to_string();
            let ns = tbl.namespace.clone();
            let name = tbl.name.clone();
            let kind = tbl.kind;
            join_set.spawn(async move {
                let _permit = sem.acquire_owned().await.map_err(|e| {
                    CoreError::InvalidInput(format!("Schema diff semaphore closed: {e}"))
                })?;
                let details = if !refresh {
                    let cached = {
                        let cache = dbmng_database::RwLockExt::read_ignore_poison(&managed.catalog);
                        cache.get_table_details(&db, &ns, &name).cloned()
                    };
                    match cached {
                        Some(d) => d,
                        None => {
                            let d = managed.session.get_table_details(&db, &ns, &name).await?;
                            let mut cache =
                                dbmng_database::RwLockExt::write_ignore_poison(&managed.catalog);
                            cache.set_table_details(&db, &ns, &name, d.clone());
                            d
                        }
                    }
                } else {
                    let d = managed.session.get_table_details(&db, &ns, &name).await?;
                    let mut cache =
                        dbmng_database::RwLockExt::write_ignore_poison(&managed.catalog);
                    cache.set_table_details(&db, &ns, &name, d.clone());
                    d
                };
                Ok((
                    idx,
                    SnapshotTable {
                        name,
                        kind,
                        details,
                    },
                ))
            });
        }

        let mut collected: Vec<Option<SnapshotTable>> = vec![None; join_set.len()];
        while let Some(res) = join_set.join_next().await {
            match res {
                Ok(Ok((idx, snap))) => {
                    collected[idx] = Some(snap);
                }
                Ok(Err(e)) => return Err(e),
                Err(e) => {
                    return Err(CoreError::InvalidInput(format!(
                        "Schema diff task failed: {e}"
                    )));
                }
            }
        }

        let tables: Vec<SnapshotTable> = collected.into_iter().flatten().collect();
        Ok(SchemaSnapshot {
            engine,
            scope: SchemaScope {
                database: database.to_string(),
                namespace: namespace.to_string(),
            },
            tables,
        })
    }

    /// Compare two live schema scopes (`source` = desired state, `target` = current state)
    /// and produce a dialect-aware migration plan to update `target` to match `source`.
    pub async fn diff_schemas(
        &self,
        source_session: SessionId,
        source_scope: &SchemaScope,
        target_session: SessionId,
        target_scope: &SchemaScope,
        refresh: bool,
    ) -> CoreResult<SchemaDiff> {
        let (source, target) = tokio::try_join!(
            self.capture_schema_snapshot(
                source_session,
                &source_scope.database,
                &source_scope.namespace,
                refresh,
            ),
            self.capture_schema_snapshot(
                target_session,
                &target_scope.database,
                &target_scope.namespace,
                refresh,
            ),
        )?;
        Ok(compute_schema_diff(&source, &target))
    }
}
