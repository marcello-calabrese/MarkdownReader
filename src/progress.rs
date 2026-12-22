//! Progress reporting and cancellation shared between a background job and the UI.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Lock-free progress counter and cancellation flag for one background job.
///
/// The worker threads call [`JobProgress::advance`] after each item; the UI
/// reads [`JobProgress::completed`] on a timer. Wrap it in an `Arc` to share it.
///
/// Rust note: atomics let several threads update one number without a
/// `Mutex`. `Ordering::Relaxed` is enough here because the counter carries no
/// other data that must become visible together with it.
#[derive(Debug)]
pub struct JobProgress {
    total: usize,
    completed: AtomicUsize,
    cancelled: AtomicBool,
}

impl JobProgress {
    /// Create progress for a job over `total` items.
    ///
    /// # Arguments
    ///
    /// * `total` - Number of items the job will process
    pub fn new(total: usize) -> Self {
        Self {
            total,
            completed: AtomicUsize::new(0),
            cancelled: AtomicBool::new(false),
        }
    }

    /// Number of items the job processes in total.
    pub fn total(&self) -> usize {
        self.total
    }

    /// Number of items processed so far.
    pub fn completed(&self) -> usize {
        self.completed.load(Ordering::Relaxed)
    }

    /// Record that one more item was processed.
    pub fn advance(&self) {
        self.completed.fetch_add(1, Ordering::Relaxed);
    }

    /// Ask the job to stop; workers skip the items they have not started yet.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// Whether [`JobProgress::cancel`] was called.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rayon::prelude::*;

    use super::*;

    #[test]
    fn counts_items_across_threads() {
        // Arrange
        let progress = Arc::new(JobProgress::new(1_000));

        // Act
        (0..1_000).into_par_iter().for_each(|_| progress.advance());

        // Assert
        assert_eq!(progress.completed(), progress.total());
    }

    #[test]
    fn cancellation_is_sticky() {
        // Arrange
        let progress = JobProgress::new(3);
        assert!(!progress.is_cancelled());

        // Act
        progress.cancel();

        // Assert
        assert!(progress.is_cancelled());
    }
}
