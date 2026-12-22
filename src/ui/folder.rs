//! The sidebar: folder tree and folder-wide keyword search.

use std::collections::BTreeMap;
use std::iter;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::tree::{TreeItem, TreeState, tree};
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Entity, FontWeight, HighlightStyle, PathPromptOptions, ScrollStrategy,
    SharedString, StyledText, Task, UniformListScrollHandle, Window, div, px, uniform_list,
};
use markdown_reader::fs::{FileSystem, OsFileSystem};
use markdown_reader::search::{FileHits, SearchQuery, search_files};

use super::jobs::BackgroundJob;
use super::reader::{ReaderView, RevealRequest, first_path, picked_path};
use super::{FindInFolder, OpenFolder};

/// Pause after the last keystroke before a folder search starts. Shorter
/// than the progress interval, so progress only appears for slow searches.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(100);
/// Height of one row in the results list (uniform rows allow virtualization).
const RESULT_ROW_HEIGHT: f32 = 28.;
/// Tree item ids of files are `f:<index into FolderState::files>`.
const FILE_ID_PREFIX: &str = "f:";
/// Folders with at most this many files open with every directory expanded,
/// so their files are visible at once; larger trees start collapsed.
const EXPAND_ALL_MAX_FILES: usize = 200;

/// One row of the flattened, virtualized results list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultRow {
    /// A file header: index into the results.
    File(usize),
    /// A matching line of a file: indices into the results and its lines.
    Line { file: usize, line: usize },
}

/// State of the sidebar.
pub(super) struct FolderState {
    root: Option<PathBuf>,
    /// Markdown files below `root`, sorted. `Arc<[T]>` is a shared,
    /// immutable array that background searches can hold without copying.
    files: Arc<[PathBuf]>,
    tree: Entity<TreeState>,
    /// Tree selection last acted upon, to tell real selection changes from
    /// other tree notifications (hover, expand, scroll).
    last_tree_selection: Option<usize>,
    pub(super) search_input: Entity<InputState>,
    /// Whether the search box holds keywords (results replace the tree).
    query_active: bool,
    results: Vec<FileHits>,
    rows: Vec<ResultRow>,
    selected_row: Option<usize>,
    results_scroll: UniformListScrollHandle,
    search_job: Option<BackgroundJob>,
    search_task: Task<()>,
    loading: Task<()>,
}

impl FolderState {
    /// Create an empty sidebar.
    pub(super) fn new(window: &mut Window, cx: &mut Context<ReaderView>) -> Self {
        Self {
            root: None,
            files: Arc::from([]),
            tree: cx.new(|cx| TreeState::new(cx)),
            last_tree_selection: None,
            search_input: cx.new(|cx| InputState::new(window, cx).placeholder("Search folder")),
            query_active: false,
            results: Vec::new(),
            rows: Vec::new(),
            selected_row: None,
            results_scroll: UniformListScrollHandle::new(),
            search_job: None,
            search_task: Task::ready(()),
            loading: Task::ready(()),
        }
    }

    /// The folder tree's state.
    pub(super) fn tree(&self) -> &Entity<TreeState> {
        &self.tree
    }

    /// The open folder, if any.
    pub(super) fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// The Markdown files of the open folder.
    pub(super) fn files(&self) -> &Arc<[PathBuf]> {
        &self.files
    }

    /// Scroll state of the results list (for UI tests).
    #[cfg(test)]
    pub(super) fn results_scroll(&self) -> &UniformListScrollHandle {
        &self.results_scroll
    }

    /// Replace the results (an empty `results` clears the list).
    fn set_results(&mut self, results: Vec<FileHits>) {
        let total_rows =
            results.len() + results.iter().map(|hits| hits.lines().len()).sum::<usize>();
        let mut rows = Vec::with_capacity(total_rows);
        rows.extend(results.iter().enumerate().flat_map(|(file, hits)| {
            iter::once(ResultRow::File(file))
                .chain((0..hits.lines().len()).map(move |line| ResultRow::Line { file, line }))
        }));
        self.rows = rows;
        self.results = results;
        self.selected_row = None;
    }
}

