//! Word export of the open document or of every file in the open folder.

use std::path::Path;
use std::sync::Arc;

use anyhow::Context as _;
use gpui_kit::prelude::*;
use gpui_kit::{PathPromptOptions, Window};
use markdown_reader::export::{DOCX_EXTENSION, export_document, export_folder};
use markdown_reader::fs::OsFileSystem;

use super::reader::{ReaderView, first_path, picked_path};
use super::{ExportDocument, ExportFolder};

impl ReaderView {
    /// Handle [`ExportDocument`]: ask where to save, then convert in the background.
    pub(super) fn export_document(
        &mut self,
        _: &ExportDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = &self.document else {
            self.report_error("Open a Markdown file to export it.".to_owned(), window, cx);
            return;
        };
        let source = Arc::clone(&document.source);
        let directory = document.path.parent().unwrap_or(Path::new("."));
        let suggested_name = document
            .path
            .with_extension(DOCX_EXTENSION)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let picked = cx.prompt_for_new_path(directory, suggested_name.as_deref());

        cx.spawn_in(window, async move |this, cx| {
            let Some(destination) = picked_path(picked, &this, cx).await else {
                return;
            };
            let written = destination.clone();
            let result = cx
                .background_spawn(async move {
                    export_document(&OsFileSystem, &source, &written).context("Export failed")
                })
                .await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(()) => {
                    this.report_success(
                        format!("Exported to {}", destination.display()),
                        window,
                        cx,
                    );
                }
                Err(error) => this.report_error(format!("{error:#}"), window, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Handle [`ExportFolder`]: ask for a destination folder, then convert
    /// every Markdown file of the open folder in parallel.
    pub(super) fn export_folder(
        &mut self,
        _: &ExportFolder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.export_job.is_some() {
            // A second export would cancel the running one (see `BackgroundJob`).
            self.report_error("A folder export is already running.".to_owned(), window, cx);
            return;
        }
        let Some(root) = self.folder.root().map(Path::to_path_buf) else {
            self.report_error("Open a folder to export it.".to_owned(), window, cx);
            return;
        };
        if self.folder.files().is_empty() {
            self.report_error(
                "The open folder has no Markdown files.".to_owned(),
                window,
                cx,
            );
            return;
        }
        let files = Arc::clone(self.folder.files());
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Export here".into()),
        });

        cx.spawn_in(window, async move |this, cx| {
            let Some(output_dir) = picked_path(picked, &this, cx).await.and_then(first_path) else {
                return;
            };
            let Ok(progress) = this.update(cx, |this, cx| {
                let (job, progress) = this.start_job("Exporting", files.len(), cx);
                this.export_job = Some(job);
                progress
            }) else {
                return;
            };
            let destination = output_dir.clone();
            let report = cx
                .background_spawn(async move {
                    export_folder(&OsFileSystem, &root, &files, &destination, &progress)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.export_job = None;
                for failure in report.failures() {
                    tracing::error!(path = %failure.path().display(), error = %failure.error(), "export failed");
                }
                let exported = format!("Exported {} files to {}", report.exported(), output_dir.display());
                match report.failures() {
                    [] => this.report_success(exported, window, cx),
                    [first, ..] => {
                        let message = format!(
                            "{exported}; {} failed, e.g. {}: {}",
                            report.failures().len(),
                            first.path().display(),
                            first.error()
                        );
                        this.report_error(message, window, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }
}
