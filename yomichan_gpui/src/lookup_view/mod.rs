pub mod badges;
mod entry_card;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui_kit::{
    AnyElement, App, Context, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window,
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
use yomichan_rs::TermDictionaryEntry;

use crate::css::{DomNode, Stylesheet, parse_html};
use crate::glossary::{OnGlossaryLinkClick, OnToggleDetail};
use crate::service::{LookupOutcome, SharedYomichan};

use badges::count_tag;
use entry_card::render_entry_card;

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
    /// Pre-parsed glossary DOM trees indexed as `[entry_idx][def_idx][group_idx]`.
    parsed_doms: Vec<Vec<Vec<Vec<DomNode>>>>,
}

impl HistoryEntry {
    fn from_outcome(outcome: LookupOutcome) -> Self {
        let parsed_doms = outcome
            .entries
            .iter()
            .map(|entry| {
                entry
                    .definitions
                    .iter()
                    .map(|def| {
                        def.entries
                            .iter()
                            .map(|group| {
                                let raw = group.as_html();
                                if raw.trim().is_empty() {
                                    Vec::new()
                                } else {
                                    parse_html(raw)
                                }
                            })
                            .collect()
                    })
                    .collect()
            })
            .collect();
        Self {
            outcome,
            parsed_doms,
        }
    }
}

/// Pure-GPUI dictionary entry viewer with Monokakido-style recursive lookup history,
/// color-coded frequencies, Anki existence badges, HTML/plain-text toggle, and scrolling.
pub struct LookupResultsView {
    history: Vec<HistoryEntry>,
    sentence_context: Option<String>,
    anki_status: HashMap<usize, String>,
    existing_anki_terms: HashSet<String>,
    drafted_terms: HashSet<String>,
    expanded_details: HashSet<String>,
    stylesheets: HashMap<String, Arc<Stylesheet>>,
    checked_dicts: HashSet<String>,
    queue_notes_by_default: bool,
    plain_text_mode: bool,
}

impl EventEmitter<LookupResultsEvent> for LookupResultsView {}

impl LookupResultsView {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let stylesheets = cx
            .try_global::<SharedYomichan>()
            .map(|ycd| ycd.load_compiled_stylesheets())
            .unwrap_or_default();
        let checked_dicts = stylesheets.keys().cloned().collect();

