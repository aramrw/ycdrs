use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    AnyElement, App, Context, ElementId, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window,
    assets::IconName,
    base::SelectableText,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        hover_card::HoverCard,
        tag::Tag,
        v_flex,
    },
    div, px,
};
use rapidhash::HashSetExt as _;
use yomichan_importer::dictionary_database::Pronunciation;
use yomichan_rs::TermDictionaryEntry;

use crate::css::DomNode;
use crate::glossary::{
    OnGlossaryLinkClick, OnToggleDetail, render_glossary_entry, render_styled_glossary_entry,
};
use crate::service::StylesheetMap;
use crate::FastHashSet;

use super::badges::{dictionary_tag, frequency_tag, inflection_tag, pitch_tag};
use super::{LookupResultsEvent, LookupResultsView, MineMode};

fn entry_matches_terms(entry: &TermDictionaryEntry, terms: &FastHashSet<String>) -> bool {
    entry
        .headwords
        .iter()
        .any(|hw| terms.contains(&hw.term) || terms.contains(&hw.term.to_lowercase()))
}

/// Isolated GPUI view rendering a single dictionary entry card inside [`LookupResultsView`].
///
/// Owns per-card `<details>` expansion state and derived Anki/draft flags so toggling a detail
/// or updating one entry's status only re-renders this card rather than all dictionary cards.
pub(super) struct EntryCardView {
    card_gen: u64,
    entry_idx: usize,
    history_depth: usize,
    entry: TermDictionaryEntry,
    parsed_doms: Arc<Vec<Vec<Vec<Vec<DomNode>>>>>,
    stylesheets: Arc<StylesheetMap>,
    plain_text_mode: bool,
    queue_notes_by_default: bool,
    anki_status: Option<String>,
    exists_in_anki: bool,
    is_in_drafts: bool,
    expanded_details: FastHashSet<String>,
    parent: WeakEntity<LookupResultsView>,
}

impl EntryCardView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        card_gen: u64,
        entry_idx: usize,
        history_depth: usize,
        entry: TermDictionaryEntry,
        parsed_doms: Arc<Vec<Vec<Vec<Vec<DomNode>>>>>,
        stylesheets: Arc<StylesheetMap>,
        plain_text_mode: bool,
        queue_notes_by_default: bool,
        anki_status: Option<String>,
        existing_anki_terms: &FastHashSet<String>,
        drafted_terms: &FastHashSet<String>,
        parent: WeakEntity<LookupResultsView>,
    ) -> Self {
        let exists_in_anki = entry_matches_terms(&entry, existing_anki_terms);
        let is_in_drafts = entry_matches_terms(&entry, drafted_terms);
        Self {
            card_gen,
            entry_idx,
            history_depth,
            entry,
            parsed_doms,
            stylesheets,
            plain_text_mode,
            queue_notes_by_default,
            anki_status,
            exists_in_anki,
            is_in_drafts,
            expanded_details: FastHashSet::new(),
            parent,
        }
    }

    pub(super) fn set_stylesheets(
        &mut self,
        stylesheets: Arc<StylesheetMap>,
        cx: &mut Context<Self>,
    ) {
        if !Arc::ptr_eq(&self.stylesheets, &stylesheets) {
            self.stylesheets = stylesheets;
            cx.notify();
        }
    }

    pub(super) fn set_plain_text_mode(&mut self, val: bool, cx: &mut Context<Self>) {
        if self.plain_text_mode != val {
            self.plain_text_mode = val;
            cx.notify();
        }
    }

    pub(super) fn set_queue_notes_by_default(&mut self, val: bool, cx: &mut Context<Self>) {
        if self.queue_notes_by_default != val {
            self.queue_notes_by_default = val;
            cx.notify();
        }
    }

    pub(super) fn set_anki_status(&mut self, status: Option<String>, cx: &mut Context<Self>) {
        if self.anki_status != status {
            self.anki_status = status;
            cx.notify();
        }
    }

    pub(super) fn sync_existing_anki_terms(
        &mut self,
        terms: &FastHashSet<String>,
        cx: &mut Context<Self>,
    ) {
        let next = entry_matches_terms(&self.entry, terms);
        if self.exists_in_anki != next {
            self.exists_in_anki = next;
            cx.notify();
        }
    }

    pub(super) fn sync_drafted_terms(
        &mut self,
        terms: &FastHashSet<String>,
        cx: &mut Context<Self>,
    ) {
        let next = entry_matches_terms(&self.entry, terms);
        let mut changed = self.is_in_drafts != next;
        self.is_in_drafts = next;

        if !next && matches!(self.anki_status.as_deref(), Some("Saved" | "Drafted")) {
            self.anki_status = None;
            changed = true;
        }

        if changed {
            cx.notify();
        }
    }

    fn toggle_detail(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.expanded_details.insert(key.clone()) {
            self.expanded_details.remove(&key);
        }
        cx.notify();
    }
}

