//! Progress display for long-running background jobs (folder search/export).

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::Task;
use gpui_kit::prelude::*;
use markdown_reader::progress::JobProgress;

use super::ReaderView;

/// How often the status bar shows job progress.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);

/// A running background job.
///
/// Dropping it (for example by starting a new search) cancels the job and
/// stops its progress display. Rust note: `Drop` is Rust's deterministic
/// destructor, similar to a context manager's `__exit__` in Python, but it
/// runs automatically when the value goes out of scope or is replaced.
pub(super) struct BackgroundJob {
    progress: Arc<JobProgress>,
    _progress_display: Task<()>,
}

impl Drop for BackgroundJob {
    fn drop(&mut self) {
        self.progress.cancel();
    }
}

impl ReaderView {
    /// Start tracking a job over `total` files.
    ///
    /// The status bar shows `"{label} {done}/{total} files"` until the job
    /// completes or is cancelled. Pass the returned progress to the worker.
    ///
    /// # Arguments
    ///
    /// * `label` - Verb shown in the status bar, e.g. `"Searching"`
    /// * `total` - Number of files the job processes
    /// * `cx` - The view context
    ///
    /// # Returns
    ///
    /// The job handle to keep alive, and the progress to share with workers
    pub(super) fn start_job(
        &mut self,
        label: &'static str,
        total: usize,
        cx: &mut Context<Self>,
    ) -> (BackgroundJob, Arc<JobProgress>) {
        let progress = Arc::new(JobProgress::new(total));
        // Rust note: `Arc::clone` only increments a reference count; both
        // handles point at the same counters.
        let watched = Arc::clone(&progress);
        let progress_display = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PROGRESS_INTERVAL).await;
                if watched.is_cancelled() || watched.completed() >= watched.total() {
                    break;
                }
                let message = format!("{label} {}/{} files", watched.completed(), watched.total());
                // `update` fails once the view is gone; stop then.
                if this
                    .update(cx, |this, cx| this.set_status(message, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let job = BackgroundJob {
            progress: Arc::clone(&progress),
            _progress_display: progress_display,
        };
        (job, progress)
    }
}
