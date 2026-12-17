use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    AnyElement, App, AsyncApp, ClipboardItem, Context, ElementId, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window,
    assets::IconName,
    base::SelectableText,
    component::{
        ActiveTheme, Colorize as _, Icon, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants as _},
        h_flex,
        hover_card::HoverCard,
        notification::Notification,
        scroll::ScrollableElement,
        tag::Tag,
        v_flex,
    },
    div, hsla, px,
};
use rapidhash::HashSetExt as _;
use yomichan_importer::dictionary_database::Pronunciation;
use yomichan_rs::TermDictionaryEntry;
use yomichan_rs::anki::{DefinitionFormat, format_definitions, format_definitions_with_styles};
use yomichan_rs::audio::{ResolvedAudio, SourceResolution};

use crate::anki_cache::{SessionTermActivity, SharedSessionMinedTerms};
use crate::css::DomNode;
use crate::glossary::{
    OnGlossaryLinkClick, OnToggleDetail, render_glossary_entry_with_order,
    render_styled_glossary_entry_with_order,
};
use crate::service::{SharedYomichan, StylesheetMap};
use crate::toast::push_toast;
use crate::{FastHashMap, FastHashSet};

use super::badges::{
    dictionary_tag, frequency_tag, inflection_tag, inflection_toggle_tag, pitch_tag,
};
use super::{LookupResultsEvent, LookupResultsView, MineMode};

const MAX_VISIBLE_INFLECTIONS: usize = 2;

/// Curated 8-step hue cycle (degrees) starting at Yomitan pink (`330°`) and skipping
/// the green band (`80°..=175°`) so session-mined states never collide with pre-existing Anki green.
const SESSION_MINED_HUES_DEG: [f32; 8] = [330.0, 304.0, 278.0, 252.0, 222.0, 194.0, 350.0, 38.0];

/// Theme-aware Yomitan-pink accent color that progressively shifts hue as `count` increases.
pub(crate) fn session_mined_accent_color(count: u32, is_dark: bool) -> gpui_kit::Hsla {
    let idx = (count.saturating_sub(1) as usize) % SESSION_MINED_HUES_DEG.len();
    let h = SESSION_MINED_HUES_DEG[idx] / 360.0;
    if is_dark {
        hsla(h, 0.85, 0.72, 1.0)
    } else {
        hsla(h, 0.78, 0.46, 1.0)
    }
}

fn session_mined_button_variant(count: u32, cx: &App) -> ButtonCustomVariant {
    let base = session_mined_accent_color(count, cx.theme().mode.is_dark());
    let transparent = cx.theme().transparent;
    ButtonCustomVariant::new(cx)
        .color(base)
        .foreground(base)
        .hover(base.mix_oklab(transparent, 0.3))
        .active(base.mix_oklab(transparent, 0.4))
}

fn entry_matches_terms(entry: &TermDictionaryEntry, terms: &FastHashSet<String>) -> bool {
    entry
        .headwords
        .iter()
        .any(|hw| terms.contains(&hw.term) || terms.contains(&hw.term.to_lowercase()))
}

fn hover_menu_row(
    id: impl Into<ElementId>,
    icon: IconName,
    label: &'static str,
    fg: gpui_kit::Hsla,
    hover_bg: gpui_kit::Hsla,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    h_flex()
        .id(id.into())
        .w_full()
        .items_center()
        .gap_1p5()
        .px_2()
        .py_1()
        .rounded_sm()
        .cursor_pointer()
        .whitespace_nowrap()
        .text_xs()
        .text_color(fg)
        .hover(move |s| s.bg(hover_bg))
        .child(Icon::new(icon).xsmall())
        .child(label)
}

/// Audio button playback state for an entry card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AudioButtonState {
    Idle,
    Loading,
    Playing(u64),
    Unavailable,
}

/// Resolution state for the Yomitan-style speaker picker menu.
#[derive(Clone, Debug)]
enum AudioSourcesState {
    NotLoaded,
    Loading,
    Loaded(Vec<SourceResolution>),
    Error(String),
}

