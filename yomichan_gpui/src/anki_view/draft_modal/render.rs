use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    AnyElement, App, Context, ElementId, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ObjectFit, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    StyledImage as _,
    assets::IconName,
    component::{
        ActiveTheme, ColorName, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        hover_card::HoverCard,
        input::Textarea,
        scroll::ScrollableElement,
        tag::Tag,
        v_flex,
    },
    div, img,
    prelude::FluentBuilder as _,
    px, rgba,
};

use rapidhash::HashSetExt as _;
use yomichan_rs::TermDictionaryEntry;

use crate::FastHashSet;
use crate::audio_picker::{
    TermAudioButtonState, TermAudioSourcesState, render_term_audio_sources_menu,
    term_audio_button_icon,
};
use crate::css::DomNode;
use crate::drafts::{DraftNote, DraftRevision, format_relative_time};
use crate::glossary::{
    OnGlossaryLinkClick, OnToggleDetail, render_glossary_entry, render_styled_glossary_entry,
};
use crate::lookup_view::badges::{dictionary_tag, frequency_tag, inflection_tag};
use crate::service::StylesheetMap;

use super::super::AnkiView;
use super::super::drafts_tab::render_draft_action_control;
use super::picker::entry_first_gloss_snippet;

enum RevisionCompareTarget<'a> {
    Draft(&'a DraftNote),
    Revision(&'a DraftRevision),
}

fn revision_diff_summary(rev: &DraftRevision, newer: RevisionCompareTarget<'_>) -> String {
    let (newer_term, newer_sentence, newer_audio, newer_image, newer_tags) = match newer {
        RevisionCompareTarget::Draft(d) => (
            d.term.as_str(),
            d.sentence.as_deref(),
            (d.audio_blob_id, d.audio_path.as_deref()),
            (d.image_blob_id, d.image_path.as_deref()),
            &d.tags,
        ),
        RevisionCompareTarget::Revision(r) => (
            r.term.as_str(),
            r.sentence.as_deref(),
            (r.audio_blob_id, r.audio_path.as_deref()),
            (r.image_blob_id, r.image_path.as_deref()),
            &r.tags,
        ),
    };

    let mut changed = Vec::new();
    if rev.term != newer_term {
        changed.push("Term");
    }
    if rev.sentence.as_deref() != newer_sentence {
        changed.push("Sentence");
    }
    if (rev.audio_blob_id, rev.audio_path.as_deref()) != newer_audio {
        changed.push("Audio");
    }
    if (rev.image_blob_id, rev.image_path.as_deref()) != newer_image {
        changed.push("Image");
    }
    if &rev.tags != newer_tags {
        changed.push("Tags");
    }
    if changed.is_empty() {
        "Snapshot".to_string()
    } else {
        changed.join(" · ")
    }
}

fn render_entry_metadata_badges(entry: &TermDictionaryEntry) -> Option<AnyElement> {
    let mut seen_chains = FastHashSet::new();
    let chains: Vec<String> = entry
        .inflection_rule_chain_candidates
        .iter()
        .filter(|cand| !cand.inflection_rules.is_empty())
        .map(|cand| {
            cand.inflection_rules
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>()
                .join(" → ")
        })
        .filter(|chain| !chain.is_empty() && seen_chains.insert(chain.clone()))
        .collect();

    let mut seen_freqs = FastHashSet::new();
    let freqs: Vec<(&str, i64, Option<&str>)> = entry
        .frequencies
        .iter()
        .filter_map(|freq| {
            let alias = if freq.dictionary_alias.is_empty() {
                freq.dictionary.as_str()
            } else {
                freq.dictionary_alias.as_str()
            };
            let display = freq.display_value.as_deref();
            let key = (alias, freq.frequency, display);
            seen_freqs.insert(key).then_some((alias, freq.frequency, display))
        })
        .collect();

    if chains.is_empty() && freqs.is_empty() {
        return None;
    }
    let mut row = h_flex().w_full().flex_wrap().items_center().gap_1();
    for chain in chains {
        row = row.child(inflection_tag(&chain));
    }
    for (alias, rank, display) in freqs {
        row = row.child(frequency_tag(alias, rank, display));
    }
    Some(row.into_any_element())
}

#[allow(clippy::too_many_arguments)]
fn render_entry_glossaries(
    id_prefix: &str,
    entry: &TermDictionaryEntry,
    parsed_defs: Option<&[Vec<Vec<DomNode>>]>,
    stylesheets: &StylesheetMap,
    expanded_details: &FastHashSet<String>,
    on_link_click: OnGlossaryLinkClick,
    on_toggle_detail: OnToggleDetail,
    cx: &mut Context<AnkiView>,
) -> AnyElement {
    let mut def_content = v_flex().w_full().gap_2();
    for (def_idx, def) in entry.definitions.iter().enumerate() {
        let dict_name = if def.dictionary_alias.is_empty() {
            &def.dictionary
        } else {
            &def.dictionary_alias
        };
        let dict_stylesheet = stylesheets.get(&def.dictionary).map(Arc::as_ref);
        let parsed_groups = parsed_defs.and_then(|defs| defs.get(def_idx));

        let mut gloss_col = v_flex().w_full().gap_1().pl_2();
        for (g_idx, group) in def.entries.iter().enumerate() {
            let base_id = format!("{id_prefix}-{def_idx}-{g_idx}");
            let gloss_el = match parsed_groups.and_then(|groups| groups.get(g_idx)) {
                Some(parsed_dom) => render_styled_glossary_entry(
                    base_id,
                    group,
                    parsed_dom,
                    dict_stylesheet,
                    false,
                    expanded_details,
                    on_link_click.clone(),
                    on_toggle_detail.clone(),
                    cx,
                ),
                None => render_glossary_entry(
                    base_id,
                    group,
                    false,
                    expanded_details,
                    on_link_click.clone(),
                    on_toggle_detail.clone(),
                    cx,
                ),
            };
            gloss_col = gloss_col.child(gloss_el);
        }

        def_content = def_content.child(
            v_flex()
                .w_full()
                .gap_1()
                .child(h_flex().items_center().gap_1().child(dictionary_tag(dict_name)))
                .child(gloss_col),
        );
    }
    def_content.into_any_element()
}

/// Renders the interactive Anki Card Mockup modal overlay inside [`AnkiView`].
pub fn render_draft_modal(view: &AnkiView, cx: &mut Context<AnkiView>) -> AnyElement {
    let Some(modal) = view.modal.as_ref() else {
        return div().into_any_element();
    };
    let draft_opt = if modal.is_deleted {
        view.deleted_drafts.iter().find(|d| d.id == modal.draft_id)
    } else {
        view.drafts.iter().find(|d| d.id == modal.draft_id)
    };
    let Some(draft) = draft_opt else {
        return div().into_any_element();
    };

    let viewing_rev = modal
        .viewing_revision_id
        .and_then(|rid| modal.revisions.iter().find(|r| r.id == rid));
    let read_only = viewing_rev.is_some() || modal.is_deleted;

    let bg = cx.theme().background;
    let secondary = cx.theme().secondary;
    let border = cx.theme().border;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let primary = cx.theme().primary;
    let accent = cx.theme().accent;

    let display_term = match viewing_rev {
        Some(rev) => rev.term.clone(),
        None if modal.is_deleted || modal.term_picker.is_some() => draft.term.clone(),
        None => modal.term_search.read(cx).value(cx),
    };
    let display_reading = viewing_rev
        .map(|r| r.reading.as_str())
        .unwrap_or(draft.reading.as_str());
    let display_sentence = match viewing_rev {
        Some(rev) => rev.sentence.clone().unwrap_or_default(),
        None if modal.is_deleted => draft.sentence.clone().unwrap_or_default(),
        None => String::new(),
    };
    let display_definition = viewing_rev
        .map(|r| r.definition.as_str())
        .unwrap_or(draft.definition.as_str());
    let display_tags: &[String] = viewing_rev.map(|r| r.tags.as_slice()).unwrap_or(&draft.tags);

    let exists_in_anki = !modal.is_deleted && view.draft_exists_in_anki(&display_term);

    let mut top_left = h_flex().items_center().gap_1p5().child(
        div()
            .text_xs()
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(muted)
            .child(if modal.is_deleted {
                "Deleted Note"
            } else {
                "Saved Note"
            }),
    );
    if modal.is_deleted {
        top_left = top_left.child(Tag::color(ColorName::Amber).small().child("Recently Deleted"));
    } else if exists_in_anki {
        top_left = top_left.child(Tag::color(ColorName::Green).small().child("In Anki"));
    }

    let mut top_right = h_flex().items_center().gap_1p5();
    if !modal.revisions.is_empty() {
        let mut hist_btn = Button::new("draft-modal-history-btn")
            .xsmall()
            .icon(Icon::new(IconName::Clock))
            .label(format!("History ({})", modal.revisions.len()));
        hist_btn = if modal.history_open {
            hist_btn.primary()
        } else {
            hist_btn.outline()
        };
        top_right = top_right.child(hist_btn.on_click(cx.listener(|this, _, _, cx| {
            this.toggle_modal_history(cx);
        })));
    }
    if modal.is_deleted {
        let id = draft.id;
        top_right = top_right
            .child(
                Button::new("draft-modal-restore-deleted")
                    .primary()
                    .xsmall()
                    .icon(Icon::new(IconName::RotateCcw))
                    .label("Restore Note")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.restore_deleted_draft(id, window, cx);
                    })),
            )
            .child(
                Button::new("draft-modal-perm-delete")
                    .danger()
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Trash))
                    .label("Delete Forever")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.permanently_delete_draft(id, window, cx);
                    })),
            );
    } else {
        top_right = top_right.child(render_draft_action_control(
            draft.id,
            display_term.clone(),
            exists_in_anki,
            modal.overwrite_target.clone(),
            "draft-modal-act",
            cx,
        ));
    }
    top_right = top_right.child(
        Button::new("draft-modal-close")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Close))
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_draft_modal(cx);
            })),
    );

    let top_bar = h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .child(top_left)
        .child(top_right);

    let preview_banner = viewing_rev.map(|rev| {
        let rev_id = rev.id;
        let is_deleted = modal.is_deleted;
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .rounded_lg()
            .border_1()
            .border_color(primary)
            .bg(secondary)
            .child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .min_w(px(0.0))
                    .child(Icon::new(IconName::Clock).small().text_color(primary))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(fg)
                            .child(SharedString::from(format!(
                                "{} · {}",
                                rev.reason.label(),
                                format_relative_time(rev.created_at)
                            ))),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1p5()
                    .child(
                        Button::new("draft-modal-back-current")
                            .outline()
                            .xsmall()
                            .label(if is_deleted {
                                "Back to Deleted"
                            } else {
                                "Back to Current"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.select_modal_revision(None, cx);
                            })),
                    )
                    .when(!is_deleted, |row| {
                        row.child(
                            Button::new("draft-modal-restore-rev")
                                .primary()
                                .xsmall()
                                .icon(Icon::new(IconName::RotateCcw))
                                .label("Restore this version")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.restore_modal_revision(rev_id, window, cx);
                                })),
                        )
                    }),
            )
    });

    let image_path = if viewing_rev.is_some() {
        modal.revision_image_path.clone()
    } else {
        modal.preview_image_path.clone()
    };
    let audio_path = if viewing_rev.is_some() {
        modal
            .revision_audio_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
    } else {
        modal
            .preview_audio_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
    };
    let is_playing = modal.is_playing_audio;

    let show_reading = !display_reading.is_empty() && display_reading != display_term;
    let term_width = if image_path.is_some() {
        px(240.0)
    } else {
        px(300.0)
    };
    let word_field = if read_only {
        div()
            .w(term_width)
            .px_3()
            .py_1p5()
            .rounded_md()
            .border_1()
            .border_color(border)
            .bg(secondary)
            .text_xl()
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(fg)
            .child(SharedString::from(if display_term.is_empty() {
                " ".to_string()
            } else {
                display_term.clone()
            }))
            .into_any_element()
    } else {
        div()
            .w(term_width)
            .child(modal.term_search.clone())
            .into_any_element()
    };

    let draft_id = draft.id;
    let entity_for_menu = cx.entity().clone();
    let current_query = (
        display_term.trim().to_string(),
        display_reading.trim().to_string(),
    );
    let wrap_term_audio_hover = |trigger: AnyElement| {
        let entity_for_menu = entity_for_menu.clone();
        let current_query = current_query.clone();
        HoverCard::new(ElementId::Name(
            format!("draft-modal-term-audio-hover-{draft_id}").into(),
        ))
        .anchor(gpui_kit::Anchor::TopLeft)
        .open_delay(Duration::from_millis(120))
        .close_delay(Duration::from_millis(240))
        .p_1()
        .trigger(trigger)
        .content(move |_, window, cx| {
            let (sources_state, selected_url) = match entity_for_menu.read(cx).modal.as_ref() {
                Some(m) => {
                    let st = if m.term_audio_query.as_ref() == Some(&current_query) {
                        m.term_audio_sources.clone()
                    } else {
                        TermAudioSourcesState::NotLoaded
                    };
                    (st, m.selected_term_audio_url.clone())
                }
                None => (TermAudioSourcesState::NotLoaded, None),
            };
            let entity_to_load = entity_for_menu.clone();
            let entity_for_query = entity_for_menu.clone();
            let entity_for_click = entity_for_menu.clone();
            render_term_audio_sources_menu(
                format!("draft-modal-term-audio-{draft_id}"),
                sources_state,
                selected_url,
                move |window, cx| {
                    entity_to_load.update(cx, |this, cx| {
                        this.load_modal_term_audio_sources(window, cx);
                    });
                },
                move |src, window, cx| {
                    entity_for_query.update(cx, |this, cx| {
                        this.query_modal_term_audio_source(src, window, cx);
                    });
                },
                move |cand, window, cx| {
                    entity_for_click.update(cx, |this, cx| {
                        this.select_modal_term_audio_candidate(cand, window, cx);
                    });
                },
                window,
                cx,
            )
        })
    };

    let picker_open = modal.term_picker.is_some();
    let word_card = h_flex()
        .w_full()
        .items_start()
        .gap_2()
        .child(word_field)
        .when(!read_only, |el| {
            let browse_btn = Button::new("draft-modal-browse-entries")
                .xsmall()
                .mt_2()
                .icon(Icon::new(IconName::Layers))
                .tooltip("Switch dictionary entry for this word");
            let browse_btn = if picker_open {
                browse_btn.primary()
            } else {
                browse_btn.outline()
            };
            el.child(browse_btn.on_click(cx.listener(|this, _, _, cx| {
                let Some(modal) = this.modal.as_ref() else {
                    return;
                };
                if modal.term_picker.is_some() {
                    this.clear_modal_term_picker(cx);
                } else {
                    let current = modal.term_search.read(cx).value(cx);
                    this.start_modal_term_lookup(current, cx);
                }
            })))
        })
        .when(show_reading, |el| {
            el.child(
                div()
                    .pt_2()
                    .child(
                        Tag::secondary()
                            .small()
                            .child(SharedString::from(display_reading.to_string())),
                    ),
            )
        });

    let active_entry = if viewing_rev.is_some() {
        modal.revision_parsed_entry.as_ref()
    } else {
        modal.parsed_entry.as_ref()
    };
    let active_doms = if viewing_rev.is_some() {
        modal.revision_parsed_doms.as_ref()
    } else {
        modal.parsed_doms.as_ref()
    };
    let entry_meta_row = active_entry.and_then(render_entry_metadata_badges);

    let mut media_sentence_row = h_flex().w_full().items_start().gap_3();

    let has_term_audio = !display_term.trim().is_empty();
    let term_audio_state = modal.term_audio_state;
    let danger = cx.theme().danger;
    let has_image = image_path.is_some();

    if let Some(img_path) = image_path.clone() {
        let mut img_box = div()
            .relative()
            .w(px(240.0))
            .h(px(144.0))
            .flex_shrink_0()
            .child(
                div()
                    .size_full()
                    .rounded_lg()
                    .overflow_hidden()
                    .border_1()
                    .border_color(border)
                    .bg(gpui_kit::black())
                    .child(img(img_path).size_full().object_fit(ObjectFit::Contain)),
            );

        if has_term_audio || audio_path.is_some() {
            let mut overlay_row = h_flex().absolute().top_2().left_2().items_center().gap_1p5();

            if has_term_audio {
                let overlay_icon = match term_audio_state {
                    TermAudioButtonState::Idle => {
                        Icon::new(IconName::Play).text_color(gpui_kit::rgb(0xfafafa))
                    }
                    TermAudioButtonState::Loading => {
                        Icon::new(IconName::LoaderCircle).text_color(primary)
                    }
                    TermAudioButtonState::Playing(_) => {
                        Icon::new(IconName::Square).text_color(primary)
                    }
                    TermAudioButtonState::Unavailable => {
                        Icon::new(IconName::Play).text_color(danger)
                    }
                };
                let term_pill = div()
                    .id("draft-modal-term-audio-overlay")
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .bg(rgba(0x0f1117cc))
                    .border_1()
                    .border_color(rgba(0xffffff33))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(0x0f1117f0)))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_modal_term_audio(window, cx);
                    }))
                    .child(overlay_icon.small())
                    .into_any_element();
                overlay_row = overlay_row.child(wrap_term_audio_hover(term_pill));
            }

            if let Some(audio) = audio_path.clone() {
                let sentence_pill = div()
                    .id("draft-modal-audio-overlay")
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .bg(rgba(0x0f1117cc))
                    .border_1()
                    .border_color(rgba(0xffffff33))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(0x0f1117f0)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_modal_audio(audio.clone(), cx);
                    }))
                    .child(
                        if is_playing {
                            Icon::new(IconName::Square).text_color(primary)
                        } else {
                            Icon::new(IconName::Play).text_color(gpui_kit::rgb(0xfafafa))
                        }
                        .small(),
                    );
                overlay_row = overlay_row.child(sentence_pill);
            }

            img_box = img_box.child(overlay_row);
        }

        media_sentence_row = media_sentence_row.child(img_box);
    }

    let mut sentence_col = v_flex().flex_1().min_w(px(0.0)).gap_1p5();
    if !has_image && (has_term_audio || audio_path.is_some()) {
        let mut audio_row = h_flex().items_center().gap_1p5();
        if has_term_audio {
            let term_btn = Button::new(ElementId::Name(
                format!("draft-modal-term-audio-btn-{draft_id}").into(),
            ))
            .outline()
            .xsmall()
            .icon(term_audio_button_icon(term_audio_state, cx))
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_modal_term_audio(window, cx);
            }))
            .into_any_element();
            audio_row = audio_row.child(wrap_term_audio_hover(term_btn));
        }
        if let Some(audio) = audio_path {
            audio_row = audio_row.child(
                Button::new("draft-modal-audio-btn")
                    .outline()
                    .xsmall()
                    .icon(if is_playing {
                        Icon::new(IconName::Square).text_color(primary)
                    } else {
                        Icon::new(IconName::Play).text_color(muted)
                    })
                    .tooltip(if is_playing {
                        "Stop sentence audio"
                    } else {
                        "Play sentence audio"
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_modal_audio(audio.clone(), cx);
                    })),
            );
        }
        sentence_col = sentence_col.child(audio_row);
    }

    let sentence_col = sentence_col
        .child(
            div()
                .text_xs()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(muted)
                .child("Sentence"),
        )
        .child(if read_only {
            let is_empty = display_sentence.trim().is_empty();
            div()
                .w_full()
                .min_h(px(76.0))
                .p_2p5()
                .rounded_md()
                .border_1()
                .border_color(border)
                .bg(secondary)
                .text_sm()
                .text_color(if is_empty { muted } else { fg })
                .child(SharedString::from(if is_empty {
                    "No sentence saved.".to_string()
                } else {
                    display_sentence
                }))
                .into_any_element()
        } else {
            Textarea::new(&modal.sentence_input).into_any_element()
        });

    media_sentence_row = media_sentence_row.child(sentence_col);

    let on_link_click: OnGlossaryLinkClick = Arc::new(|_, _, _| {});
    let modal_handle = cx.entity().clone();
    let on_toggle_detail: OnToggleDetail = Arc::new(move |key, _window, cx: &mut App| {
        modal_handle.update(cx, |this, cx| {
            this.toggle_modal_detail(key, cx);
        });
    });

    let picker_active = !read_only && modal.term_picker.is_some();
    let def_content: AnyElement = if let (false, Some(picker)) = (read_only, modal.term_picker.as_ref()) {
        let status_label = if picker.loading {
            format!("Looking up \"{}\"…", picker.query)
        } else if picker.entries.is_empty() {
            format!("No dictionary matches for \"{}\"", picker.query)
        } else {
            let count = picker.entries.len();
            let noun = if count == 1 { "match" } else { "matches" };
            format!("{count} {noun} for \"{}\"", picker.query)
        };

        let header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .pb_2()
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child(SharedString::from(status_label)),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new("draft-modal-picker-keep-custom")
                            .ghost()
                            .xsmall()
                            .label("Keep custom word")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.commit_modal_custom_term(window, cx);
                            })),
                    )
                    .child(
                        Button::new("draft-modal-picker-revert")
                            .outline()
                            .xsmall()
                            .label("Revert")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.revert_modal_term_picker(window, cx);
                            })),
                    ),
            );

        let mut col = v_flex().w_full().gap_2().child(header);
        if picker.loading {
            col = col.child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .py_2()
                    .text_xs()
                    .text_color(muted)
                    .child(Icon::new(IconName::LoaderCircle).small().text_color(primary))
                    .child("Searching dictionaries…"),
            );
        } else if picker.entries.is_empty() {
            col = col.child(
                div()
                    .py_2()
                    .text_xs()
                    .text_color(muted)
                    .child("Try another spelling, click \"Keep custom word\", or press Esc to revert."),
            );
        } else {
            for (idx, entry) in picker.entries.iter().enumerate() {
                let (hw_term, hw_reading) = entry
                    .headwords
                    .first()
                    .map(|hw| (hw.term.as_str(), hw.reading.as_str()))
                    .unwrap_or((picker.query.as_str(), ""));
                let in_anki = view.draft_exists_in_anki(hw_term);
                let is_expanded = picker.expanded_entries.contains(&idx);
                let show_hw_reading = !hw_reading.is_empty() && hw_reading != hw_term;
                let snippet = (!is_expanded)
                    .then(|| entry_first_gloss_snippet(entry))
                    .filter(|s| !s.is_empty());

                let mut toggle_row = h_flex()
                    .id(("draft-modal-picker-toggle", idx))
                    .flex_1()
                    .min_w(px(0.0))
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_modal_picker_entry(idx, cx);
                    }))
                    .child(
                        Icon::new(if is_expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .xsmall()
                        .text_color(muted),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_sm()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(fg)
                            .child(SharedString::from(hw_term.to_string())),
                    );
                if show_hw_reading {
                    toggle_row = toggle_row.child(
                        Tag::secondary()
                            .small()
                            .child(SharedString::from(hw_reading.to_string())),
                    );
                }
                if in_anki {
                    toggle_row = toggle_row
                        .child(Tag::color(ColorName::Green).small().child("In Anki"));
                }
                if let Some(snippet) = snippet {
                    toggle_row = toggle_row.child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_xs()
                            .text_color(muted)
                            .child(SharedString::from(snippet)),
                    );
                }

                let cand_header = h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(toggle_row)
                    .child(
                        Button::new(("draft-modal-picker-use", idx))
                            .primary()
                            .xsmall()
                            .flex_shrink_0()
                            .icon(Icon::new(IconName::Check))
                            .label("Use")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.apply_modal_picker_entry(idx, window, cx);
                            })),
                    );

                let mut cand_card = v_flex()
                    .w_full()
                    .p_2()
                    .gap_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(if is_expanded { primary } else { border })
                    .bg(bg)
                    .child(cand_header);

                if is_expanded {
                    if let Some(meta_row) = render_entry_metadata_badges(entry) {
                        cand_card = cand_card.child(meta_row);
                    }
                    let parsed_defs = picker
                        .parsed_doms
                        .as_ref()
                        .and_then(|entries| entries.get(idx))
                        .map(Vec::as_slice);
                    cand_card = cand_card.child(render_entry_glossaries(
                        &format!("draft-modal-pick-gloss-{}-{idx}", draft.id),
                        entry,
                        parsed_defs,
                        &modal.stylesheets,
                        &modal.expanded_details,
                        on_link_click.clone(),
                        on_toggle_detail.clone(),
                        cx,
                    ));
                }

                col = col.child(cand_card);
            }
        }

        col.into_any_element()
    } else if let Some(entry) = active_entry.filter(|e| !e.definitions.is_empty()) {
        let parsed_defs = active_doms
            .and_then(|entries| entries.first())
            .map(Vec::as_slice);
        render_entry_glossaries(
            &format!("draft-modal-gloss-{}", draft.id),
            entry,
            parsed_defs,
            &modal.stylesheets,
            &modal.expanded_details,
            on_link_click,
            on_toggle_detail,
            cx,
        )
    } else if !display_definition.trim().is_empty() {
        div()
            .text_sm()
            .text_color(fg)
            .child(SharedString::from(display_definition.to_string()))
            .into_any_element()
    } else {
        div()
            .text_xs()
            .text_color(muted)
            .child("No definition saved.")
            .into_any_element()
    };

    let def_card = div()
        .id("draft-modal-def-scroll")
        .w_full()
        .flex_1()
        .min_h(px(110.0))
        .max_h(if picker_active { px(280.0) } else { px(230.0) })
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(if picker_active { primary } else { border })
        .bg(secondary)
        .overflow_y_scrollbar()
        .child(def_content);

    let tags_content = if display_tags.is_empty() {
        div()
            .text_xs()
            .text_color(muted)
            .child("No tags")
            .into_any_element()
    } else {
        let mut row = h_flex().w_full().flex_wrap().items_center().gap_1p5();
        for tag in display_tags {
            row = row.child(
                Tag::secondary()
                    .small()
                    .child(SharedString::from(tag.clone())),
            );
        }
        row.into_any_element()
    };

    let tags_section = v_flex()
        .w_full()
        .gap_1()
        .child(
            div()
                .text_xs()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(muted)
                .child("Tags"),
        )
        .child(tags_content);

    let footer_hint = if viewing_rev.is_some() {
        if modal.is_deleted {
            "Previewing older version — restore note to edit or push"
        } else {
            "Previewing older version — restore to make it current"
        }
    } else if modal.is_deleted {
        "Deleted note — restore to Drafts to edit or push"
    } else if picker_active {
        "Pick a definition to replace this note's word, or Revert to cancel"
    } else {
        "Changes save automatically"
    };

    let main_col = v_flex()
        .flex_1()
        .min_w(px(0.0))
        .gap_3()
        .when_some(preview_banner, |col, banner| col.child(banner))
        .child(word_card)
        .when_some(entry_meta_row, |col, row| col.child(row))
        .child(media_sentence_row)
        .child(def_card)
        .child(tags_section)
        .child(div().text_xs().text_color(muted).child(footer_hint));

    let history_rail = modal.history_open.then(|| {
        let is_current_active = modal.viewing_revision_id.is_none();
        let current_label = if modal.is_deleted {
            "Deleted version"
        } else {
            "Current version"
        };
        let current_snippet = draft
            .sentence
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(draft.term.as_str())
            .to_string();

        let mut list = v_flex().w_full().gap_1p5();
        list = list.child(
            v_flex()
                .id("draft-modal-rev-current")
                .w_full()
                .p_2()
                .gap_0p5()
                .rounded_md()
                .border_1()
                .border_color(if is_current_active { primary } else { border })
                .bg(if is_current_active { accent } else { secondary })
                .cursor_pointer()
                .hover(|s| s.border_color(primary))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.select_modal_revision(None, cx);
                }))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child(current_label),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .text_ellipsis()
                        .line_clamp(1)
                        .child(SharedString::from(current_snippet)),
                ),
        );

        for (idx, rev) in modal.revisions.iter().enumerate() {
            let rev_id = rev.id;
            let active = modal.viewing_revision_id == Some(rev_id);
            let newer = if idx == 0 {
                RevisionCompareTarget::Draft(draft)
            } else {
                RevisionCompareTarget::Revision(&modal.revisions[idx - 1])
            };
            let diff_label = revision_diff_summary(rev, newer);
            let snippet = rev
                .sentence
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(rev.term.as_str())
                .to_string();

            list = list.child(
                v_flex()
                    .id(("draft-modal-rev", rev_id as usize))
                    .w_full()
                    .p_2()
                    .gap_0p5()
                    .rounded_md()
                    .border_1()
                    .border_color(if active { primary } else { border })
                    .bg(if active { accent } else { secondary })
                    .cursor_pointer()
                    .hover(|s| s.border_color(primary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_modal_revision(Some(rev_id), cx);
                    }))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(fg)
                                    .text_ellipsis()
                                    .line_clamp(1)
                                    .child(SharedString::from(rev.reason.label())),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(SharedString::from(format_relative_time(rev.created_at))),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(primary)
                            .text_ellipsis()
                            .line_clamp(1)
                            .child(SharedString::from(diff_label)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .text_ellipsis()
                            .line_clamp(1)
                            .child(SharedString::from(snippet)),
                    ),
            );
        }

        v_flex()
            .w(px(236.0))
            .flex_shrink_0()
            .min_h(px(0.0))
            .max_h(px(560.0))
            .pl_3()
            .border_l_1()
            .border_color(border)
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child("Version History"),
            )
            .child(
                div()
                    .id("draft-modal-history-scroll")
                    .w_full()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scrollbar()
                    .child(list),
            )
    });

    let body = h_flex()
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .items_stretch()
        .gap_3()
        .child(main_col)
        .when_some(history_rail, |row, rail| row.child(rail));

    let dialog = v_flex()
        .id("draft-modal-card")
        .w(if modal.history_open { px(900.0) } else { px(660.0) })
        .max_h(px(720.0))
        .rounded_xl()
        .border_1()
        .border_color(border)
        .bg(bg)
        .shadow_lg()
        .p_4()
        .gap_3()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(top_bar)
        .child(body);

    div()
        .id("draft-modal-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui_kit::black().opacity(0.55))
        .track_focus(&modal.focus_handle)
        .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
            if ev.keystroke.key.eq_ignore_ascii_case("escape")
                && !ev.keystroke.modifiers.platform
                && !ev.keystroke.modifiers.control
                && !ev.keystroke.modifiers.alt
            {
                cx.stop_propagation();
                if this.modal.as_ref().is_some_and(|m| m.term_picker.is_some()) {
                    this.revert_modal_term_picker(window, cx);
                } else {
                    this.close_draft_modal(cx);
                }
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.close_draft_modal(cx);
            }),
        )
        .on_mouse_down(MouseButton::Right, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(dialog)
        .into_any_element()
}
