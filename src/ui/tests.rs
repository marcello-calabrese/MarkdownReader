//! Headless UI integration tests: real views in an off-screen GPUI window.

use std::convert::Infallible;
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::base::Root;
use gpui_kit::prelude::*;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    Entity, Pixels, SharedString, TestAppContext, UniformListScrollHandle, VisualTestContext, px,
    size,
};

use super::reader::picked_path;
use super::{FindInDocument, FindInFolder, ReaderView};

/// Height of the test window.
const WINDOW_HEIGHT: f32 = 700.;

/// Open a reader view in a 1000x700 test window, inside the same `Root`
/// (notifications, dialogs) that `gpui_kit::open_window` adds in the app.
fn open_reader(cx: &mut TestAppContext) -> (Entity<ReaderView>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::init(cx);
    });
    let mut reader = None;
    let (_root, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| ReaderView::new(None, window, cx));
        reader = Some(view.clone());
        Root::new(view, window, cx)
    });
    cx.simulate_resize(size(px(1000.), px(WINDOW_HEIGHT)));
    (reader.expect("the window built its root view"), cx)
}

/// Lay out and paint one frame.
fn render(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
}

/// Viewport height and maximum vertical scroll offset of a list.
fn viewport(handle: &UniformListScrollHandle) -> (Pixels, Pixels) {
    let state = handle.0.borrow();
    (
        state.base_handle.bounds().size.height,
        state.base_handle.max_offset().y,
    )
}

#[gpui_kit::test]
fn finding_the_last_paragraph_scrolls_the_document(cx: &mut TestAppContext) {
    // Arrange: a document far taller than the window.
    let (view, cx) = open_reader(cx);
    let markdown: String = (1..=400)
        .map(|index| format!("Paragraph {index} with enough words to fill a line.\n\n"))
        .collect();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.show_document(PathBuf::from("long.md"), markdown, None, window, cx);
        });
    });
    render(cx);

    // Act: search for a word that only the last paragraph contains, as a
    // user would with Ctrl+F.
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.show_find_bar(&FindInDocument, window, cx)
        });
    });
    render(cx);
    cx.simulate_input("400");
    for _ in 0..3 {
        render(cx);
    }

    // Assert: the viewer scrolled away from the first paragraph.
    let top = cx.update(|_, cx| {
        view.read(cx)
            .viewer
            .read(cx)
            .list_state()
            .logical_scroll_top()
    });
    assert!(
        top.item_ix > 0,
        "document did not scroll to the match: {top:?}"
    );
}

#[gpui_kit::test]
fn large_folder_tree_fits_the_window_and_scrolls(cx: &mut TestAppContext) {
    // Arrange
    let (view, cx) = open_reader(cx);
    let root = PathBuf::from("notes");
    let files: Vec<PathBuf> = (0..300)
        .map(|index| root.join(format!("note-{index:03}.md")))
        .collect();

    // Act
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.show_folder(root, files, window, cx));
    });
    render(cx);

    // Assert
    let (height, max_scroll) =
        cx.update(|_, cx| viewport(view.read(cx).folder.tree().read(cx).scroll_handle()));
    assert!(
        height > px(0.) && height < px(WINDOW_HEIGHT),
        "tree height {height:?}"
    );
    assert!(
        max_scroll > px(0.),
        "300 files must not fit without scrolling"
    );
}

#[gpui_kit::test]
fn folder_search_lists_results_in_a_scrollable_list(cx: &mut TestAppContext) {
    // Arrange: real files, because the view searches through the OS file system.
    let dir = tempfile::tempdir().expect("temp dir");
    let files: Vec<PathBuf> = (0..60)
        .map(|index| {
            let path = dir.path().join(format!("note-{index:02}.md"));
            std::fs::write(&path, "# Title\n\nGPUI line one\n\ngpui line two\n").expect("write");
            path
        })
        .collect();
    let (view, cx) = open_reader(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.show_folder(dir.path().to_path_buf(), files, window, cx);
        });
    });

    // Act: type a query, then let the debounce timer and the search finish.
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.focus_folder_search(&FindInFolder, window, cx)
        });
    });
    render(cx);
    cx.simulate_input("gpui");
    cx.executor().advance_clock(Duration::from_millis(500));
    render(cx);

    // Assert: 60 files x (1 header + 2 lines) rows, bounded and scrollable.
    let (height, max_scroll) = cx.update(|_, cx| viewport(view.read(cx).folder.results_scroll()));
    let status = cx.update(|_, cx| view.read(cx).status.clone());
    assert!(
        height > px(0.) && height < px(WINDOW_HEIGHT),
        "results height {height:?}, status: {status}"
    );
    assert!(
        max_scroll > px(0.),
        "180 rows must not fit without scrolling"
    );
}

