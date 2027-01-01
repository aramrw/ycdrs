mod audio;
mod picker;
mod render;

use std::path::PathBuf;
use std::process::Child;
use std::sync::Arc;

use gpui_kit::{
    AppContext as _, Context, FocusHandle, Subscription, Window,
    component::{
        input::{InputEvent, TextareaState},
        notification::Notification,
    },
};
use parking_lot::Mutex;
use rapidhash::HashSetExt as _;
use yomichan_rs::TermDictionaryEntry;

use crate::FastHashSet;
use crate::anki_term_search::{
    AnkiNoteMatch, AnkiTermInputStyle, AnkiTermSearchEvent, AnkiTermSearchInput,
};
use crate::yomichan_anki_search_fn;
use crate::audio_picker::{TermAudioButtonState, TermAudioSourcesState};
use crate::css::DomNode;
use crate::drafts::{DraftMediaKind, DraftRevision};
use crate::css::StylesheetMap;
use crate::service::parse_outcome_doms;
use crate::toast::push_toast;

use super::{AnkiView, AnkiViewEvent};

use picker::TermLookupPickerState;
pub(super) use render::render_draft_modal;

/// State for the interactive Anki Card Mockup modal in [`AnkiView`].
pub(crate) struct DraftModalState {
    pub draft_id: i64,
    pub is_deleted: bool,
    pub term_search: gpui_kit::Entity<AnkiTermSearchInput>,
    pub overwrite_target: Option<AnkiNoteMatch>,
    pub sentence_input: gpui_kit::Entity<TextareaState>,
    pub parsed_entry: Option<TermDictionaryEntry>,
    pub parsed_doms: Option<Arc<Vec<Vec<Vec<Vec<DomNode>>>>>>,
    pub stylesheets: Arc<StylesheetMap>,
    pub expanded_details: FastHashSet<String>,
    pub preview_image_path: Option<PathBuf>,
    pub preview_audio_path: Option<PathBuf>,
    pub revisions: Vec<DraftRevision>,
    pub history_open: bool,
    pub viewing_revision_id: Option<i64>,
    pub revision_image_path: Option<PathBuf>,
    pub revision_audio_path: Option<PathBuf>,
    pub revision_parsed_entry: Option<TermDictionaryEntry>,
    pub revision_parsed_doms: Option<Arc<Vec<Vec<Vec<Vec<DomNode>>>>>>,
    pub term_picker: Option<TermLookupPickerState>,
    pub term_picker_gen: u64,
    pub term_picker_task: Option<gpui_kit::Task<()>>,
    pub session_snapshot_taken: bool,
    pub suppress_autosave: bool,
    pub last_known_term: String,
    pub last_known_sentence: Option<String>,
    pub pending_external_sync: bool,
    pub focus_handle: FocusHandle,
    pub is_playing_audio: bool,
    pub term_audio_state: TermAudioButtonState,
    pub term_audio_gen: u64,
    pub term_audio_sources: TermAudioSourcesState,
    pub term_audio_query: Option<(String, String)>,
    pub selected_term_audio_url: Option<String>,
    pub(super) audio_child: Arc<Mutex<Option<Child>>>,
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

    pub(crate) fn stop_term_audio(&mut self) {
        if matches!(
            self.term_audio_state,
            TermAudioButtonState::Playing(id) if crate::term_audio::is_playback_active(id)
        ) {
            crate::term_audio::stop_audio();
        }
        self.term_audio_gen = self.term_audio_gen.wrapping_add(1);
        self.term_audio_state = TermAudioButtonState::Idle;
    }

    pub(crate) fn reset_term_audio(&mut self, selected_url: Option<String>) {
        self.stop_term_audio();
        self.term_audio_sources = TermAudioSourcesState::NotLoaded;
        self.term_audio_query = None;
        self.selected_term_audio_url = selected_url;
    }
}

