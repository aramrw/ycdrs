pub mod badges;
mod entry_card;

use std::sync::Arc;

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        scroll::ScrollableElement,
        v_flex,
    },
    div, px,
};
use rapidhash::{HashMapExt as _, HashSetExt as _};
use yomichan_rs::TermDictionaryEntry;

use crate::anki_cache::{SessionTermActivity, SharedAnkiTermCache, SharedSessionMinedTerms};
use crate::service::{LookupOutcome, SharedYomichan, StylesheetMap, parse_outcome_doms};
use crate::{FastHashMap, FastHashSet};

use badges::count_tag;
use entry_card::EntryCardView;
pub(crate) use entry_card::session_mined_accent_color;

/// Action mode requested when mining/saving a dictionary entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MineMode {
    Default,
    SaveDraft,
    AddDuplicateToAnki,
}

/// Events emitted by [`LookupResultsView`] to host views (such as `SearchView` or popup views).
#[derive(Clone, Debug)]
pub enum LookupResultsEvent {
    /// User clicked a cross-reference link inside a definition (e.g. `?query=...`).
    RecursiveLookup(String),
    /// User clicked an Anki export/save action for an entry.
    MineEntry {
        entry_idx: usize,
        entry: TermDictionaryEntry,
        sentence: Option<String>,
        mode: MineMode,
    },
    /// User clicked "View in Anki" / the "In Anki" button to browse notes in Anki.
    OpenInAnki { term: String },
}

struct HistoryEntry {
    outcome: LookupOutcome,
    cards: Vec<Entity<EntryCardView>>,
}

/// Pure-GPUI dictionary entry viewer with Monokakido-style recursive lookup history,
/// color-coded frequencies, Anki existence badges, HTML/plain-text toggle, and scrolling.
pub struct LookupResultsView {
    history: Vec<HistoryEntry>,
    sentence_context: Option<String>,
    anki_status: FastHashMap<usize, String>,
    existing_anki_terms: Arc<FastHashSet<String>>,
    drafted_terms: Arc<FastHashSet<String>>,
    session_mined: Arc<FastHashMap<String, SessionTermActivity>>,
    stylesheets: Arc<StylesheetMap>,
    queue_notes_by_default: bool,
    plain_text_mode: bool,
    next_card_gen: u64,
}

impl EventEmitter<LookupResultsEvent> for LookupResultsView {}

