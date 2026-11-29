mod drafts_tab;
mod header;
mod setup_tab;

use std::path::PathBuf;

use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Window,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::InputState,
        notification::Notification,
        scroll::ScrollableElement,
        tag::Tag,
        v_flex,
    },
    div, px,
};
use yomichan_rs::TermDictionaryEntry;
use yomichan_rs::anki::core::NoteBuildOptions;
use yomichan_rs::settings::core::{AnkiField, AnkiTermFieldType, FieldIndex};

use crate::drafts::{DraftNote, PendingNotesDb};
use crate::service::SharedYomichan;
use crate::toast::push_toast;

use drafts_tab::render_drafts_tab;
pub(super) use header::connection_indicator;
use header::render_header;
use setup_tab::render_setup_tab;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnkiConnectionState {
    Checking,
    Connected,
    Disconnected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AnkiSubTab {
    Drafts,
    Setup,
}

/// Events emitted by [`AnkiView`] to the host shell.
#[derive(Clone, Debug)]
pub enum AnkiViewEvent {
    DraftsChanged,
    ConnectionChanged(bool),
}

/// Unified Anki page: queued offline/extension card drafts + AnkiConnect deck/model/field mapping.
pub struct AnkiView {
    ycd: SharedYomichan,
    drafts_db: PendingNotesDb,
    tab: AnkiSubTab,
    active_profile: String,
    pub(crate) drafts: Vec<DraftNote>,
    pub(crate) port_input: Entity<InputState>,
    pub(crate) deck_names: Vec<String>,
    pub(crate) model_names: Vec<String>,
    pub(crate) selected_deck: Option<usize>,
    pub(crate) selected_model: Option<usize>,
    pub(crate) model_fields: Vec<String>,
    pub(crate) field_mappings: Vec<Option<AnkiField>>,
    pub(crate) connection_state: AnkiConnectionState,
    pub(crate) busy: bool,
}

impl EventEmitter<AnkiViewEvent> for AnkiView {}

impl AnkiView {
    pub fn new(
        ycd: SharedYomichan,
        drafts_db: PendingNotesDb,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let current_port = ycd
            .0
            .read()
            .anki()
            .with_anki_options(|opts| opts.server().clone())
            .unwrap_or_else(|_| "8765".to_string());

        let port_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("8765");
            state.set_value(current_port, window, cx);
            state
        });

        let mut view = Self {
            ycd,
            drafts_db,
            tab: AnkiSubTab::Drafts,
            active_profile: "Default".to_string(),
            drafts: Vec::new(),
            port_input,
            deck_names: Vec::new(),
            model_names: Vec::new(),
            selected_deck: None,
            selected_model: None,
            model_fields: Vec::new(),
            field_mappings: Vec::new(),
            connection_state: AnkiConnectionState::Checking,
            busy: false,
        };
        view.hydrate_cached_anki_options();
        view.reload_drafts();
        view.connect_and_refresh_anki(true, window, cx);
        view
    }

    pub fn reload_drafts(&mut self) {
        self.active_profile = self.ycd.active_profile_name();
        self.drafts = self
            .drafts_db
            .list_for_profile(&self.active_profile)
            .unwrap_or_default();
    }

    fn hydrate_cached_anki_options(&mut self) {
        let guard = self.ycd.0.read();
        {
            let opts_ptr = guard.options();
            let opts = opts_ptr.read();
            self.active_profile = opts
                .profiles
                .get_index(opts.current_profile)
                .map(|(k, _)| k.clone())
                .unwrap_or_else(|| "Default".to_string());
        }
        let anki = guard.anki();
        self.deck_names = anki.deck_names();
        self.model_names = anki.model_names();

        let (sel_deck, sel_model, existing_mappings) = anki
            .with_anki_options(|opts| {
                let fields = opts.anki_fields().as_ref();
                let deck = fields.and_then(|f| {
                    let idx = *f.selected_deck();
                    (idx < self.deck_names.len()).then_some(idx)
                });
                let model = fields.and_then(|f| {
                    let idx = *f.selected_model();
                    (idx < self.model_names.len()).then_some(idx)
                });
                let mappings = fields.map(|f| f.fields().to_vec()).unwrap_or_default();
                (deck, model, mappings)
            })
            .unwrap_or((None, None, Vec::new()));

        self.selected_deck = sel_deck;
        self.selected_model = sel_model;
        if let Some(m_idx) = self.selected_model {
            self.model_fields = anki.field_names(m_idx);
            drop(anki);
            drop(guard);
            self.apply_existing_mappings(&existing_mappings);
        } else {
            self.model_fields.clear();
            self.field_mappings.clear();
        }
    }

    /// Refreshes Anki port, selected deck/model, and field mappings after switching profiles.
    pub fn reload_for_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current_port = self
            .ycd
            .0
            .read()
            .anki()
            .with_anki_options(|opts| opts.server().clone())
            .unwrap_or_else(|_| "8765".to_string());
        self.ycd.0.read().anki().set_port(&current_port);
        self.port_input
            .update(cx, |s, cx| s.set_value(current_port, window, cx));
        self.hydrate_cached_anki_options();
        self.reload_drafts();
        cx.notify();
    }

    fn apply_existing_mappings(&mut self, mappings: &[AnkiTermFieldType]) {
        self.field_mappings = vec![None; self.model_fields.len()];
        for mapping in mappings {
            let (name, kind) = match mapping {
                AnkiTermFieldType::Term(n) => (n, AnkiField::Term),
                AnkiTermFieldType::Reading(n) => (n, AnkiField::Reading),
                AnkiTermFieldType::Sentence(n) => (n, AnkiField::Sentence),
                AnkiTermFieldType::Definition(n) => (n, AnkiField::Definition),
                AnkiTermFieldType::TermAudio(n) => (n, AnkiField::TermAudio),
                AnkiTermFieldType::SentenceAudio(n) => (n, AnkiField::SentenceAudio),
                AnkiTermFieldType::Image(n) => (n, AnkiField::Image),
                AnkiTermFieldType::Frequency(n) => (n, AnkiField::Frequency),
            };
            if let Some(pos) = self.model_fields.iter().position(|f| f == name) {
                self.field_mappings[pos] = Some(kind);
            }
        }
    }

    pub(crate) fn connect_and_refresh_anki(
        &mut self,
        silent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        let port = self.port_input.read(cx).value().to_string();
        let ycd = self.ycd.clone();
        self.busy = true;
        self.connection_state = AnkiConnectionState::Checking;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let guard = ycd.0.read();
                    let anki = guard.anki();
                    if !port.trim().is_empty() {
                        anki.set_port(port.trim());
                    }
                    anki.update_all_anki_maps()?;
                    let _ = guard.save_settings();
                    Ok::<(), anyhow::Error>(())
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match res {
                    Ok(()) => {
                        this.hydrate_cached_anki_options();
                        this.connection_state = AnkiConnectionState::Connected;
                        cx.emit(AnkiViewEvent::ConnectionChanged(true));
                        if !silent {
                            push_toast(
                                window,
                                cx,
                                Notification::success(format!(
                                    "Connected: {} decks, {} note models loaded.",
                                    this.deck_names.len(),
                                    this.model_names.len()
                                )),
                            );
                        }
                    }
                    Err(err) => {
                        this.connection_state = AnkiConnectionState::Disconnected;
                        cx.emit(AnkiViewEvent::ConnectionChanged(false));
                        if !silent {
                            push_toast(
                                window,
                                cx,
                                Notification::error(format!("AnkiConnect error: {err}")),
                            );
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn set_selected_deck(&mut self, deck_idx: usize, cx: &mut Context<Self>) {
        self.selected_deck = Some(deck_idx);
        let guard = self.ycd.0.read();
        let _ = guard.anki().select_deck(deck_idx);
        let _ = guard.save_settings();
        cx.notify();
    }

    pub(crate) fn select_model(&mut self, model_idx: usize, cx: &mut Context<Self>) {
        self.selected_model = Some(model_idx);
        let existing_mappings = {
            let guard = self.ycd.0.read();
            let anki = guard.anki();
            let _ = anki.select_model(model_idx);
            let existing = anki
                .with_anki_options(|opts| {
                    opts.anki_fields()
                        .as_ref()
                        .map(|f| f.fields().to_vec())
                        .unwrap_or_default()
                })
                .unwrap_or_default();
            self.model_fields = anki.field_names(model_idx);
            let _ = guard.save_settings();
            existing
        };
        self.apply_existing_mappings(&existing_mappings);
        cx.notify();
    }

    pub(crate) fn set_field_mapping(
        &mut self,
        field_idx: usize,
        value: Option<AnkiField>,
        cx: &mut Context<Self>,
    ) {
        if let Some(slot) = self.field_mappings.get_mut(field_idx) {
            *slot = value;
            cx.notify();
        }
    }

    pub(crate) fn save_anki_mappings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(deck_idx) = self.selected_deck else {
            push_toast(window, cx, Notification::warning("Select a deck first."));
            return;
        };
        let Some(model_idx) = self.selected_model else {
            push_toast(
                window,
                cx,
                Notification::warning("Select a note model first."),
            );
            return;
        };

        let mut indices = Vec::new();
        for (i, mapped) in self.field_mappings.iter().enumerate() {
            let Some(kind) = mapped else { continue };
            let fi = match kind {
                AnkiField::Term => FieldIndex::Term(i),
                AnkiField::Reading => FieldIndex::Reading(i),
                AnkiField::Sentence => FieldIndex::Sentence(i),
                AnkiField::Definition => FieldIndex::Definition(i),
                AnkiField::TermAudio => FieldIndex::TermAudio(i),
                AnkiField::SentenceAudio => FieldIndex::SentenceAudio(i),
                AnkiField::Image => FieldIndex::Image(i),
                AnkiField::Frequency => FieldIndex::Frequency(i),
            };
            indices.push(fi);
        }

        let port = self.port_input.read(cx).value().trim().to_string();
        let guard = self.ycd.0.read();
        let res = (|| -> anyhow::Result<()> {
            let anki = guard.anki();
            if !port.is_empty() {
                anki.set_port(&port);
            }
            anki.select_deck(deck_idx)?;
            anki.select_model(model_idx)?;
            anki.set_field_mappings(&indices)?;
            guard.save_settings().map_err(|e| anyhow::anyhow!("{e}"))?;
            Ok(())
        })();

        match res {
            Ok(()) => {
                push_toast(
                    window,
                    cx,
                    Notification::success("Saved Anki deck, model, and field mappings."),
                );
            }
            Err(err) => {
                push_toast(
                    window,
                    cx,
                    Notification::error(format!("Failed to save mappings: {err}")),
                );
            }
        }
        cx.notify();
    }

    pub(crate) fn push_drafts(
        &mut self,
        only_id: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        let target_profile = self.ycd.active_profile_name();
        let to_push: Vec<DraftNote> = match only_id {
            Some(id) => self
                .drafts
                .iter()
                .filter(|d| d.id == id && d.profile == target_profile)
                .cloned()
                .collect(),
            None => self
                .drafts
                .iter()
                .filter(|d| d.profile == target_profile)
                .cloned()
                .collect(),
        };
        if to_push.is_empty() {
            return;
        }

        let ycd = self.ycd.clone();
        let drafts_db = self.drafts_db.clone();
        self.busy = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let resolved: Vec<(DraftNote, TermDictionaryEntry, Option<String>)> = to_push
                        .iter()
                        .map(|draft| {
                            let from_json = draft
                                .serialized_entry_json
                                .as_deref()
                                .and_then(|raw| serde_json::from_str::<TermDictionaryEntry>(raw).ok());
                            if let Some(entry) = from_json {
                                return (draft.clone(), entry, None);
                            }

                            if !draft.term.trim().is_empty() {
                                if let Ok(outcome) =
                                    crate::service::lookup_text(&ycd, draft.term.trim())
                                {
                                    if let Some(entry) = outcome.entries.into_iter().next() {
                                        return (draft.clone(), entry, None);
                                    }
                                }
                            }

                            let def_override = (!draft.definition.trim().is_empty())
                                .then(|| draft.definition.clone());
                            let synthetic = crate::drafts::synthetic_entry_from_draft(draft);
                            (draft.clone(), synthetic, def_override)
                        })
                        .collect();

                    let guard = ycd.0.read();
                    let anki = guard.anki();
                    let mut pushed = 0usize;
                    let mut failed = 0usize;
                    let mut last_err = None;

                    for (draft, entry, definition_override) in &resolved {
                        let current_profile = {
                            let opts_ptr = guard.options();
                            let opts = opts_ptr.read();
                            opts.profiles
                                .get_index(opts.current_profile)
                                .map(|(k, _)| k.clone())
                                .unwrap_or_else(|| crate::drafts::DEFAULT_PROFILE.to_string())
                        };
                        if current_profile != target_profile {
                            failed += 1;
                            last_err = Some(format!(
                                "Active profile changed from '{}' to '{}' during push; skipped remaining notes.",
                                target_profile, current_profile
                            ));
                            continue;
                        }

                        let opts = NoteBuildOptions {
                            sentence: draft.sentence.clone(),
                            definition_override: definition_override.clone(),
                            sentence_audio: draft.audio_path.as_ref().map(PathBuf::from),
                            image: draft.image_path.as_ref().map(PathBuf::from),
                            extra_tags: draft.tags.clone(),
                            ..Default::default()
                        };

                        match anki
                            .build_note(entry, &opts)
                            .and_then(|note| anki.add_notes(&[note]))
                        {
                            Ok(_) => {
                                let _ = drafts_db.delete(draft.id);
                                pushed += 1;
                            }
                            Err(err) => {
                                failed += 1;
                                last_err = Some(err.to_string());
                            }
                        }
                    }

                    (pushed, failed, last_err)
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                this.reload_drafts();
                let (pushed, failed, last_err) = res;
                if failed == 0 {
                    push_toast(
                        window,
                        cx,
                        Notification::success(format!("Pushed {pushed} note(s) to Anki.")),
                    );
                } else if let Some(err) = last_err {
                    push_toast(
                        window,
                        cx,
                        Notification::error(format!("Pushed {pushed}, failed {failed}: {err}")),
                    );
                } else {
                    push_toast(
                        window,
                        cx,
                        Notification::warning(format!("Pushed {pushed}, failed {failed}.")),
                    );
                }
                if pushed > 0 {
                    cx.emit(AnkiViewEvent::DraftsChanged);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn delete_draft(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.drafts_db.delete(id);
        self.reload_drafts();
        push_toast(window, cx, Notification::info("Removed draft note."));
        cx.emit(AnkiViewEvent::DraftsChanged);
        cx.notify();
    }
}

impl Render for AnkiView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().background;
        let header = render_header(self, cx);

        let body = match self.tab {
            AnkiSubTab::Drafts => render_drafts_tab(self, cx),
            AnkiSubTab::Setup => render_setup_tab(self, cx),
        };

        v_flex()
            .size_full()
            .min_h(px(0.0))
            .p_4()
            .gap_3()
            .bg(bg)
            .child(header)
            .child(
                div()
                    .id("anki-scroll")
                    .w_full()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scrollbar()
                    .child(body),
            )
    }
}
