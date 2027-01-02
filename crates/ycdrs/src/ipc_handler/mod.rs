mod cards;
mod lookup;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::time::Duration;

use tokio::sync::mpsc as async_mpsc;
use ycdrs_ui::{
    CustomEventInput, LookupOutcome, PendingNotesDb, SharedLastMinedTarget, SharedRecentLookups,
    SharedSessionMinedTerms, SharedStats, SharedUiActionRegistry, SharedUiSettings, SharedYomichan,
    lookup_at_byte_offset, lookup_text, unix_now_secs,
};
use ycdrs_ipc::{IpcRequest, IpcResponse, PopupAnchor, SelectedEntrySnapshot};

use lookup::resolve_offset_lookup;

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
    GetSelectedEntry {
        reply: SyncSender<Option<SelectedEntrySnapshot>>,
    },
}

/// Shared host state passed into the loopback IPC request handler.
#[derive(Clone)]
pub(crate) struct IpcContext {
    pub ycd: SharedYomichan,
    pub drafts: PendingNotesDb,
    pub ui_settings: SharedUiSettings,
    pub last_mined: SharedLastMinedTarget,
    pub session_mined: SharedSessionMinedTerms,
    pub recent_lookups: SharedRecentLookups,
    pub stats: SharedStats,
    pub ui_actions: SharedUiActionRegistry,
    pub ui_tx: async_mpsc::UnboundedSender<HostUiEvent>,
    pub popup_active: Arc<AtomicBool>,
}