impl LookupResultsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let stylesheets = cx
            .try_global::<SharedYomichan>()
            .map(|ycd| ycd.load_compiled_stylesheets())
            .unwrap_or_default();
        Self::new_with_stylesheets(stylesheets, window, cx)
    }

    pub fn new_with_stylesheets(
        stylesheets: Arc<StylesheetMap>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            history: Vec::new(),
            sentence_context: None,
            anki_status: FastHashMap::new(),
            existing_anki_terms: Arc::new(FastHashSet::new()),
            drafted_terms: Arc::new(FastHashSet::new()),
            session_mined: Arc::new(FastHashMap::new()),
            stylesheets,
            queue_notes_by_default: true,
            plain_text_mode: false,
            next_card_gen: 1,
        };
        view.sync_cached_globals(cx);
        view
    }

    /// Updates the compiled per-dictionary CSS stylesheets used when rendering definitions.
    pub fn set_stylesheets(
        &mut self,
        stylesheets: Arc<StylesheetMap>,
        cx: &mut Context<Self>,
    ) {
        if Arc::ptr_eq(&self.stylesheets, &stylesheets) {
            return;
        }
        self.stylesheets = stylesheets;
        if let Some(current) = self.history.last() {
            for card in &current.cards {
                let s = Arc::clone(&self.stylesheets);
                card.update(cx, |c, cx| c.set_stylesheets(s, cx));
            }
        }
    }

    fn ensure_stylesheets_synced(&mut self, cx: &mut Context<Self>) {
        if let Some(ycd) = cx.try_global::<SharedYomichan>() {
            let latest = ycd.load_compiled_stylesheets();
            if !Arc::ptr_eq(&self.stylesheets, &latest) {
                self.stylesheets = latest;
            }
        }
    }

    fn sync_cached_globals(&mut self, cx: &Context<Self>) -> bool {
        let Some(ycd) = cx.try_global::<SharedYomichan>() else {
            return false;
        };
        let mut has_anki_cache = false;
        if let Some(cache) = cx.try_global::<SharedAnkiTermCache>() {
            self.existing_anki_terms = cache.terms_for_active_profile(ycd);
            has_anki_cache = true;
        }
        if let Some(session) = cx.try_global::<SharedSessionMinedTerms>() {
            self.session_mined = session.snapshot_for_profile(&ycd.active_profile_name());
        }
        has_anki_cache
    }

    fn build_history_entry(
        &mut self,
        outcome: LookupOutcome,
        history_depth: usize,
        cx: &mut Context<Self>,
    ) -> HistoryEntry {
        let parsed_doms = outcome
            .parsed_doms
            .clone()
            .unwrap_or_else(|| parse_outcome_doms(&outcome.entries));
        let parent = cx.weak_entity();
        let mut cards = Vec::with_capacity(outcome.entries.len());
        for (entry_idx, entry) in outcome.entries.iter().enumerate() {
            let card_gen = self.next_card_gen;
            self.next_card_gen = self.next_card_gen.wrapping_add(1);
            let card = cx.new(|_| {
                EntryCardView::new(
                    card_gen,
                    entry_idx,
                    history_depth,
                    entry.clone(),
                    Arc::clone(&parsed_doms),
                    Arc::clone(&self.stylesheets),
                    self.plain_text_mode,
                    self.queue_notes_by_default,
                    None,
                    &self.existing_anki_terms,
                    &self.drafted_terms,
                    &self.session_mined,
                    parent.clone(),
                )
            });
            cards.push(card);
        }
        HistoryEntry { outcome, cards }
    }

    fn sync_current_cards_state(&self, cx: &mut Context<Self>) {
        let Some(current) = self.history.last() else {
            return;
        };
        for (idx, card) in current.cards.iter().enumerate() {
            let status = self.anki_status.get(&idx).cloned();
            let s = Arc::clone(&self.stylesheets);
            let plain = self.plain_text_mode;
            let queue = self.queue_notes_by_default;
            let existing = &self.existing_anki_terms;
            let drafted = &self.drafted_terms;
            let session_mined = &self.session_mined;
            card.update(cx, |c, cx| {
                c.set_stylesheets(s, cx);
                c.set_plain_text_mode(plain, cx);
                c.set_queue_notes_by_default(queue, cx);
                c.set_anki_status(status, cx);
                c.sync_existing_anki_terms(existing, cx);
                c.sync_drafted_terms(drafted, cx);
                c.sync_session_mined(session_mined, cx);
            });
        }
    }

    pub fn set_queue_notes_by_default(&mut self, val: bool, cx: &mut Context<Self>) {
        if self.queue_notes_by_default != val {
            self.queue_notes_by_default = val;
            if let Some(current) = self.history.last() {
                for card in &current.cards {
                    card.update(cx, |c, cx| c.set_queue_notes_by_default(val, cx));
                }
            }
        }
    }

    pub fn set_existing_anki_terms(
        &mut self,
        terms: Arc<FastHashSet<String>>,
        cx: &mut Context<Self>,
    ) {
        if Arc::ptr_eq(&self.existing_anki_terms, &terms) {
            return;
        }
        if *self.existing_anki_terms != *terms {
            self.existing_anki_terms = terms;
            if let Some(current) = self.history.last() {
                for card in &current.cards {
                    card.update(cx, |c, cx| {
                        c.sync_existing_anki_terms(&self.existing_anki_terms, cx)
                    });
                }
            }
        } else {
            self.existing_anki_terms = terms;
        }
    }

    /// Updates the set of terms mined, duplicated, or drafted during the current session.
    pub fn set_session_mined(
        &mut self,
        terms: Arc<FastHashMap<String, SessionTermActivity>>,
        cx: &mut Context<Self>,
    ) {
        if Arc::ptr_eq(&self.session_mined, &terms) {
            return;
        }
        if *self.session_mined != *terms {
            self.session_mined = terms;
            if let Some(current) = self.history.last() {
                for card in &current.cards {
                    card.update(cx, |c, cx| c.sync_session_mined(&self.session_mined, cx));
                }
            }
        } else {
            self.session_mined = terms;
        }
    }

    /// Updates the set of terms currently queued in Drafts and clears stale
    /// `"Saved"` / `"Drafted"` status badges for entries removed from Drafts.
    pub fn set_drafted_terms(&mut self, terms: Arc<FastHashSet<String>>, cx: &mut Context<Self>) {
        if Arc::ptr_eq(&self.drafted_terms, &terms) {
            return;
        }
        let mut changed = *self.drafted_terms != *terms;
        self.drafted_terms = terms;

        if let Some(entries) = self.history.last().map(|h| &h.outcome.entries) {
            let mut to_clear = Vec::new();
            for (idx, status) in &self.anki_status {
                if matches!(status.as_str(), "Saved" | "Drafted") {
                    let still_drafted = entries.get(*idx).is_some_and(|entry| {
                        entry.headwords.iter().any(|hw| {
                            self.drafted_terms.contains(&hw.term)
                                || self.drafted_terms.contains(&hw.term.to_lowercase())
                        })
                    });
                    if !still_drafted {
                        to_clear.push(*idx);
                    }
                }
            }
            for idx in to_clear {
                self.anki_status.remove(&idx);
                changed = true;
            }
        }

        if changed {
            if let Some(current) = self.history.last() {
                for card in &current.cards {
                    card.update(cx, |c, cx| c.sync_drafted_terms(&self.drafted_terms, cx));
                }
            }
        }
    }

    /// Replaces the entire lookup history with a fresh root search result.
    pub fn set_root_result(
        &mut self,
        outcome: LookupOutcome,
        sentence: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.ensure_stylesheets_synced(cx);
        self.history.clear();
        self.sentence_context = sentence;
        self.anki_status.clear();
        if !self.sync_cached_globals(cx) {
            self.existing_anki_terms = Arc::new(FastHashSet::new());
        }
        let entry = self.build_history_entry(outcome, 1, cx);
        self.history.push(entry);
        cx.notify();
    }

    /// Clears all displayed results.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.history.clear();
        self.sentence_context = None;
        self.anki_status.clear();
        if !self.sync_cached_globals(cx) {
            self.existing_anki_terms = Arc::new(FastHashSet::new());
        }
        cx.notify();
    }

    /// Pushes a recursive definition-link lookup onto the navigation stack.
    pub fn push_recursive_result(&mut self, outcome: LookupOutcome, cx: &mut Context<Self>) {
        self.ensure_stylesheets_synced(cx);
        self.anki_status.clear();
        if !self.sync_cached_globals(cx) {
            self.existing_anki_terms = Arc::new(FastHashSet::new());
        }
        let depth = self.history.len() + 1;
        let entry = self.build_history_entry(outcome, depth, cx);
        self.history.push(entry);
        cx.notify();
    }

    /// Navigates back one step in the recursive lookup stack.
    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.history.len() > 1 {
            self.history.pop();
            self.anki_status.clear();
            if !self.sync_cached_globals(cx) {
                self.existing_anki_terms = Arc::new(FastHashSet::new());
            }
            self.sync_current_cards_state(cx);
            cx.notify();
        }
    }

    pub(crate) fn emit_mine_entry(
        &mut self,
        entry_idx: usize,
        mode: MineMode,
        status: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self
            .history
            .last()
            .and_then(|h| h.outcome.entries.get(entry_idx))
            .cloned()
        else {
            return;
        };
        if let Some(s) = status {
            self.set_anki_status(entry_idx, s.to_string(), cx);
        }
        cx.emit(LookupResultsEvent::MineEntry {
            entry_idx,
            entry,
            sentence: self.sentence_context.clone(),
            mode,
        });
    }

    /// Updates the Anki mining status badge for a specific entry index in the active view.
    pub fn set_anki_status(&mut self, entry_idx: usize, status: String, cx: &mut Context<Self>) {
        self.anki_status.insert(entry_idx, status.clone());
        if let Some(card) = self.history.last().and_then(|h| h.cards.get(entry_idx)) {
            card.update(cx, |c, cx| c.set_anki_status(Some(status), cx));
        }
    }

    /// Clears any transient `anki_status` override for `entry_idx`.
    pub fn clear_anki_status(&mut self, entry_idx: usize, cx: &mut Context<Self>) {
        self.anki_status.remove(&entry_idx);
        if let Some(card) = self.history.last().and_then(|h| h.cards.get(entry_idx)) {
            card.update(cx, |c, cx| c.set_anki_status(None, cx));
        }
    }

    /// Shows a short-lived confirmation label (e.g. `"Duplicated ×2"`) on the card button.
    pub fn flash_mine_feedback(&mut self, entry_idx: usize, label: String, cx: &mut Context<Self>) {
        if let Some(card) = self.history.last().and_then(|h| h.cards.get(entry_idx)) {
            card.update(cx, |c, cx| c.flash_mine_feedback(label, cx));
        }
    }

    /// Marks `term` as present in Anki immediately after adding a card.
    pub fn mark_term_in_anki(&mut self, term: String, cx: &mut Context<Self>) {
        let trimmed = term.trim();
        if trimmed.is_empty() {
            return;
        }
        let terms_mut = Arc::make_mut(&mut self.existing_anki_terms);
        let mut changed = terms_mut.insert(trimmed.to_string());
        changed |= terms_mut.insert(trimmed.to_lowercase());
        if changed {
            if let Some(current) = self.history.last() {
                for card in &current.cards {
                    card.update(cx, |c, cx| {
                        c.sync_existing_anki_terms(&self.existing_anki_terms, cx)
                    });
                }
            }
        }
    }

    /// Returns the currently visible [`LookupOutcome`], if any.
    pub fn current(&self) -> Option<&LookupOutcome> {
        self.history.last().map(|h| &h.outcome)
    }

    /// Returns the sentence context associated with the current lookup, if any.
    pub fn current_sentence(&self) -> Option<&str> {
        self.sentence_context.as_deref()
    }

    fn toggle_plain_text(&mut self, cx: &mut Context<Self>) {
        self.plain_text_mode = !self.plain_text_mode;
        let plain = self.plain_text_mode;
        if let Some(current) = self.history.last() {
            for card in &current.cards {
                card.update(cx, |c, cx| c.set_plain_text_mode(plain, cx));
            }
        }
        cx.notify();
    }

    fn render_header(&self, outcome: &LookupOutcome, cx: &Context<Self>) -> AnyElement {
        let fg = cx.theme().foreground;
        let border = cx.theme().border;
        let can_go_back = self.history.len() > 1;
        let title_text = if outcome.matched_text.is_empty() {
            outcome.query.clone()
        } else {
            outcome.matched_text.clone()
        };

        let mode_label = if self.plain_text_mode {
            "Plain"
        } else {
            "HTML"
        };

        let mut left = h_flex().items_center().gap_2().min_w_0();
        if can_go_back {
            let entity = cx.entity().clone();
            left = left.child(
                Button::new("lookup-back")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ArrowLeft))
                    .label("Back")
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |this, cx| this.go_back(cx));
                    }),
            );
        }

        left = left
            .child(
                div()
                    .text_base()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .child(SharedString::from(title_text)),
            )
            .child(count_tag(format!("{} entries", outcome.entries.len())));

        let entity = cx.entity().clone();
        let right = h_flex().items_center().gap_1().child(
            Button::new("toggle-html-mode")
                .outline()
                .xsmall()
                .label(mode_label)
                .on_click(move |_, _, cx| {
                    entity.update(cx, |this, cx| this.toggle_plain_text(cx));
                }),
        );

        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .pb_2()
            .border_b_1()
            .border_color(border)
            .child(left)
            .child(right)
            .into_any_element()
    }
}

impl Render for LookupResultsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border_color = cx.theme().border;
        let muted_fg = cx.theme().muted_foreground;
        let Some(current) = self.history.last() else {
            return div()
                .w_full()
                .p_4()
                .text_sm()
                .text_color(muted_fg)
                .child("Hover or search a word to inspect definitions.")
                .into_any_element();
        };

        let header = self.render_header(&current.outcome, cx);

        let mut list = v_flex().w_full().gap_2().pr_3();
        if current.cards.is_empty() {
            list = list.child(
                div()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(border_color)
                    .text_sm()
                    .text_color(muted_fg)
                    .child("No dictionary entries found."),
            );
        } else {
            for card in &current.cards {
                list = list.child(card.clone());
            }
        }

        v_flex()
            .size_full()
            .min_h(px(0.0))
            .gap_2()
            .child(header)
            .child(
                div()
                    .id("lookup-results-scroll")
                    .w_full()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scrollbar()
                    .child(list),
            )
            .into_any_element()
    }
}
