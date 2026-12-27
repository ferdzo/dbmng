use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use dbmng_database::{RwLockExt, TableDetails, TableInfo, TableKind};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::layout::layout_er_nodes;
use super::{ER_NODE_WIDTH, ErColumn, ErDiagramData, ErEdge, ErTableNode};
use crate::{CoreError, CoreResult, DbmngCore, SessionId};

const DEFAULT_MAX_TABLES: usize = 60;

impl DbmngCore {
    /// Collect table columns and foreign-key edges for a database or schema,
    /// using `CatalogCache` and fetching missing `TableDetails` in parallel.
    pub async fn build_er_diagram(
        &self,
        session_id: SessionId,
        database: &str,
        namespace: Option<&str>,
        max_tables: Option<usize>,
    ) -> CoreResult<ErDiagramData> {
        let managed = self.managed_session(session_id)?;
        let cap = max_tables.unwrap_or(DEFAULT_MAX_TABLES).max(1);

        let namespaces: Vec<String> = if let Some(ns) = namespace {
            vec![ns.to_string()]
        } else {
            let all_ns = self.list_namespaces(session_id, database, false).await?;
            let user_ns: Vec<String> = all_ns
                .into_iter()
                .filter(|n| !n.is_system)
                .map(|n| n.name)
                .collect();
            if user_ns.is_empty() {
                vec![database.to_string()]
            } else {
                user_ns
            }
        };

        let mut all_tables: Vec<TableInfo> = Vec::new();
        for ns in &namespaces {
            let tbls = self.list_tables(session_id, database, ns, false).await?;
            for t in tbls {
                if matches!(
                    t.kind,
                    TableKind::Table | TableKind::View | TableKind::MaterializedView
                ) {
                    all_tables.push(t);
                }
            }
        }

        // Prefer physical tables first, then views, sorted deterministically.
        all_tables.sort_by(|a, b| {
            let rank = |k: TableKind| match k {
                TableKind::Table => 0,
                TableKind::View => 1,
                TableKind::MaterializedView => 2,
                _ => 3,
            };
            rank(a.kind)
                .cmp(&rank(b.kind))
                .then_with(|| a.namespace.cmp(&b.namespace))
                .then_with(|| a.name.cmp(&b.name))
        });

        let total_tables_in_scope = all_tables.len();
        let truncated = total_tables_in_scope > cap;
        if truncated {
            all_tables.truncate(cap);
        }

        // Fetch missing TableDetails concurrently (bounded to 8 in-flight calls).
        let sem = Arc::new(Semaphore::new(8));
        let mut join_set: JoinSet<CoreResult<(usize, TableDetails)>> = JoinSet::new();

        for (idx, tbl) in all_tables.iter().enumerate() {
            let cached = {
                let cache = managed.catalog.read_ignore_poison();
                cache
                    .get_table_details(database, &tbl.namespace, &tbl.name)
                    .cloned()
            };
            if let Some(details) = cached {
                join_set.spawn(async move { Ok((idx, details)) });
                continue;
            }

            let sem = Arc::clone(&sem);
            let managed = Arc::clone(&managed);
            let db = database.to_string();
            let ns = tbl.namespace.clone();
            let name = tbl.name.clone();
            join_set.spawn(async move {
                let _permit = sem.acquire_owned().await.map_err(|e| {
                    CoreError::InvalidInput(format!("ER diagram semaphore closed: {e}"))
                })?;
                let details = managed.session.get_table_details(&db, &ns, &name).await?;
                {
                    let mut cache = managed.catalog.write_ignore_poison();
                    cache.set_table_details(&db, &ns, &name, details.clone());
                }
                Ok((idx, details))
            });
        }

        let mut details_by_idx: Vec<Option<TableDetails>> = vec![None; all_tables.len()];
        while let Some(res) = join_set.join_next().await {
            match res {
                Ok(Ok((idx, details))) => {
                    details_by_idx[idx] = Some(details);
                }
                Ok(Err(e)) => return Err(e),
                Err(e) => {
                    return Err(CoreError::InvalidInput(format!(
                        "ER diagram task failed: {e}"
                    )));
                }
            }
        }

        let mut key_to_idx: HashMap<(String, String), usize> = HashMap::new();
        let mut name_only_to_idx: HashMap<String, usize> = HashMap::new();
        for (idx, tbl) in all_tables.iter().enumerate() {
            key_to_idx.insert(
                (
                    tbl.namespace.to_ascii_lowercase(),
                    tbl.name.to_ascii_lowercase(),
                ),
                idx,
            );
            name_only_to_idx
                .entry(tbl.name.to_ascii_lowercase())
                .or_insert(idx);
        }

        let mut nodes: Vec<ErTableNode> = Vec::with_capacity(all_tables.len());
        let mut edges: Vec<ErEdge> = Vec::new();

        for (idx, tbl) in all_tables.iter().enumerate() {
            let details = details_by_idx[idx].take().unwrap_or_default();
            let fk_cols: HashSet<String> = details
                .foreign_keys
                .iter()
                .flat_map(|fk| fk.columns.iter().map(|c| c.to_ascii_lowercase()))
                .collect();

            let columns: Vec<ErColumn> = details
                .columns
                .into_iter()
                .map(|c| {
                    let is_fk = fk_cols.contains(&c.name.to_ascii_lowercase());
                    ErColumn {
                        name: c.name,
                        data_type: c.data_type,
                        nullable: c.nullable,
                        is_primary_key: c.is_primary_key,
                        is_foreign_key: is_fk,
                    }
                })
                .collect();

            let mut node = ErTableNode {
                database: tbl.database.clone(),
                namespace: tbl.namespace.clone(),
                name: tbl.name.clone(),
                kind: tbl.kind,
                columns,
                x: 0.0,
                y: 0.0,
                width: ER_NODE_WIDTH,
                height: 0.0,
            };
            node.height = node.compute_height();
            nodes.push(node);

            for fk in details.foreign_keys {
                let target_ns = if fk.referenced_namespace.is_empty() {
                    tbl.namespace.to_ascii_lowercase()
                } else {
                    fk.referenced_namespace.to_ascii_lowercase()
                };
                let target_tbl = fk.referenced_table.to_ascii_lowercase();
                let to_idx = key_to_idx
                    .get(&(target_ns, target_tbl.clone()))
                    .or_else(|| name_only_to_idx.get(&target_tbl))
                    .copied();

                if let Some(to_idx) = to_idx {
                    edges.push(ErEdge {
                        name: fk.name,
                        from_idx: idx,
                        from_columns: fk.columns,
                        to_idx,
                        to_columns: fk.referenced_columns,
                        on_update: fk.on_update,
                        on_delete: fk.on_delete,
                    });
                }
            }
        }

        layout_er_nodes(&mut nodes, &edges);

        Ok(ErDiagramData {
            database: database.to_string(),
            namespace: namespace.map(str::to_string),
            tables: nodes,
            edges,
            total_tables_in_scope,
            truncated,
        })
    }
}
