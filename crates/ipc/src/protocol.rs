use serde::{Deserialize, Serialize};
use thiserror::Error;
use yomichanrs_models::TermDictionaryEntry;
pub use yomichanrs_models::AnkiNoteMatch;

use crate::anchor::PopupAnchor;

pub const DEFAULT_IPC_HOST: &str = "127.0.0.1";
pub const DEFAULT_IPC_PORT: u16 = 19633;

/// Named UI slot inside `SearchView`'s header bar (next to the profile selector).
pub const SLOT_SEARCH_HEADER: &str = "search.header";
/// Named UI slot inside `DictionaryPopupView`'s header bar.
pub const SLOT_POPUP_HEADER: &str = "popup.header";
/// Named UI slot inside an external sentence/subtitle toolbar (e.g. `yomichan-mpv`).
pub const SLOT_SENTENCE_TOOLBAR: &str = "sentence.toolbar";
/// Named UI slot inside `StatsView`'s header bar (for extensions such as `ycdrs-statplus`).
pub const SLOT_STATS_HEADER: &str = "stats.header";

/// Returns the default loopback IPC socket address (`127.0.0.1:19633`).
pub fn default_ipc_addr() -> String {
    format!("{DEFAULT_IPC_HOST}:{DEFAULT_IPC_PORT}")
}

pub(crate) fn default_true() -> bool {
    true
}

/// Errors returned by [`IpcClient`], [`IpcServer`], [`ExtensionActionServer`], and
/// [`send_extension_action`].
#[derive(Debug, Error)]
pub enum IpcError {
    #[error("invalid socket address '{addr}': {source}")]
    InvalidAddress {
        addr: String,
        #[source]
        source: std::net::AddrParseError,
    },
    #[error("IPC I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("IPC JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("IPC server closed connection before responding")]
    ConnectionClosed,
    #[error("IPC remote error: {0}")]
    Remote(String),
    #[error("unexpected IPC response: {0}")]
    UnexpectedResponse(String),
}

/// Result alias for `ycdrs_ipc` operations.
pub type IpcResult<T> = Result<T, IpcError>;

/// Matched term span returned by [`IpcClient::hover_search`] and [`IpcClient::show_popup`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HoverMatch {
    pub start_byte: usize,
    pub matched_text: String,
    pub matched_byte_len: usize,
}

/// Updated card metadata returned by [`IpcClient::update_last_card`] and
/// [`IpcClient::update_last_card_with_target`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardUpdated {
    pub target: String,
    pub id: i64,
    pub term: String,
}

/// Declarative button/action registered by an external extension into host UI slots.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiActionDescriptor {
    pub id: String,
    pub extension_id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub tooltip: Option<String>,
    #[serde(default)]
    pub slots: Vec<String>,
    /// Loopback TCP address (`127.0.0.1:<port>`) where the extension runs `ExtensionActionServer`.
    pub endpoint: String,
    #[serde(default)]
    pub order: i32,
}

/// Context passed when a host UI slot button or hotkey triggers a registered extension action.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiActionContext {
    pub action_id: String,
    pub slot: String,
    pub text: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub source_lang: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub definition_hint: Option<String>,
    #[serde(default)]
    pub anchor: Option<PopupAnchor>,
    #[serde(default)]
    pub auto_pin: bool,
    /// Optional surrounding dialogue lines (e.g. preceding/following subtitles from `mpv`)
    /// passed as read-only disambiguation context without altering `text`.
    #[serde(default)]
    pub surrounding_context: Option<String>,
}

/// Draft Anki note sent by an extension to be queued or pushed by `yomichan-app`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftNotePayload {
    pub term: String,
    pub reading: String,
    pub definition: String,
    pub sentence: Option<String>,
    pub audio_path: Option<String>,
    pub image_path: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Optional JSON-serialized `TermDictionaryEntry` so full Anki field formatting
    /// (frequencies, pitch accent, HTML definitions) works identically when pushed later.
    pub serialized_entry_json: Option<String>,
    /// Profile name this draft belongs to. When `None` (e.g. from external IPC extensions),
    /// the host stamps its currently active profile name before persisting.
    #[serde(default)]
    pub profile: Option<String>,
}

/// Target note store for [`IpcRequest::UpdateLastCard`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateLastCardTarget {
    /// Auto-select: last mined target, then latest saved note (if queuing is on), then Anki.
    #[default]
    Auto,
    /// Strictly update the most recently saved note (draft) in `yomichan-app`.
    SavedNote,
    /// Strictly fetch and update the most recently updated/added note directly in Anki.
    Anki,
}