/// Run `picked_path` on `answer` inside the reader's window.
async fn await_dialog(
    answer: anyhow::Result<Option<PathBuf>>,
    cx: &mut TestAppContext,
) -> (Option<PathBuf>, SharedString) {
    let (view, cx) = open_reader(cx);
    let task = view.update_in(cx, |_, window, cx| {
        cx.spawn_in(window, async move |this, cx| {
            // The dialog answers at once; `Infallible` means it cannot be dropped.
            let dialog = async move { Ok::<_, Infallible>(answer) };
            picked_path(dialog, &this, cx).await
        })
    });
    let picked = task.await;
    let status = cx.update(|_, cx| view.read(cx).status.clone());
    (picked, status)
}

#[gpui_kit::test]
async fn a_failed_file_dialog_is_reported(cx: &mut TestAppContext) {
    // Arrange + Act
    let (picked, status) = await_dialog(Err(anyhow::anyhow!("access denied")), cx).await;

    // Assert
    assert_eq!(picked, None);
    assert!(status.contains("access denied"), "status: {status}");
}

#[gpui_kit::test]
async fn a_cancelled_file_dialog_is_silent(cx: &mut TestAppContext) {
    // Arrange + Act
    let (picked, status) = await_dialog(Ok(None), cx).await;

    // Assert
    assert_eq!(picked, None);
    assert!(!status.contains("dialog"), "status: {status}");
}

#[gpui_kit::test]
async fn a_picked_path_is_returned(cx: &mut TestAppContext) {
    // Arrange
    let path = PathBuf::from("notes/readme.md");

    // Act
    let (picked, _) = await_dialog(Ok(Some(path.clone())), cx).await;

    // Assert
    assert_eq!(picked, Some(path));
}

#[gpui_kit::test]
fn export_to_word_button_writes_the_open_document(cx: &mut TestAppContext) {
    // Arrange
    let dir = tempfile::tempdir().expect("temp dir");
    let source = dir.path().join("notes.md");
    let (view, cx) = open_reader(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.show_document(source, "# Title\n\nBody".into(), None, window, cx);
        });
    });
    render(cx);
    let destination = dir.path().join("notes.docx");

    // Act: click the title bar button and answer the save dialog.
    cx.update(|window, cx| window.click("title-export-document", cx));
    cx.run_until_parked();
    cx.simulate_new_path_selection(|_| Some(destination.clone()));
    cx.run_until_parked();

    // Assert: a .docx is a zip archive, which starts with "PK".
    let written = std::fs::read(&destination).expect("export wrote the document");
    assert!(written.starts_with(b"PK"));
}

#[gpui_kit::test]
fn export_folder_button_writes_every_file(cx: &mut TestAppContext) {
    // Arrange
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("notes");
    let files = [root.join("a.md"), root.join("guide").join("b.md")];
    for file in &files {
        std::fs::create_dir_all(file.parent().expect("file has a parent")).expect("mkdir");
        std::fs::write(file, "# Title\n\nBody").expect("write");
    }
    let (view, cx) = open_reader(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.show_folder(root, files.to_vec(), window, cx)
        });
    });
    render(cx);
    let output = dir.path().join("out");

    // Act: click the title bar button and answer the folder dialog.
    cx.update(|window, cx| window.click("title-export-folder", cx));
    cx.run_until_parked();
    cx.simulate_path_prompt_response(|_| Some(vec![output.clone()]));
    cx.run_until_parked();

    // Assert: the folder structure is mirrored with .docx files.
    assert!(output.join("a.docx").is_file());
    assert!(output.join("guide").join("b.docx").is_file());
}

#[gpui_kit::test]
fn open_folder_button_lists_nested_markdown_files(cx: &mut TestAppContext) {
    // Arrange: Markdown files in sub-folders, plus files that must be skipped.
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    for (path, text) in [
        ("readme.md", "# Readme"),
        ("docs/guide/intro.MD", "# Intro"),
        ("docs/notes.txt", "not markdown"),
        (".gitignore", "build/\n"),
        ("build/generated.md", "# Ignored"),
    ] {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().expect("file has a parent")).expect("mkdir");
        std::fs::write(path, text).expect("write");
    }
    let (view, cx) = open_reader(cx);
    render(cx);

    // Act: click the title bar button and answer the folder dialog.
    cx.update(|window, cx| window.click("title-open-folder", cx));
    cx.run_until_parked();
    cx.simulate_path_prompt_response(|_| Some(vec![root.to_path_buf()]));
    cx.run_until_parked();

    // Assert
    let files = cx.update(|_, cx| view.read(cx).folder.files().to_vec());
    assert_eq!(
        files,
        vec![root.join("docs/guide/intro.MD"), root.join("readme.md")]
    );
}
