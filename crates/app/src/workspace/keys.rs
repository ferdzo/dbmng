use gpui_kit::*;

gpui_kit::actions!(
    dbmng,
    [
        RunStatement,
        RunAll,
        ExplainStatement,
        SelectStatement,
        FormatSql,
        CancelQuery,
        NewTab,
        CloseTab,
        ReopenClosedTab,
        OpenSqlFile,
        SaveQueryAction,
        SaveSqlFileAs,
        ToggleTheme,
        NewConnection,
        ToggleSidebar,
        ToggleResults,
        OpenCommandPalette,
        CopyGridCell,
        CopyGridRow,
        QuitApp,
    ]
);

#[cfg(target_os = "macos")]
const MOD_PREFIX: &str = "⌘";
#[cfg(not(target_os = "macos"))]
const MOD_PREFIX: &str = "Ctrl+";

#[cfg(target_os = "macos")]
const MOD_SHIFT_PREFIX: &str = "⌘⇧";
#[cfg(not(target_os = "macos"))]
const MOD_SHIFT_PREFIX: &str = "Ctrl+Shift+";

#[cfg(target_os = "macos")]
pub(super) const ENTER_LABEL: &str = "⏎";
#[cfg(not(target_os = "macos"))]
pub(super) const ENTER_LABEL: &str = "Enter";

pub(super) fn mod_key(key: &str) -> String {
    format!("{MOD_PREFIX}{key}")
}

pub(super) fn mod_shift_key(key: &str) -> String {
    format!("{MOD_SHIFT_PREFIX}{key}")
}

pub fn bind_workspace_keys(cx: &mut App) {
    // Bind globally (`None`) AND inside `Input` / `Editor` / `DataTable` so workspace
    // shortcuts (e.g. `ctrl-k`, `cmd-k`, `ctrl-enter`, `cmd-enter`) win even when focus
    // is inside the SQL editor (where `Editor` otherwise intercepts `ctrl-k` / `ctrl-enter`).
    for context in [None, Some("Input"), Some("Editor"), Some("DataTable")] {
        cx.bind_keys([
            KeyBinding::new("ctrl-enter", RunStatement, context),
            KeyBinding::new("cmd-enter", RunStatement, context),
            KeyBinding::new("ctrl-shift-enter", RunAll, context),
            KeyBinding::new("cmd-shift-enter", RunAll, context),
            KeyBinding::new("ctrl-shift-l", SelectStatement, context),
            KeyBinding::new("cmd-shift-l", SelectStatement, context),
            KeyBinding::new("ctrl-shift-f", FormatSql, context),
            KeyBinding::new("cmd-shift-f", FormatSql, context),
            KeyBinding::new("ctrl-shift-e", ExplainStatement, context),
            KeyBinding::new("cmd-shift-e", ExplainStatement, context),
            KeyBinding::new("ctrl-t", NewTab, context),
            KeyBinding::new("cmd-t", NewTab, context),
            KeyBinding::new("ctrl-w", CloseTab, context),
            KeyBinding::new("cmd-w", CloseTab, context),
            KeyBinding::new("ctrl-shift-t", ReopenClosedTab, context),
            KeyBinding::new("cmd-shift-t", ReopenClosedTab, context),
            KeyBinding::new("ctrl-o", OpenSqlFile, context),
            KeyBinding::new("cmd-o", OpenSqlFile, context),
            KeyBinding::new("ctrl-s", SaveQueryAction, context),
            KeyBinding::new("cmd-s", SaveQueryAction, context),
            KeyBinding::new("ctrl-shift-s", SaveSqlFileAs, context),
            KeyBinding::new("cmd-shift-s", SaveSqlFileAs, context),
            KeyBinding::new("ctrl-n", NewConnection, context),
            KeyBinding::new("cmd-n", NewConnection, context),
            KeyBinding::new("ctrl-b", ToggleSidebar, context),
            KeyBinding::new("cmd-b", ToggleSidebar, context),
            KeyBinding::new("ctrl-j", ToggleResults, context),
            KeyBinding::new("cmd-j", ToggleResults, context),
            KeyBinding::new("ctrl-k", OpenCommandPalette, context),
            KeyBinding::new("cmd-k", OpenCommandPalette, context),
            KeyBinding::new("ctrl-shift-p", OpenCommandPalette, context),
            KeyBinding::new("cmd-shift-p", OpenCommandPalette, context),
            KeyBinding::new("cmd-q", QuitApp, context),
        ]);
    }
    cx.bind_keys([
        KeyBinding::new("escape", CancelQuery, None),
        KeyBinding::new("ctrl-c", CopyGridCell, Some("DataTable")),
        KeyBinding::new("cmd-c", CopyGridCell, Some("DataTable")),
        KeyBinding::new("ctrl-shift-c", CopyGridRow, Some("DataTable")),
        KeyBinding::new("cmd-shift-c", CopyGridRow, Some("DataTable")),
    ]);
}

/// Register the native OS application menu bar (populates the macOS system menu bar).
pub fn register_app_menus(cx: &mut App) {
    cx.set_menus([
        Menu::new("dbmng").items([
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Quit dbmng", QuitApp),
        ]),
        Menu::new("File").items([
            MenuItem::action("New SQL Console", NewTab),
            MenuItem::action("Open SQL File...", OpenSqlFile),
            MenuItem::action("Save", SaveQueryAction),
            MenuItem::action("Save As SQL File...", SaveSqlFileAs),
            MenuItem::separator(),
            MenuItem::action("Close Tab", CloseTab),
            MenuItem::action("Reopen Closed Tab", ReopenClosedTab),
        ]),
        Menu::new("View").items([
            MenuItem::action("Toggle Database Explorer", ToggleSidebar),
            MenuItem::action("Toggle Results Panel", ToggleResults),
            MenuItem::action("Command Palette", OpenCommandPalette),
            MenuItem::separator(),
            MenuItem::action("Toggle Dark / Light Theme", ToggleTheme),
        ]),
        Menu::new("Database").items([MenuItem::action("New Connection...", NewConnection)]),
        Menu::new("Query").items([
            MenuItem::action("Run Statement at Cursor", RunStatement),
            MenuItem::action("Run All Statements", RunAll),
            MenuItem::action("Explain Statement", ExplainStatement),
            MenuItem::action("Select Current Statement", SelectStatement),
            MenuItem::action("Format SQL", FormatSql),
            MenuItem::separator(),
            MenuItem::action("Cancel Running Query", CancelQuery),
        ]),
    ]);
}
