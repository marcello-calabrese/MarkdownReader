//! Core logic of the Markdown Reader, independent of the user interface.
//!
//! * [`fs`] - file-system access behind a mockable trait
//! * [`search`] - fast, case-insensitive multi-keyword search
//! * [`export`] - Markdown to Microsoft Word (.docx) conversion
//! * [`progress`] - progress and cancellation for background jobs
//! * [`settings`] - user settings remembered between sessions
//!
//! Rust note: a crate can have both a library (`lib.rs`) and a binary
//! (`main.rs`). The binary holds only the GPUI window code and uses this
//! library like any external crate, which keeps the logic unit-testable.

pub mod export;
pub mod fs;
pub mod progress;
pub mod search;
pub mod settings;