/// Aggregated open/pinned/active state across extension popups registered in the host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionPopupState {
    #[serde(default)]
    pub open: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub active: bool,
}

/// Which host view supplied a [`SelectedEntrySnapshot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectedEntrySource {
    Popup,
    Search,
}

/// Currently selected dictionary entry in `yomichan-app`'s active popup or Search view.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SelectedEntrySnapshot {
    pub source: SelectedEntrySource,
    pub entry_idx: usize,
    pub entry: TermDictionaryEntry,
    pub query: String,
    pub matched_text: String,
    #[serde(default)]
    pub sentence: Option<String>,
}

/// Request message sent over `ycdrs_ipc`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    GetStatus,
    Lookup {
        text: String,
        byte_offset: Option<usize>,
    },
    OpenSearch {
        query: String,
        #[serde(default = "default_true")]
        focus: bool,
    },
    HoverSearch {
        text: String,
        byte_offset: usize,
        #[serde(default)]
        focus: bool,
        #[serde(default)]
        prefer_popup: bool,
        #[serde(default)]
        anchor: Option<PopupAnchor>,
    },
    ShowPopup {
        text: String,
        #[serde(default)]
        byte_offset: Option<usize>,
        #[serde(default)]
        sentence: Option<String>,
        #[serde(default)]
        anchor: Option<PopupAnchor>,
    },
    HidePopup {
        #[serde(default = "default_true")]
        force: bool,
    },
    SetPopupSuspended {
        suspended: bool,
    },
    QueueAnkiDraft {
        draft: DraftNotePayload,
    },
    UpdateLastCard {
        #[serde(default)]
        sentence: Option<String>,
        #[serde(default)]
        audio_path: Option<String>,
        #[serde(default)]
        image_path: Option<String>,
        #[serde(default)]
        tags: Vec<String>,
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        target: UpdateLastCardTarget,
    },
    FindAnkiNotes {
        term: String,
    },
    OverwriteAnkiNote {
        note_id: i64,
        draft: DraftNotePayload,
    },
    RegisterUiActions {
        extension_id: String,
        #[serde(default)]
        actions: Vec<UiActionDescriptor>,
    },
    UnregisterUiActions {
        extension_id: String,
    },
    ListUiActions {
        #[serde(default)]
        slot: Option<String>,
    },
    InvokeUiAction {
        context: UiActionContext,
    },
    GetExtensionPopupState,
    GetSelectedEntry,
    AppendPinnedPopupText {
        text: String,
    },
    RecordStatEvent {
        extension_id: String,
        event_type: String,
        #[serde(default)]
        subject: Option<String>,
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        value_num: Option<f64>,
        #[serde(default)]
        meta_json: Option<String>,
    },
}

/// Response message returned by `ycdrs_ipc`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcResponse {
    Pong,
    Ok,
    PopupVisibility {
        active: bool,
    },
    Status {
        language: String,
        profile: String,
        dictionary_count: usize,
        pending_drafts: usize,
    },
    LookupResult {
        query: String,
        matched_text: String,
        matched_byte_len: usize,
        #[serde(default)]
        entries: Vec<TermDictionaryEntry>,
    },
    HoverMatch {
        start_byte: usize,
        matched_text: String,
        matched_byte_len: usize,
    },
    DraftQueued {
        id: i64,
    },
    CardUpdated {
        target: String,
        id: i64,
        term: String,
    },
    AnkiNotesFound {
        #[serde(default)]
        notes: Vec<AnkiNoteMatch>,
    },
    UiActions {
        #[serde(default)]
        actions: Vec<UiActionDescriptor>,
    },
    ExtensionPopupState {
        open: bool,
        pinned: bool,
        active: bool,
    },
    SelectedEntry {
        #[serde(default)]
        selection: Option<SelectedEntrySnapshot>,
    },
    PopupUpdated {
        updated: bool,
    },
    Error {
        message: String,
    },
}

/// Request sent from `yomichan-app` (or another host) to a registered extension's loopback
/// [`ExtensionActionServer`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExtensionActionRequest {
    Ping,
    Invoke {
        context: UiActionContext,
    },
    HidePopup {
        #[serde(default = "default_true")]
        force: bool,
    },
    SetPopupSuspended {
        suspended: bool,
    },
    GetPopupState,
    AppendPopupText {
        text: String,
    },
    ProfileChanged {
        profile: String,
        language: String,
    },
    Shutdown,
}

/// Response returned by an extension's [`ExtensionActionServer`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExtensionActionResponse {
    Pong,
    Ok,
    PopupVisibility { active: bool },
    PopupState {
        open: bool,
        pinned: bool,
        active: bool,
    },
    PopupUpdated { updated: bool },
    Error { message: String },
}
