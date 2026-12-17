mod draft_modal;
mod drafts_tab;
mod header;
mod setup_tab;

use std::path::PathBuf;

use gpui_kit::{
    AppContext as _, AsyncApp, Context, Entity, EventEmitter, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window,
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
    div,
    prelude::FluentBuilder as _,
    px,
};
use rapidhash::HashSetExt as _;
use yomichan_rs::anki::core::{InMemoryMedia, MediaInput, NoteBuildOptions};
use yomichan_rs::settings::core::{AnkiField, AnkiTermFieldType, FieldIndex};
use yomichan_rs::{TermDictionaryEntry, TermHeadword};

use crate::FastHashSet;
use crate::anki_cache::{
    SessionMineKind, SharedAnkiTermCache, SharedSessionMinedTerms, active_anki_cache_scope,
};
use crate::drafts::{DraftMediaKind, DraftNote, PendingNotesDb, SharedLastMinedTarget};
use crate::service::SharedYomichan;
use crate::toast::push_toast;
use crate::ui_config::SharedUiSettings;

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
    ui_settings: Option<SharedUiSettings>,
    tab: AnkiSubTab,
    active_profile: String,
    pub(crate) drafts: Vec<DraftNote>,
    pub(crate) deleted_drafts: Vec<DraftNote>,
    pub(crate) showing_deleted: bool,
    pub(crate) existing_anki_terms: FastHashSet<String>,
    dup_check_gen: u64,
    pub(crate) modal: Option<draft_modal::DraftModalState>,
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
            ui_settings: None,
            tab: AnkiSubTab::Drafts,
            active_profile: "Default".to_string(),
            drafts: Vec::new(),
            deleted_drafts: Vec::new(),
            showing_deleted: false,
            existing_anki_terms: FastHashSet::new(),
            dup_check_gen: 0,
            modal: None,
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
        view.seed_existing_from_cache(cx);
        view.reload_drafts();
        view.connect_and_refresh_anki(true, window, cx);
        view
    }

    fn seed_existing_from_cache(&mut self, cx: &Context<Self>) {
        if let Some(cache) = cx.try_global::<SharedAnkiTermCache>() {
            let cached = cache.terms_for_active_profile(&self.ycd);
            self.existing_anki_terms = cached.iter().cloned().collect();
        }
    }

    fn spawn_anki_cache_sync(&self, cx: &mut Context<Self>) {
        let Some(anki_cache) = cx.try_global::<SharedAnkiTermCache>().cloned() else {
            return;
        };
        let ycd = self.ycd.clone();
        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let ok = cx
                    .background_executor()
                    .spawn(async move { anki_cache.sync_active_profile_blocking(&ycd) })
                    .await
                    .unwrap_or(false);
                if ok {
                    let _ = this.update(&mut cx, |this, cx| {
                        this.seed_existing_from_cache(cx);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    pub fn with_ui_settings(mut self, ui_settings: SharedUiSettings) -> Self {
        self.ui_settings = Some(ui_settings);
        self
    }

    pub(crate) fn check_duplicates_on_open(&self) -> bool {
        self.ui_settings
            .as_ref()
            .map(SharedUiSettings::check_duplicates_on_open)
            .unwrap_or(true)
    }

    pub(crate) fn set_check_duplicates_on_open(&mut self, val: bool, cx: &mut Context<Self>) {
        if let Some(settings) = &self.ui_settings {
            settings.set_check_duplicates_on_open(val);
        }
        if val {
            self.check_all_draft_duplicates(cx);
        }
        cx.notify();
    }

    pub(crate) fn draft_exists_in_anki(&self, term: &str) -> bool {
        let trimmed = term.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.existing_anki_terms.contains(trimmed)
            || self.existing_anki_terms.contains(&trimmed.to_lowercase())
    }

    pub fn on_page_opened(&mut self, cx: &mut Context<Self>) {
        self.seed_existing_from_cache(cx);
        self.reload_drafts();
        if self.check_duplicates_on_open() {
            self.check_all_draft_duplicates(cx);
        }
        cx.notify();
    }

    pub(crate) fn check_all_draft_duplicates(&mut self, cx: &mut Context<Self>) {
        let mut terms = Vec::new();
        let mut seen = FastHashSet::new();
        for draft in &self.drafts {
            let trimmed = draft.term.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                terms.push(trimmed.to_string());
            }
        }
        self.dup_check_gen = self.dup_check_gen.wrapping_add(1);
        let gen = self.dup_check_gen;
        if terms.is_empty() {
            self.seed_existing_from_cache(cx);
            cx.notify();
            return;
        }

        let anki = self.ycd.0.read().anki().clone();
        let scope = active_anki_cache_scope(&self.ycd);
        let anki_cache = cx.try_global::<SharedAnkiTermCache>().cloned();
        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let terms_for_query = terms.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move { anki.find_existing_terms(&terms_for_query) })
                    .await;

                if let Ok(found_std) = res {
                    let found: FastHashSet<String> = found_std.into_iter().collect();
                    let next_terms: FastHashSet<String> =
                        if let (Some(cache), Some(scope)) = (&anki_cache, &scope) {
                            cache.reconcile_checked_terms(scope, &terms, &found);
                            cache.terms_for_scope(scope).iter().cloned().collect()
                        } else {
                            found
                        };
                    let _ = this.update(&mut cx, |this, cx| {
                        if this.dup_check_gen != gen {
                            return;
                        }
                        this.existing_anki_terms = next_terms;
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    pub(crate) fn check_single_draft_duplicate(&mut self, term: String, cx: &mut Context<Self>) {
        let trimmed = term.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let anki = self.ycd.0.read().anki().clone();
        let scope = active_anki_cache_scope(&self.ycd);
        let anki_cache = cx.try_global::<SharedAnkiTermCache>().cloned();
        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let query = vec![trimmed.clone()];
                let res = cx
                    .background_executor()
                    .spawn(async move { anki.find_existing_terms(&query) })
                    .await;

                if let Ok(found_std) = res {
                    let found: FastHashSet<String> = found_std.into_iter().collect();
                    if let (Some(cache), Some(scope)) = (&anki_cache, &scope) {
                        cache.reconcile_checked_terms(scope, &[trimmed.clone()], &found);
                    }
                    let lower = trimmed.to_lowercase();
                    let exists = found.contains(&trimmed) || found.contains(&lower);
                    let _ = this.update(&mut cx, |this, cx| {
                        if exists {
                            this.existing_anki_terms.insert(trimmed);
                            this.existing_anki_terms.insert(lower);
                        } else {
                            this.existing_anki_terms.remove(&trimmed);
                            this.existing_anki_terms.remove(&lower);
                        }
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    pub(crate) fn open_in_anki(
        &mut self,
        term: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ycd = self.ycd.clone();
        cx.spawn_in(window, async move |_this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { ycd.0.read().anki().gui_browse_term(&term) })
                .await;

            if let Err(err) = res {
                let _ = cx.update(|window, cx| {
                    push_toast(
                        window,
                        cx,
                        Notification::error(format!("Could not open in Anki: {err}")),
                    );
                });
            }
        })
        .detach();
    }

    pub fn reload_drafts(&mut self) {
        self.active_profile = self.ycd.active_profile_name();
        self.drafts = self
            .drafts_db
            .list_for_profile(&self.active_profile)
            .unwrap_or_default();
        self.deleted_drafts = self
            .drafts_db
            .list_deleted_for_profile(&self.active_profile)
            .unwrap_or_default();
        if self.deleted_drafts.is_empty() {
            self.showing_deleted = false;
        }
        self.sync_open_modal_after_reload();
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
        self.close_draft_modal(cx);
        self.showing_deleted = false;
        self.existing_anki_terms.clear();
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
        self.seed_existing_from_cache(cx);
        self.reload_drafts();
        self.spawn_anki_cache_sync(cx);
        if self.check_duplicates_on_open() {
            self.check_all_draft_duplicates(cx);
        }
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
                        this.seed_existing_from_cache(cx);
                        this.connection_state = AnkiConnectionState::Connected;
                        cx.emit(AnkiViewEvent::ConnectionChanged(true));
                        this.spawn_anki_cache_sync(cx);
                        if this.check_duplicates_on_open() {
                            this.check_all_draft_duplicates(cx);
                        }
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
        {
            let guard = self.ycd.0.read();
            let _ = guard.anki().select_deck(deck_idx);
            let _ = guard.save_settings();
        }
        self.seed_existing_from_cache(cx);
        self.spawn_anki_cache_sync(cx);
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
        let res = {
            let guard = self.ycd.0.read();
            (|| -> anyhow::Result<()> {
                let anki = guard.anki();
                if !port.is_empty() {
                    anki.set_port(&port);
                }
                anki.select_deck(deck_idx)?;
                anki.select_model(model_idx)?;
                anki.set_field_mappings(&indices)?;
                guard.save_settings().map_err(|e| anyhow::anyhow!("{e}"))?;
                Ok(())
            })()
        };

        match res {
            Ok(()) => {
                self.seed_existing_from_cache(cx);
                self.spawn_anki_cache_sync(cx);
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
        allow_duplicates: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.auto_save_modal(cx);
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
        let last_mined = cx.try_global::<SharedLastMinedTarget>().cloned();
        let anki_cache = cx.try_global::<SharedAnkiTermCache>().cloned();
        let session_mined = cx.try_global::<SharedSessionMinedTerms>().cloned();
        let cache_scope = active_anki_cache_scope(&self.ycd);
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
                            if let Some(mut entry) = from_json {
                                let trimmed = draft.term.trim();
                                if !trimmed.is_empty()
                                    && entry.headwords.first().map(|h| h.term.as_str())
                                        != Some(draft.term.as_str())
                                {
                                    entry.headwords = vec![TermHeadword {
                                        index: 0,
                                        term: draft.term.clone(),
                                        reading: draft.reading.clone(),
                                        sources: Vec::new(),
                                        tags: Vec::new(),
                                        word_classes: Vec::new(),
                                    }];
                                }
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

                    let anki = ycd.0.read().anki().clone();
                    let mut pushed = 0usize;
                    let mut skipped_duplicates = 0usize;
                    let mut failed = 0usize;
                    let mut last_err = None;
                    let mut added_ids = Vec::new();
                    let mut pushed_terms = Vec::new();
                    let mut marked_in_anki = Vec::new();

                    for (draft, entry, definition_override) in &resolved {
                        let current_profile = ycd.active_profile_name();
                        if current_profile != target_profile {
                            failed += 1;
                            last_err = Some(format!(
                                "Active profile changed from '{}' to '{}' during push; skipped remaining notes.",
                                target_profile, current_profile
                            ));
                            continue;
                        }

                        let term_audio = crate::term_audio::fetch_for_anki_note(
                            &ycd,
                            &draft.term,
                            &draft.reading,
                        );
                        let audio_blob = drafts_db
                            .get_media(draft.id, DraftMediaKind::Audio)
                            .ok()
                            .flatten();
                        let image_blob = drafts_db
                            .get_media(draft.id, DraftMediaKind::Image)
                            .ok()
                            .flatten();

                        let opts = NoteBuildOptions {
                            sentence: draft.sentence.clone(),
                            definition_override: definition_override.clone(),
                            term_audio,
                            sentence_audio: audio_blob
                                .map(|m| {
                                    MediaInput::Bytes(InMemoryMedia {
                                        filename: m.filename,
                                        data: m.data,
                                    })
                                })
                                .or_else(|| {
                                    draft
                                        .audio_path
                                        .as_ref()
                                        .map(|p| MediaInput::Path(PathBuf::from(p)))
                                }),
                            image: image_blob
                                .map(|m| {
                                    MediaInput::Bytes(InMemoryMedia {
                                        filename: m.filename,
                                        data: m.data,
                                    })
                                })
                                .or_else(|| {
                                    draft
                                        .image_path
                                        .as_ref()
                                        .map(|p| MediaInput::Path(PathBuf::from(p)))
                                }),
                            extra_tags: draft.tags.clone(),
                            allow_duplicates,
                            ..Default::default()
                        };

                        match anki
                            .build_note(entry, &opts)
                            .and_then(|note| anki.add_notes(&[note]))
                        {
                            Ok(ids) => {
                                if let Some(nid) = ids.first().copied().flatten() {
                                    if let Some(ref tracker) = last_mined {
                                        tracker.set_anki_note(nid as i64);
                                    }
                                    let _ = drafts_db.delete(draft.id);
                                    pushed += 1;
                                    added_ids.push(draft.id);
                                    pushed_terms.push(draft.term.clone());
                                    marked_in_anki.push(draft.term.clone());
                                } else {
                                    skipped_duplicates += 1;
                                    marked_in_anki.push(draft.term.clone());
                                }
                            }
                            Err(err) => {
                                let msg = err.to_string();
                                if msg.to_ascii_lowercase().contains("duplicate") {
                                    skipped_duplicates += 1;
                                    marked_in_anki.push(draft.term.clone());
                                } else {
                                    failed += 1;
                                    last_err = Some(msg);
                                }
                            }
                        }
                    }

                    if let (Some(cache), Some(scope)) = (&anki_cache, &cache_scope) {
                        for term in &marked_in_anki {
                            cache.insert_term(scope, term);
                        }
                    }
                    if let Some(session) = &session_mined {
                        let kind = if allow_duplicates {
                            SessionMineKind::AnkiDuplicate
                        } else {
                            SessionMineKind::AnkiAdd
                        };
                        for term in &pushed_terms {
                            session.record(&target_profile, term, kind);
                        }
                    }

                    (pushed, skipped_duplicates, failed, last_err, added_ids, marked_in_anki)
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                let (pushed, skipped_duplicates, failed, last_err, added_ids, marked_in_anki) = res;
                for term in marked_in_anki {
                    let trimmed = term.trim();
                    if !trimmed.is_empty() {
                        this.existing_anki_terms.insert(trimmed.to_string());
                        this.existing_anki_terms.insert(trimmed.to_lowercase());
                    }
                }
                if this
                    .modal
                    .as_ref()
                    .is_some_and(|m| added_ids.contains(&m.draft_id))
                {
                    this.close_draft_modal(cx);
                }
                this.reload_drafts();
                if failed == 0 && skipped_duplicates == 0 {
                    push_toast(
                        window,
                        cx,
                        Notification::success(format!("Pushed {pushed} note(s) to Anki.")),
                    );
                } else if failed == 0 && skipped_duplicates > 0 && pushed > 0 {
                    push_toast(
                        window,
                        cx,
                        Notification::warning(format!(
                            "Pushed {pushed} note(s), skipped {skipped_duplicates} duplicate(s)."
                        )),
                    );
                } else if failed == 0 && skipped_duplicates > 0 {
                    push_toast(
                        window,
                        cx,
                        Notification::warning(format!(
                            "Skipped {skipped_duplicates} duplicate note(s) already in Anki."
                        )),
                    );
                } else if let Some(err) = last_err {
                    push_toast(
                        window,
                        cx,
                        Notification::error(format!(
                            "Pushed {pushed}, skipped {skipped_duplicates}, failed {failed}: {err}"
                        )),
                    );
                } else {
                    push_toast(
                        window,
                        cx,
                        Notification::warning(format!(
                            "Pushed {pushed}, skipped {skipped_duplicates}, failed {failed}."
                        )),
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
        if self.modal.as_ref().is_some_and(|m| m.draft_id == id) {
            self.close_draft_modal(cx);
        }
        let deleted_meta = self
            .drafts
            .iter()
            .find(|d| d.id == id)
            .map(|d| (d.profile.clone(), d.term.clone()));
        let _ = self.drafts_db.soft_delete(id);
        if let Some((profile, term)) = deleted_meta {
            if let Some(session) = cx.try_global::<SharedSessionMinedTerms>() {
                session.decrement_draft(&profile, &term);
            }
        }
        if let Some(tracker) = cx.try_global::<SharedLastMinedTarget>() {
            tracker.clear_if_draft(id);
        }
        self.reload_drafts();
        push_toast(
            window,
            cx,
            Notification::info("Moved note to Recently Deleted."),
        );
        cx.emit(AnkiViewEvent::DraftsChanged);
        cx.notify();
    }

    pub(crate) fn restore_deleted_draft(
        &mut self,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.as_ref().is_some_and(|m| m.draft_id == id) {
            self.close_draft_modal(cx);
        }
        match self.drafts_db.restore_deleted(id) {
            Ok(Some(restored)) => {
                self.reload_drafts();
                self.check_single_draft_duplicate(restored.term, cx);
                push_toast(window, cx, Notification::success("Restored note to Drafts."));
                cx.emit(AnkiViewEvent::DraftsChanged);
                cx.notify();
            }
            Ok(None) => {
                self.reload_drafts();
                cx.notify();
            }
            Err(err) => {
                push_toast(
                    window,
                    cx,
                    Notification::error(format!("Failed to restore note: {err}")),
                );
            }
        }
    }

    pub(crate) fn permanently_delete_draft(
        &mut self,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.as_ref().is_some_and(|m| m.draft_id == id) {
            self.close_draft_modal(cx);
        }
        let _ = self.drafts_db.delete(id);
        self.reload_drafts();
        push_toast(window, cx, Notification::info("Permanently deleted note."));
        cx.emit(AnkiViewEvent::DraftsChanged);
        cx.notify();
    }

    pub(crate) fn empty_deleted_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.as_ref().is_some_and(|m| m.is_deleted) {
            self.close_draft_modal(cx);
        }
        let _ = self.drafts_db.purge_deleted_for_profile(&self.active_profile);
        self.showing_deleted = false;
        self.reload_drafts();
        push_toast(window, cx, Notification::info("Cleared Recently Deleted."));
        cx.emit(AnkiViewEvent::DraftsChanged);
        cx.notify();
    }
}

impl Render for AnkiView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.flush_pending_external_modal_sync(window, cx);
        let bg = cx.theme().background;
        let header = render_header(self, cx);

        let body = match self.tab {
            AnkiSubTab::Drafts => render_drafts_tab(self, window, cx),
            AnkiSubTab::Setup => render_setup_tab(self, cx),
        };

        v_flex()
            .relative()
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
            .when(self.modal.is_some(), |el| {
                el.child(draft_modal::render_draft_modal(self, cx))
            })
    }
}
