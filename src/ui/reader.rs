//! The window's root view: state, document loading, status and theme.

use std::fmt::Display;
use std::future::Future;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::text::TextViewState;
use gpui_kit::component::{ActiveTheme, Theme, ThemeMode, WindowExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AsyncWindowContext, Entity, FocusHandle, PathPromptOptions, SharedString, Subscription, Task,
    WeakEntity, Window,
};
use markdown_reader::fs::{FileSystem, OsFileSystem};

use super::find::FindState;
use super::folder::FolderState;
use super::jobs::BackgroundJob;
use super::{OpenFile, ToggleTheme};

/// The document currently shown.
pub(super) struct OpenDocument {
    pub(super) path: PathBuf,
    /// The Markdown source, shared cheaply with background exports.
    pub(super) source: Arc<str>,
}

/// Where to jump after a document opened from folder search is laid out.
pub(super) struct RevealRequest {
    /// The folder query, re-used as the document's find query.
    pub(super) query: SharedString,
    /// Byte range of the chosen match in the Markdown source.
    pub(super) source_range: Range<usize>,
}

/// Root view of the Markdown Reader window.
///
/// Rust note: GPUI stores views in `Entity<T>` handles (similar to a
/// reference-counted pointer). A view mutates itself only through a
/// `Context<Self>`, which GPUI hands to every callback.
pub struct ReaderView {
    pub(super) focus_handle: FocusHandle,
    pub(super) document: Option<OpenDocument>,
    /// The Markdown renderer state (parsing, layout, selection, highlights).
    pub(super) viewer: Entity<TextViewState>,
    pub(super) find: FindState,
    pub(super) folder: FolderState,
    pub(super) export_job: Option<BackgroundJob>,
    pub(super) status: SharedString,
    /// The file being read; replacing it cancels a previous read.
    loading: Task<()>,
    /// Follow the OS light/dark setting until the user picks a theme.
    theme_follows_system: bool,
    /// Keeps event subscriptions alive for the lifetime of the view.
    _subscriptions: Vec<Subscription>,
}

impl ReaderView {
    /// Create the view, optionally opening a file or folder right away.
    ///
    /// # Arguments
    ///
    /// * `initial_path` - File or folder passed on the command line
    /// * `window` - The window hosting the view
    /// * `cx` - The view context
    pub fn new(initial_path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let viewer = cx.new(|cx| TextViewState::markdown("", cx).selectable(true));
        let find = FindState::new(window, cx);
        let folder = FolderState::new(window, cx);
        let subscriptions = vec![
            cx.observe(&viewer, |this, _, cx| this.on_viewer_changed(cx)),
            cx.observe_in(folder.tree(), window, |this, _, window, cx| {
                this.on_tree_selection(window, cx);
            }),
            cx.subscribe_in(&find.input, window, Self::on_find_input_event),
            cx.subscribe_in(&folder.search_input, window, Self::on_folder_input_event),
            cx.observe_window_appearance(window, |this, window, cx| {
                if this.theme_follows_system {
                    Theme::sync_system_appearance(Some(window), cx);
                    this.apply_find_highlights(false, cx);
                }
            }),
        ];
        Theme::sync_system_appearance(Some(window), cx);

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let mut view = Self {
            focus_handle,
            document: None,
            viewer,
            find,
            folder,
            export_job: None,
            status: "Ready".into(),
            loading: Task::ready(()),
            theme_follows_system: true,
            _subscriptions: subscriptions,
        };
        if let Some(path) = initial_path {
            if path.is_dir() {
                view.open_folder_at(path, window, cx);
            } else {
                view.open_document(path, None, window, cx);
            }
        }
        view
    }

    /// Replace the status-bar message.
    pub(super) fn set_status(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.status = message.into();
        cx.notify();
    }

    /// Log an error, show it as a notification and in the status bar.
    pub(super) fn report_error(
        &mut self,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        tracing::error!("{message}");
        window.push_notification(Notification::error(message.clone()), cx);
        self.set_status(message, cx);
    }

