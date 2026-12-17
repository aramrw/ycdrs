use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::mpsc as async_mpsc;
use yomichan_gpui::{
    LastMinedTarget, LookupOutcome, PendingNotesDb, SessionMineKind, SharedLastMinedTarget,
    SharedSessionMinedTerms, SharedUiActionRegistry, SharedUiSettings, SharedYomichan,
    drafts::payload_from_entry, lookup_at_byte_offset, lookup_text, snap_byte_offset_to_word_start,
};
use yomichan_ipc::{IpcRequest, IpcResponse, PopupAnchor, UpdateLastCardTarget, encode_entries};
use yomichan_rs::anki::{MediaInput, NoteUpdateOptions};

pub(crate) enum HostUiEvent {
    OpenSearch {
        query: String,
        focus: bool,
    },
    HoverPopupOrSearch {
        query: String,
        outcome: LookupOutcome,
        sentence: Option<String>,
        focus: bool,
        prefer_popup: bool,
        anchor: Option<PopupAnchor>,
    },
    ShowPopup {
        outcome: LookupOutcome,
        sentence: Option<String>,
        anchor: Option<PopupAnchor>,
    },
    HidePopup {
        force: bool,
    },
    SuspendPopup,
    RestorePopup,
    RefreshDrafts,
    UiActionsChanged,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_ipc_request(
    req: IpcRequest,
    ycd: &SharedYomichan,
    drafts: &PendingNotesDb,
    ui_settings: &SharedUiSettings,
    last_mined: &SharedLastMinedTarget,
    session_mined: &SharedSessionMinedTerms,
    ui_actions: &SharedUiActionRegistry,
    ui_tx: &async_mpsc::UnboundedSender<HostUiEvent>,
    popup_active: &Arc<AtomicBool>,
) -> IpcResponse {
    match req {
        IpcRequest::Ping => IpcResponse::Pong,
        IpcRequest::GetStatus => {
            let guard = ycd.0.read();
            let language = guard.language().unwrap_or_else(|_| "ja".to_string());
            let opts_ptr = guard.options();
            let opts = opts_ptr.read();
            let profile = opts
                .profiles
                .get_index(opts.current_profile)
                .map(|(k, _)| k.clone())
                .unwrap_or_else(|| "Default".to_string());
            drop(opts);
            let dictionary_count = guard.dictionary_summaries().map(|s| s.len()).unwrap_or(0);
            let pending_drafts = drafts.count_for_profile(&profile);
            IpcResponse::Status {
                language,
                profile,
                dictionary_count,
                pending_drafts,
            }
        }
        IpcRequest::Lookup { text, byte_offset } => {
            let res = match byte_offset {
                Some(offset) => lookup_at_byte_offset(ycd, &text, offset)
                    .map(|opt| opt.map(|(_, o)| o).unwrap_or_default()),
                None => lookup_text(ycd, &text),
            };
            match res {
                Ok(outcome) => IpcResponse::LookupResult {
                    query: outcome.query,
                    matched_text: outcome.matched_text,
                    matched_byte_len: outcome.matched_byte_len,
                    entries_json: encode_entries(&outcome.entries),
                },
                Err(err) => IpcResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        IpcRequest::OpenSearch { query, focus } => {
            let _ = ui_tx.send(HostUiEvent::OpenSearch { query, focus });
            IpcResponse::Ok
        }
        IpcRequest::HoverSearch {
            text,
            byte_offset,
            focus,
            prefer_popup,
            anchor,
        } => {
            let (start_byte, matched_text, matched_byte_len, outcome, search_query) =
                resolve_offset_lookup(ycd, &text, byte_offset);

            if !search_query.is_empty() {
                let _ = ui_tx.send(HostUiEvent::HoverPopupOrSearch {
                    query: search_query,
                    outcome,
                    sentence: Some(text),
                    focus,
                    prefer_popup,
                    anchor,
                });
            }
            IpcResponse::HoverMatch {
                start_byte,
                matched_text,
                matched_byte_len,
            }
        }
        IpcRequest::ShowPopup {
            text,
            byte_offset,
            sentence,
            anchor,
        } => {
            let (start_byte, matched_text, matched_byte_len, outcome, effective_sentence) =
                match byte_offset {
                    Some(offset) => {
                        let (start, matched, len, outcome, _) =
                            resolve_offset_lookup(ycd, &text, offset);
                        (start, matched, len, outcome, sentence.or_else(|| Some(text)))
                    }
                    None => match lookup_text(ycd, &text) {
                        Ok(outcome) => (
                            0,
                            outcome.matched_text.clone(),
                            outcome.matched_byte_len,
                            outcome,
                            sentence,
                        ),
                        Err(err) => {
                            return IpcResponse::Error {
                                message: err.to_string(),
                            };
                        }
                    },
                };

            let _ = ui_tx.send(HostUiEvent::ShowPopup {
                outcome,
                sentence: effective_sentence,
                anchor,
            });
            IpcResponse::HoverMatch {
                start_byte,
                matched_text,
                matched_byte_len,
            }
        }
        IpcRequest::HidePopup { force } => {
            let _ = ui_tx.send(HostUiEvent::HidePopup { force });
            ui_actions.broadcast_hide_popup(force);
            IpcResponse::Ok
        }
        IpcRequest::SetPopupSuspended { suspended } => {
            let dict_active = popup_active.load(Ordering::Relaxed);
            let ext_active = ui_actions.set_popups_suspended(suspended);
            if suspended {
                if !dict_active {
                    let _ = ui_tx.send(HostUiEvent::SuspendPopup);
                }
            } else {
                let _ = ui_tx.send(HostUiEvent::RestorePopup);
            }
            IpcResponse::PopupVisibility {
                active: dict_active || ext_active,
            }
        }
        IpcRequest::QueueAnkiDraft { mut draft } => {
            let target_profile = draft
                .profile
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| ycd.active_profile_name());
            if draft.serialized_entry_json.is_none() && !draft.term.trim().is_empty() {
                if let Ok(outcome) = lookup_text(ycd, draft.term.trim()) {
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
            match drafts.insert_payload(&draft) {
                Ok(id) => {
                    last_mined.set_draft(id, &target_profile);
                    session_mined.record(&target_profile, &draft.term, SessionMineKind::DraftSave);
                    let _ = ui_tx.send(HostUiEvent::RefreshDrafts);
                    IpcResponse::DraftQueued { id }
                }
                Err(err) => IpcResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        IpcRequest::UpdateLastCard {
            sentence,
            audio_path,
            image_path,
            tags,
            profile,
            target,
        } => handle_update_last_card(
            sentence,
            audio_path,
            image_path,
            tags,
            profile,
            target,
            ycd,
            drafts,
            ui_settings,
            last_mined,
            ui_tx,
        ),
        IpcRequest::RegisterUiActions {
            extension_id,
            actions,
        } => {
            ui_actions.register(extension_id, actions);
            let _ = ui_tx.send(HostUiEvent::UiActionsChanged);
            IpcResponse::Ok
        }
        IpcRequest::UnregisterUiActions { extension_id } => {
            ui_actions.unregister(&extension_id);
            let _ = ui_tx.send(HostUiEvent::UiActionsChanged);
            IpcResponse::Ok
        }
        IpcRequest::ListUiActions { slot } => IpcResponse::UiActions {
            actions: ui_actions.list(slot.as_deref()),
        },
        IpcRequest::InvokeUiAction { mut context } => {
            if context.profile.is_none() {
                context.profile = Some(ycd.active_profile_name());
            }
            if context.source_lang.is_none() {
                context.source_lang = ycd.0.read().language().ok();
            }
            let prev_version = ui_actions.version();
            let res = ui_actions.invoke(context);
            if ui_actions.version() != prev_version {
                let _ = ui_tx.send(HostUiEvent::UiActionsChanged);
            }
            match res {
                Ok(()) => IpcResponse::Ok,
                Err(message) => IpcResponse::Error { message },
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_update_last_card(
    sentence: Option<String>,
    audio_path: Option<String>,
    image_path: Option<String>,
    tags: Vec<String>,
    profile: Option<String>,
    target: UpdateLastCardTarget,
    ycd: &SharedYomichan,
    drafts: &PendingNotesDb,
    ui_settings: &SharedUiSettings,
    last_mined: &SharedLastMinedTarget,
    ui_tx: &async_mpsc::UnboundedSender<HostUiEvent>,
) -> IpcResponse {
    let target_profile = profile
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| ycd.active_profile_name());

    let try_update_draft = |id: i64| -> Option<IpcResponse> {
        match drafts.update_media_and_sentence(
            id,
            sentence.as_deref(),
            audio_path.as_deref(),
            image_path.as_deref(),
            &tags,
        ) {
            Ok(Some(term)) => {
                last_mined.set_draft(id, &target_profile);
                let _ = ui_tx.send(HostUiEvent::RefreshDrafts);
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
        match ycd
            .0
            .read()
            .anki()
            .update_note_media_and_sentence(note_id, &opts)
        {
            Ok(()) => {
                if remember_last_mined {
                    last_mined.set_anki_note(note_id as i64);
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
            if let Some(LastMinedTarget::Draft { id, profile: p }) = last_mined.get() {
                if p == target_profile {
                    if let Some(resp) = try_update_draft(id) {
                        return resp;
                    }
                }
            }
            match drafts.latest_id_for_profile(&target_profile) {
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
        UpdateLastCardTarget::Anki => match ycd.0.read().anki().find_latest_updated_note_id() {
            Ok(Some(note_id)) => update_anki_note(note_id, false),
            Ok(None) => IpcResponse::Error {
                message: "No recent Anki note found to update.".to_string(),
            },
            Err(err) => IpcResponse::Error {
                message: err.to_string(),
            },
        },
        UpdateLastCardTarget::Auto => {
            match last_mined.get() {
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

            if ui_settings.queue_notes_by_default() {
                match drafts.latest_id_for_profile(&target_profile) {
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

            match ycd.0.read().anki().find_latest_updated_note_id() {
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

fn resolve_offset_lookup(
    ycd: &SharedYomichan,
    text: &str,
    byte_offset: usize,
) -> (usize, String, usize, LookupOutcome, String) {
    match lookup_at_byte_offset(ycd, text, byte_offset) {
        Ok(Some((start, outcome))) if !outcome.matched_text.is_empty() => (
            start,
            outcome.matched_text.clone(),
            outcome.matched_byte_len,
            outcome.clone(),
            outcome.matched_text,
        ),
        _ => {
            let snapped = snap_byte_offset_to_word_start(text, byte_offset);
            let token = hovered_token_at(text, snapped);
            let fallback_outcome = LookupOutcome {
                query: token.to_string(),
                matched_text: token.to_string(),
                matched_byte_len: token.len(),
                entries: Vec::new(),
                segments: Vec::new(),
                parsed_doms: None,
            };
            (
                snapped,
                token.to_string(),
                token.len(),
                fallback_outcome,
                token.to_string(),
            )
        }
    }
}

fn hovered_token_at(text: &str, start_byte: usize) -> &str {
    let Some(rest) = text.get(start_byte..) else {
        return "";
    };
    let mut end = 0usize;
    for (idx, ch) in rest.char_indices() {
        if idx == 0 {
            if ch.is_alphanumeric() {
                end = ch.len_utf8();
                if (ch as u32) >= 0x3000 {
                    break;
                }
            } else {
                break;
            }
        } else if ch.is_alphanumeric() && (ch as u32) < 0x3000 {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    &rest[..end]
}
