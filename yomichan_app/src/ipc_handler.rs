use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::mpsc as async_mpsc;
use yomichan_gpui::{
    LookupOutcome, PendingNotesDb, SharedYomichan, drafts::payload_from_entry,
    lookup_at_byte_offset, lookup_text, snap_byte_offset_to_word_start,
};
use yomichan_ipc::{IpcRequest, IpcResponse, PopupAnchor, encode_entries};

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
}

pub(crate) fn handle_ipc_request(
    req: IpcRequest,
    ycd: &SharedYomichan,
    drafts: &PendingNotesDb,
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
            IpcResponse::Ok
        }
        IpcRequest::SetPopupSuspended { suspended } => {
            let active = popup_active.load(Ordering::Relaxed);
            if suspended {
                if !active {
                    let _ = ui_tx.send(HostUiEvent::SuspendPopup);
                }
            } else {
                let _ = ui_tx.send(HostUiEvent::RestorePopup);
            }
            IpcResponse::PopupVisibility { active }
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
            draft.profile = Some(target_profile);
            match drafts.insert_payload(&draft) {
                Ok(id) => {
                    let _ = ui_tx.send(HostUiEvent::RefreshDrafts);
                    IpcResponse::DraftQueued { id }
                }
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