impl IpcContext {
    pub(crate) fn handle_request(&self, req: IpcRequest) -> IpcResponse {
        match req {
            IpcRequest::Ping => IpcResponse::Pong,
            IpcRequest::GetStatus => {
                let profile = self.ycd.active_profile_name();
                let guard = self.ycd.0.read();
                let language = guard.language().unwrap_or_else(|_| "ja".to_string());
                let dictionary_count = guard.dictionary_summaries().map(|s| s.len()).unwrap_or(0);
                let pending_drafts = self.drafts.count_for_profile(&profile);
                IpcResponse::Status {
                    language,
                    profile,
                    dictionary_count,
                    pending_drafts,
                }
            }
            IpcRequest::Lookup { text, byte_offset } => {
                let res = match byte_offset {
                    Some(offset) => lookup_at_byte_offset(&self.ycd, &text, offset)
                        .map(|opt| opt.map(|(_, o)| o).unwrap_or_default()),
                    None => lookup_text(&self.ycd, &text),
                };
                match res {
                    Ok(outcome) => IpcResponse::LookupResult {
                        query: outcome.query,
                        matched_text: outcome.matched_text,
                        matched_byte_len: outcome.matched_byte_len,
                        entries: outcome.entries,
                    },
                    Err(err) => IpcResponse::Error {
                        message: err.to_string(),
                    },
                }
            }
            IpcRequest::OpenSearch { query, focus } => {
                let _ = self.ui_tx.send(HostUiEvent::OpenSearch { query, focus });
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
                    resolve_offset_lookup(&self.ycd, &text, byte_offset);

                if !search_query.is_empty() {
                    let _ = self.ui_tx.send(HostUiEvent::HoverPopupOrSearch {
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
                                resolve_offset_lookup(&self.ycd, &text, offset);
                            (start, matched, len, outcome, sentence.or_else(|| Some(text)))
                        }
                        None => match lookup_text(&self.ycd, &text) {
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

                let _ = self.ui_tx.send(HostUiEvent::ShowPopup {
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
                let _ = self.ui_tx.send(HostUiEvent::HidePopup { force });
                self.ui_actions.broadcast_hide_popup(force);
                IpcResponse::Ok
            }
            IpcRequest::SetPopupSuspended { suspended } => {
                let dict_active = self.popup_active.load(Ordering::Relaxed);
                let ext_active = self.ui_actions.set_popups_suspended(suspended);
                if suspended {
                    if !dict_active {
                        let _ = self.ui_tx.send(HostUiEvent::SuspendPopup);
                    }
                } else {
                    let _ = self.ui_tx.send(HostUiEvent::RestorePopup);
                }
                IpcResponse::PopupVisibility {
                    active: dict_active || ext_active,
                }
            }
            IpcRequest::QueueAnkiDraft { draft } => self.handle_queue_draft(draft),
            IpcRequest::UpdateLastCard {
                sentence,
                audio_path,
                image_path,
                tags,
                profile,
                target,
            } => self.handle_update_last_card(
                sentence, audio_path, image_path, tags, profile, target,
            ),
            IpcRequest::FindAnkiNotes { term } => {
                match self.ycd.0.read().anki().find_notes_by_term(&term) {
                    Ok(notes) => IpcResponse::AnkiNotesFound { notes },
                    Err(err) => IpcResponse::Error {
                        message: err.to_string(),
                    },
                }
            }
            IpcRequest::OverwriteAnkiNote { note_id, draft } => {
                self.handle_overwrite_anki_note(note_id, draft)
            }
            IpcRequest::RegisterUiActions {
                extension_id,
                actions,
            } => {
                self.ui_actions.register(extension_id, actions);
                let _ = self.ui_tx.send(HostUiEvent::UiActionsChanged);
                IpcResponse::Ok
            }
            IpcRequest::UnregisterUiActions { extension_id } => {
                self.ui_actions.unregister(&extension_id);
                let _ = self.ui_tx.send(HostUiEvent::UiActionsChanged);
                IpcResponse::Ok
            }
            IpcRequest::ListUiActions { slot } => IpcResponse::UiActions {
                actions: self.ui_actions.list(slot.as_deref()),
            },
            IpcRequest::InvokeUiAction { mut context } => {
                if context.profile.is_none() {
                    context.profile = Some(self.ycd.active_profile_name());
                }
                if context.source_lang.is_none() {
                    context.source_lang = self.ycd.0.read().language().ok();
                }
                let prev_version = self.ui_actions.version();
                let res = self.ui_actions.invoke(context);
                if self.ui_actions.version() != prev_version {
                    let _ = self.ui_tx.send(HostUiEvent::UiActionsChanged);
                }
                match res {
                    Ok(()) => IpcResponse::Ok,
                    Err(message) => IpcResponse::Error { message },
                }
            }
            IpcRequest::GetExtensionPopupState => {
                let prev_version = self.ui_actions.version();
                let state = self.ui_actions.extension_popup_state();
                if self.ui_actions.version() != prev_version {
                    let _ = self.ui_tx.send(HostUiEvent::UiActionsChanged);
                }
                IpcResponse::ExtensionPopupState {
                    open: state.open,
                    pinned: state.pinned,
                    active: state.active,
                }
            }
            IpcRequest::GetSelectedEntry => {
                let (reply, rx) = std::sync::mpsc::sync_channel(1);
                let selection = if self.ui_tx.send(HostUiEvent::GetSelectedEntry { reply }).is_ok()
                {
                    rx.recv_timeout(Duration::from_millis(250)).ok().flatten()
                } else {
                    None
                };
                IpcResponse::SelectedEntry { selection }
            }
            IpcRequest::AppendPinnedPopupText { text } => {
                let prev_version = self.ui_actions.version();
                let updated = self.ui_actions.append_pinned_popup_text(text);
                if self.ui_actions.version() != prev_version {
                    let _ = self.ui_tx.send(HostUiEvent::UiActionsChanged);
                }
                IpcResponse::PopupUpdated { updated }
            }
            IpcRequest::RecordStatEvent {
                extension_id,
                event_type,
                subject,
                profile,
                value_num,
                meta_json,
            } => {
                if self.ui_settings.stats().is_custom_events_active() {
                    let profile = profile
                        .as_deref()
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| self.ycd.active_profile_name());
                    self.stats.record_custom_event(CustomEventInput {
                        ts: unix_now_secs(),
                        profile,
                        extension_id,
                        event_type,
                        subject,
                        value_num,
                        meta_json,
                    });
                }
                IpcResponse::Ok
            }
        }
    }
}