fn speaker_menu_row(
    id: impl Into<ElementId>,
    icon: IconName,
    icon_color: gpui_kit::Hsla,
    label: impl Into<SharedString>,
    fg: gpui_kit::Hsla,
    hover_bg: Option<gpui_kit::Hsla>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let mut row = h_flex()
        .id(id.into())
        .w_full()
        .items_center()
        .gap_1p5()
        .px_2()
        .py_1()
        .rounded_sm()
        .whitespace_nowrap()
        .text_xs()
        .text_color(fg)
        .child(Icon::new(icon).xsmall().text_color(icon_color))
        .child(label.into());
    if let Some(bg) = hover_bg {
        row = row.cursor_pointer().hover(move |s| s.bg(bg));
    }
    row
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
    session_activity: Option<SessionTermActivity>,
    mine_flash_label: Option<String>,
    mine_flash_gen: u64,
    copied_feedback: bool,
    copied_gen: u64,
    audio_state: AudioButtonState,
    audio_gen: u64,
    audio_sources: AudioSourcesState,
    selected_audio_url: Option<String>,
    expanded_details: FastHashSet<String>,
    inflections_expanded: bool,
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
        session_mined: &FastHashMap<String, SessionTermActivity>,
        parent: WeakEntity<LookupResultsView>,
    ) -> Self {
        let exists_in_anki = entry_matches_terms(&entry, existing_anki_terms);
        let is_in_drafts = entry_matches_terms(&entry, drafted_terms);
        let session_activity = SharedSessionMinedTerms::lookup_entry_activity(&entry, session_mined);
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
            session_activity,
            mine_flash_label: None,
            mine_flash_gen: 0,
            copied_feedback: false,
            copied_gen: 0,
            audio_state: AudioButtonState::Idle,
            audio_gen: 0,
            audio_sources: AudioSourcesState::NotLoaded,
            selected_audio_url: None,
            expanded_details: FastHashSet::new(),
            inflections_expanded: false,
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

    pub(super) fn sync_session_mined(
        &mut self,
        terms: &FastHashMap<String, SessionTermActivity>,
        cx: &mut Context<Self>,
    ) {
        let next = SharedSessionMinedTerms::lookup_entry_activity(&self.entry, terms);
        if self.session_activity != next {
            self.session_activity = next;
            cx.notify();
        }
    }

    pub(super) fn flash_mine_feedback(&mut self, label: String, cx: &mut Context<Self>) {
        self.mine_flash_label = Some(label);
        self.mine_flash_gen = self.mine_flash_gen.wrapping_add(1);
        let gen = self.mine_flash_gen;
        cx.notify();

        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                cx.background_executor()
                    .timer(Duration::from_millis(1500))
                    .await;
                let _ = this.update(&mut cx, |this, cx| {
                    if this.mine_flash_gen == gen && this.mine_flash_label.is_some() {
                        this.mine_flash_label = None;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn toggle_detail(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.expanded_details.insert(key.clone()) {
            self.expanded_details.remove(&key);
        }
        cx.notify();
    }

    fn copy_definitions(
        &mut self,
        format: DefinitionFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = match format {
            DefinitionFormat::PlainText => {
                format_definitions(&self.entry, DefinitionFormat::PlainText)
            }
            DefinitionFormat::Html => {
                let raw_styles = cx
                    .try_global::<SharedYomichan>()
                    .map(|ycd| ycd.load_raw_stylesheets());
                let empty = HashMap::new();
                let styles_ref = raw_styles.as_deref().unwrap_or(&empty);
                format_definitions_with_styles(&self.entry, DefinitionFormat::Html, styles_ref)
            }
        };

        if content.trim().is_empty() {
            push_toast(window, cx, Notification::warning("No definitions to copy."));
            return;
        }

        cx.write_to_clipboard(ClipboardItem::new_string(content));
        let toast_msg = match format {
            DefinitionFormat::PlainText => "Copied definitions as text.",
            DefinitionFormat::Html => "Copied definitions as HTML.",
        };
        push_toast(window, cx, Notification::success(toast_msg));

        self.copied_feedback = true;
        self.copied_gen = self.copied_gen.wrapping_add(1);
        let gen = self.copied_gen;
        cx.notify();

        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                cx.background_executor()
                    .timer(Duration::from_millis(1500))
                    .await;
                let _ = this.update(&mut cx, |this, cx| {
                    if this.copied_gen == gen && this.copied_feedback {
                        this.copied_feedback = false;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn toggle_term_audio(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.audio_state {
            AudioButtonState::Playing(_) => {
                crate::term_audio::stop_audio();
                self.audio_gen = self.audio_gen.wrapping_add(1);
                self.audio_state = AudioButtonState::Idle;
                cx.notify();
                return;
            }
            AudioButtonState::Loading => return,
            AudioButtonState::Idle | AudioButtonState::Unavailable => {}
        }

        let Some(hw) = self.entry.headwords.first() else {
            return;
        };
        let term = hw.term.clone();
        let reading = hw.reading.clone();
        if term.trim().is_empty() {
            return;
        }
        let Some(ycd) = cx.try_global::<SharedYomichan>().cloned() else {
            return;
        };

        self.audio_gen = self.audio_gen.wrapping_add(1);
        let gen = self.audio_gen;
        self.audio_state = AudioButtonState::Loading;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let term_bg = term.clone();
            let reading_bg = reading.clone();
            let play_res = cx
                .background_executor()
                .spawn(async move {
                    let (audio, volume) =
                        crate::term_audio::fetch_term_audio(&ycd, &term_bg, &reading_bg)?;
                    let audio_url = audio.url.clone();
                    let playback_id = crate::term_audio::play_audio(&audio, volume)?;
                    Ok::<(u64, String), String>((playback_id, audio_url))
                })
                .await;

            match play_res {
                Ok((playback_id, audio_url)) => {
                    let _ = this.update_in(cx, |this, _window, cx| {
                        this.selected_audio_url = Some(audio_url);
                        if this.audio_gen == gen {
                            this.audio_state = AudioButtonState::Playing(playback_id);
                        }
                        cx.notify();
                    });
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(80))
                            .await;
                        if !crate::term_audio::is_playback_active(playback_id) {
                            break;
                        }
                    }
                    let _ = this.update_in(cx, |this, _window, cx| {
                        if this.audio_state == AudioButtonState::Playing(playback_id) {
                            this.audio_state = AudioButtonState::Idle;
                            cx.notify();
                        }
                    });
                }
                Err(err) => {
                    let _ = this.update_in(cx, |this, window, cx| {
                        if this.audio_gen == gen {
                            this.audio_state = AudioButtonState::Unavailable;
                            push_toast(
                                window,
                                cx,
                                Notification::warning(format!("Audio unavailable for '{term}': {err}")),
                            );
                            cx.notify();
                        }
                    });
                    cx.background_executor()
                        .timer(Duration::from_secs(2))
                        .await;
                    let _ = this.update_in(cx, |this, _window, cx| {
                        if this.audio_gen == gen
                            && this.audio_state == AudioButtonState::Unavailable
                        {
                            this.audio_state = AudioButtonState::Idle;
                            cx.notify();
                        }
                    });
                }
            }
        })
        .detach();
    }

    fn load_audio_sources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.audio_sources, AudioSourcesState::NotLoaded) {
            return;
        }
        let Some(hw) = self.entry.headwords.first() else {
            return;
        };
        let term = hw.term.clone();
        let reading = hw.reading.clone();
        if term.trim().is_empty() {
            return;
        }
        let Some(ycd) = cx.try_global::<SharedYomichan>().cloned() else {
            return;
        };

        self.audio_sources = AudioSourcesState::Loading;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let term_bg = term.clone();
            let reading_bg = reading.clone();
            let ycd_bg = ycd.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    let list = crate::term_audio::resolve_term_audio_sources(
                        &ycd_bg,
                        &term_bg,
                        &reading_bg,
                    )?;
                    let preferred =
                        crate::term_audio::get_preferred_url(&ycd_bg, &term_bg, &reading_bg);
                    Ok::<(Vec<SourceResolution>, Option<String>), String>((list, preferred))
                })
                .await;

            let _ = this.update_in(cx, |this, _window, cx| {
                match res {
                    Ok((list, preferred)) => {
                        if this.selected_audio_url.is_none() {
                            this.selected_audio_url = preferred;
                        }
                        this.audio_sources = AudioSourcesState::Loaded(list);
                    }
                    Err(err) => {
                        this.audio_sources = AudioSourcesState::Error(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn play_audio_candidate(
        &mut self,
        candidate: ResolvedAudio,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hw) = self.entry.headwords.first() else {
            return;
        };
        let term = hw.term.clone();
        let reading = hw.reading.clone();
        if term.trim().is_empty() {
            return;
        }
        let Some(ycd) = cx.try_global::<SharedYomichan>().cloned() else {
            return;
        };

        self.audio_gen = self.audio_gen.wrapping_add(1);
        let gen = self.audio_gen;
        self.audio_state = AudioButtonState::Loading;
        self.selected_audio_url = Some(candidate.url.clone());
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let term_bg = term.clone();
            let reading_bg = reading.clone();
            let cand_url = candidate.url.clone();
            let play_res = cx
                .background_executor()
                .spawn(async move {
                    let (audio, volume) = crate::term_audio::fetch_candidate_and_pin(
                        &ycd,
                        &candidate,
                        &term_bg,
                        &reading_bg,
                    )?;
                    crate::term_audio::play_audio(&audio, volume)
                })
                .await;

            match play_res {
                Ok(playback_id) => {
                    let _ = this.update_in(cx, |this, _window, cx| {
                        this.selected_audio_url = Some(cand_url);
                        if this.audio_gen == gen {
                            this.audio_state = AudioButtonState::Playing(playback_id);
                        }
                        cx.notify();
                    });
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(80))
                            .await;
                        if !crate::term_audio::is_playback_active(playback_id) {
                            break;
                        }
                    }
                    let _ = this.update_in(cx, |this, _window, cx| {
                        if this.audio_state == AudioButtonState::Playing(playback_id) {
                            this.audio_state = AudioButtonState::Idle;
                            cx.notify();
                        }
                    });
                }
                Err(err) => {
                    let _ = this.update_in(cx, |this, window, cx| {
                        if this.audio_gen == gen {
                            this.audio_state = AudioButtonState::Unavailable;
                            push_toast(
                                window,
                                cx,
                                Notification::warning(format!("Audio unavailable for '{term}': {err}")),
                            );
                            cx.notify();
                        }
                    });
                    cx.background_executor()
                        .timer(Duration::from_secs(2))
                        .await;
                    let _ = this.update_in(cx, |this, _window, cx| {
                        if this.audio_gen == gen
                            && this.audio_state == AudioButtonState::Unavailable
                        {
                            this.audio_state = AudioButtonState::Idle;
                            cx.notify();
                        }
                    });
                }
            }
        })
        .detach();
    }
}

impl Render for EntryCardView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let secondary = cx.theme().secondary;
        let success = cx.theme().success;

        let entry = &self.entry;
        let entry_idx = self.entry_idx;
        let history_depth = self.history_depth;
        let exists_in_anki = self.exists_in_anki;
        let is_in_drafts = self.is_in_drafts;
        let anki_status = self.anki_status.as_deref();

        let mut doc_order = (entry_idx as u64).saturating_mul(100_000);
        let mut headwords_group = h_flex().flex_wrap().items_baseline().gap_2();
        for (hw_idx, hw) in entry.headwords.iter().take(4).enumerate() {
            let mut hw_block = h_flex().items_baseline().gap_1();
            if hw_idx > 0 {
                hw_block = hw_block.child(div().text_sm().text_color(muted).child("・"));
            }
            let term_order = doc_order;
            doc_order = doc_order.saturating_add(1);
            hw_block = hw_block.child(
                div()
                    .text_lg()
                    .font_weight(gpui_kit::FontWeight::BOLD)
                    .text_color(fg)
                    .child(
                        SelectableText::new(
                            ElementId::Name(
                                format!(
                                    "hw-term-{}-{}-{}-{}",
                                    self.card_gen, history_depth, entry_idx, hw_idx
                                )
                                .into(),
                            ),
                            SharedString::from(hw.term.clone()),
                        )
                        .document_order(term_order),
                    ),
            );
            if !hw.reading.is_empty() && hw.reading != hw.term {
                let reading_order = doc_order;
                doc_order = doc_order.saturating_add(1);
                hw_block = hw_block.child(
                    div().text_sm().text_color(muted).child(
                        SelectableText::new(
                            ElementId::Name(
                                format!(
                                    "hw-reading-{}-{}-{}-{}",
                                    self.card_gen, history_depth, entry_idx, hw_idx
                                )
                                .into(),
                            ),
                            SharedString::from(format!("【{}】", hw.reading)),
                        )
                        .document_order(reading_order),
                    ),
                );
            }
            headwords_group = headwords_group.child(hw_block);
        }

        let copy_icon = if self.copied_feedback {
            Icon::new(IconName::Check).text_color(success)
        } else {
            Icon::new(IconName::Copy).text_color(muted)
        };
        let copy_trigger = Button::new(ElementId::Name(
            format!("copy-defs-btn-{}-{entry_idx}", self.card_gen).into(),
        ))
        .ghost()
        .xsmall()
        .icon(copy_icon)
        .on_click(cx.listener(|this, _, window, cx| {
            this.copy_definitions(DefinitionFormat::PlainText, window, cx);
        }));

        let card_copy_text = cx.entity().clone();
        let card_copy_html = cx.entity().clone();
        let copy_control = HoverCard::new(ElementId::Name(
            format!("copy-actions-hover-{}-{entry_idx}", self.card_gen).into(),
        ))
        .anchor(gpui_kit::Anchor::TopLeft)
        .open_delay(Duration::from_millis(90))
        .close_delay(Duration::from_millis(240))
        .p_1()
        .trigger(copy_trigger)
        .content(move |_, _, cx| {
            let item_fg = cx.theme().foreground;
            let item_hover = cx.theme().accent;
            let e_text = card_copy_text.clone();
            let e_html = card_copy_html.clone();

            v_flex()
                .gap_0p5()
                .child(
                    hover_menu_row(
                        ("hover-copy-text", entry_idx),
                        IconName::FileText,
                        "Copy as Text",
                        item_fg,
                        item_hover,
                    )
                    .on_click(move |_, window, cx| {
                        e_text.update(cx, |this, cx| {
                            this.copy_definitions(DefinitionFormat::PlainText, window, cx);
                        });
                    }),
                )
                .child(
                    hover_menu_row(
                        ("hover-copy-html", entry_idx),
                        IconName::Code,
                        "Copy as HTML",
                        item_fg,
                        item_hover,
                    )
                    .on_click(move |_, window, cx| {
                        e_html.update(cx, |this, cx| {
                            this.copy_definitions(DefinitionFormat::Html, window, cx);
                        });
                    }),
                )
        });

        let primary_term = entry
            .headwords
            .first()
            .map(|hw| hw.term.clone())
            .unwrap_or_default();

        let audio_icon = match self.audio_state {
            AudioButtonState::Idle => Icon::new(IconName::Play).text_color(muted),
            AudioButtonState::Loading => {
                Icon::new(IconName::LoaderCircle).text_color(cx.theme().primary)
            }
            AudioButtonState::Playing(_) => {
                Icon::new(IconName::Square).text_color(cx.theme().primary)
            }
            AudioButtonState::Unavailable => {
                Icon::new(IconName::Play).text_color(cx.theme().danger)
            }
        };
        let audio_trigger = Button::new(ElementId::Name(
            format!("play-audio-btn-{}-{entry_idx}", self.card_gen).into(),
        ))
        .ghost()
        .xsmall()
        .icon(audio_icon)
        .on_click(cx.listener(|this, _, window, cx| {
            this.toggle_term_audio(window, cx);
        }));

        let card_for_audio_menu = cx.entity().clone();
        let card_gen = self.card_gen;
        let audio_control = HoverCard::new(ElementId::Name(
            format!("audio-sources-hover-{}-{entry_idx}", self.card_gen).into(),
        ))
        .anchor(gpui_kit::Anchor::TopLeft)
        .open_delay(Duration::from_millis(120))
        .close_delay(Duration::from_millis(240))
        .p_1()
        .trigger(audio_trigger)
        .content(move |_, window, cx| {
            let item_fg = cx.theme().foreground;
            let item_muted = cx.theme().muted_foreground;
            let item_hover = cx.theme().accent;
            let item_success = cx.theme().success;
            let item_danger = cx.theme().danger;

            let (sources_state, selected_url) = {
                let guard = card_for_audio_menu.read(cx);
                (guard.audio_sources.clone(), guard.selected_audio_url.clone())
            };

            match sources_state {
                AudioSourcesState::NotLoaded => {
                    let card_to_load = card_for_audio_menu.clone();
                    window.defer(cx, move |window, cx| {
                        card_to_load.update(cx, |this, cx| {
                            this.load_audio_sources(window, cx);
                        });
                    });
                    speaker_menu_row(
                        ElementId::Name(format!("audio-loading-{card_gen}-{entry_idx}").into()),
                        IconName::LoaderCircle,
                        item_muted,
                        "Loading audio sources…",
                        item_muted,
                        None,
                    )
                    .into_any_element()
                }
                AudioSourcesState::Loading => speaker_menu_row(
                    ElementId::Name(format!("audio-loading-{card_gen}-{entry_idx}").into()),
                    IconName::LoaderCircle,
                    item_muted,
                    "Loading audio sources…",
                    item_muted,
                    None,
                )
                .into_any_element(),
                AudioSourcesState::Error(msg) => div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(item_danger)
                    .child(msg)
                    .into_any_element(),
                AudioSourcesState::Loaded(resolutions) => {
                    let mut list = v_flex().gap_0p5().max_h(px(260.0)).overflow_y_scrollbar();
                    let mut row_idx = 0usize;
                    for res in resolutions {
                        let source_label = res.source.display_name();
                        if res.entries.is_empty() || res.error.is_some() {
                            list = list.child(speaker_menu_row(
                                ElementId::Name(
                                    format!("audio-src-{card_gen}-{entry_idx}-{row_idx}").into(),
                                ),
                                IconName::Close,
                                item_danger,
                                source_label,
                                item_muted,
                                None,
                            ));
                            row_idx += 1;
                            continue;
                        }

                        let multi = res.entries.len() > 1;
                        for (i, candidate) in res.entries.into_iter().enumerate() {
                            let is_selected = selected_url.as_deref() == Some(candidate.url.as_str());
                            let label = match (multi, candidate.name.as_deref()) {
                                (true, Some(name)) => format!("{source_label} {}: {name}", i + 1),
                                (true, None) => format!("{source_label} {}", i + 1),
                                (false, Some(name)) => format!("{source_label}: {name}"),
                                (false, None) => source_label.to_string(),
                            };
                            let (icon, icon_color, text_color) = if is_selected {
                                (IconName::Check, item_success, item_fg)
                            } else {
                                (IconName::Play, item_muted, item_fg)
                            };
                            let card_for_click = card_for_audio_menu.clone();
                            list = list.child(
                                speaker_menu_row(
                                    ElementId::Name(
                                        format!("audio-src-{card_gen}-{entry_idx}-{row_idx}")
                                            .into(),
                                    ),
                                    icon,
                                    icon_color,
                                    label,
                                    text_color,
                                    Some(item_hover),
                                )
                                .on_click(move |_, window, cx| {
                                    let cand = candidate.clone();
                                    card_for_click.update(cx, |this, cx| {
                                        this.play_audio_candidate(cand, window, cx);
                                    });
                                }),
                            );
                            row_idx += 1;
                        }
                    }
                    list.into_any_element()
                }
            }
        });

        let mut headwords_row = h_flex()
            .flex_1()
            .min_w(px(0.0))
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .child(headwords_group);
        if !primary_term.is_empty() {
            headwords_row = headwords_row.child(audio_control);
        }
        let headwords_row = headwords_row.child(copy_control);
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
        let session_count = self.session_activity.map(|a| a.total_count()).unwrap_or(0);
        let is_error =
            anki_status.is_some_and(|s| s.starts_with("Err") || s.starts_with("Draft err"));
        let is_pending = matches!(anki_status, Some("Saving…" | "Adding…"));
        let is_done = matches!(anki_status, Some("Added" | "Saved" | "Drafted"));
        let show_hover_actions = exists_in_anki || is_in_drafts || session_count > 0 || is_done;

        let parent = self.parent.clone();
        let action_control: AnyElement = if !show_hover_actions {
            let label = anki_status.unwrap_or(default_label).to_string();
            let mut btn = Button::new(("mine-entry", entry_idx))
                .xsmall()
                .icon(Icon::new(default_icon))
                .label(label)
                .on_click(move |_, _, cx| {
                    let _ = parent.update(cx, |this, cx| {
                        this.emit_mine_entry(entry_idx, MineMode::Default, Some("Saving…"), cx);
                    });
                });
            btn = if is_error {
                btn.danger()
            } else {
                btn.primary()
            };
            btn.into_any_element()
        } else {
            let (trigger_label, trigger_icon) = if is_error {
                (anki_status.unwrap_or("Error").to_string(), IconName::Close)
            } else if is_pending {
                (
                    anki_status.unwrap_or("Saving…").to_string(),
                    IconName::Check,
                )
            } else if let Some(flash) = self.mine_flash_label.as_deref() {
                (flash.to_string(), IconName::Check)
            } else if session_count > 0 {
                if exists_in_anki {
                    (format!("In Anki ×{session_count}"), IconName::Check)
                } else {
                    (format!("Saved ×{session_count}"), IconName::Bookmark)
                }
            } else if exists_in_anki {
                ("In Anki".to_string(), IconName::Check)
            } else {
                ("Saved".to_string(), IconName::Bookmark)
            };

            let term_for_trigger = primary_term.clone();
            let parent_for_trigger = parent.clone();

            let mut trigger = Button::new(("mine-entry-in-anki", entry_idx))
                .xsmall()
                .icon(Icon::new(trigger_icon))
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
            trigger = if is_error {
                trigger.danger()
            } else if session_count > 0 {
                trigger.custom(session_mined_button_variant(session_count, cx))
            } else if exists_in_anki {
                trigger.success()
            } else if is_in_drafts {
                trigger.info()
            } else {
                trigger.primary()
            };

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

                    v_flex()
                        .gap_0p5()
                        .child(
                            hover_menu_row(
                                ("hover-open-anki", entry_idx),
                                IconName::BookOpen,
                                "View in Anki",
                                item_fg,
                                item_hover,
                            )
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
                            hover_menu_row(
                                ("hover-add-dup", entry_idx),
                                IconName::CopyPlus,
                                "Add Duplicate Note",
                                item_fg,
                                item_hover,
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
                            hover_menu_row(
                                ("hover-save-draft", entry_idx),
                                IconName::Bookmark,
                                "Save to Drafts",
                                item_fg,
                                item_hover,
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
        let mut seen_chains = FastHashSet::new();
        let inflection_chains: Vec<String> = entry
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
            .filter(|chain| seen_chains.insert(chain.clone()))
            .collect();

        let visible_count = if self.inflections_expanded {
            inflection_chains.len()
        } else {
            inflection_chains.len().min(MAX_VISIBLE_INFLECTIONS)
        };
        for chain in inflection_chains.iter().take(visible_count) {
            meta_row = meta_row.child(inflection_tag(chain));
        }
        if inflection_chains.len() > MAX_VISIBLE_INFLECTIONS {
            let toggle_label = if self.inflections_expanded {
                "Show less".to_string()
            } else {
                format!("+{} more", inflection_chains.len() - MAX_VISIBLE_INFLECTIONS)
            };
            meta_row = meta_row.child(
                div()
                    .id(("inflection-toggle", entry_idx))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.inflections_expanded = !this.inflections_expanded;
                        cx.notify();
                    }))
                    .child(inflection_toggle_tag(&toggle_label)),
            );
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
                let base_id = format!(
                    "gloss-{}-{history_depth}-{entry_idx}-{def_idx}-{g_idx}",
                    self.card_gen
                );
                let gloss_el = match parsed_groups.and_then(|groups| groups.get(g_idx)) {
                    Some(parsed_dom) => render_styled_glossary_entry_with_order(
                        base_id,
                        group,
                        parsed_dom,
                        dict_stylesheet,
                        self.plain_text_mode,
                        &self.expanded_details,
                        on_link_click.clone(),
                        on_toggle_detail.clone(),
                        &mut doc_order,
                        cx,
                    ),
                    None => render_glossary_entry_with_order(
                        base_id,
                        group,
                        self.plain_text_mode,
                        &self.expanded_details,
                        on_link_click.clone(),
                        on_toggle_detail.clone(),
                        &mut doc_order,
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

#[cfg(test)]
mod tests {
    use super::{SESSION_MINED_HUES_DEG, session_mined_accent_color};

    #[test]
    fn session_mined_colors_start_pink_are_distinct_and_avoid_green_band() {
        let first = session_mined_accent_color(1, true);
        assert!((first.h - 330.0 / 360.0).abs() < 1e-4);

        let mut seen_hues = Vec::new();
        for count in 1..=SESSION_MINED_HUES_DEG.len() as u32 {
            let c = session_mined_accent_color(count, true);
            let deg = c.h * 360.0;
            assert!(
                !(80.0..=175.0).contains(&deg),
                "hue {deg} for count={count} falls in green band"
            );
            assert!(
                !seen_hues.iter().any(|&h: &f32| (h - c.h).abs() < 1e-4),
                "duplicate hue at count={count}"
            );
            seen_hues.push(c.h);
        }
    }
}
