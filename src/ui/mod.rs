//! The GPUI user interface: one window hosting [`ReaderView`].
//!
//! The view is split by feature into several files, each adding an `impl
//! ReaderView` block (Rust allows several `impl` blocks for one type):
//!
//! * `reader` - the view's state, document loading and theme
//! * `find` - keyword search inside the open document
//! * `folder` - folder tree and folder-wide keyword search
//! * `export` - Word export of the open document or a whole folder
//! * `jobs` - progress reporting for background jobs
//! * `recent` - recently opened documents and folders
//! * `render` - drawing the window
//! * `session` - remembering the folder, document and theme between sessions

mod export;
mod find;
mod folder;
mod jobs;
mod reader;
mod recent;
mod render;
mod session;
#[cfg(test)]
mod tests;

use gpui_kit::{Action, App, KeyBinding};

pub use reader::ReaderView;

gpui_kit::actions!(
    markdown_reader,
    [
        /// Choose a Markdown file to open.
        OpenFile,
        /// Choose a folder to browse and search.
        OpenFolder,
        /// Show the find bar for the open document.
        FindInDocument,
        /// Focus the folder search box.
        FindInFolder,
        /// Jump to the next match in the document.
        FindNext,
        /// Jump to the previous match in the document.
        FindPrevious,
        /// Export the open document to a Word file.
        ExportDocument,
        /// Export every Markdown file in the open folder to Word files.
        ExportFolder,
        /// Switch between the light and dark theme.
        ToggleTheme,
        /// Make the document text larger.
        ZoomIn,
        /// Make the document text smaller.
        ZoomOut,
        /// Return the document text to its normal size.
        ResetZoom,
        /// Quit the application.
        Quit,
    ]
);

/// Register global key bindings and application-level actions.
///
/// `secondary` is Ctrl on Windows and Linux and Cmd on macOS.
///
/// # Arguments
///
/// * `cx` - The application context
pub fn init(cx: &mut App) {
    // Rust note: `Box<dyn Action>` stores different action types in one
    // array, like a list of objects sharing a Python base class.
    let bindings: [(&str, Box<dyn Action>); 15] = [
        ("secondary-o", Box::new(OpenFile)),
        ("secondary-shift-o", Box::new(OpenFolder)),
        ("secondary-f", Box::new(FindInDocument)),
        ("secondary-shift-f", Box::new(FindInFolder)),
        ("f3", Box::new(FindNext)),
        ("shift-f3", Box::new(FindPrevious)),
        ("secondary-e", Box::new(ExportDocument)),
        ("secondary-shift-e", Box::new(ExportFolder)),
        ("secondary-shift-t", Box::new(ToggleTheme)),
        // Ctrl and the plus key, with or without Shift, and the number pad.
        ("secondary-=", Box::new(ZoomIn)),
        ("secondary-shift-=", Box::new(ZoomIn)),
        ("secondary-+", Box::new(ZoomIn)),
        ("secondary--", Box::new(ZoomOut)),
        ("secondary-0", Box::new(ResetZoom)),
        ("secondary-q", Box::new(Quit)),
    ];
    // `load` (unlike `KeyBinding::new`) resolves `secondary` for the host OS
    // and reports invalid keystrokes instead of panicking.
    let bindings: Vec<KeyBinding> = bindings
        .into_iter()
        .filter_map(|(keystrokes, action)| {
            KeyBinding::load(keystrokes, action, None, false, None, cx)
                .inspect_err(|error| tracing::error!(?error, keystrokes, "invalid key binding"))
                .ok()
        })
        .collect();
    cx.bind_keys(bindings);
    cx.on_action(|_: &Quit, cx| cx.quit());
    // Closing the last window ends the application (Windows/Linux convention).
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();
}
