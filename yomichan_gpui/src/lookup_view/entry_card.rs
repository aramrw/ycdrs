use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    Anchor, AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        hover_card::HoverCard,
        tag::Tag,
        v_flex,
    },
    div,
};
use yomichan_importer::dictionary_database::Pronunciation;
use yomichan_rs::TermDictionaryEntry;

use crate::glossary::render_glossary_entry;

use super::badges::{dictionary_tag, frequency_tag, inflection_tag, pitch_tag};
use super::{LookupResultsEvent, LookupResultsView, MineMode};

/// Renders a single dictionary entry card inside [`LookupResultsView`].
pub fn render_entry_card(
    entry_idx: usize,
    entry: &TermDictionaryEntry,
    history_depth: usize,
    plain_text_mode: bool,
    queue_notes_by_default: bool,
    anki_status: Option<&str>,
    existing_anki_terms: &HashSet<String>,
    drafted_terms: &HashSet<String>,
    expanded_details: &HashSet<String>,
    sentence_context: Option<String>,
    cx: &mut Context<LookupResultsView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    let view_handle = cx.entity().clone();
    let link_view_handle = cx.entity().clone();
    let on_link_click: Arc<dyn Fn(String, &mut Window, &mut App) + Send + Sync> =
        Arc::new(move |query, _window, cx| {
            link_view_handle.update(cx, |_, cx| {
                cx.emit(LookupResultsEvent::RecursiveLookup(query));
            });
        });

    let detail_view_handle = cx.entity().clone();
    let on_toggle_detail: Arc<dyn Fn(String, &mut Window, &mut App) + Send + Sync> =
        Arc::new(move |key, _window, cx| {
            detail_view_handle.update(cx, |this, cx| {
                this.toggle_detail(key, cx);
            });
        });

    let exists_in_anki = entry.headwords.iter().any(|hw| {
        existing_anki_terms.contains(&hw.term)
            || existing_anki_terms.contains(&hw.term.to_lowercase())
    });
    let is_in_drafts = entry.headwords.iter().any(|hw| {
        drafted_terms.contains(&hw.term) || drafted_terms.contains(&hw.term.to_lowercase())
    });

    let mut headwords_row = h_flex().flex_wrap().items_baseline().gap_2();
    for (hw_idx, hw) in entry.headwords.iter().take(4).enumerate() {
        let mut hw_block = h_flex().items_baseline().gap_1();
        if hw_idx > 0 {
            hw_block = hw_block.child(div().text_sm().text_color(muted).child("・"));
        }
        hw_block = hw_block.child(
            div()
                .text_base()
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(fg)
                .child(SharedString::from(hw.term.clone())),
        );
        if !hw.reading.is_empty() && hw.reading != hw.term {
            hw_block = hw_block.child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(SharedString::from(format!("【{}】", hw.reading))),
            );
        }
        headwords_row = headwords_row.child(hw_block);
    }

    let primary_term = entry
        .headwords
        .first()
        .map(|hw| hw.term.clone())
        .unwrap_or_default();
    let entry_clone = entry.clone();
    let default_label = if queue_notes_by_default {
        "Save"
    } else {
        "Add"
    };
    let default_icon = if queue_notes_by_default {
        IconName::Bookmark
    } else {
        IconName::Plus
    };
    let is_done = matches!(anki_status, Some("Added" | "Saved" | "Drafted"));
    let show_hover_actions = exists_in_anki || is_in_drafts || is_done;

    let action_control: AnyElement = if !show_hover_actions {
        let label = anki_status.unwrap_or(default_label).to_string();
        let sentence_for_btn = sentence_context.clone();
        Button::new(("mine-entry", entry_idx))
            .success()
            .xsmall()
            .icon(Icon::new(default_icon))
            .label(label)
            .on_click(move |_, _, cx| {
                view_handle.update(cx, |this, cx| {
                    this.set_anki_status(entry_idx, "Saving…".to_string(), cx);
                    cx.emit(LookupResultsEvent::MineEntry {
                        entry_idx,
                        entry: entry_clone.clone(),
                        sentence: sentence_for_btn.clone(),
                        mode: MineMode::Default,
                    });
                });
            })
            .into_any_element()
    } else {
        let trigger_label = anki_status
            .unwrap_or(if exists_in_anki { "In Anki" } else { "Saved" })
            .to_string();
        let term_for_trigger = primary_term.clone();
        let view_for_trigger = view_handle.clone();
        let entry_for_trigger = entry_clone.clone();
        let sentence_for_trigger = sentence_context.clone();

        let trigger = Button::new(("mine-entry-in-anki", entry_idx))
            .success()
            .xsmall()
            .icon(Icon::new(IconName::Check))
            .label(trigger_label)
            .on_click(move |_, _, cx| {
                view_for_trigger.update(cx, |this, cx| {
                    if exists_in_anki && !term_for_trigger.is_empty() {
                        cx.emit(LookupResultsEvent::OpenInAnki {
                            term: term_for_trigger.clone(),
                        });
                    } else {
                        this.set_anki_status(entry_idx, "Saving…".to_string(), cx);
                        cx.emit(LookupResultsEvent::MineEntry {
                            entry_idx,
                            entry: entry_for_trigger.clone(),
                            sentence: sentence_for_trigger.clone(),
                            mode: MineMode::Default,
                        });
                    }
                });
            });

        let view_browse = view_handle.clone();
        let term_browse = primary_term.clone();

        let view_dup = view_handle.clone();
        let entry_dup = entry_clone.clone();
        let sentence_dup = sentence_context.clone();

        let view_draft = view_handle.clone();
        let entry_draft = entry_clone;
        let sentence_draft = sentence_context.clone();

        HoverCard::new(("anki-actions-hover", entry_idx))
            .anchor(Anchor::TopRight)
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
                                let view_browse = view_browse.clone();
                                let term_browse = term_browse.clone();
                                move |_, _, cx| {
                                    if !term_browse.is_empty() {
                                        view_browse.update(cx, |_, cx| {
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
                            let view_dup = view_dup.clone();
                            let entry_dup = entry_dup.clone();
                            let sentence_dup = sentence_dup.clone();
                            move |_, _, cx| {
                                view_dup.update(cx, |this, cx| {
                                    this.set_anki_status(entry_idx, "Adding…".to_string(), cx);
                                    cx.emit(LookupResultsEvent::MineEntry {
                                        entry_idx,
                                        entry: entry_dup.clone(),
                                        sentence: sentence_dup.clone(),
                                        mode: MineMode::AddDuplicateToAnki,
                                    });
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
                            let view_draft = view_draft.clone();
                            let entry_draft = entry_draft.clone();
                            let sentence_draft = sentence_draft.clone();
                            move |_, _, cx| {
                                view_draft.update(cx, |this, cx| {
                                    this.set_anki_status(entry_idx, "Saving…".to_string(), cx);
                                    cx.emit(LookupResultsEvent::MineEntry {
                                        entry_idx,
                                        entry: entry_draft.clone(),
                                        sentence: sentence_draft.clone(),
                                        mode: MineMode::SaveDraft,
                                    });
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

    let mut seen_pitches = HashSet::new();
    for pron in &entry.pronunciations {
        for item in &pron.pronunciations {
            if let Pronunciation::PitchAccent(pitch) = item {
                if seen_pitches.insert(pitch.position) {
                    meta_row = meta_row.child(pitch_tag(pitch.position));
                }
            }
        }
    }

    let mut seen_freqs = HashSet::new();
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

        let mut gloss_col = v_flex().w_full().gap_1().pl_2();
        for (g_idx, group) in def.entries.iter().enumerate() {
            let base_id = format!("gloss-{history_depth}-{entry_idx}-{def_idx}-{g_idx}");
            gloss_col = gloss_col.child(render_glossary_entry(
                base_id,
                group,
                plain_text_mode,
                expanded_details,
                on_link_click.clone(),
                on_toggle_detail.clone(),
                cx,
            ));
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
        .into_any_element()
}
