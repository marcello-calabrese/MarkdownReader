//! Drawing the window: title bar, sidebar, document pane and status bar.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::text::{TextView, TextViewStyle};
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, IconName, Sizable, StyledExt, TitleBar, h_flex, h_resizable,
    resizable_panel, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, ExternalPaths, Role, StyleRefinement, Window, div, px};

use super::reader::ReaderView;
use super::{ExportDocument, ExportFolder, FindInDocument, OpenFile, OpenFolder, ToggleTheme};

/// Widest line length for comfortable reading.
const READING_WIDTH: f32 = 880.;
/// Initial sidebar width.
const SIDEBAR_WIDTH: f32 = 280.;
/// Links the window to the hint shown while files are dragged over it.
const DROP_GROUP: &str = "reader-drop";

impl Render for ReaderView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .id("markdown-reader")
            .role(Role::Application)
            .key_context("MarkdownReader")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            // Rust note: `cx.listener` adapts a `&mut self` method into a
            // callback GPUI can store; it holds only a weak reference to the view.
            .on_action(cx.listener(Self::open_file))
            .on_action(cx.listener(Self::open_folder))
            .on_action(cx.listener(Self::show_find_bar))
            .on_action(cx.listener(Self::focus_folder_search))
            .on_action(cx.listener(Self::find_next))
            .on_action(cx.listener(Self::find_previous))
            .on_action(cx.listener(Self::export_document))
            .on_action(cx.listener(Self::export_folder))
            .on_action(cx.listener(Self::toggle_theme))
            .on_action(cx.listener(Self::zoom_in))
            .on_action(cx.listener(Self::zoom_out))
            .on_action(cx.listener(Self::reset_zoom))
            .group(DROP_GROUP)
            .on_drop(cx.listener(Self::open_dropped))
            .child(self.render_title_bar(cx))
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("reader-layout")
                        .child(
                            resizable_panel()
                                .size(px(SIDEBAR_WIDTH))
                                .size_range(px(200.)..px(560.))
                                .child(self.render_sidebar(cx)),
                        )
                        .child(resizable_panel().child(self.render_document_pane(cx))),
                ),
            )
            .child(self.render_status_bar(cx))
            .child(self.render_drop_hint(cx))
    }
}

