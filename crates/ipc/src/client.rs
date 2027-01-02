use std::time::Duration;

use crate::anchor::PopupAnchor;
use crate::protocol::{
    AnkiNoteMatch, CardUpdated, DraftNotePayload, ExtensionPopupState, HoverMatch, IpcError,
    IpcRequest, IpcResponse, IpcResult, SelectedEntrySnapshot, UiActionContext, UiActionDescriptor,
    UpdateLastCardTarget,
};
use crate::transport::send_ndjson_request;

/// Lightweight synchronous client for talking to `yomichan-app` over loopback TCP.
#[derive(Clone, Debug)]
pub struct IpcClient {
    addr: String,
    connect_timeout: Duration,
    io_timeout: Duration,
}

impl IpcClient {
    pub fn new(addr: impl Into<String>) -> Self {
        Self {
            addr: addr.into(),
            connect_timeout: Duration::from_millis(250),
            io_timeout: Duration::from_secs(5),
        }
    }

    pub fn addr(&self) -> &str {
        &self.addr
    }

    /// Sends a single [`IpcRequest`] and reads one [`IpcResponse`].
    pub fn send(&self, req: &IpcRequest) -> IpcResult<IpcResponse> {
        send_ndjson_request(&self.addr, req, self.connect_timeout, self.io_timeout)
    }