impl Drop for DraftModalState {
    fn drop(&mut self) {
        self.stop_audio();
        if matches!(
            self.term_audio_state,
            TermAudioButtonState::Playing(id) if crate::term_audio::is_playback_active(id)
        ) {
            crate::term_audio::stop_audio();
        }
    }
}

impl AnkiView {
    pub(crate) fn open_draft_modal(
        &mut self,
        id: i64,
        is_deleted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_draft_modal(cx);

        let draft_opt = if is_deleted {
            self.deleted_drafts.iter().find(|d| d.id == id).cloned()
        } else {
            self.drafts.iter().find(|d| d.id == id).cloned()
        };
        let Some(draft) = draft_opt else {
            return;
        };

        let term_val = draft.term.clone();
        let search_fn = yomichan_anki_search_fn(self.ycd.clone());
        let term_search = cx.new(|cx| {
            AnkiTermSearchInput::new("draft-modal-term", term_val, "Word…", search_fn, window, cx)
                .with_style(AnkiTermInputStyle::LargeTitle)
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

        let subs = if is_deleted {
            Vec::new()
        } else {
            let term_sub = cx.subscribe(&term_search, |this, _, ev: &AnkiTermSearchEvent, cx| match ev {
                AnkiTermSearchEvent::ValueChanged(updated_term) => {
                    if this.modal.as_ref().is_some_and(|m| m.suppress_autosave) {
                        return;
                    }
                    let updated_term = updated_term.clone();
                    let trimmed = updated_term.trim();
                    let saved_term = this
                        .modal
                        .as_ref()
                        .map(|m| m.last_known_term.trim().to_string())
                        .unwrap_or_default();
                    if trimmed == saved_term || trimmed.is_empty() {
                        this.clear_modal_term_picker(cx);
                    } else {
                        this.start_modal_term_lookup(updated_term, cx);
                    }
                }
                AnkiTermSearchEvent::TargetChanged(target) => {
                    if let Some(modal) = this.modal.as_mut() {
                        modal.overwrite_target = target.clone();
                        cx.notify();
                    }
                }
            });
            let sentence_sub = cx.subscribe(&sentence_input, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    if this.modal.as_ref().is_some_and(|m| m.suppress_autosave) {
                        return;
                    }
                    this.auto_save_modal(cx);
                }
            });
            vec![term_sub, sentence_sub]
        };

        let parsed_entry = draft
            .serialized_entry_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<TermDictionaryEntry>(raw).ok());
        let parsed_doms = parsed_entry
            .as_ref()
            .map(|entry| parse_outcome_doms(std::slice::from_ref(entry)));
        let stylesheets = crate::css::load_compiled_stylesheets(&self.ycd);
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
        let revisions = self.drafts_db.list_revisions(id).unwrap_or_default();

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let initial_term = draft.term.clone();
        let initial_sentence = draft.sentence.clone();
        let selected_term_audio_url =
            crate::term_audio::get_preferred_url(&self.ycd, &draft.term, &draft.reading);

        self.modal = Some(DraftModalState {
            draft_id: id,
            is_deleted,
            term_search,
            overwrite_target: None,
            sentence_input,
            parsed_entry,
            parsed_doms,
            stylesheets,
            expanded_details: FastHashSet::new(),
            preview_image_path,
            preview_audio_path,
            revisions,
            history_open: false,
            viewing_revision_id: None,
            revision_image_path: None,
            revision_audio_path: None,
            revision_parsed_entry: None,
            revision_parsed_doms: None,
            term_picker: None,
            term_picker_gen: 0,
            term_picker_task: None,
            session_snapshot_taken: false,
            suppress_autosave: false,
            last_known_term: initial_term.clone(),
            last_known_sentence: initial_sentence,
            pending_external_sync: false,
            focus_handle,
            is_playing_audio: false,
            term_audio_state: TermAudioButtonState::Idle,
            term_audio_gen: 0,
            term_audio_sources: TermAudioSourcesState::NotLoaded,
            term_audio_query: None,
            selected_term_audio_url,
            audio_child: Arc::new(Mutex::new(None)),
            _subs: subs,
        });