    /// Show a completed action as a notification and in the status bar.
    pub(super) fn report_success(
        &mut self,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        tracing::info!("{message}");
        window.push_notification(Notification::success(message.clone()), cx);
        self.set_status(message, cx);
    }

    /// Handle [`OpenFile`]: let the user pick a Markdown file.
    pub(super) fn open_file(&mut self, _: &OpenFile, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = picked_path(picked, &this, cx).await.and_then(first_path) else {
                return;
            };
            // `update_in` only fails when the window is already closed.
            this.update_in(cx, |this, window, cx| {
                this.open_document(path, None, window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// Read `path` in the background and show it.
    ///
    /// # Arguments
    ///
    /// * `path` - Markdown file to open
    /// * `reveal` - Match to highlight and scroll to once the file is shown
    /// * `window` - The window hosting the view
    /// * `cx` - The view context
    pub(super) fn open_document(
        &mut self,
        path: PathBuf,
        reveal: Option<RevealRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.loading = cx.spawn_in(window, async move |this, cx| {
            let read_path = path.clone();
            let text = cx
                .background_spawn(async move {
                    // Rust note: `with_context` (from `anyhow`) wraps the I/O
                    // error with a human-readable cause; `{:#}` prints both.
                    OsFileSystem
                        .read_text(&read_path)
                        .with_context(|| format!("Cannot open {}", read_path.display()))
                })
                .await;
            this.update_in(cx, |this, window, cx| match text {
                Ok(text) => this.show_document(path, text, reveal, window, cx),
                Err(error) => this.report_error(format!("{error:#}"), window, cx),
            })
            .ok();
        });
    }

    /// Display freshly loaded Markdown.
    pub(super) fn show_document(
        &mut self,
        path: PathBuf,
        text: String,
        reveal: Option<RevealRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source: Arc<str> = Arc::from(text);
        let name = path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        window.set_window_title(&format!("{name} - Markdown Reader"));
        self.set_status(format!("Opened {}", path.display()), cx);
        self.document = Some(OpenDocument {
            path,
            source: Arc::clone(&source),
        });
        self.viewer
            .update(cx, |viewer, cx| viewer.set_text(&source, cx));
        self.on_document_shown(reveal, window, cx);
    }

    /// Handle [`ToggleTheme`]: switch between light and dark.
    pub(super) fn toggle_theme(
        &mut self,
        _: &ToggleTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mode = if cx.theme().is_dark() {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        self.theme_follows_system = false;
        Theme::change(mode, Some(window), cx);
        // Highlight colors come from the theme, so repaint them.
        self.apply_find_highlights(false, cx);
    }
}

/// Wait for a file dialog's answer and report a failed dialog to the user.
///
/// # Arguments
///
/// * `picked` - The pending answer of `prompt_for_paths` or `prompt_for_new_path`
/// * `this` - The view that reports errors
/// * `cx` - The async window context of the waiting task
///
/// # Returns
///
/// The picked path(s), or `None` if the user cancelled or the dialog failed
pub(super) async fn picked_path<T, E: Display>(
    picked: impl Future<Output = Result<anyhow::Result<Option<T>>, E>>,
    this: &WeakEntity<ReaderView>,
    cx: &mut AsyncWindowContext,
) -> Option<T> {
    // The outer `Result` fails if the dialog was dropped, the inner one if the
    // platform reported an error; `Ok(Ok(None))` means the user cancelled.
    let error = match picked.await {
        Ok(Ok(picked)) => return picked,
        Ok(Err(error)) => format!("The file dialog failed: {error:#}"),
        Err(error) => format!("The file dialog closed unexpectedly: {error}"),
    };
    // `update_in` only fails when the window is already closed.
    this.update_in(cx, |this, window, cx| this.report_error(error, window, cx))
        .ok();
    None
}

/// The first of the paths a single-selection dialog returned.
pub(super) fn first_path(paths: Vec<PathBuf>) -> Option<PathBuf> {
    paths.into_iter().next()
}
