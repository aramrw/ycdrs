use std::path::PathBuf;

use ycdrs_ui::{
    LastMinedTarget, LookupSource, MineAction, MineEventInput, SessionMineKind,
    best_freq_rank_from_entry,
    drafts::{entry_from_serialized_json, payload_from_entry, synthetic_entry_from_term_reading},
    lookup_text, unix_now_secs,
};
use ycdrs_ipc::{DraftNotePayload, IpcResponse, UpdateLastCardTarget};
use yomichan_rs::anki::{MediaInput, NoteBuildOptions, NoteUpdateOptions};

use super::{HostUiEvent, IpcContext};

impl IpcContext {
    pub(super) fn handle_queue_draft(&self, mut draft: DraftNotePayload) -> IpcResponse {
        let target_profile = draft
            .profile
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| self.ycd.active_profile_name());
        if draft.serialized_entry_json.is_none() && !draft.term.trim().is_empty() {
            if let Ok(outcome) = lookup_text(&self.ycd, draft.term.trim()) {
                if let Some(entry) = outcome.entries.first() {
                    let mut hydrated = payload_from_entry(
                        entry,
                        draft.sentence.as_deref(),
                        draft.audio_path.as_deref(),
                        draft.image_path.as_deref(),
                    );
                    for tag in &draft.tags {
                        if !hydrated.tags.contains(tag) {
                            hydrated.tags.push(tag.clone());
                        }
                    }
                    draft = hydrated;
                }
            }
        }
        draft.profile = Some(target_profile.clone());
        match self.drafts.insert_payload(&draft) {
            Ok(id) => {
                ycdrs_ui::term_audio::spawn_prefetch_draft_term_audio(
                    &self.ycd,
                    &self.drafts,
                    id,
                    draft.term.clone(),
                    draft.reading.clone(),
                );
                self.last_mined.set_draft(id, &target_profile);
                self.session_mined
                    .record(&target_profile, &draft.term, SessionMineKind::DraftSave);
                if self.ui_settings.stats().is_mining_tracking_active() {
                    let freq_rank = draft
                        .serialized_entry_json
                        .as_deref()
                        .and_then(entry_from_serialized_json)
                        .and_then(|e| best_freq_rank_from_entry(&e));
                    let deck = self
                        .ycd
                        .0
                        .read()
                        .anki()
                        .active_term_cache_scope()
                        .map(|(d, _)| d)
                        .unwrap_or_default();
                    self.stats.record_mine(MineEventInput {
                        ts: unix_now_secs(),
                        profile: target_profile.clone(),
                        term: draft.term.clone(),
                        reading: draft.reading.clone(),
                        action: MineAction::DraftCreate,
                        source: LookupSource::Extension,
                        deck,
                        freq_rank,
                    });
                }
                let _ = self.ui_tx.send(HostUiEvent::RefreshDrafts);
                IpcResponse::DraftQueued { id }
            }
            Err(err) => IpcResponse::Error {
                message: err.to_string(),
            },
        }
    }

    pub(super) fn handle_update_last_card(
        &self,
        sentence: Option<String>,
        audio_path: Option<String>,
        image_path: Option<String>,
        tags: Vec<String>,
        profile: Option<String>,
        target: UpdateLastCardTarget,
    ) -> IpcResponse {
        let target_profile = profile
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| self.ycd.active_profile_name());

        let try_update_draft = |id: i64| -> Option<IpcResponse> {
            match self.drafts.update_media_and_sentence(
                id,
                sentence.as_deref(),
                audio_path.as_deref(),
                image_path.as_deref(),
                &tags,
            ) {
                Ok(Some(term)) => {
                    self.last_mined.set_draft(id, &target_profile);
                    let _ = self.ui_tx.send(HostUiEvent::RefreshDrafts);
                    Some(IpcResponse::CardUpdated {
                        target: "draft".to_string(),
                        id,
                        term,
                    })
                }
                Ok(None) => None,
                Err(err) => Some(IpcResponse::Error {
                    message: err.to_string(),
                }),
            }
        };

        let update_anki_note = |note_id: isize, remember_last_mined: bool| -> IpcResponse {
            let opts = NoteUpdateOptions {
                sentence: sentence.clone(),
                sentence_audio: audio_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .map(MediaInput::Path),
                image: image_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .map(MediaInput::Path),
                extra_tags: tags.clone(),
                ..Default::default()
            };
            match self
                .ycd
                .0
                .read()
                .anki()
                .update_note_media_and_sentence(note_id, &opts)
            {
                Ok(()) => {
                    if remember_last_mined {
                        self.last_mined.set_anki_note(note_id as i64);
                    }
                    IpcResponse::CardUpdated {
                        target: "anki".to_string(),
                        id: note_id as i64,
                        term: String::new(),
                    }
                }
                Err(err) => IpcResponse::Error {
                    message: err.to_string(),
                },
            }
        };

        match target {
            UpdateLastCardTarget::SavedNote => {
                if let Some(LastMinedTarget::Draft { id, profile: p }) = self.last_mined.get() {
                    if p == target_profile {
                        if let Some(resp) = try_update_draft(id) {
                            return resp;
                        }
                    }
                }
                match self.drafts.latest_id_for_profile(&target_profile) {
                    Ok(Some(id)) => try_update_draft(id).unwrap_or_else(|| IpcResponse::Error {
                        message: "No saved note found to update.".to_string(),
                    }),
                    Ok(None) => IpcResponse::Error {
                        message: "No saved note found to update.".to_string(),
                    },
                    Err(err) => IpcResponse::Error {
                        message: err.to_string(),
                    },
                }
            }
            UpdateLastCardTarget::Anki => {
                match self.ycd.0.read().anki().find_latest_updated_note_id() {
                    Ok(Some(note_id)) => update_anki_note(note_id, false),
                    Ok(None) => IpcResponse::Error {
                        message: "No recent Anki note found to update.".to_string(),
                    },
                    Err(err) => IpcResponse::Error {
                        message: err.to_string(),
                    },
                }
            }
            UpdateLastCardTarget::Auto => {
                match self.last_mined.get() {
                    Some(LastMinedTarget::Draft { id, profile: p }) if p == target_profile => {
                        if let Some(resp) = try_update_draft(id) {
                            return resp;
                        }
                    }
                    Some(LastMinedTarget::AnkiNote { note_id }) => {
                        return update_anki_note(note_id as isize, true);
                    }
                    _ => {}
                }

                if self.ui_settings.queue_notes_by_default() {
                    match self.drafts.latest_id_for_profile(&target_profile) {
                        Ok(Some(id)) => {
                            if let Some(resp) = try_update_draft(id) {
                                return resp;
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            return IpcResponse::Error {
                                message: err.to_string(),
                            };
                        }
                    }
                }

                match self.ycd.0.read().anki().find_latest_updated_note_id() {
                    Ok(Some(note_id)) => update_anki_note(note_id, true),
                    Ok(None) => IpcResponse::Error {
                        message: "No recent draft or Anki card found to update.".to_string(),
                    },
                    Err(err) => IpcResponse::Error {
                        message: err.to_string(),
                    },
                }
            }
        }
    }

    pub(super) fn handle_overwrite_anki_note(
        &self,
        note_id: i64,
        draft: DraftNotePayload,
    ) -> IpcResponse {
        let (entry, definition_override) = if let Some(entry) = draft
            .serialized_entry_json
            .as_deref()
            .and_then(entry_from_serialized_json)
        {
            (entry, None)
        } else if !draft.term.trim().is_empty() {
            if let Ok(Some(entry)) =
                lookup_text(&self.ycd, draft.term.trim()).map(|o| o.entries.into_iter().next())
            {
                (entry, None)
            } else {
                let def_override =
                    (!draft.definition.trim().is_empty()).then(|| draft.definition.clone());
                (
                    synthetic_entry_from_term_reading(draft.term.trim(), &draft.reading),
                    def_override,
                )
            }
        } else {
            let def_override =
                (!draft.definition.trim().is_empty()).then(|| draft.definition.clone());
            (
                synthetic_entry_from_term_reading("", &draft.reading),
                def_override,
            )
        };

        let primary_term = entry
            .headwords
            .first()
            .map(|hw| hw.term.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(draft.term.trim())
            .to_string();
        let primary_reading = entry
            .headwords
            .first()
            .map(|hw| hw.reading.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(draft.reading.trim())
            .to_string();

        let term_audio = if !primary_term.is_empty() {
            ycdrs_ui::term_audio::fetch_for_anki_note(
                &self.ycd,
                &primary_term,
                &primary_reading,
            )
        } else {
            None
        };

        let opts = NoteBuildOptions {
            sentence: draft
                .sentence
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            definition_override,
            term_audio,
            sentence_audio: draft
                .audio_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .map(MediaInput::Path),
            image: draft
                .image_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .map(MediaInput::Path),
            extra_tags: draft.tags.clone(),
            ..Default::default()
        };

        let anki = self.ycd.0.read().anki().clone();
        match anki.overwrite_note_preserving_term(note_id as isize, &entry, &opts) {
            Ok(()) => {
                self.last_mined.set_anki_note(note_id);
                if self.ui_settings.stats().is_mining_tracking_active() {
                    let profile = self.ycd.active_profile_name();
                    let deck = anki
                        .active_term_cache_scope()
                        .map(|(d, _)| d)
                        .unwrap_or_default();
                    self.stats.record_mine(MineEventInput {
                        ts: unix_now_secs(),
                        profile,
                        term: primary_term,
                        reading: primary_reading,
                        action: MineAction::AnkiOverwrite,
                        source: LookupSource::Extension,
                        deck,
                        freq_rank: best_freq_rank_from_entry(&entry),
                    });
                }
                IpcResponse::CardUpdated {
                    target: "anki".to_string(),
                    id: note_id,
                    term: draft.term,
                }
            }
            Err(err) => IpcResponse::Error {
                message: err.to_string(),
            },
        }
    }
}
