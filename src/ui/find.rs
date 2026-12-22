//! Keyword search inside the open document.
//!
//! Matches are searched in the *rendered* text (what the reader sees, e.g.
//! `**bold**` reads as `bold`) and painted by the viewer as background
//! highlights, so they never shift the layout.

use std::ops::Range;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::text::{RangeHighlight, RenderedText};
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Sizable, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Entity, SharedString, Window, div, px};
use markdown_reader::search::SearchQuery;

use super::reader::{ReaderView, RevealRequest};
use super::{FindInDocument, FindNext, FindPrevious};

/// State of the find bar.
pub(super) struct FindState {
    pub(super) input: Entity<InputState>,
    visible: bool,
    /// The input text the current `query` was compiled from.
    query_text: SharedString,
    query: Option<SearchQuery>,
    /// Match ranges in the rendered text, in document order.
    matches: Vec<Range<usize>>,
    /// Index of the focused match in `matches`.
    current: usize,
    /// The rendered text `matches` were computed from.
    searched: Option<RenderedText>,
    /// Source range to focus once the document's layout is ready.
    pending_reveal: Option<Range<usize>>,
}

impl FindState {
    /// Create a hidden find bar.
    pub(super) fn new(window: &mut Window, cx: &mut Context<ReaderView>) -> Self {
        Self {
            input: cx.new(|cx| InputState::new(window, cx).placeholder("Find in document")),
            visible: false,
            query_text: SharedString::default(),
            query: None,
            matches: Vec::new(),
            current: 0,
            searched: None,
            pending_reveal: None,
        }
    }

    /// Whether the find bar is shown.
    pub(super) fn is_visible(&self) -> bool {
        self.visible
    }

    /// Text for the match counter, e.g. `"3 of 17"`.
    fn counter_label(&self) -> SharedString {
        match (&self.query, self.matches.len()) {
            (None, _) => SharedString::default(),
            (Some(_), 0) => "No results".into(),
            (Some(_), total) => format!("{} of {total}", self.current + 1).into(),
        }
    }
}

impl ReaderView {
    /// Handle [`FindInDocument`]: show and focus the find bar.
    pub(super) fn show_find_bar(
        &mut self,
        _: &FindInDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.find.visible = true;
        self.find
            .input
            .update(cx, |input, cx| input.focus(window, cx));
        self.research(cx);
    }