/// Build the sidebar tree for `files` below `root`: folders first, then
/// files, each sorted case-insensitively.
///
/// # Arguments
///
/// * `root` - The opened folder
/// * `files` - Markdown files below `root`
/// * `expanded` - Whether directories start expanded
///
/// # Returns
///
/// Top-level tree items; file ids encode their index in `files`
fn build_tree(root: &Path, files: &[PathBuf], expanded: bool) -> Vec<TreeItem> {
    /// A directory while the tree is assembled.
    #[derive(Default)]
    struct DirNode {
        /// Sub-directories keyed by lower-cased name: (display name, node).
        dirs: BTreeMap<String, (String, DirNode)>,
        /// Files as (display name, index into `files`).
        files: Vec<(String, usize)>,
    }

    fn into_items(node: DirNode, parent_id: &str, expanded: bool) -> Vec<TreeItem> {
        let mut files = node.files;
        files.sort_by_cached_key(|(name, _)| name.to_lowercase());
        let dirs = node.dirs.into_values().map(|(name, child)| {
            let id = format!("{parent_id}/{name}");
            let children = into_items(child, &id, expanded);
            TreeItem::new(id, name)
                .expanded(expanded)
                .children(children)
        });
        let files = files
            .into_iter()
            .map(|(name, index)| TreeItem::new(format!("{FILE_ID_PREFIX}{index}"), name));
        dirs.chain(files).collect()
    }

    let mut top = DirNode::default();
    for (index, file) in files.iter().enumerate() {
        let relative = file.strip_prefix(root).unwrap_or(file);
        let names: Vec<String> = relative
            .iter()
            .map(|name| name.to_string_lossy().into_owned())
            .collect();
        let Some((file_name, dir_names)) = names.split_last() else {
            continue;
        };
        let node = dir_names.iter().fold(&mut top, |node, name| {
            &mut node
                .dirs
                .entry(name.to_lowercase())
                .or_insert_with(|| (name.clone(), DirNode::default()))
                .1
        });
        node.files.push((file_name.clone(), index));
    }
    into_items(top, "d:", expanded)
}

/// The index into the folder's files encoded in a tree item id.
fn file_index(id: &str) -> Option<usize> {
    id.strip_prefix(FILE_ID_PREFIX)?.parse().ok()
}

