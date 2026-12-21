use std::sync::{Arc, RwLock};

use dbmng_database::{CatalogCache, DatabaseEngine};
use dbmng_sql_engine::{complete, CompletionKind};
use gpui_kit::component::input::{CompletionProvider, Rope, RopeExt};
use gpui_kit::{App, Result, Task, Window};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    InsertTextFormat, Range as LspRange, TextEdit,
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

    pub fn engine(&self) -> DatabaseEngine {
        self.inner
            .read()
            .map(|g| g.0)
            .unwrap_or(DatabaseEngine::Postgres)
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

fn clamp_char_boundary(s: &str, offset: usize) -> usize {
    let mut clamped = offset.min(s.len());
    while clamped > 0 && !s.is_char_boundary(clamped) {
        clamped -= 1;
    }
    clamped
}

/// Find the byte offset where the identifier prefix currently being typed starts.
fn prefix_start_offset(sql: &str, cursor_offset: usize) -> usize {
    let clamped = clamp_char_boundary(sql, cursor_offset);
    let bytes = sql.as_bytes();
    let mut i = clamped;
    while i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') {
        i -= 1;
    }
    while i > 0 && !sql.is_char_boundary(i) {
        i -= 1;
    }
    i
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
        let clamped_end = clamp_char_boundary(&sql, offset);
        let prefix_start = prefix_start_offset(&sql, clamped_end);

        let start_pos = text.offset_to_position(prefix_start);
        let end_pos = text.offset_to_position(clamped_end);
        let replace_range = LspRange::new(start_pos, end_pos);

        let (engine, catalog) = match self.state.inner.read() {
            Ok(guard) => (guard.0, guard.1.clone()),
            Err(_) => (DatabaseEngine::Postgres, None),
        };

        let suggestions = complete(&sql, clamped_end, engine, catalog.as_ref());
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
                    label: item.label.clone(),
                    filter_text: Some(item.label),
                    kind: Some(kind),
                    detail: item.detail,
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range: replace_range,
                        new_text: item.insert_text,
                    })),
                    insert_text_format: Some(InsertTextFormat::PLAIN_TEXT),
                    ..Default::default()
                }
            })
            .collect();

        Task::ready(Ok(CompletionResponse::Array(lsp_items)))
    }

    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        if new_text.is_empty() {
            return false;
        }
        new_text == "."
            || new_text == "`"
            || new_text == "\""
            || new_text
                .chars()
                .last()
                .map(|c| c.is_ascii_alphanumeric() || c == '_')
                .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_start_offset_clamps_mid_multibyte_char() {
        let sql = "SELECT '🚀' us";
        let emoji_start = sql.find('🚀').unwrap();
        let mid_emoji = emoji_start + 2;
        assert!(sql.is_char_boundary(prefix_start_offset(sql, mid_emoji)));
        assert_eq!(prefix_start_offset(sql, mid_emoji), emoji_start);
        assert_eq!(prefix_start_offset(sql, sql.len()), sql.len() - 2);
    }
}
