//! Markdown Reader desktop application.
//!
//! Usage: `markdown_reader [FILE_OR_FOLDER]`

// Release builds are GUI applications: do not open a console window on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ui;

use std::path::PathBuf;

use gpui_kit::component::TitleBar;
use gpui_kit::prelude::*;
use gpui_kit::{App, Bounds, WindowBounds, WindowOptions, px, size};
use markdown_reader::settings;
use tracing_subscriber::EnvFilter;

fn main() {
    // Log level comes from `RUST_LOG` (e.g. `RUST_LOG=debug`), defaulting to `info`.
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let initial_path = std::env::args_os().nth(1).map(PathBuf::from);

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            ui::init(cx);
            let bounds = Bounds::centered(None, size(px(1240.), px(820.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(720.), px(480.))),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                let settings_path = settings::default_path();
                cx.new(|cx| ui::ReaderView::new(initial_path, settings_path, window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
