//! Remembering the open folder, document and theme between sessions.

use std::path::{Path, PathBuf};

use gpui_kit::Window;
use gpui_kit::component::ThemeMode;
use gpui_kit::prelude::*;
use markdown_reader::fs::OsFileSystem;
use markdown_reader::settings::{Settings, ThemeChoice, Zoom};

use super::reader::ReaderView;

/// The current settings and the file they are kept in.
pub(super) struct Session {
    /// `None` keeps settings in memory only (used by UI tests).
    path: Option<PathBuf>,
    settings: Settings,
}

impl Session {
    /// Load the settings stored at `path`, falling back to the defaults.
    pub(super) fn load(path: Option<PathBuf>) -> Self {
        // A damaged file must not stop the application from starting.
        let settings = path.as_deref().map_or_else(Settings::default, |path| {
            Settings::load(&OsFileSystem, path)
                .inspect_err(|error| tracing::warn!(%error, "using default settings"))
                .unwrap_or_default()
        });
        Self { path, settings }
    }

    /// The theme the user picked, or `None` to follow the system.
    pub(super) fn theme_mode(&self) -> Option<ThemeMode> {
        self.settings.theme.map(|choice| match choice {
            ThemeChoice::Light => ThemeMode::Light,
            ThemeChoice::Dark => ThemeMode::Dark,
        })
    }

    /// Size of the document text.
    pub(super) fn zoom(&self) -> Zoom {
        self.settings.zoom
    }

    /// Remember the size of the document text.
    pub(super) fn remember_zoom(&mut self, zoom: Zoom) {
        self.update(|settings| settings.zoom = zoom);
    }

    /// Recently opened documents, newest first.
    pub(super) fn recent_documents(&self) -> &[PathBuf] {
        &self.settings.recent_documents
    }

    /// Recently opened folders, newest first.
    pub(super) fn recent_folders(&self) -> &[PathBuf] {
        &self.settings.recent_folders
    }

    /// Drop `path` from the recent documents and folders.
    pub(super) fn forget(&mut self, path: &Path) {
        self.update(|settings| settings.forget(path));
    }

    /// Remember an explicitly chosen theme.
    pub(super) fn remember_theme(&mut self, choice: ThemeChoice) {
        self.update(|settings| settings.theme = Some(choice));
    }

    /// Remember the open document.
    pub(super) fn remember_document(&mut self, path: &Path) {
        self.update(|settings| settings.record_document(absolute(path)));
    }

    /// Remember the open folder.
    pub(super) fn remember_folder(&mut self, path: &Path) {
        self.update(|settings| settings.record_folder(absolute(path)));
    }

    /// Apply `change` and save the settings if they are now different.
    ///
    /// The file is tiny and changes only on user actions, so it is written
    /// right away: a background write could be lost when the user quits.
    ///
    /// Rust note: `impl FnOnce(&mut Settings)` accepts any closure that can be
    /// called once with a mutable reference, like passing a Python lambda.
    fn update(&mut self, change: impl FnOnce(&mut Settings)) {
        let before = self.settings.clone();
        change(&mut self.settings);
        if self.settings == before {
            return;
        }
        if let Some(path) = &self.path
            && let Err(error) = self.settings.save(&OsFileSystem, path)
        {
            tracing::error!(%error, "cannot remember this session");
        }
    }
}

/// `path` as an absolute path, so it stays valid when the application is next
/// started from another directory.
fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

impl ReaderView {
    /// Reopen the last folder and document, skipping any that no longer exist.
    pub(super) fn restore_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Settings {
            last_folder,
            last_document,
            ..
        } = self.session.settings.clone();
        if let Some(folder) = last_folder.filter(|path| path.is_dir()) {
            self.open_folder_at(folder, window, cx);
        }
        if let Some(document) = last_document.filter(|path| path.is_file()) {
            self.open_document(document, None, window, cx);
        }
    }
}
