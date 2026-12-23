mod assets;
mod cli;
mod completion;
mod connection_modal;
mod detach;
mod er_diagram;
mod mcp;
mod result_table;
mod runtime;
mod theme;
mod workspace;

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use dbmng_core::DbmngCore;
use gpui_kit::component::TitleBar;
use gpui_kit::*;
use tracing_subscriber::EnvFilter;

use crate::assets::DbmngAssets;
use crate::runtime::AppRuntime;
use crate::workspace::{bind_workspace_keys, register_app_menus, DbmngWorkspace};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // Headless CLI dispatch BEFORE initializing GPUI or requiring any graphical session.
    if let Some(code) = cli::try_run_cli(&args) {
        return code;
    }

    // Detach desktop launches from the calling terminal by default so the shell prompt
    // returns immediately without GPUI/driver logs. Pass --foreground (-f) to stay attached.
    if !detach::should_run_foreground(&args) {
        match detach::spawn_detached() {
            Ok(()) => return ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("warning: failed to detach dbmng ({err}); running in foreground");
            }
        }
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .init();

    let core = match DbmngCore::open_default() {
        Ok(core) => Arc::new(core),
        Err(err) => {
            eprintln!("error: failed to initialize dbmng core: {err}");
            return ExitCode::FAILURE;
        }
    };
    let store = Arc::clone(core.store());
    let credentials = Arc::clone(core.credentials());
    let runtime = match AppRuntime::new(Arc::clone(&core)) {
        Ok(runtime) => Arc::new(runtime),
        Err(err) => {
            eprintln!("error: failed to initialize Tokio runtime: {err}");
            return ExitCode::FAILURE;
        }
    };
    let runtime_for_shutdown = Arc::clone(&runtime);
    let window_failed = Arc::new(AtomicBool::new(false));
    let window_failed_cb = Arc::clone(&window_failed);

    gpui_kit::application()
        .with_assets(DbmngAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_app_identity("xyz.ferdzo.dbmng", "dbmng");
            bind_workspace_keys(cx);
            register_app_menus(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1360.0), px(860.0)), cx);
            let mut titlebar = TitleBar::title_bar_options();
            titlebar.title = Some("dbmng".into());
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(800.0), px(540.0))),
                window_background: WindowBackgroundAppearance::Transparent,
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("dbmng".to_string()),
                titlebar: Some(titlebar),
                ..TitleBar::window_options()
            };

            let rt = Arc::clone(&runtime);
            let st = Arc::clone(&store);
            let cr = Arc::clone(&credentials);

            if let Err(err) = gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| DbmngWorkspace::new(rt, st, cr, window, cx))
            }) {
                eprintln!("error: failed to open dbmng window: {err}");
                window_failed_cb.store(true, Ordering::SeqCst);
                cx.quit();
            }
        });

    runtime_for_shutdown.shutdown();
    if window_failed.load(Ordering::SeqCst) {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
