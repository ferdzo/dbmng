mod assets;
mod completion;
mod connection_modal;
mod result_table;
mod runtime;
mod theme;
mod workspace;

use std::sync::{Arc, Mutex};

use dbmng_storage::{default_data_dir, CredentialStore, LocalStore};
use gpui_kit::component::TitleBar;
use gpui_kit::*;
use tracing_subscriber::EnvFilter;

use crate::assets::DbmngAssets;
use crate::runtime::AppRuntime;
use crate::workspace::{bind_workspace_keys, register_app_menus, DbmngWorkspace};

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let runtime = Arc::new(AppRuntime::new().expect("Failed to initialize Tokio runtime"));
    let store = Arc::new(Mutex::new(
        LocalStore::open_default().expect("Failed to open local SQLite store"),
    ));
    let credentials = Arc::new(CredentialStore::new(default_data_dir()));

    gpui_kit::application()
        .with_assets(DbmngAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            bind_workspace_keys(cx);
            register_app_menus(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1360.0), px(860.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(800.0), px(540.0))),
                window_background: WindowBackgroundAppearance::Transparent,
                window_decorations: Some(WindowDecorations::Client),
                ..TitleBar::window_options()
            };

            let rt = Arc::clone(&runtime);
            let st = Arc::clone(&store);
            let cr = Arc::clone(&credentials);

            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| DbmngWorkspace::new(rt, st, cr, window, cx))
            })
            .expect("Failed to open dbmng window");
        });
}