    /// Hide the find bar and remove its highlights.
    fn close_find_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.visible = false;
        self.research(cx);
        window.focus(&self.focus_handle, cx);
    }

    /// Handle [`FindNext`].
    pub(super) fn find_next(&mut self, _: &FindNext, _: &mut Window, cx: &mut Context<Self>) {
        self.step_match(true, cx);
    }

    /// Handle [`FindPrevious`].
    pub(super) fn find_previous(
        &mut self,
        _: &FindPrevious,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_match(false, cx);
    }

    /// React to typing and Enter / Shift+Enter in the find input.
    pub(super) fn on_find_input_event(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => self.on_find_query_changed(cx),
            InputEvent::PressEnter { shift, .. } => self.step_match(!shift, cx),
            InputEvent::Focus | InputEvent::Blur => {}
        }
    }

    /// Re-search when the viewer finished laying out new content.
    pub(super) fn on_viewer_changed(&mut self, cx: &mut Context<Self>) {
        let rendered = self.viewer.read(cx).rendered_text();
        // Snapshots compare by (view, parse revision), so this is O(1) and
        // ignores the notifications our own highlight updates cause.
        if self.find.searched.as_ref() != Some(&rendered) {
            self.search_rendered(rendered, cx);
        }
    }

    /// Prepare find state for a newly shown document.
    pub(super) fn on_document_shown(
        &mut self,
        reveal: Option<RevealRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.find.current = 0;
        if let Some(reveal) = reveal {
            self.find.visible = true;
            self.find.pending_reveal = Some(reveal.source_range);
            self.find
                .input
                .update(cx, |input, cx| input.set_value(reveal.query, window, cx));
            self.update_find_query(cx);
        }
        // Small documents are parsed synchronously and are ready now; large
        // ones are searched by `on_viewer_changed` when their parse lands.
        self.research(cx);
    }

    /// Search again after the find input changed.
    fn on_find_query_changed(&mut self, cx: &mut Context<Self>) {
        if self.update_find_query(cx) {
            self.research(cx);
        }
    }

    /// Recompile the query if the input text changed.
    ///
    /// # Returns
    ///
    /// `true` if the query changed
    fn update_find_query(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.find.input.read(cx).value();
        if text == self.find.query_text {
            return false;
        }
        self.find.query = match SearchQuery::parse(&text) {
            Ok(query) => query,
            Err(error) => {
                tracing::error!(%error, "invalid find query");
                None
            }
        };
        self.find.query_text = text;
        self.find.current = 0;
        true
    }

    /// Search the viewer's current rendered text again.
    fn research(&mut self, cx: &mut Context<Self>) {
        let rendered = self.viewer.read(cx).rendered_text();
        self.search_rendered(rendered, cx);
    }

    /// Find all matches in `rendered` and paint them.
    fn search_rendered(&mut self, rendered: RenderedText, cx: &mut Context<Self>) {
        let Some(document) = &self.document else {
            return;
        };
        // Until the new document's parse lands, the viewer still shows the
        // previous one; wait for `on_viewer_changed` instead.
        if rendered.source() != &*document.source {
            return;
        }
        self.find.matches = match (&self.find.query, self.find.visible) {
            (Some(query), true) => query.find_ranges(rendered.as_str()).collect(),
            _ => Vec::new(),
        };
        if let Some(source_range) = self.find.pending_reveal.take()
            && let Some(target) = rendered.range_for_source(source_range)
        {
            // Focus the first match at or after the requested position.
            self.find.current = self
                .find
                .matches
                .partition_point(|found| found.end <= target.start);
        }
        self.find.current = self
            .find
            .current
            .min(self.find.matches.len().saturating_sub(1));
        self.find.searched = Some(rendered);
        self.apply_find_highlights(true, cx);
    }

    /// Move the focused match forward or backward, wrapping around.
    fn step_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        let total = self.find.matches.len();
        if total == 0 {
            return;
        }
        self.find.current = if forward {
            (self.find.current + 1) % total
        } else {
            (self.find.current + total - 1) % total
        };
        self.apply_find_highlights(true, cx);
    }

    /// Paint all matches, the focused one more strongly, and optionally
    /// scroll the focused match into view.
    pub(super) fn apply_find_highlights(&mut self, reveal: bool, cx: &mut Context<Self>) {
        let theme = cx.theme();
        let match_color = theme.yellow.opacity(0.35);
        let current_color = theme.warning.opacity(0.75);
        let current = self.find.current;
        let highlights: Vec<RangeHighlight> = self
            .find
            .matches
            .iter()
            .enumerate()
            .map(|(index, range)| {
                let color = if index == current {
                    current_color
                } else {
                    match_color
                };
                RangeHighlight::new(range.clone(), color)
            })
            .collect();
        let focused = self.find.matches.get(current).cloned().filter(|_| reveal);

        self.viewer.update(cx, |viewer, cx| {
            if let Err(error) = viewer.set_range_highlights(highlights, cx) {
                tracing::warn!(%error, "cannot highlight matches");
            }
            if let Some(range) = focused
                && let Err(error) = viewer.reveal_range(range, cx)
            {
                tracing::warn!(%error, "cannot scroll to match");
            }
        });
        cx.notify();
    }

    /// Draw the find bar.
    pub(super) fn render_find_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let has_matches = !self.find.matches.is_empty();
        h_flex()
            .id("find-bar")
            .key_context("FindBar")
            // Escape bubbles up from the input when it has nothing else to close.
            .on_action(cx.listener(|this, _: &Escape, window, cx| this.close_find_bar(window, cx)))
            .gap_1()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                div().w(px(320.)).child(
                    Input::new(&self.find.input)
                        .prefix(IconName::Search)
                        .cleanable(true)
                        .small(),
                ),
            )
            .child(
                div()
                    .min_w(px(84.))
                    .px_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(self.find.counter_label()),
            )
            .child(
                Button::new("find-previous")
                    .icon(IconName::ChevronUp)
                    .ghost()
                    .small()
                    .disabled(!has_matches)
                    .tooltip("Previous match (Shift+Enter)")
                    .on_click(cx.listener(|this, _, _, cx| this.step_match(false, cx))),
            )
            .child(
                Button::new("find-next")
                    .icon(IconName::ChevronDown)
                    .ghost()
                    .small()
                    .disabled(!has_matches)
                    .tooltip("Next match (Enter)")
                    .on_click(cx.listener(|this, _, _, cx| this.step_match(true, cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("find-close")
                    .icon(IconName::Close)
                    .ghost()
                    .small()
                    .tooltip("Close (Esc)")
                    .on_click(cx.listener(|this, _, window, cx| this.close_find_bar(window, cx))),
            )
    }
}
