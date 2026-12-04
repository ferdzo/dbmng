use std::sync::{Arc, RwLock};

use dbmng_database::{CatalogCache, DatabaseEngine};
use dbmng_sql_engine::{complete, CompletionKind};
use gpui_kit::component::input::{CompletionProvider, Rope};
use gpui_kit::{App, Result, Task, Window};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, InsertTextFormat,
};

/// Shared snapshot of the active SQL dialect and cached database catalog
/// consumed by the SQL editor's completion provider without blocking or querying the DB.
#[derive(Clone)]
pub struct CompletionState {
    inner: Arc<RwLock<(DatabaseEngine, Option<CatalogCache>)>>,
}

impl CompletionState {
    pub fn new(engine: DatabaseEngine) -> Self {
        Self {
            inner: Arc::new(RwLock::new((engine, None))),
        }
    }

    pub fn update(&self, engine: DatabaseEngine, catalog: Option<CatalogCache>) {
        if let Ok(mut guard) = self.inner.write() {
            *guard = (engine, catalog);
        }
    }
}

pub struct SqlCompletionProvider {
    state: CompletionState,
}

impl SqlCompletionProvider {
    pub fn new(state: CompletionState) -> Self {
        Self { state }
    }
}

impl CompletionProvider for SqlCompletionProvider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _trigger: CompletionContext,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let sql = text.to_string();
        let (engine, catalog) = match self.state.inner.read() {
            Ok(guard) => (guard.0, guard.1.clone()),
            Err(_) => (DatabaseEngine::Postgres, None),
        };

        let suggestions = complete(&sql, offset, engine, catalog.as_ref());
        let lsp_items: Vec<CompletionItem> = suggestions
            .into_iter()
            .map(|item| {
                let kind = match item.kind {
                    CompletionKind::Keyword => CompletionItemKind::KEYWORD,
                    CompletionKind::Function => CompletionItemKind::FUNCTION,
                    CompletionKind::Database | CompletionKind::Namespace => {
                        CompletionItemKind::MODULE
                    }
                    CompletionKind::Table | CompletionKind::View => CompletionItemKind::STRUCT,
                    CompletionKind::Column => CompletionItemKind::FIELD,
                    CompletionKind::Alias => CompletionItemKind::VARIABLE,
                };

                CompletionItem {
                    label: item.label,
                    kind: Some(kind),
                    detail: item.detail,
                    insert_text: Some(item.insert_text),
                    insert_text_format: Some(InsertTextFormat::PLAIN_TEXT),
                    ..Default::default()
                }
            })
            .collect();

        Task::ready(Ok(CompletionResponse::Array(lsp_items)))
    }

    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        new_text == "."
            || new_text
                .chars()
                .last()
                .map(|c| c.is_ascii_alphanumeric() || c == '_')
                .unwrap_or(false)
    }
}