impl ReaderView {
    /// Covers the window while files from another application are dragged over it.
    fn render_drop_hint(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .border_2()
            .border_color(theme.primary)
            .bg(theme.background.opacity(0.85))
            .text_xl()
            .font_semibold()
            .child("Drop a folder or Markdown file to open it")
            // Always part of the layout, but drawn only during such a drag.
            .invisible()
            .group_drag_over::<ExternalPaths>(DROP_GROUP, |style| style.visible())
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let theme_icon = if theme.is_dark() {
            IconName::Sun
        } else {
            IconName::Moon
        };
        TitleBar::new().child(
            h_flex()
                .w_full()
                .pr_2()
                .justify_between()
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Icon::new(IconName::BookOpen)
                                .small()
                                .text_color(theme.primary),
                        )
                        .child(div().text_sm().font_semibold().child("Markdown Reader")),
                )
                .child(
                    // The title bar is a window drag area: on Windows a click
                    // anywhere over it would move the window instead of
                    // reaching these buttons, unless this group blocks it.
                    h_flex()
                        .occlude()
                        .gap_1()
                        .child(
                            Button::new("title-open-file")
                                .icon(IconName::FileText)
                                .label("Open")
                                .ghost()
                                .small()
                                .tooltip("Open file (Ctrl+O)")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_file(&OpenFile, window, cx)
                                })),
                        )
                        .child(
                            Button::new("title-open-folder")
                                .icon(IconName::FolderOpen)
                                .label("Folder")
                                .ghost()
                                .small()
                                .tooltip("Open folder (Ctrl+Shift+O)")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_folder(&OpenFolder, window, cx)
                                })),
                        )
                        .children(self.render_recent_menu(cx))
                        .child(
                            Button::new("title-export-document")
                                .label("Export to Word")
                                .ghost()
                                .small()
                                .disabled(self.document.is_none())
                                .tooltip("Export this document to .docx (Ctrl+E)")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.export_document(&ExportDocument, window, cx);
                                })),
                        )
                        .child(
                            Button::new("title-export-folder")
                                .label("Export folder")
                                .ghost()
                                .small()
                                .disabled(self.folder.root().is_none())
                                .tooltip("Export every Markdown file in the folder (Ctrl+Shift+E)")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.export_folder(&ExportFolder, window, cx);
                                })),
                        )
                        .child(
                            Button::new("title-toggle-theme")
                                .icon(theme_icon)
                                .ghost()
                                .small()
                                .tooltip("Toggle light/dark theme (Ctrl+Shift+T)")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_theme(&ToggleTheme, window, cx)
                                })),
                        ),
                ),
        )
    }

    fn render_document_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(document) = &self.document else {
            return self.render_welcome(cx).into_any_element();
        };
        let theme = cx.theme();
        let file_name = document
            .path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        let zoom = self.session.zoom().factor();
        let text_size = theme.font_size * zoom;
        // Code blocks have their own fixed text size; everything else in the
        // document scales with the size inherited from the enclosing element.
        let code_block = StyleRefinement::default().text_size(theme.mono_font_size * zoom);
        let document_style = TextViewStyle::default().code_block(code_block);
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .px_6()
                    .py_3()
                    .gap_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        v_flex()
                            .flex_1()
                            .overflow_hidden()
                            .child(div().text_lg().font_semibold().truncate().child(file_name))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(document.path.display().to_string()),
                            ),
                    )
                    .child(
                        Button::new("document-find")
                            .icon(IconName::Search)
                            .ghost()
                            .small()
                            .tooltip("Find in document (Ctrl+F)")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show_find_bar(&FindInDocument, window, cx);
                            })),
                    ),
            )
            .when(self.find.is_visible(), |pane| {
                pane.child(self.render_find_bar(cx))
            })
            .child(
                h_flex().flex_1().min_h_0().w_full().justify_center().child(
                    div()
                        .h_full()
                        .w_full()
                        .max_w(px(READING_WIDTH))
                        .px_8()
                        .text_size(text_size)
                        // The element, not the state, decides scrolling: it
                        // copies its own flag into the state on every frame.
                        .child(
                            TextView::new(&self.viewer)
                                .style(document_style)
                                .scrollable(true)
                                .size_full(),
                        ),
                ),
            )
            .into_any_element()
    }

    fn render_welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let shortcut = |keys: &'static str, action: &'static str| {
            h_flex()
                .gap_3()
                .child(
                    div()
                        .w(px(120.))
                        .text_color(theme.muted_foreground)
                        .child(keys),
                )
                .child(action)
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_6()
            .child(
                Icon::new(IconName::BookOpen)
                    .size(px(56.))
                    .text_color(theme.primary),
            )
            .child(
                v_flex()
                    .items_center()
                    .gap_1()
                    .child(div().text_2xl().font_semibold().child("Markdown Reader"))
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child("Read, search and convert your Markdown notes."),
                    ),
            )
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        Button::new("welcome-open-file")
                            .primary()
                            .icon(IconName::FileText)
                            .label("Open file")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_file(&OpenFile, window, cx)
                            })),
                    )
                    .child(
                        Button::new("welcome-open-folder")
                            .icon(IconName::FolderOpen)
                            .label("Open folder")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_folder(&OpenFolder, window, cx)
                            })),
                    ),
            )
            .children(self.render_welcome_recent(cx))
            .child(
                v_flex()
                    .gap_1()
                    .text_sm()
                    .child(shortcut("Ctrl+F", "Find in document"))
                    .child(shortcut("Ctrl+Shift+F", "Search the folder"))
                    .child(shortcut("Ctrl+E", "Export to Word"))
                    .child(shortcut("Ctrl+Shift+E", "Export folder to Word")),
            )
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .h(px(26.))
            .px_3()
            .border_t_1()
            .border_color(theme.status_bar_border)
            .bg(theme.status_bar)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().truncate().child(self.status.clone()))
    }
}
