use dbmng_database::{
    DatabaseInfo, NamespaceInfo, NamespaceKey, RwLockExt, TableDetails, TableInfo,
};

use crate::{CoreResult, DbmngCore, SessionId};

impl DbmngCore {
    pub async fn list_databases(
        &self,
        session_id: SessionId,
        refresh: bool,
    ) -> CoreResult<Vec<DatabaseInfo>> {
        let managed = self.managed_session(session_id)?;
        if !refresh {
            let cache = managed.catalog.read_ignore_poison();
            if !cache.databases.is_empty() {
                return Ok(cache.databases.clone());
            }
        }
        let dbs = managed.session.list_databases().await?;
        {
            let mut cache = managed.catalog.write_ignore_poison();
            cache.set_databases(dbs.clone());
        }
        Ok(dbs)
    }

    pub async fn list_namespaces(
        &self,
        session_id: SessionId,
        database: &str,
        refresh: bool,
    ) -> CoreResult<Vec<NamespaceInfo>> {
        let managed = self.managed_session(session_id)?;
        if !refresh {
            let cache = managed.catalog.read_ignore_poison();
            if let Some(ns) = cache.namespaces.get(database) {
                return Ok(ns.clone());
            }
        }
        let ns = managed.session.list_namespaces(database).await?;
        {
            let mut cache = managed.catalog.write_ignore_poison();
            cache.set_namespaces(database, ns.clone());
        }
        Ok(ns)
    }

    pub async fn list_tables(
        &self,
        session_id: SessionId,
        database: &str,
        namespace: &str,
        refresh: bool,
    ) -> CoreResult<Vec<TableInfo>> {
        let managed = self.managed_session(session_id)?;
        if !refresh {
            let cache = managed.catalog.read_ignore_poison();
            let key = NamespaceKey {
                database: database.to_string(),
                namespace: namespace.to_string(),
            };
            if let Some(tables) = cache.tables.get(&key) {
                return Ok(tables.clone());
            }
        }
        let tables = managed.session.list_tables(database, namespace).await?;
        {
            let mut cache = managed.catalog.write_ignore_poison();
            cache.set_tables(database, namespace, tables.clone());
        }
        Ok(tables)
    }

    pub async fn table_details(
        &self,
        session_id: SessionId,
        database: &str,
        namespace: &str,
        table: &str,
        refresh: bool,
    ) -> CoreResult<TableDetails> {
        let managed = self.managed_session(session_id)?;
        if !refresh {
            let cache = managed.catalog.read_ignore_poison();
            if let Some(details) = cache.get_table_details(database, namespace, table) {
                return Ok(details.clone());
            }
        }
        let details = managed
            .session
            .get_table_details(database, namespace, table)
            .await?;
        {
            let mut cache = managed.catalog.write_ignore_poison();
            cache.set_table_details(database, namespace, table, details.clone());
        }
        Ok(details)
    }
}
