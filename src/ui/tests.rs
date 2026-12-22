//! Headless UI integration tests: real views in an off-screen GPUI window.

use std::convert::Infallible;
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::base::Root;
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::*;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    Entity, ExternalPaths, FileDropEvent, Pixels, SharedString, TestAppContext,
    UniformListScrollHandle, VisualTestContext, point, px, size,
};
use markdown_reader::fs::OsFileSystem;
use markdown_reader::settings::{Settings, ThemeChoice};

use super::reader::picked_path;
use super::{FindInDocument, FindInFolder, ReaderView, ToggleTheme};

/// Height of the test window.
const WINDOW_HEIGHT: f32 = 700.;

/// Open a reader view in a 1000x700 test window, inside the same `Root`
/// (notifications, dialogs) that `gpui_kit::open_window` adds in the app.
fn open_reader(cx: &mut TestAppContext) -> (Entity<ReaderView>, &mut VisualTestContext) {
    open_reader_with_settings(None, cx)
}

/// Like [`open_reader`], remembering the session in `settings_path`.
fn open_reader_with_settings(
    settings_path: Option<PathBuf>,
    cx: &mut TestAppContext,
) -> (Entity<ReaderView>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::init(cx);
    });
    let mut reader = None;
    let (_root, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| ReaderView::new(None, settings_path, window, cx));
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

#[gpui_kit::test]
fn the_last_session_is_restored(cx: &mut TestAppContext) {
    // Arrange
    let dir = tempfile::tempdir().expect("temp dir");
    let folder = dir.path().join("notes");
    let document = folder.join("a.md");
    std::fs::create_dir_all(&folder).expect("mkdir");
    std::fs::write(&document, "# A").expect("write");
    let settings_path = dir.path().join("settings.json");
    Settings {
        theme: Some(ThemeChoice::Dark),
        last_folder: Some(folder.clone()),
        last_document: Some(document.clone()),
        ..Settings::default()
    }
    .save(&OsFileSystem, &settings_path)
    .expect("save settings");

    // Act
    let (view, cx) = open_reader_with_settings(Some(settings_path), cx);
    render(cx);

    // Assert
    cx.update(|_, cx| {
        let view = view.read(cx);
        assert_eq!(view.folder.root(), Some(folder.as_path()));
        assert_eq!(
            view.document.as_ref().map(|open| &open.path),
            Some(&document)
        );
        assert!(cx.theme().is_dark());
    });
}

#[gpui_kit::test]
fn a_deleted_folder_and_document_are_not_restored(cx: &mut TestAppContext) {
    // Arrange
    let dir = tempfile::tempdir().expect("temp dir");
    let settings_path = dir.path().join("settings.json");
    Settings {
        last_folder: Some(dir.path().join("gone")),
        last_document: Some(dir.path().join("gone.md")),
        ..Settings::default()
    }
    .save(&OsFileSystem, &settings_path)
    .expect("save settings");

    // Act
    let (view, cx) = open_reader_with_settings(Some(settings_path), cx);
    render(cx);

    // Assert: the welcome screen, without an error message.
    cx.update(|_, cx| {
        let view = view.read(cx);
        assert!(view.folder.root().is_none() && view.document.is_none());
        assert_eq!(view.status.to_string(), "Ready");
    });
}

#[gpui_kit::test]
fn folder_document_and_theme_are_remembered(cx: &mut TestAppContext) {
    // Arrange
    let dir = tempfile::tempdir().expect("temp dir");
    let settings_path = dir.path().join("settings.json");
    let document = dir.path().join("a.md");
    let (view, cx) = open_reader_with_settings(Some(settings_path.clone()), cx);

    // Act
    let is_dark = cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.show_folder(dir.path().to_path_buf(), Vec::new(), window, cx);
            view.show_document(document.clone(), "# A".into(), None, window, cx);
            view.toggle_theme(&ToggleTheme, window, cx);
            cx.theme().is_dark()
        })
    });

    // Assert
    let saved = Settings::load(&OsFileSystem, &settings_path).expect("load settings");
    let expected = Settings {
        theme: Some(if is_dark {
            ThemeChoice::Dark
        } else {
            ThemeChoice::Light
        }),
        last_folder: Some(dir.path().to_path_buf()),
        last_document: Some(document.clone()),
        recent_documents: vec![document],
        recent_folders: vec![dir.path().to_path_buf()],
        ..Settings::default()
    };
    assert_eq!(saved, expected);
}

#[gpui_kit::test]
fn a_recent_document_opens_from_the_welcome_screen(cx: &mut TestAppContext) {
    // Arrange
    let dir = tempfile::tempdir().expect("temp dir");
    let document = dir.path().join("a.md");
    std::fs::write(&document, "# A").expect("write");
    let settings_path = dir.path().join("settings.json");
    Settings {
        recent_documents: vec![document.clone()],
        ..Settings::default()
    }
    .save(&OsFileSystem, &settings_path)
    .expect("save settings");
    let (view, cx) = open_reader_with_settings(Some(settings_path), cx);
    render(cx);

    // Act
    cx.update(|window, cx| window.click(("recent-document", 0usize), cx));
    render(cx);

    // Assert
    let opened = cx.update(|_, cx| {
        let view = view.read(cx);
        view.document.as_ref().map(|open| open.path.clone())
    });
    assert_eq!(opened, Some(document));
}

