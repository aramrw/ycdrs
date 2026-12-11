use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    AnyElement, App, AppContext as _, AsyncApp, Context, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ObjectFit, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, StyledImage as _, Subscription, WeakEntity, Window,
    assets::IconName,
    component::{
        ActiveTheme, ColorName, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
        scroll::ScrollableElement,
        tag::Tag,
        v_flex,
    },
    div, img,
    prelude::FluentBuilder as _,
    px, rgba,
};
use parking_lot::Mutex;
use rapidhash::HashSetExt as _;
use yomichan_rs::TermDictionaryEntry;

use crate::FastHashSet;
use crate::css::DomNode;
use crate::drafts::DraftMediaKind;
use crate::glossary::{
    OnGlossaryLinkClick, OnToggleDetail, render_glossary_entry, render_styled_glossary_entry,
};
use crate::lookup_view::badges::dictionary_tag;
use crate::service::{StylesheetMap, parse_outcome_doms};

use super::drafts_tab::render_draft_action_control;
use super::{AnkiView, AnkiViewEvent};

/// State for the interactive Anki Card Mockup modal in [`AnkiView`].
pub(crate) struct DraftModalState {
    pub draft_id: i64,
    pub term_input: gpui_kit::Entity<InputState>,
    pub sentence_input: gpui_kit::Entity<TextareaState>,
    pub parsed_entry: Option<TermDictionaryEntry>,
    pub parsed_doms: Option<Arc<Vec<Vec<Vec<Vec<DomNode>>>>>>,
    pub stylesheets: Arc<StylesheetMap>,
    pub expanded_details: FastHashSet<String>,
    pub preview_image_path: Option<PathBuf>,
    pub preview_audio_path: Option<PathBuf>,
    pub focus_handle: FocusHandle,
    pub is_playing_audio: bool,
    audio_child: Arc<Mutex<Option<Child>>>,
    _subs: Vec<Subscription>,
}

impl DraftModalState {
    pub(crate) fn stop_audio(&self) {
        let mut guard = self.audio_child.lock();
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for DraftModalState {
    fn drop(&mut self) {
        self.stop_audio();
    }
}

impl AnkiView {
    pub(crate) fn open_draft_modal(
        &mut self,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_draft_modal(cx);

        let Some(draft) = self.drafts.iter().find(|d| d.id == id).cloned() else {
            return;
        };

        let term_val = draft.term.clone();
        let term_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("Word…");
            st.set_value(term_val, window, cx);
            st
        });

        let sentence_val = draft.sentence.clone().unwrap_or_default();
        let sentence_input = cx.new(|cx| {
            let mut st = TextareaState::new(window, cx)
                .soft_wrap(true)
                .auto_grow(3, 6)
                .placeholder("Sentence…");
            st.set_value(sentence_val, window, cx);
            st
        });

        let term_sub = cx.subscribe(&term_input, |this, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                let updated_term = state.read(cx).value().to_string();
                this.auto_save_modal(cx);
                this.check_single_draft_duplicate(updated_term, cx);
            }
        });
        let sentence_sub = cx.subscribe(&sentence_input, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.auto_save_modal(cx);
            }
        });

        let parsed_entry = draft
            .serialized_entry_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<TermDictionaryEntry>(raw).ok());
        let parsed_doms = parsed_entry
            .as_ref()
            .map(|entry| parse_outcome_doms(std::slice::from_ref(entry)));
        let stylesheets = self.ycd.load_compiled_stylesheets();
        let preview_image_path = self
            .drafts_db
            .materialize_media_file(id, DraftMediaKind::Image, draft.image_path.as_deref())
            .ok()
            .flatten();
        let preview_audio_path = self
            .drafts_db
            .materialize_media_file(id, DraftMediaKind::Audio, draft.audio_path.as_deref())
            .ok()
            .flatten();

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        self.modal = Some(DraftModalState {
            draft_id: id,
            term_input,
            sentence_input,
            parsed_entry,
            parsed_doms,
            stylesheets,
            expanded_details: FastHashSet::new(),
            preview_image_path,
            preview_audio_path,
            focus_handle,
            is_playing_audio: false,
            audio_child: Arc::new(Mutex::new(None)),
            _subs: vec![term_sub, sentence_sub],
        });

        // Always perform a single-note duplicate check when opening a saved note.
        self.check_single_draft_duplicate(draft.term, cx);
        cx.notify();
    }

    pub(crate) fn auto_save_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = &self.modal else {
            return;
        };
        let draft_id = modal.draft_id;
        let new_term = modal.term_input.read(cx).value().to_string();
        let new_sentence_raw = modal.sentence_input.read(cx).value().to_string();
        let new_sentence = (!new_sentence_raw.trim().is_empty())
            .then(|| new_sentence_raw.trim().to_string());

        let Some(draft) = self.drafts.iter_mut().find(|d| d.id == draft_id) else {
            return;
        };
        if draft.term == new_term && draft.sentence == new_sentence {
            return;
        }

        if let Err(err) =
            self.drafts_db
                .update_term_and_sentence(draft_id, &new_term, new_sentence.as_deref())
        {
            tracing::warn!("Failed to auto-save draft {draft_id}: {err}");
            return;
        }

        draft.term = new_term;
        draft.sentence = new_sentence;
        cx.emit(AnkiViewEvent::DraftsChanged);
        cx.notify();
    }

    pub(crate) fn close_draft_modal(&mut self, cx: &mut Context<Self>) {
        if self.modal.is_none() {
            return;
        }
        self.auto_save_modal(cx);
        if let Some(modal) = self.modal.take() {
            modal.stop_audio();
        }
        cx.notify();
    }

    pub(crate) fn toggle_modal_audio(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        if modal.is_playing_audio {
            modal.stop_audio();
            modal.is_playing_audio = false;
            cx.notify();
            return;
        }

        modal.stop_audio();

        #[cfg(target_os = "macos")]
        let spawn_res = Command::new("afplay")
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();

        #[cfg(not(target_os = "macos"))]
        let spawn_res = Command::new("ffplay")
            .args(["-nodisp", "-autoexit", "-loglevel", "quiet", &path])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();

        let Ok(child) = spawn_res else {
            return;
        };

        let child_slot = modal.audio_child.clone();
        *child_slot.lock() = Some(child);
        modal.is_playing_audio = true;
        let target_id = modal.draft_id;
        cx.notify();

        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(80))
                        .await;
                    let finished = {
                        let mut guard = child_slot.lock();
                        match guard.as_mut() {
                            Some(child) => match child.try_wait() {
                                Ok(Some(_)) | Err(_) => {
                                    *guard = None;
                                    true
                                }
                                Ok(None) => false,
                            },
                            None => true,
                        }
                    };
                    if finished {
                        let _ = this.update(&mut cx, |this, cx| {
                            if let Some(modal) = this.modal.as_mut() {
                                if modal.draft_id == target_id && modal.is_playing_audio {
                                    modal.is_playing_audio = false;
                                    cx.notify();
                                }
                            }
                        });
                        break;
                    }
                }
            }
        })
        .detach();
    }

    pub(crate) fn toggle_modal_detail(&mut self, key: String, cx: &mut Context<Self>) {
        if let Some(modal) = self.modal.as_mut() {
            if !modal.expanded_details.insert(key.clone()) {
                modal.expanded_details.remove(&key);
            }
            cx.notify();
        }
    }
}