impl ReaderView {
    /// Handle [`OpenFolder`]: let the user pick a folder.
    pub(super) fn open_folder(
        &mut self,
        _: &OpenFolder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = picked_path(picked, &this, cx).await.and_then(first_path) else {
                return;
            };
            this.update_in(cx, |this, window, cx| this.open_folder_at(path, window, cx))
                .ok();
        })
        .detach();
    }

    /// Scan `root` for Markdown files in the background and show them.
    pub(super) fn open_folder_at(
        &mut self,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_status(format!("Scanning {}...", root.display()), cx);
        self.folder.loading = cx.spawn_in(window, async move |this, cx| {
            let scan_root = root.clone();
            let files = cx
                .background_spawn(async move {
                    OsFileSystem
                        .markdown_files(&scan_root)
                        .with_context(|| format!("Cannot open folder {}", scan_root.display()))
                })
                .await;
            this.update_in(cx, |this, window, cx| match files {
                Ok(files) => this.show_folder(root, files, window, cx),
                Err(error) => this.report_error(format!("{error:#}"), window, cx),
            })
            .ok();
        });
    }

    pub(super) fn show_folder(
        &mut self,
        root: PathBuf,
        files: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = build_tree(&root, &files, files.len() <= EXPAND_ALL_MAX_FILES);
        self.folder
            .tree
            .update(cx, |tree, cx| tree.set_items(items, cx));
        self.folder.last_tree_selection = None;
        self.set_status(
            format!("{} Markdown files in {}", files.len(), root.display()),
            cx,
        );
        self.folder.files = files.into();
        self.session.remember_folder(&root);
        self.folder.root = Some(root);
        // Re-run an active search against the new folder.
        self.schedule_folder_search(window, cx);
    }

    /// Open the file selected in the tree (by mouse or keyboard).
    pub(super) fn on_tree_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selection = self
            .folder
            .tree
            .read(cx)
            .selected_item()
            .and_then(|item| file_index(&item.id));
        if selection.is_none() || selection == self.folder.last_tree_selection {
            return;
        }
        self.folder.last_tree_selection = selection;
        if let Some(path) = selection
            .and_then(|index| self.folder.files.get(index))
            .cloned()
        {
            self.open_document(path, None, window, cx);
        }
    }

    /// Handle [`FindInFolder`]: focus the folder search box.
    pub(super) fn focus_folder_search(
        &mut self,
        _: &FindInFolder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.folder
            .search_input
            .update(cx, |input, cx| input.focus(window, cx));
    }

    /// React to typing (search) and Enter (open the first result).
    pub(super) fn on_folder_input_event(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => self.schedule_folder_search(window, cx),
            InputEvent::PressEnter { .. } => self.open_result(0, window, cx),
            InputEvent::Focus | InputEvent::Blur => {}
        }
    }

    /// Start a debounced folder search for the current keywords, cancelling
    /// any search still running.
    fn schedule_folder_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Dropping the previous job cancels it (see `BackgroundJob`).
        self.folder.search_job = None;
        self.folder.search_task = Task::ready(());
        let text = self.folder.search_input.read(cx).value();
        let query = match SearchQuery::parse(&text) {
            Ok(Some(query)) => query,
            Ok(None) => {
                self.folder.query_active = false;
                self.folder.set_results(Vec::new());
                cx.notify();
                return;
            }
            Err(error) => {
                self.report_error(format!("Invalid search: {error}"), window, cx);
                return;
            }
        };
        self.folder.query_active = true;
        let files = Arc::clone(&self.folder.files);
        let (job, progress) = self.start_job("Searching", files.len(), cx);
        self.folder.search_job = Some(job);
        self.folder.search_task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let started = Instant::now();
            let results = cx
                .background_spawn(
                    async move { search_files(&OsFileSystem, &files, &query, &progress) },
                )
                .await;
            this.update(cx, |this, cx| {
                this.show_folder_results(results, started.elapsed(), cx)
            })
            .ok();
        });
        cx.notify();
    }

    fn show_folder_results(
        &mut self,
        results: Vec<FileHits>,
        elapsed: Duration,
        cx: &mut Context<Self>,
    ) {
        self.folder.search_job = None;
        let matches: usize = results.iter().map(FileHits::match_count).sum();
        let message = format!(
            "{matches} matches in {} of {} files ({} ms)",
            results.len(),
            self.folder.files.len(),
            elapsed.as_millis()
        );
        self.folder.set_results(results);
        self.folder
            .results_scroll
            .scroll_to_item(0, ScrollStrategy::Top);
        self.set_status(message, cx);
    }

    /// Open the file of result row `row` and jump to its match.
    fn open_result(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&result) = self.folder.rows.get(row) else {
            return;
        };
        let (file, line) = match result {
            ResultRow::File(file) => (file, 0),
            ResultRow::Line { file, line } => (file, line),
        };
        let hits = &self.folder.results[file];
        let Some(hit) = hits.lines().get(line) else {
            return;
        };
        let reveal = RevealRequest {
            query: self.folder.search_input.read(cx).value(),
            source_range: hit.source_range(),
        };
        let path = hits.path().to_path_buf();
        self.folder.selected_row = Some(row);
        self.open_document(path, Some(reveal), window, cx);
    }

    /// Draw the sidebar.
    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title: SharedString = self
            .folder
            .root
            .as_deref()
            .and_then(Path::file_name)
            .map_or_else(
                || "No folder open".into(),
                |name| name.to_string_lossy().into_owned().into(),
            );

        let body: AnyElement = if self.folder.root.is_none() {
            self.render_sidebar_hint(cx).into_any_element()
        } else if self.folder.query_active {
            self.render_results(cx).into_any_element()
        } else {
            tree(&self.folder.tree, |index, entry, _, _, cx| {
                let icon = match (entry.is_folder(), entry.is_expanded()) {
                    (true, true) => IconName::FolderOpen,
                    (true, false) => IconName::Folder,
                    (false, _) => IconName::FileText,
                };
                ListItem::new(index)
                    // Rust note: `as f32` converts the integer depth for pixel math.
                    .pl(px(8. + 14. * entry.depth() as f32))
                    .child(
                        h_flex()
                            .gap_2()
                            .overflow_hidden()
                            .child(
                                Icon::new(icon)
                                    .small()
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(div().truncate().child(entry.item().label.clone())),
                    )
            })
            .into_any_element()
        };

        let theme = cx.theme();
        v_flex()
            .size_full()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .child(
                h_flex()
                    .px_3()
                    .pt_3()
                    .pb_2()
                    .gap_2()
                    .justify_between()
                    .child(div().font_semibold().truncate().child(title))
                    .child(
                        Button::new("sidebar-open-folder")
                            .icon(IconName::FolderOpen)
                            .ghost()
                            .small()
                            .tooltip("Open folder (Ctrl+Shift+O)")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_folder(&OpenFolder, window, cx);
                            })),
                    ),
            )
            .child(
                div().px_3().pb_2().child(
                    Input::new(&self.folder.search_input)
                        .prefix(IconName::Search)
                        .cleanable(true)
                        .small(),
                ),
            )
            .child(div().flex_1().min_h_0().child(body))
    }

    /// Hint shown before any folder is open.
    fn render_sidebar_hint(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .p_4()
            .gap_3()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child("Open a folder to browse its Markdown files and search them all at once.")
            .child(
                Button::new("sidebar-hint-open-folder")
                    .label("Open folder")
                    .icon(IconName::FolderOpen)
                    .small()
                    .on_click(
                        cx.listener(|this, _, window, cx| {
                            this.open_folder(&OpenFolder, window, cx)
                        }),
                    ),
            )
    }

    /// The virtualized list of folder search results.
    fn render_results(&self, cx: &mut Context<Self>) -> impl IntoElement {
        if self.folder.rows.is_empty() {
            let message = if self.folder.search_job.is_some() {
                "Searching..."
            } else {
                "No files contain all keywords."
            };
            return div()
                .p_4()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(message)
                .into_any_element();
        }
        let list = uniform_list(
            "folder-results",
            self.folder.rows.len(),
            cx.processor(|this, visible: Range<usize>, _, cx| {
                visible
                    .map(|row| this.render_result_row(row, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .size_full()
        .track_scroll(&self.folder.results_scroll);
        div()
            .size_full()
            .child(list)
            .vertical_scrollbar(&self.folder.results_scroll)
            .into_any_element()
    }

    /// Draw one result row: a file header or a matching line.
    fn render_result_row(&self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let selected = self.folder.selected_row == Some(row);
        let base = div()
            .id(row)
            .h(px(RESULT_ROW_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .text_sm()
            .overflow_hidden()
            .cursor_pointer()
            .when(selected, |row| row.bg(theme.list_active))
            .hover(|style| style.bg(theme.list_hover))
            .on_click(cx.listener(move |this, _, window, cx| this.open_result(row, window, cx)));

        match self.folder.rows[row] {
            ResultRow::File(file) => {
                let hits = &self.folder.results[file];
                let label = self
                    .folder
                    .root
                    .as_deref()
                    .and_then(|root| hits.path().strip_prefix(root).ok())
                    .unwrap_or(hits.path())
                    .display()
                    .to_string();
                base.child(
                    Icon::new(IconName::FileText)
                        .small()
                        .text_color(theme.muted_foreground),
                )
                .child(div().flex_1().truncate().font_semibold().child(label))
                .child(
                    div()
                        .px_1p5()
                        .rounded_md()
                        .bg(theme.muted)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(hits.match_count().to_string()),
                )
                .into_any_element()
            }
            ResultRow::Line { file, line } => {
                let hit = &self.folder.results[file].lines()[line];
                let emphasis = HighlightStyle {
                    background_color: Some(theme.yellow.opacity(0.35)),
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..HighlightStyle::default()
                };
                let snippet = StyledText::new(SharedString::from(hit.snippet())).with_highlights(
                    hit.highlights()
                        .iter()
                        .map(|range| (range.clone(), emphasis)),
                );
                base.pl_8()
                    .child(
                        div()
                            .min_w(px(32.))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(hit.line_number().to_string()),
                    )
                    .child(div().flex_1().truncate().child(snippet))
                    .into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_ids_round_trip_and_folders_are_not_files() {
        // Arrange
        let id = format!("{FILE_ID_PREFIX}42");

        // Act + Assert
        assert_eq!(file_index(&id), Some(42));
        assert_eq!(file_index("d:/docs"), None);
        assert_eq!(file_index("f:not-a-number"), None);
    }

    #[test]
    fn tree_lists_folders_first_then_files_case_insensitively() {
        // Arrange
        let root = Path::new("notes");
        let files: Vec<PathBuf> = [
            "notes/b.md",
            "notes/Guide/intro.md",
            "notes/a.md",
            "notes/guide/Zeta.md",
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect();

        // Act
        let items = build_tree(root, &files, true);

        // Assert
        let labels: Vec<&str> = items.iter().map(|item| item.label.as_ref()).collect();
        assert_eq!(labels, vec!["Guide", "a.md", "b.md"]);
        let guide = &items[0];
        assert!(guide.is_folder() && guide.is_expanded());
        let children: Vec<&str> = guide
            .children
            .iter()
            .map(|item| item.label.as_ref())
            .collect();
        assert_eq!(children, vec!["intro.md", "Zeta.md"]);
        assert_eq!(file_index(&items[1].id), Some(2));
    }

    #[test]
    fn tree_of_no_files_is_empty() {
        // Arrange + Act
        let items = build_tree(Path::new("notes"), &[], true);

        // Assert
        assert!(items.is_empty());
    }

    #[test]
    fn tree_directories_can_start_collapsed() {
        // Arrange
        let files = [PathBuf::from("notes/guide/intro.md")];

        // Act
        let items = build_tree(Path::new("notes"), &files, false);

        // Assert
        assert!(!items[0].is_expanded());
    }
}