        if !is_deleted {
            // Always perform a single-note duplicate check when opening a saved note.
            self.check_single_draft_duplicate(initial_term, cx);
        }
        cx.notify();
    }

    pub(crate) fn sync_open_modal_after_reload(&mut self) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        let draft_opt = if modal.is_deleted {
            self.deleted_drafts.iter().find(|d| d.id == modal.draft_id)
        } else {
            self.drafts.iter().find(|d| d.id == modal.draft_id)
        };
        let Some(draft) = draft_opt else {
            modal.stop_audio();
            modal.stop_term_audio();
            modal.is_playing_audio = false;
            self.modal = None;
            return;
        };

        modal.revisions = self.drafts_db.list_revisions(draft.id).unwrap_or_default();
        modal.preview_image_path = self
            .drafts_db
            .materialize_media_file(draft.id, DraftMediaKind::Image, draft.image_path.as_deref())
            .ok()
            .flatten();
        modal.preview_audio_path = self
            .drafts_db
            .materialize_media_file(draft.id, DraftMediaKind::Audio, draft.audio_path.as_deref())
            .ok()
            .flatten();

        if draft.term != modal.last_known_term || draft.sentence != modal.last_known_sentence {
            modal.last_known_term = draft.term.clone();
            modal.last_known_sentence = draft.sentence.clone();
            modal.pending_external_sync = true;
            modal.session_snapshot_taken = false;
        }
        if let Some(rid) = modal.viewing_revision_id {
            if !modal.revisions.iter().any(|r| r.id == rid) {
                modal.viewing_revision_id = None;
                modal.revision_image_path = None;
                modal.revision_audio_path = None;
                modal.revision_parsed_entry = None;
                modal.revision_parsed_doms = None;
            }
        }
    }

    pub(crate) fn flush_pending_external_modal_sync(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        if !modal.pending_external_sync {
            return;
        }
        modal.pending_external_sync = false;
        modal.suppress_autosave = true;
        let draft_id = modal.draft_id;
        let is_deleted = modal.is_deleted;
        let term = modal.last_known_term.clone();
        let sentence = modal.last_known_sentence.clone().unwrap_or_default();
        let term_search = modal.term_search.clone();
        let sentence_input = modal.sentence_input.clone();
        term_search.update(cx, |st, cx| st.set_value(term.clone(), true, window, cx));
        sentence_input.update(cx, |st, cx| st.set_value(sentence, window, cx));
        let reading = if is_deleted {
            self.deleted_drafts
                .iter()
                .find(|d| d.id == draft_id)
                .map(|d| d.reading.clone())
        } else {
            self.drafts
                .iter()
                .find(|d| d.id == draft_id)
                .map(|d| d.reading.clone())
        }
        .unwrap_or_default();
        let preferred_url = crate::term_audio::get_preferred_url(&self.ycd, &term, &reading);
        if let Some(modal) = self.modal.as_mut() {
            modal.term_picker_task.take();
            modal.term_picker_gen = modal.term_picker_gen.wrapping_add(1);
            modal.term_picker = None;
            modal.overwrite_target = None;
            modal.suppress_autosave = false;
            modal.reset_term_audio(preferred_url);
        }
    }

    pub(crate) fn auto_save_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = &self.modal else {
            return;
        };
        if modal.is_deleted
            || modal.suppress_autosave
            || modal.viewing_revision_id.is_some()
            || modal.pending_external_sync
        {
            return;
        }
        let draft_id = modal.draft_id;
        let record_history = !modal.session_snapshot_taken;
        let new_term = if modal.term_picker.is_some() {
            modal.last_known_term.clone()
        } else {
            modal.term_search.read(cx).value(cx)
        };
        let new_sentence_raw = modal.sentence_input.read(cx).value().to_string();
        let new_sentence = (!new_sentence_raw.trim().is_empty())
            .then(|| new_sentence_raw.trim().to_string());

        let Some(draft) = self.drafts.iter_mut().find(|d| d.id == draft_id) else {
            return;
        };
        if draft.term == new_term && draft.sentence == new_sentence {
            return;
        }

        match self.drafts_db.update_term_and_sentence_with_history(
            draft_id,
            &new_term,
            new_sentence.as_deref(),
            record_history,
        ) {
            Ok(changed) => {
                if !changed {
                    return;
                }
            }
            Err(err) => {
                tracing::warn!("Failed to auto-save draft {draft_id}: {err}");
                return;
            }
        }

        draft.term = new_term.clone();
        draft.sentence = new_sentence.clone();
        if let Some(modal) = self.modal.as_mut() {
            modal.last_known_term = new_term;
            modal.last_known_sentence = new_sentence;
            if record_history {
                modal.session_snapshot_taken = true;
                modal.revisions = self.drafts_db.list_revisions(draft_id).unwrap_or_default();
                draft.revision_count = modal.revisions.len();
            }
        }
        cx.emit(AnkiViewEvent::DraftsChanged);
        cx.notify();
    }

    pub(crate) fn close_draft_modal(&mut self, cx: &mut Context<Self>) {
        if self.modal.is_none() {
            return;
        }
        self.auto_save_modal(cx);
        if let Some(mut modal) = self.modal.take() {
            modal.stop_audio();
            modal.stop_term_audio();
        }
        cx.notify();
    }

    pub(crate) fn toggle_modal_history(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        modal.history_open = !modal.history_open;
        if !modal.history_open && modal.viewing_revision_id.is_some() {
            modal.stop_audio();
            modal.reset_term_audio(None);
            modal.is_playing_audio = false;
            modal.viewing_revision_id = None;
            modal.revision_image_path = None;
            modal.revision_audio_path = None;
            modal.revision_parsed_entry = None;
            modal.revision_parsed_doms = None;
        }
        cx.notify();
    }

    pub(crate) fn select_modal_revision(&mut self, rev_id: Option<i64>, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        modal.stop_audio();
        modal.reset_term_audio(None);
        modal.term_picker_task.take();
        modal.term_picker_gen = modal.term_picker_gen.wrapping_add(1);
        modal.term_picker = None;
        modal.is_playing_audio = false;
        modal.viewing_revision_id = rev_id;

        if let Some(rid) = rev_id {
            if let Some(rev) = modal.revisions.iter().find(|r| r.id == rid) {
                modal.revision_parsed_entry = rev
                    .serialized_entry_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<TermDictionaryEntry>(raw).ok());
                modal.revision_parsed_doms = modal
                    .revision_parsed_entry
                    .as_ref()
                    .map(|entry| parse_outcome_doms(std::slice::from_ref(entry)));
                modal.revision_image_path = rev
                    .image_blob_id
                    .and_then(|bid| {
                        self.drafts_db
                            .materialize_blob_file(bid, DraftMediaKind::Image)
                            .ok()
                            .flatten()
                    })
                    .or_else(|| {
                        rev.image_path
                            .as_deref()
                            .map(str::trim)
                            .filter(|p| !p.is_empty() && std::path::Path::new(p).is_file())
                            .map(PathBuf::from)
                    });
                modal.revision_audio_path = rev
                    .audio_blob_id
                    .and_then(|bid| {
                        self.drafts_db
                            .materialize_blob_file(bid, DraftMediaKind::Audio)
                            .ok()
                            .flatten()
                    })
                    .or_else(|| {
                        rev.audio_path
                            .as_deref()
                            .map(str::trim)
                            .filter(|p| !p.is_empty() && std::path::Path::new(p).is_file())
                            .map(PathBuf::from)
                    });
            } else {
                modal.viewing_revision_id = None;
                modal.revision_image_path = None;
                modal.revision_audio_path = None;
                modal.revision_parsed_entry = None;
                modal.revision_parsed_doms = None;
            }
        } else {
            modal.revision_image_path = None;
            modal.revision_audio_path = None;
            modal.revision_parsed_entry = None;
            modal.revision_parsed_doms = None;
        }
        cx.notify();
    }

    pub(crate) fn restore_modal_revision(
        &mut self,
        rev_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((draft_id, is_deleted)) = self.modal.as_ref().map(|m| (m.draft_id, m.is_deleted))
        else {
            return;
        };
        if is_deleted {
            return;
        }

        if let Some(modal) = self.modal.as_mut() {
            modal.stop_audio();
            modal.stop_term_audio();
            modal.is_playing_audio = false;
        }

        match self.drafts_db.restore_revision(draft_id, rev_id) {
            Ok(Some(restored)) => {
                self.reload_drafts();
                let restored_term = restored.term.clone();
                let restored_sentence = restored.sentence.clone().unwrap_or_default();
                let preferred_url = crate::term_audio::get_preferred_url(
                    &self.ycd,
                    &restored.term,
                    &restored.reading,
                );

                if let Some(modal) = self.modal.as_mut() {
                    modal.suppress_autosave = true;
                    modal.pending_external_sync = false;
                    modal.viewing_revision_id = None;
                    modal.revision_image_path = None;
                    modal.revision_audio_path = None;
                    modal.revision_parsed_entry = None;
                    modal.revision_parsed_doms = None;
                    modal.term_picker_task.take();
                    modal.term_picker_gen = modal.term_picker_gen.wrapping_add(1);
                    modal.term_picker = None;
                    modal.reset_term_audio(preferred_url);
                    modal.session_snapshot_taken = false;
                    modal.last_known_term = restored_term.clone();
                    modal.last_known_sentence = restored.sentence.clone();
                    modal.revisions = self.drafts_db.list_revisions(draft_id).unwrap_or_default();
                    modal.preview_image_path = self
                        .drafts_db
                        .materialize_media_file(
                            draft_id,
                            DraftMediaKind::Image,
                            restored.image_path.as_deref(),
                        )
                        .ok()
                        .flatten();
                    modal.preview_audio_path = self
                        .drafts_db
                        .materialize_media_file(
                            draft_id,
                            DraftMediaKind::Audio,
                            restored.audio_path.as_deref(),
                        )
                        .ok()
                        .flatten();
                    modal.parsed_entry = restored
                        .serialized_entry_json
                        .as_deref()
                        .and_then(|raw| serde_json::from_str::<TermDictionaryEntry>(raw).ok());
                    modal.parsed_doms = modal
                        .parsed_entry
                        .as_ref()
                        .map(|entry| parse_outcome_doms(std::slice::from_ref(entry)));
                    modal.overwrite_target = None;
                    let term_search = modal.term_search.clone();
                    let sentence_input = modal.sentence_input.clone();
                    term_search.update(cx, |st, cx| {
                        st.set_value(restored_term.clone(), true, window, cx)
                    });
                    sentence_input.update(cx, |st, cx| {
                        st.set_value(restored_sentence, window, cx)
                    });
                    if let Some(modal) = self.modal.as_mut() {
                        modal.suppress_autosave = false;
                    }
                }

                self.check_single_draft_duplicate(restored_term, cx);
                push_toast(
                    window,
                    cx,
                    Notification::success("Restored previous version."),
                );
                cx.emit(AnkiViewEvent::DraftsChanged);
                cx.notify();
            }
            Ok(None) => {
                push_toast(
                    window,
                    cx,
                    Notification::warning("Version is no longer available."),
                );
            }
            Err(err) => {
                push_toast(
                    window,
                    cx,
                    Notification::error(format!("Failed to restore version: {err}")),
                );
            }
        }
    }

}

impl AnkiView {
    pub(crate) fn toggle_modal_detail(&mut self, key: String, cx: &mut Context<Self>) {
        if let Some(modal) = self.modal.as_mut() {
            if !modal.expanded_details.insert(key.clone()) {
                modal.expanded_details.remove(&key);
            }
            cx.notify();
        }
    }
}