/// Renders the interactive Anki Card Mockup modal overlay inside [`AnkiView`].
pub fn render_draft_modal(view: &AnkiView, cx: &mut Context<AnkiView>) -> AnyElement {
    let Some(modal) = view.modal.as_ref() else {
        return div().into_any_element();
    };
    let Some(draft) = view.drafts.iter().find(|d| d.id == modal.draft_id) else {
        return div().into_any_element();
    };

    let bg = cx.theme().background;
    let secondary = cx.theme().secondary;
    let border = cx.theme().border;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;

    let current_term = modal.term_input.read(cx).value().to_string();
    let exists_in_anki = view.draft_exists_in_anki(&current_term);

    let mut top_left = h_flex().items_center().gap_1p5().child(
        div()
            .text_xs()
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(muted)
            .child("Saved Note"),
    );
    if exists_in_anki {
        top_left = top_left.child(Tag::color(ColorName::Green).small().child("In Anki"));
    }

    let top_bar = h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .child(top_left)
        .child(
            h_flex()
                .items_center()
                .gap_1p5()
                .child(render_draft_action_control(
                    draft.id,
                    current_term.clone(),
                    exists_in_anki,
                    "draft-modal-act",
                    cx,
                ))
                .child(
                    Button::new("draft-modal-close")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Close))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_draft_modal(cx);
                        })),
                ),
        );

    let show_reading = !draft.reading.is_empty() && draft.reading != current_term;
    let word_card = h_flex()
        .w_full()
        .justify_center()
        .child(
            v_flex()
                .min_w(px(240.0))
                .max_w(px(360.0))
                .items_center()
                .gap_1()
                .px_3()
                .py_2()
                .rounded_lg()
                .border_1()
                .border_color(border)
                .bg(secondary)
                .when(show_reading, |el| {
                    el.child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .bg(bg)
                            .border_1()
                            .border_color(border)
                            .text_xs()
                            .text_color(muted)
                            .child(SharedString::from(draft.reading.clone())),
                    )
                })
                .child(div().w_full().child(Input::new(&modal.term_input))),
        );

    let image_path = modal.preview_image_path.clone();
    let audio_path = modal
        .preview_audio_path
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned());
    let is_playing = modal.is_playing_audio;

    let mut media_sentence_row = h_flex().w_full().items_start().gap_3();

    if let Some(img_path) = image_path.clone() {
        let mut img_box = div()
            .relative()
            .w(px(240.0))
            .h(px(144.0))
            .flex_shrink_0()
            .rounded_lg()
            .overflow_hidden()
            .border_1()
            .border_color(border)
            .bg(gpui_kit::black())
            .child(
                img(img_path)
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            );

        if let Some(audio) = audio_path.clone() {
            img_box = img_box.child(
                div()
                    .id("draft-modal-audio-overlay")
                    .absolute()
                    .top_2()
                    .left_2()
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
                        Icon::new(if is_playing {
                            IconName::Square
                        } else {
                            IconName::Play
                        })
                        .small()
                        .text_color(gpui_kit::rgb(0xfafafa)),
                    ),
            );
        }

        media_sentence_row = media_sentence_row.child(img_box);
    }

    let mut sentence_col = v_flex().flex_1().min_w(px(0.0)).gap_1p5();
    if image_path.is_none() {
        if let Some(audio) = audio_path {
            sentence_col = sentence_col.child(
                h_flex().child(
                    Button::new("draft-modal-audio-btn")
                        .outline()
                        .xsmall()
                        .icon(Icon::new(if is_playing {
                            IconName::Square
                        } else {
                            IconName::Play
                        }))
                        .label(if is_playing { "Stop Audio" } else { "Play Audio" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_modal_audio(audio.clone(), cx);
                        })),
                ),
            );
        }
    }
    sentence_col = sentence_col
        .child(
            div()
                .text_xs()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(muted)
                .child("Sentence"),
        )
        .child(Textarea::new(&modal.sentence_input));

    media_sentence_row = media_sentence_row.child(sentence_col);

    let on_link_click: OnGlossaryLinkClick = Arc::new(|_, _, _| {});
    let modal_handle = cx.entity().clone();
    let on_toggle_detail: OnToggleDetail = Arc::new(move |key, _window, cx: &mut App| {
        modal_handle.update(cx, |this, cx| {
            this.toggle_modal_detail(key, cx);
        });
    });

    let mut def_content = v_flex().w_full().gap_2();
    if let Some(entry) = modal.parsed_entry.as_ref().filter(|e| !e.definitions.is_empty()) {
        let parsed_defs = modal
            .parsed_doms
            .as_ref()
            .and_then(|entries| entries.first())
            .map(Vec::as_slice);

        for (def_idx, def) in entry.definitions.iter().enumerate() {
            let dict_name = if def.dictionary_alias.is_empty() {
                &def.dictionary
            } else {
                &def.dictionary_alias
            };
            let dict_stylesheet = modal.stylesheets.get(&def.dictionary).map(Arc::as_ref);
            let parsed_groups = parsed_defs.and_then(|defs| defs.get(def_idx));

            let mut gloss_col = v_flex().w_full().gap_1().pl_2();
            for (g_idx, group) in def.entries.iter().enumerate() {
                let base_id = format!("draft-modal-gloss-{}-{}-{}", draft.id, def_idx, g_idx);
                let gloss_el = match parsed_groups.and_then(|groups| groups.get(g_idx)) {
                    Some(parsed_dom) => render_styled_glossary_entry(
                        base_id,
                        group,
                        parsed_dom,
                        dict_stylesheet,
                        false,
                        &modal.expanded_details,
                        on_link_click.clone(),
                        on_toggle_detail.clone(),
                        cx,
                    ),
                    None => render_glossary_entry(
                        base_id,
                        group,
                        false,
                        &modal.expanded_details,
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
    } else if !draft.definition.trim().is_empty() {
        def_content = def_content.child(
            div()
                .text_sm()
                .text_color(fg)
                .child(SharedString::from(draft.definition.clone())),
        );
    } else {
        def_content = def_content.child(
            div()
                .text_xs()
                .text_color(muted)
                .child("No definition saved."),
        );
    }

    let def_card = div()
        .id("draft-modal-def-scroll")
        .w_full()
        .flex_1()
        .min_h(px(110.0))
        .max_h(px(230.0))
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .overflow_y_scrollbar()
        .child(def_content);

    let tags_box = div()
        .w_full()
        .px_3()
        .py_2()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(if draft.tags.is_empty() {
            div()
                .text_xs()
                .text_color(muted)
                .child("No tags")
                .into_any_element()
        } else {
            let mut row = h_flex().w_full().flex_wrap().items_center().gap_1p5();
            for tag in &draft.tags {
                row = row.child(
                    Tag::secondary()
                        .small()
                        .child(SharedString::from(tag.clone())),
                );
            }
            row.into_any_element()
        });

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
        .child(tags_box);

    let dialog = v_flex()
        .id("draft-modal-card")
        .w(px(660.0))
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
        .child(word_card)
        .child(media_sentence_row)
        .child(def_card)
        .child(tags_section)
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .child("Edits to word & sentence save automatically · Esc to close"),
        );

    div()
        .id("draft-modal-backdrop")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui_kit::black().opacity(0.55))
        .track_focus(&modal.focus_handle)
        .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
            if ev.keystroke.key.eq_ignore_ascii_case("escape")
                && !ev.keystroke.modifiers.platform
                && !ev.keystroke.modifiers.control
                && !ev.keystroke.modifiers.alt
            {
                cx.stop_propagation();
                this.close_draft_modal(cx);
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.close_draft_modal(cx);
            }),
        )
        .child(dialog)
        .into_any_element()
}