    pub fn ping(&self) -> IpcResult<()> {
        match self.send(&IpcRequest::Ping)? {
            IpcResponse::Pong => Ok(()),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected ping response: {other:?}"
            ))),
        }
    }

    pub fn get_status(&self) -> IpcResult<IpcResponse> {
        self.send(&IpcRequest::GetStatus)
    }

    pub fn lookup(
        &self,
        text: impl Into<String>,
        byte_offset: Option<usize>,
    ) -> IpcResult<IpcResponse> {
        self.send(&IpcRequest::Lookup {
            text: text.into(),
            byte_offset,
        })
    }

    pub fn open_search(&self, query: impl Into<String>) -> IpcResult<()> {
        self.open_search_with_focus(query, true)
    }

    pub fn open_search_background(&self, query: impl Into<String>) -> IpcResult<()> {
        self.open_search_with_focus(query, false)
    }

    fn open_search_with_focus(&self, query: impl Into<String>, focus: bool) -> IpcResult<()> {
        match self.send(&IpcRequest::OpenSearch {
            query: query.into(),
            focus,
        })? {
            IpcResponse::Ok => Ok(()),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected open_search response: {other:?}"
            ))),
        }
    }

    pub fn hover_search(
        &self,
        text: impl Into<String>,
        byte_offset: usize,
        focus: bool,
        prefer_popup: bool,
        anchor: Option<PopupAnchor>,
    ) -> IpcResult<HoverMatch> {
        match self.send(&IpcRequest::HoverSearch {
            text: text.into(),
            byte_offset,
            focus,
            prefer_popup,
            anchor,
        })? {
            IpcResponse::HoverMatch {
                start_byte,
                matched_text,
                matched_byte_len,
            } => Ok(HoverMatch {
                start_byte,
                matched_text,
                matched_byte_len,
            }),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected hover_search response: {other:?}"
            ))),
        }
    }

    pub fn show_popup(
        &self,
        text: impl Into<String>,
        byte_offset: Option<usize>,
        sentence: Option<String>,
        anchor: Option<PopupAnchor>,
    ) -> IpcResult<HoverMatch> {
        match self.send(&IpcRequest::ShowPopup {
            text: text.into(),
            byte_offset,
            sentence,
            anchor,
        })? {
            IpcResponse::HoverMatch {
                start_byte,
                matched_text,
                matched_byte_len,
            } => Ok(HoverMatch {
                start_byte,
                matched_text,
                matched_byte_len,
            }),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected show_popup response: {other:?}"
            ))),
        }
    }

    pub fn hide_popup(&self) -> IpcResult<()> {
        self.hide_popup_with_force(true)
    }

    pub fn hide_popup_if_unpinned(&self) -> IpcResult<()> {
        self.hide_popup_with_force(false)
    }

    fn hide_popup_with_force(&self, force: bool) -> IpcResult<()> {
        match self.send(&IpcRequest::HidePopup { force })? {
            IpcResponse::Ok => Ok(()),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected hide_popup response: {other:?}"
            ))),
        }
    }

    pub fn set_popup_suspended(&self, suspended: bool) -> IpcResult<bool> {
        match self.send(&IpcRequest::SetPopupSuspended { suspended })? {
            IpcResponse::PopupVisibility { active } => Ok(active),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected set_popup_suspended response: {other:?}"
            ))),
        }
    }

    pub fn queue_anki_draft(&self, draft: DraftNotePayload) -> IpcResult<i64> {
        match self.send(&IpcRequest::QueueAnkiDraft { draft })? {
            IpcResponse::DraftQueued { id } => Ok(id),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected queue_anki_draft response: {other:?}"
            ))),
        }
    }

    pub fn update_last_card(
        &self,
        sentence: Option<String>,
        audio_path: Option<String>,
        image_path: Option<String>,
        tags: Vec<String>,
    ) -> IpcResult<CardUpdated> {
        self.update_last_card_with_target(
            sentence,
            audio_path,
            image_path,
            tags,
            UpdateLastCardTarget::Auto,
        )
    }

    pub fn update_last_card_with_target(
        &self,
        sentence: Option<String>,
        audio_path: Option<String>,
        image_path: Option<String>,
        tags: Vec<String>,
        target: UpdateLastCardTarget,
    ) -> IpcResult<CardUpdated> {
        match self.send(&IpcRequest::UpdateLastCard {
            sentence,
            audio_path,
            image_path,
            tags,
            profile: None,
            target,
        })? {
            IpcResponse::CardUpdated { target, id, term } => Ok(CardUpdated { target, id, term }),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected update_last_card response: {other:?}"
            ))),
        }
    }

    pub fn find_anki_notes(&self, term: impl Into<String>) -> IpcResult<Vec<AnkiNoteMatch>> {
        match self.send(&IpcRequest::FindAnkiNotes { term: term.into() })? {
            IpcResponse::AnkiNotesFound { notes } => Ok(notes),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected find_anki_notes response: {other:?}"
            ))),
        }
    }

    pub fn overwrite_anki_note(
        &self,
        note_id: i64,
        draft: DraftNotePayload,
    ) -> IpcResult<CardUpdated> {
        match self.send(&IpcRequest::OverwriteAnkiNote { note_id, draft })? {
            IpcResponse::CardUpdated { target, id, term } => Ok(CardUpdated { target, id, term }),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected overwrite_anki_note response: {other:?}"
            ))),
        }
    }

    pub fn register_ui_actions(
        &self,
        extension_id: impl Into<String>,
        actions: Vec<UiActionDescriptor>,
    ) -> IpcResult<()> {
        match self.send(&IpcRequest::RegisterUiActions {
            extension_id: extension_id.into(),
            actions,
        })? {
            IpcResponse::Ok => Ok(()),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected register_ui_actions response: {other:?}"
            ))),
        }
    }

    pub fn unregister_ui_actions(&self, extension_id: impl Into<String>) -> IpcResult<()> {
        match self.send(&IpcRequest::UnregisterUiActions {
            extension_id: extension_id.into(),
        })? {
            IpcResponse::Ok => Ok(()),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected unregister_ui_actions response: {other:?}"
            ))),
        }
    }

    pub fn list_ui_actions(&self, slot: Option<&str>) -> IpcResult<Vec<UiActionDescriptor>> {
        match self.send(&IpcRequest::ListUiActions {
            slot: slot.map(ToOwned::to_owned),
        })? {
            IpcResponse::UiActions { actions } => Ok(actions),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected list_ui_actions response: {other:?}"
            ))),
        }
    }

    pub fn invoke_ui_action(&self, context: UiActionContext) -> IpcResult<()> {
        match self.send(&IpcRequest::InvokeUiAction { context })? {
            IpcResponse::Ok => Ok(()),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected invoke_ui_action response: {other:?}"
            ))),
        }
    }

    pub fn record_stat_event(
        &self,
        extension_id: impl Into<String>,
        event_type: impl Into<String>,
        subject: Option<String>,
        profile: Option<String>,
        value_num: Option<f64>,
        meta_json: Option<String>,
    ) -> IpcResult<()> {
        match self.send(&IpcRequest::RecordStatEvent {
            extension_id: extension_id.into(),
            event_type: event_type.into(),
            subject,
            profile,
            value_num,
            meta_json,
        })? {
            IpcResponse::Ok => Ok(()),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected record_stat_event response: {other:?}"
            ))),
        }
    }

    pub fn get_extension_popup_state(&self) -> IpcResult<ExtensionPopupState> {
        match self.send(&IpcRequest::GetExtensionPopupState)? {
            IpcResponse::ExtensionPopupState {
                open,
                pinned,
                active,
            } => Ok(ExtensionPopupState {
                open,
                pinned,
                active,
            }),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected get_extension_popup_state response: {other:?}"
            ))),
        }
    }

    pub fn get_selected_entry(&self) -> IpcResult<Option<SelectedEntrySnapshot>> {
        match self.send(&IpcRequest::GetSelectedEntry)? {
            IpcResponse::SelectedEntry { selection } => Ok(selection),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected get_selected_entry response: {other:?}"
            ))),
        }
    }

    pub fn append_pinned_popup_text(&self, text: impl Into<String>) -> IpcResult<bool> {
        match self.send(&IpcRequest::AppendPinnedPopupText { text: text.into() })? {
            IpcResponse::PopupUpdated { updated } => Ok(updated),
            IpcResponse::Error { message } => Err(IpcError::Remote(message)),
            other => Err(IpcError::UnexpectedResponse(format!(
                "unexpected append_pinned_popup_text response: {other:?}"
            ))),
        }
    }
}