#[gpui_kit::test]
fn a_missing_recent_document_is_reported_and_forgotten(cx: &mut TestAppContext) {
    // Arrange
    let dir = tempfile::tempdir().expect("temp dir");
    let missing = dir.path().join("gone.md");
    let settings_path = dir.path().join("settings.json");
    Settings {
        recent_documents: vec![missing.clone()],
        ..Settings::default()
    }
    .save(&OsFileSystem, &settings_path)
    .expect("save settings");
    let (view, cx) = open_reader_with_settings(Some(settings_path), cx);

    // Act
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.open_recent(missing, window, cx));
    });

    // Assert
    cx.update(|_, cx| {
        let view = view.read(cx);
        assert!(view.session.recent_documents().is_empty());
        assert!(view.status.contains("gone.md"), "status: {}", view.status);
    });
}

/// Drag `paths` from another application and drop them on the document pane.
fn drop_files(paths: impl IntoIterator<Item = PathBuf>, cx: &mut VisualTestContext) {
    let position = point(px(600.), px(400.));
    let paths = ExternalPaths(paths.into_iter().collect());
    render(cx);
    cx.simulate_event(FileDropEvent::Entered { position, paths });
    render(cx);
    cx.simulate_event(FileDropEvent::Submit { position });
    render(cx);
}

#[gpui_kit::test]
fn dropping_files_opens_the_first_markdown_file(cx: &mut TestAppContext) {
    // Arrange
    let dir = tempfile::tempdir().expect("temp dir");
    let image = dir.path().join("photo.png");
    let document = dir.path().join("a.md");
    std::fs::write(&document, "# A").expect("write");
    let (view, cx) = open_reader(cx);

    // Act
    drop_files([image, document.clone()], cx);

    // Assert
    let opened = cx.update(|_, cx| {
        let view = view.read(cx);
        view.document.as_ref().map(|open| open.path.clone())
    });
    assert_eq!(opened, Some(document));
}

#[gpui_kit::test]
fn dropping_a_folder_opens_it(cx: &mut TestAppContext) {
    // Arrange
    let dir = tempfile::tempdir().expect("temp dir");
    let (view, cx) = open_reader(cx);

    // Act
    drop_files([dir.path().to_path_buf()], cx);

    // Assert
    cx.update(|_, cx| assert_eq!(view.read(cx).folder.root(), Some(dir.path())));
}

#[gpui_kit::test]
fn dropping_an_unsupported_file_is_reported(cx: &mut TestAppContext) {
    // Arrange
    let (view, cx) = open_reader(cx);

    // Act
    drop_files([PathBuf::from("photo.png")], cx);

    // Assert
    cx.update(|_, cx| {
        let view = view.read(cx);
        assert!(view.document.is_none());
        assert!(view.status.contains("Markdown"), "status: {}", view.status);
    });
}

/// Press `key` together with Ctrl (Cmd on macOS).
fn press_shortcut(key: &str, cx: &mut VisualTestContext) {
    let modifier = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    cx.simulate_keystrokes(&format!("{modifier}-{key}"));
}

#[gpui_kit::test]
fn zoom_shortcuts_change_and_remember_the_text_size(cx: &mut TestAppContext) {
    // Arrange
    let dir = tempfile::tempdir().expect("temp dir");
    let settings_path = dir.path().join("settings.json");
    let (view, cx) = open_reader_with_settings(Some(settings_path.clone()), cx);
    render(cx);

    // Act: record the zoom after each shortcut.
    let percents = ["=", "=", "-", "0", "-"].map(|key| {
        press_shortcut(key, cx);
        cx.update(|_, cx| view.read(cx).session.zoom().percent())
    });

    // Assert
    assert_eq!(percents, [110, 120, 110, 100, 90]);
    let saved = Settings::load(&OsFileSystem, &settings_path).expect("load settings");
    assert_eq!(saved.zoom.percent(), 90);
}

#[gpui_kit::test]
fn zooming_enlarges_paragraphs_and_code_blocks(cx: &mut TestAppContext) {
    // Arrange
    let (view, cx) = open_reader(cx);
    let markdown = "A paragraph\n\n```\ncode\n```\n";
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.show_document(PathBuf::from("a.md"), markdown.into(), None, window, cx);
        });
    });
    let block_heights = |cx: &mut VisualTestContext| {
        render(cx);
        render(cx);
        cx.update(|_, cx| {
            let list = view.read(cx).viewer.read(cx).list_state().clone();
            [0, 1].map(|block| list.bounds_for_item(block).expect("laid out").size.height)
        })
    };
    let [paragraph, code] = block_heights(cx);

    // Act
    for _ in 0..5 {
        press_shortcut("=", cx);
    }

    // Assert
    let [zoomed_paragraph, zoomed_code] = block_heights(cx);
    assert!(
        zoomed_paragraph > paragraph,
        "{paragraph:?} -> {zoomed_paragraph:?}"
    );
    assert!(zoomed_code > code, "{code:?} -> {zoomed_code:?}");
}
