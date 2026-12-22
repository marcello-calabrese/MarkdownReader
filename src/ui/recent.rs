//! Recently opened documents and folders: title bar menu and welcome screen.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Window, div};

use super::reader::ReaderView;

/// How many documents and how many folders the welcome screen lists; the
/// title bar menu shows all of them.
const WELCOME_ITEMS: usize = 4;

/// A short label that still tells apart files of the same name, for example
/// `readme.md (docs)`.
fn recent_label(path: &Path) -> String {
    let name = |path: &Path| {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
    };
    match (name(path), path.parent().and_then(name)) {
        (Some(file), Some(parent)) => format!("{file} ({parent})"),
        (Some(file), None) => file,
        // A drive such as `C:\` has no file name.
        (None, _) => path.display().to_string(),
    }
}

impl ReaderView {
    /// Open a recent document or folder, or forget it if it no longer exists.
    pub(super) fn open_recent(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if path.exists() {
            self.open_path(path, window, cx);
        } else {
            self.session.forget(&path);
            self.report_error(format!("Cannot find {}", path.display()), window, cx);
        }
    }

    /// The title bar's "Recent" menu, or `None` while there is nothing to list.
    pub(super) fn render_recent_menu(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let folders = self.session.recent_folders().to_vec();
        let documents = self.session.recent_documents().to_vec();
        if folders.is_empty() && documents.is_empty() {
            return None;
        }
        // Rust note: the menu outlives this function, so it owns copies of the
        // lists and a weak handle, which does not keep a closed view alive.
        let view = cx.weak_entity();
        let menu = Button::new("title-recent")
            .label("Recent")
            .ghost()
            .small()
            .tooltip("Recent folders and files")
            .dropdown_menu(move |menu, _, _| {
                let item = |path: &PathBuf, icon: IconName| {
                    let view = view.clone();
                    let path = path.clone();
                    PopupMenuItem::new(recent_label(&path)).icon(icon).on_click(
                        move |_, window, cx| {
                            // `update` only fails when the view is already gone.
                            view.update(cx, |this, cx| this.open_recent(path.clone(), window, cx))
                                .ok();
                        },
                    )
                };
                let menu = folders
                    .iter()
                    .fold(menu, |menu, path| menu.item(item(path, IconName::Folder)));
                let menu = if documents.is_empty() {
                    menu
                } else {
                    menu.separator()
                };
                documents
                    .iter()
                    .fold(menu, |menu, path| menu.item(item(path, IconName::FileText)))
            });
        Some(menu.into_any_element())
    }

    /// The welcome screen's recent items, or `None` while there are none.
    pub(super) fn render_welcome_recent(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let documents = self.session.recent_documents();
        let folders = self.session.recent_folders();
        if folders.is_empty() && documents.is_empty() {
            return None;
        }
        let column = |title: &'static str, id: &'static str, icon: IconName, paths: &[PathBuf]| {
            let buttons = paths
                .iter()
                .take(WELCOME_ITEMS)
                .enumerate()
                .map(|(index, path)| {
                    let target = path.clone();
                    Button::new((id, index))
                        .icon(icon.clone())
                        .label(recent_label(path))
                        .ghost()
                        .small()
                        .tooltip(path.display().to_string())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_recent(target.clone(), window, cx);
                        }))
                });
            v_flex()
                .items_start()
                .gap_1()
                .child(
                    div()
                        .px_2()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(title),
                )
                .children(buttons)
        };
        let recent = h_flex()
            .items_start()
            .gap_6()
            .when(!documents.is_empty(), |row| {
                row.child(column(
                    "Recent files",
                    "recent-document",
                    IconName::FileText,
                    documents,
                ))
            })
            .when(!folders.is_empty(), |row| {
                row.child(column(
                    "Recent folders",
                    "recent-folder",
                    IconName::Folder,
                    folders,
                ))
            });
        Some(recent.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_name_the_parent_folder() {
        // Arrange
        let nested = Path::new("notes").join("docs").join("readme.md");

        // Act + Assert
        assert_eq!(recent_label(&nested), "readme.md (docs)");
        assert_eq!(recent_label(Path::new("readme.md")), "readme.md");
    }
}