impl Render for EntryCardView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let secondary = cx.theme().secondary;

        let entry = &self.entry;
        let entry_idx = self.entry_idx;
        let history_depth = self.history_depth;
        let exists_in_anki = self.exists_in_anki;
        let is_in_drafts = self.is_in_drafts;
        let anki_status = self.anki_status.as_deref();

        let mut headwords_row = h_flex().flex_1().min_w(px(0.0)).flex_wrap().items_baseline().gap_2();
        for (hw_idx, hw) in entry.headwords.iter().take(4).enumerate() {
            let mut hw_block = h_flex().items_baseline().gap_1();
            if hw_idx > 0 {
                hw_block = hw_block.child(div().text_sm().text_color(muted).child("・"));
            }
            hw_block = hw_block.child(
                div()
                    .text_lg()
                    .font_weight(gpui_kit::FontWeight::BOLD)
                    .text_color(fg)
                    .child(SelectableText::new(
                        ElementId::Name(
                            format!(
                                "hw-term-{}-{}-{}-{}",
                                self.card_gen, history_depth, entry_idx, hw_idx
                            )
                            .into(),
                        ),
                        SharedString::from(hw.term.clone()),
                    )),
            );
            if !hw.reading.is_empty() && hw.reading != hw.term {
                hw_block = hw_block.child(
                    div().text_sm().text_color(muted).child(SelectableText::new(
                        ElementId::Name(
                            format!(
                                "hw-reading-{}-{}-{}-{}",
                                self.card_gen, history_depth, entry_idx, hw_idx
                            )
                            .into(),
                        ),
                        SharedString::from(format!("【{}】", hw.reading)),
                    )),
                );
            }
            headwords_row = headwords_row.child(hw_block);
        }

        let primary_term = entry
            .headwords
            .first()
            .map(|hw| hw.term.clone())
            .unwrap_or_default();
        let default_label = if self.queue_notes_by_default {
            "Save"
        } else {
            "Add"
        };
        let default_icon = if self.queue_notes_by_default {
            IconName::Bookmark
        } else {
            IconName::Plus
        };
        let is_done = matches!(anki_status, Some("Added" | "Saved" | "Drafted"));
        let show_hover_actions = exists_in_anki || is_in_drafts || is_done;

        let parent = self.parent.clone();
        let action_control: AnyElement = if !show_hover_actions {
            let label = anki_status.unwrap_or(default_label).to_string();
            Button::new(("mine-entry", entry_idx))
                .success()
                .xsmall()
                .icon(Icon::new(default_icon))
                .label(label)
                .on_click(move |_, _, cx| {
                    let _ = parent.update(cx, |this, cx| {
                        this.emit_mine_entry(entry_idx, MineMode::Default, Some("Saving…"), cx);
                    });
                })
                .into_any_element()
        } else {
            let trigger_label = anki_status
                .unwrap_or(if exists_in_anki { "In Anki" } else { "Saved" })
                .to_string();
            let term_for_trigger = primary_term.clone();
            let parent_for_trigger = parent.clone();

            let trigger = Button::new(("mine-entry-in-anki", entry_idx))
                .success()
                .xsmall()
                .icon(Icon::new(IconName::Check))
                .label(trigger_label)
                .on_click(move |_, _, cx| {
                    let _ = parent_for_trigger.update(cx, |this, cx| {
                        if exists_in_anki && !term_for_trigger.is_empty() {
                            cx.emit(LookupResultsEvent::OpenInAnki {
                                term: term_for_trigger.clone(),
                            });
                        } else {
                            this.emit_mine_entry(entry_idx, MineMode::Default, Some("Saving…"), cx);
                        }
                    });
                });

            let parent_browse = parent.clone();
            let term_browse = primary_term.clone();
            let parent_dup = parent.clone();
            let parent_draft = parent.clone();

            HoverCard::new(("anki-actions-hover", entry_idx))
                .anchor(gpui_kit::Anchor::TopRight)
                .open_delay(Duration::from_millis(90))
                .close_delay(Duration::from_millis(240))
                .p_1()
                .trigger(trigger)
                .content(move |_, _, cx| {
                    let item_fg = cx.theme().foreground;
                    let item_hover = cx.theme().accent;
                    let item_row = |id: (&'static str, usize), icon: IconName, label: &'static str| {
                        h_flex()
                            .id(id)
                            .w_full()
                            .items_center()
                            .gap_1p5()
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .text_xs()
                            .text_color(item_fg)
                            .hover(move |s| s.bg(item_hover))
                            .child(Icon::new(icon).xsmall())
                            .child(label)
                    };

                    v_flex()
                        .gap_0p5()
                        .child(
                            item_row(("hover-open-anki", entry_idx), IconName::BookOpen, "View in Anki")
                                .on_click({
                                    let parent_browse = parent_browse.clone();
                                    let term_browse = term_browse.clone();
                                    move |_, _, cx| {
                                        if !term_browse.is_empty() {
                                            let _ = parent_browse.update(cx, |_, cx| {
                                                cx.emit(LookupResultsEvent::OpenInAnki {
                                                    term: term_browse.clone(),
                                                });
                                            });
                                        }
                                    }
                                }),
                        )
                        .child(
                            item_row(
                                ("hover-add-dup", entry_idx),
                                IconName::CopyPlus,
                                "Add Duplicate Note",
                            )
                            .on_click({
                                let parent_dup = parent_dup.clone();
                                move |_, _, cx| {
                                    let _ = parent_dup.update(cx, |this, cx| {
                                        this.emit_mine_entry(
                                            entry_idx,
                                            MineMode::AddDuplicateToAnki,
                                            Some("Adding…"),
                                            cx,
                                        );
                                    });
                                }
                            }),
                        )
                        .child(
                            item_row(
                                ("hover-save-draft", entry_idx),
                                IconName::Bookmark,
                                "Save to Drafts",
                            )
                            .on_click({
                                let parent_draft = parent_draft.clone();
                                move |_, _, cx| {
                                    let _ = parent_draft.update(cx, |this, cx| {
                                        this.emit_mine_entry(
                                            entry_idx,
                                            MineMode::SaveDraft,
                                            Some("Saving…"),
                                            cx,
                                        );
                                    });
                                }
                            }),
                        )
                })
                .into_any_element()
        };

        let top_bar = h_flex()
            .w_full()
            .items_start()
            .justify_between()
            .gap_2()
            .child(headwords_row)
            .child(action_control);

        let mut meta_row = h_flex().flex_wrap().items_center().gap_1();
        for cand in &entry.inflection_rule_chain_candidates {
            if !cand.inflection_rules.is_empty() {
                let chain = cand
                    .inflection_rules
                    .iter()
                    .map(|r| r.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" → ");
                meta_row = meta_row.child(inflection_tag(&chain));
            }
        }

        let mut seen_pitches = FastHashSet::new();
        for pron in &entry.pronunciations {
            for item in &pron.pronunciations {
                if let Pronunciation::PitchAccent(pitch) = item {
                    if seen_pitches.insert(pitch.position) {
                        meta_row = meta_row.child(pitch_tag(pitch.position));
                    }
                }
            }
        }

        let mut seen_freqs = FastHashSet::new();
        for freq in &entry.frequencies {
            let alias = if freq.dictionary_alias.is_empty() {
                &freq.dictionary
            } else {
                &freq.dictionary_alias
            };
            let key = format!("{}:{}", alias, freq.frequency);
            if seen_freqs.insert(key) && seen_freqs.len() <= 4 {
                meta_row = meta_row.child(frequency_tag(
                    alias,
                    freq.frequency,
                    freq.display_value.as_deref(),
                ));
            }
        }

        let parent_for_link = self.parent.clone();
        let on_link_click: OnGlossaryLinkClick =
            Arc::new(move |query, _window, cx: &mut App| {
                let _ = parent_for_link.update(cx, |_, cx| {
                    cx.emit(LookupResultsEvent::RecursiveLookup(query));
                });
            });

        let card_handle = cx.entity().clone();
        let on_toggle_detail: OnToggleDetail = Arc::new(move |key, _window, cx: &mut App| {
            card_handle.update(cx, |this, cx| {
                this.toggle_detail(key, cx);
            });
        });

        let parsed_defs = self.parsed_doms.get(entry_idx).map(Vec::as_slice);
        let mut defs_col = v_flex().w_full().gap_1p5();
        for (def_idx, def) in entry.definitions.iter().enumerate() {
            let dict_name = if def.dictionary_alias.is_empty() {
                &def.dictionary
            } else {
                &def.dictionary_alias
            };

            let mut dict_header = h_flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .child(dictionary_tag(dict_name));
            for tag in def.tags.iter().take(4) {
                dict_header = dict_header.child(
                    Tag::secondary()
                        .small()
                        .child(SharedString::from(tag.name.clone())),
                );
            }

            let dict_stylesheet = self.stylesheets.get(&def.dictionary).map(Arc::as_ref);
            let parsed_groups = parsed_defs.and_then(|defs| defs.get(def_idx));
            let mut gloss_col = v_flex().w_full().gap_1().pl_2();
            for (g_idx, group) in def.entries.iter().enumerate() {
                let base_id = format!("gloss-{history_depth}-{entry_idx}-{def_idx}-{g_idx}");
                let gloss_el = match parsed_groups.and_then(|groups| groups.get(g_idx)) {
                    Some(parsed_dom) => render_styled_glossary_entry(
                        base_id,
                        group,
                        parsed_dom,
                        dict_stylesheet,
                        self.plain_text_mode,
                        &self.expanded_details,
                        on_link_click.clone(),
                        on_toggle_detail.clone(),
                        cx,
                    ),
                    None => render_glossary_entry(
                        base_id,
                        group,
                        self.plain_text_mode,
                        &self.expanded_details,
                        on_link_click.clone(),
                        on_toggle_detail.clone(),
                        cx,
                    ),
                };
                gloss_col = gloss_col.child(gloss_el);
            }

            defs_col = defs_col.child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(dict_header)
                    .child(gloss_col),
            );
        }

        v_flex()
            .w_full()
            .gap_1p5()
            .p_2p5()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .bg(secondary)
            .child(top_bar)
            .child(meta_row)
            .child(defs_col)
    }
}