        Self {
            history: Vec::new(),
            sentence_context: None,
            anki_status: HashMap::new(),
            existing_anki_terms: HashSet::new(),
            drafted_terms: HashSet::new(),
            expanded_details: HashSet::new(),
            stylesheets,
            checked_dicts,
            queue_notes_by_default: true,
            plain_text_mode: false,
        }
    }

    /// Updates the compiled per-dictionary CSS stylesheets used when rendering definitions.
    pub fn set_stylesheets(
        &mut self,
        stylesheets: HashMap<String, Arc<Stylesheet>>,
        cx: &mut Context<Self>,
    ) {
        self.checked_dicts = stylesheets.keys().cloned().collect();
        self.stylesheets = stylesheets;
        cx.notify();
    }

    fn ensure_stylesheets_for_outcome(&mut self, outcome: &LookupOutcome, cx: &App) {
        let missing = outcome.entries.iter().any(|entry| {
            entry
                .definitions
                .iter()
                .any(|def| !self.checked_dicts.contains(&def.dictionary))
        });
        if !missing {
            return;
        }

        if let Some(ycd) = cx.try_global::<SharedYomichan>() {
            let loaded = ycd.load_compiled_stylesheets();
            for (k, v) in loaded {
                self.checked_dicts.insert(k.clone());
                self.stylesheets.insert(k, v);
            }
        }
        for entry in &outcome.entries {
            for def in &entry.definitions {
                self.checked_dicts.insert(def.dictionary.clone());
            }
        }
    }

    pub fn set_queue_notes_by_default(&mut self, val: bool, cx: &mut Context<Self>) {
        if self.queue_notes_by_default != val {
            self.queue_notes_by_default = val;
            cx.notify();
        }
    }

    pub fn set_existing_anki_terms(&mut self, terms: HashSet<String>, cx: &mut Context<Self>) {
        if self.existing_anki_terms != terms {
            self.existing_anki_terms = terms;
            cx.notify();
        }
    }

    /// Updates the set of terms currently queued in Drafts and clears stale
    /// `"Saved"` / `"Drafted"` status badges for entries removed from Drafts.
    pub fn set_drafted_terms(&mut self, terms: HashSet<String>, cx: &mut Context<Self>) {
        let mut changed = self.drafted_terms != terms;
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
            cx.notify();
        }
    }

    /// Replaces the entire lookup history with a fresh root search result.
    pub fn set_root_result(
        &mut self,
        outcome: LookupOutcome,
        sentence: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.ensure_stylesheets_for_outcome(&outcome, cx);
        self.history.clear();
        self.history.push(HistoryEntry::from_outcome(outcome));
        self.sentence_context = sentence;
        self.anki_status.clear();
        self.existing_anki_terms.clear();
        self.expanded_details.clear();
        cx.notify();
    }

    /// Clears all displayed results.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.history.clear();
        self.sentence_context = None;
        self.anki_status.clear();
        self.existing_anki_terms.clear();
        self.expanded_details.clear();
        cx.notify();
    }

    /// Pushes a recursive definition-link lookup onto the navigation stack.
    pub fn push_recursive_result(&mut self, outcome: LookupOutcome, cx: &mut Context<Self>) {
        self.ensure_stylesheets_for_outcome(&outcome, cx);
        self.history.push(HistoryEntry::from_outcome(outcome));
        self.anki_status.clear();
        self.existing_anki_terms.clear();
        self.expanded_details.clear();
        cx.notify();
    }

    /// Navigates back one step in the recursive lookup stack.
    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.history.len() > 1 {
            self.history.pop();
            self.anki_status.clear();
            self.existing_anki_terms.clear();
            self.expanded_details.clear();
            cx.notify();
        }
    }

    pub(crate) fn toggle_detail(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.expanded_details.insert(key.clone()) {
            self.expanded_details.remove(&key);
        }
        cx.notify();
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
            self.anki_status.insert(entry_idx, s.to_string());
            cx.notify();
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
        self.anki_status.insert(entry_idx, status);
        cx.notify();
    }

    /// Marks `term` as present in Anki immediately after adding a card.
    pub fn mark_term_in_anki(&mut self, term: String, cx: &mut Context<Self>) {
        let trimmed = term.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut changed = self.existing_anki_terms.insert(trimmed.to_string());
        changed |= self.existing_anki_terms.insert(trimmed.to_lowercase());
        if changed {
            cx.notify();
        }
    }

    /// Returns the currently visible [`LookupOutcome`], if any.
    pub fn current(&self) -> Option<&LookupOutcome> {
        self.history.last().map(|h| &h.outcome)
    }

    fn toggle_plain_text(&mut self, cx: &mut Context<Self>) {
        self.plain_text_mode = !self.plain_text_mode;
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
        let history_depth = self.history.len();
        let plain_text_mode = self.plain_text_mode;
        let queue_default = self.queue_notes_by_default;

        let link_view_handle = cx.entity().clone();
        let on_link_click: OnGlossaryLinkClick =
            Arc::new(move |query, _window, cx: &mut App| {
                link_view_handle.update(cx, |_, cx| {
                    cx.emit(LookupResultsEvent::RecursiveLookup(query));
                });
            });

        let detail_view_handle = cx.entity().clone();
        let on_toggle_detail: OnToggleDetail = Arc::new(move |key, _window, cx: &mut App| {
            detail_view_handle.update(cx, |this, cx| {
                this.toggle_detail(key, cx);
            });
        });

        let mut list = v_flex().w_full().gap_2().pr_3();
        if current.outcome.entries.is_empty() {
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
            for (idx, entry) in current.outcome.entries.iter().enumerate() {
                let status = self.anki_status.get(&idx).map(String::as_str);
                let parsed_defs = current.parsed_doms.get(idx).map(Vec::as_slice);
                list = list.child(render_entry_card(
                    idx,
                    entry,
                    parsed_defs,
                    &self.stylesheets,
                    history_depth,
                    plain_text_mode,
                    queue_default,
                    status,
                    &self.existing_anki_terms,
                    &self.drafted_terms,
                    &self.expanded_details,
                    &on_link_click,
                    &on_toggle_detail,
                    cx,
                ));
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
