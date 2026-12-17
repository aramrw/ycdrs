//! Cross-platform loopback TCP (`127.0.0.1`) newline-delimited JSON (NDJSON) IPC
//! protocol for connecting external extensions (media players, OCR tools, readers, Anki add-ons)
//! to a running `yomichan-app` host.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use yomichan_rs::TermDictionaryEntry;

pub const DEFAULT_IPC_HOST: &str = "127.0.0.1";
pub const DEFAULT_IPC_PORT: u16 = 19633;

/// Named UI slot inside `SearchView`'s header bar (next to the profile selector).
pub const SLOT_SEARCH_HEADER: &str = "search.header";
/// Named UI slot inside `DictionaryPopupView`'s header bar.
pub const SLOT_POPUP_HEADER: &str = "popup.header";
/// Named UI slot inside an external sentence/subtitle toolbar (e.g. `yomichan-mpv`).
pub const SLOT_SENTENCE_TOOLBAR: &str = "sentence.toolbar";

/// Returns the default loopback IPC socket address (`127.0.0.1:19633`).
pub fn default_ipc_addr() -> String {
    format!("{DEFAULT_IPC_HOST}:{DEFAULT_IPC_PORT}")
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

fn default_true() -> bool {
    true
}

/// Screen-coordinate anchor of a target word and its surrounding line/region, used to position
/// floating dictionary popups directly above or below the anchor without occluding it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PopupAnchor {
    /// Horizontal screen coordinate (e.g. cursor X or center of the target word).
    #[serde(alias = "word_x")]
    pub x: f32,
    /// Top Y edge of the region/line to avoid covering.
    #[serde(alias = "bar_top_y")]
    pub top_y: f32,
    /// Bottom Y edge of the region/line to avoid covering.
    #[serde(alias = "bar_bottom_y")]
    pub bottom_y: f32,
}

/// Computes `(x, y)` top-left window origin in screen coordinates for a popup of size
/// `(popup_w, popup_h)` on a display `(display_x, display_y, display_w, display_h)`.
///
/// When `prefer_below` is `false`, opens centered over `anchor.x` and directly above
/// `anchor.top_y` when space permits, flipping below `anchor.bottom_y` near the top of the screen.
/// When `prefer_below` is `true`, prefers placing directly below `anchor.bottom_y`.
fn compute_popup_origin_with_preference(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    display_x: f32,
    display_y: f32,
    display_w: f32,
    display_h: f32,
    prefer_below: bool,
) -> (f32, f32) {
    let margin = 12.0;
    let gap = 8.0;

    if let Some(a) = anchor {
        let min_x = display_x + margin;
        let max_x = (display_x + display_w - popup_w - margin).max(min_x);
        let x = (a.x - popup_w * 0.5).clamp(min_x, max_x);

        let space_above = a.top_y - display_y;
        let space_below = (display_y + display_h) - a.bottom_y;
        let min_y = display_y + margin;
        let max_y = (display_y + display_h - popup_h - margin).max(min_y);

        let y = if prefer_below {
            if space_below >= popup_h + gap || space_below >= space_above {
                (a.bottom_y + gap).clamp(min_y, max_y)
            } else {
                (a.top_y - popup_h - gap).clamp(min_y, max_y)
            }
        } else if space_above >= popup_h + gap || space_above >= space_below {
            (a.top_y - popup_h - gap).clamp(min_y, max_y)
        } else {
            (a.bottom_y + gap).clamp(min_y, max_y)
        };
        (x, y)
    } else {
        let x = display_x + (display_w - popup_w) * 0.5;
        let y = (display_y + display_h - popup_h - 140.0).max(display_y + 24.0);
        (x, y)
    }
}

/// Computes `(x, y)` top-left window origin in screen coordinates for a popup of size
/// `(popup_w, popup_h)` on a display `(display_x, display_y, display_w, display_h)`.
///
/// Opens centered over `anchor.x` and directly above `anchor.top_y` when space permits,
/// flipping smoothly below `anchor.bottom_y` when placed near the top of the screen.
pub fn compute_popup_origin(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    display_x: f32,
    display_y: f32,
    display_w: f32,
    display_h: f32,
) -> (f32, f32) {
    compute_popup_origin_with_preference(
        anchor,
        popup_w,
        popup_h,
        display_x,
        display_y,
        display_w,
        display_h,
        false,
    )
}

/// Same as [`compute_popup_origin`], except it prefers placing the popup directly below
/// `anchor.bottom_y` (e.g. dropdown-style popups triggered from a header toolbar button).
pub fn compute_popup_origin_below(
    anchor: Option<PopupAnchor>,
    popup_w: f32,
    popup_h: f32,
    display_x: f32,
    display_y: f32,
    display_w: f32,
    display_h: f32,
) -> (f32, f32) {
    compute_popup_origin_with_preference(
        anchor,
        popup_w,
        popup_h,
        display_x,
        display_y,
        display_w,
        display_h,
        true,
    )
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

/// Request message sent over `yomichan_ipc`.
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
}

/// Response message returned by `yomichan_ipc`.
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
        /// Pre-serialized `TermDictionaryEntry` JSON strings.
        ///
        /// Serialized individually to avoid serde's internally-tagged `Content`
        /// buffering failing on `i128` fields inside `TermDictionaryEntry`.
        #[serde(default)]
        entries_json: Vec<String>,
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
    UiActions {
        #[serde(default)]
        actions: Vec<UiActionDescriptor>,
    },
    Error {
        message: String,
    },
}

/// Encodes [`TermDictionaryEntry`] slices as individual JSON strings for [`IpcResponse::LookupResult`].
pub fn encode_entries(entries: &[TermDictionaryEntry]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|e| serde_json::to_string(e).ok())
        .collect()
}

/// Decodes pre-serialized [`TermDictionaryEntry`] strings from [`IpcResponse::LookupResult`].
pub fn decode_entries(entries_json: &[String]) -> Vec<TermDictionaryEntry> {
    entries_json
        .iter()
        .filter_map(|raw| serde_json::from_str::<TermDictionaryEntry>(raw).ok())
        .collect()
}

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
    pub fn send(&self, req: &IpcRequest) -> anyhow::Result<IpcResponse> {
        let socket_addr: SocketAddr = self.addr.parse()?;
        let mut stream = TcpStream::connect_timeout(&socket_addr, self.connect_timeout)?;
        let _ = stream.set_nodelay(true);
        stream.set_read_timeout(Some(self.io_timeout))?;
        stream.set_write_timeout(Some(self.io_timeout))?;

        let line = serde_json::to_string(req)?;
        stream.write_all(line.as_bytes())?;
        stream.write_all(b"\n")?;
        stream.flush()?;

        let mut reader = BufReader::new(stream);
        let mut resp_line = String::new();
        let n = reader.read_line(&mut resp_line)?;
        if n == 0 {
            anyhow::bail!("IPC server closed connection before responding");
        }
        let resp: IpcResponse = serde_json::from_str(resp_line.trim())?;
        Ok(resp)
    }

    pub fn ping(&self) -> anyhow::Result<()> {
        match self.send(&IpcRequest::Ping)? {
            IpcResponse::Pong => Ok(()),
            IpcResponse::Error { message } => anyhow::bail!(message),
            other => anyhow::bail!("unexpected ping response: {other:?}"),
        }
    }

    pub fn get_status(&self) -> anyhow::Result<IpcResponse> {
        self.send(&IpcRequest::GetStatus)
    }

    pub fn lookup(&self, text: impl Into<String>, byte_offset: Option<usize>) -> anyhow::Result<IpcResponse> {
        self.send(&IpcRequest::Lookup {
            text: text.into(),
            byte_offset,
        })
    }

    pub fn open_search(&self, query: impl Into<String>) -> anyhow::Result<()> {
        self.open_search_with_focus(query, true)
    }

    pub fn open_search_background(&self, query: impl Into<String>) -> anyhow::Result<()> {
        self.open_search_with_focus(query, false)
    }

    fn open_search_with_focus(&self, query: impl Into<String>, focus: bool) -> anyhow::Result<()> {
        match self.send(&IpcRequest::OpenSearch {
            query: query.into(),
            focus,
        })? {
            IpcResponse::Ok => Ok(()),
            IpcResponse::Error { message } => anyhow::bail!(message),
            other => anyhow::bail!("unexpected open_search response: {other:?}"),
        }
    }

    pub fn hover_search(
        &self,
        text: impl Into<String>,
        byte_offset: usize,
        focus: bool,
        prefer_popup: bool,
        anchor: Option<PopupAnchor>,
    ) -> anyhow::Result<(usize, String, usize)> {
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
            } => Ok((start_byte, matched_text, matched_byte_len)),
            IpcResponse::Error { message } => anyhow::bail!(message),
            other => anyhow::bail!("unexpected hover_search response: {other:?}"),
        }
    }

    pub fn show_popup(
        &self,
        text: impl Into<String>,
        byte_offset: Option<usize>,
        sentence: Option<String>,
        anchor: Option<PopupAnchor>,
    ) -> anyhow::Result<(usize, String, usize)> {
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
            } => Ok((start_byte, matched_text, matched_byte_len)),
            IpcResponse::Error { message } => anyhow::bail!(message),
            other => anyhow::bail!("unexpected show_popup response: {other:?}"),
        }
    }

    pub fn hide_popup(&self) -> anyhow::Result<()> {
        self.hide_popup_with_force(true)
    }

    pub fn hide_popup_if_unpinned(&self) -> anyhow::Result<()> {
        self.hide_popup_with_force(false)
    }

    fn hide_popup_with_force(&self, force: bool) -> anyhow::Result<()> {
        match self.send(&IpcRequest::HidePopup { force })? {
            IpcResponse::Ok => Ok(()),
            IpcResponse::Error { message } => anyhow::bail!(message),
            other => anyhow::bail!("unexpected hide_popup response: {other:?}"),
        }
    }

    pub fn set_popup_suspended(&self, suspended: bool) -> anyhow::Result<bool> {
        match self.send(&IpcRequest::SetPopupSuspended { suspended })? {
            IpcResponse::PopupVisibility { active } => Ok(active),
            IpcResponse::Error { message } => anyhow::bail!(message),
            other => anyhow::bail!("unexpected set_popup_suspended response: {other:?}"),
        }
    }

    pub fn queue_anki_draft(&self, draft: DraftNotePayload) -> anyhow::Result<i64> {
        match self.send(&IpcRequest::QueueAnkiDraft { draft })? {
            IpcResponse::DraftQueued { id } => Ok(id),
            IpcResponse::Error { message } => anyhow::bail!(message),
            other => anyhow::bail!("unexpected queue_anki_draft response: {other:?}"),
        }
    }

    pub fn update_last_card(
        &self,
        sentence: Option<String>,
        audio_path: Option<String>,
        image_path: Option<String>,
        tags: Vec<String>,
    ) -> anyhow::Result<(String, i64, String)> {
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
    ) -> anyhow::Result<(String, i64, String)> {
        match self.send(&IpcRequest::UpdateLastCard {
            sentence,
            audio_path,
            image_path,
            tags,
            profile: None,
            target,
        })? {
            IpcResponse::CardUpdated { target, id, term } => Ok((target, id, term)),
            IpcResponse::Error { message } => anyhow::bail!(message),
            other => anyhow::bail!("unexpected update_last_card response: {other:?}"),
        }
    }

    pub fn register_ui_actions(
        &self,
        extension_id: impl Into<String>,
        actions: Vec<UiActionDescriptor>,
    ) -> anyhow::Result<()> {
        match self.send(&IpcRequest::RegisterUiActions {
            extension_id: extension_id.into(),
            actions,
        })? {
            IpcResponse::Ok => Ok(()),
            IpcResponse::Error { message } => anyhow::bail!(message),
            other => anyhow::bail!("unexpected register_ui_actions response: {other:?}"),
        }
    }

    pub fn unregister_ui_actions(&self, extension_id: impl Into<String>) -> anyhow::Result<()> {
        match self.send(&IpcRequest::UnregisterUiActions {
            extension_id: extension_id.into(),
        })? {
            IpcResponse::Ok => Ok(()),
            IpcResponse::Error { message } => anyhow::bail!(message),
            other => anyhow::bail!("unexpected unregister_ui_actions response: {other:?}"),
        }
    }

    pub fn list_ui_actions(&self, slot: Option<&str>) -> anyhow::Result<Vec<UiActionDescriptor>> {
        match self.send(&IpcRequest::ListUiActions {
            slot: slot.map(ToOwned::to_owned),
        })? {
            IpcResponse::UiActions { actions } => Ok(actions),
            IpcResponse::Error { message } => anyhow::bail!(message),
            other => anyhow::bail!("unexpected list_ui_actions response: {other:?}"),
        }
    }

    pub fn invoke_ui_action(&self, context: UiActionContext) -> anyhow::Result<()> {
        match self.send(&IpcRequest::InvokeUiAction { context })? {
            IpcResponse::Ok => Ok(()),
            IpcResponse::Error { message } => anyhow::bail!(message),
            other => anyhow::bail!("unexpected invoke_ui_action response: {other:?}"),
        }
    }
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
    Error { message: String },
}

pub type ExtensionActionHandler =
    Arc<dyn Fn(ExtensionActionRequest) -> ExtensionActionResponse + Send + Sync>;

/// Loopback TCP NDJSON server owned by an extension to receive UI action invocations and host
/// lifecycle events (`HidePopup`, `ProfileChanged`, `Shutdown`).
pub struct ExtensionActionServer {
    local_addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
}

impl ExtensionActionServer {
    pub fn start(addr: &str, handler: ExtensionActionHandler) -> anyhow::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        let local_addr = listener.local_addr()?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_flag = shutdown.clone();

        let accept_thread = thread::Builder::new()
            .name("yomichan-ext-action-server".to_string())
            .spawn(move || {
                while !shutdown_flag.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _peer)) => {
                            if shutdown_flag.load(Ordering::SeqCst) {
                                break;
                            }
                            let h = handler.clone();
                            thread::spawn(move || handle_extension_client(stream, h));
                        }
                        Err(err) => {
                            if shutdown_flag.load(Ordering::SeqCst) {
                                break;
                            }
                            tracing::warn!("extension action server accept error: {err}");
                            thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            })?;

        Ok(Self {
            local_addr,
            shutdown,
            accept_thread: Some(accept_thread),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }
}

impl Drop for ExtensionActionServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.local_addr, Duration::from_millis(100));
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

fn handle_extension_client(stream: TcpStream, handler: ExtensionActionHandler) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let resp = match serde_json::from_str::<ExtensionActionRequest>(trimmed) {
                    Ok(req) => handler(req),
                    Err(err) => ExtensionActionResponse::Error {
                        message: format!("invalid extension action JSON: {err}"),
                    },
                };
                if let Ok(encoded) = serde_json::to_string(&resp) {
                    if writer.write_all(encoded.as_bytes()).is_err()
                        || writer.write_all(b"\n").is_err()
                        || writer.flush().is_err()
                    {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
}

/// Sends a single [`ExtensionActionRequest`] to an extension's [`ExtensionActionServer`].
pub fn send_extension_action(
    endpoint: &str,
    req: &ExtensionActionRequest,
) -> anyhow::Result<ExtensionActionResponse> {
    let socket_addr: SocketAddr = endpoint.parse()?;
    let mut stream = TcpStream::connect_timeout(&socket_addr, Duration::from_millis(250))?;
    let _ = stream.set_nodelay(true);
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;

    let line = serde_json::to_string(req)?;
    stream.write_all(line.as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    let n = reader.read_line(&mut resp_line)?;
    if n == 0 {
        anyhow::bail!("extension action server closed connection before responding");
    }
    let resp: ExtensionActionResponse = serde_json::from_str(resp_line.trim())?;
    Ok(resp)
}

pub type RequestHandler = Arc<dyn Fn(IpcRequest) -> IpcResponse + Send + Sync>;

/// Loopback TCP NDJSON server owned by `yomichan-app`.
pub struct IpcServer {
    local_addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
}

impl IpcServer {
    /// Binds to `addr` (e.g. `"127.0.0.1:19633"` or `"127.0.0.1:0"`) and starts accepting
    /// NDJSON requests on a background thread.
    pub fn start(addr: &str, handler: RequestHandler) -> anyhow::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        let local_addr = listener.local_addr()?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_flag = shutdown.clone();

        let accept_thread = thread::Builder::new()
            .name("yomichan-ipc-server".to_string())
            .spawn(move || {
                while !shutdown_flag.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _peer)) => {
                            if shutdown_flag.load(Ordering::SeqCst) {
                                break;
                            }
                            let h = handler.clone();
                            thread::spawn(move || handle_client(stream, h));
                        }
                        Err(err) => {
                            if shutdown_flag.load(Ordering::SeqCst) {
                                break;
                            }
                            tracing::warn!("yomichan_ipc accept error: {err}");
                            thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            })?;

        Ok(Self {
            local_addr,
            shutdown,
            accept_thread: Some(accept_thread),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.local_addr, Duration::from_millis(100));
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

fn handle_client(stream: TcpStream, handler: RequestHandler) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let resp = match serde_json::from_str::<IpcRequest>(trimmed) {
                    Ok(req) => handler(req),
                    Err(err) => IpcResponse::Error {
                        message: format!("invalid IPC JSON: {err}"),
                    },
                };
                if let Ok(encoded) = serde_json::to_string(&resp) {
                    if writer.write_all(encoded.as_bytes()).is_err()
                        || writer.write_all(b"\n").is_err()
                        || writer.flush().is_err()
                    {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;
    use std::sync::Arc;

    use serde_json::json;
    use yomichan_rs::TermDictionaryEntry;

    use super::{
        DraftNotePayload, ExtensionActionRequest, ExtensionActionResponse, ExtensionActionServer,
        IpcClient, IpcRequest, IpcResponse, IpcServer, PopupAnchor, SLOT_SEARCH_HEADER,
        SLOT_SENTENCE_TOOLBAR, UiActionContext, UiActionDescriptor, UpdateLastCardTarget,
        compute_popup_origin, compute_popup_origin_below, decode_entries, encode_entries,
        send_extension_action,
    };

    #[test]
    fn tcp_ipc_roundtrip_and_invalid_json() {
        let sample_entry: TermDictionaryEntry = serde_json::from_value(json!({
            "entry_type": "term",
            "is_primary": true,
            "text_processor_rule_chain_candidates": [],
            "inflection_rule_chain_candidates": [],
            "score": 123,
            "frequency_order": 456,
            "dictionary_alias": "TestDict",
            "dictionary_index": 0,
            "source_term_exact_match_count": 1,
            "match_primary_reading": true,
            "max_original_text_length": 7,
            "headwords": [{
                "index": 0,
                "term": "schaffen",
                "reading": "",
                "sources": [],
                "tags": [],
                "word_classes": []
            }],
            "definitions": [],
            "pronunciations": [],
            "frequencies": []
        }))
        .expect("sample TermDictionaryEntry");
        let expected_entry = sample_entry.clone();

        let handler = Arc::new(move |req: IpcRequest| match req {
            IpcRequest::Ping => IpcResponse::Pong,
            IpcRequest::GetStatus => IpcResponse::Status {
                language: "ja".to_string(),
                profile: "Default".to_string(),
                dictionary_count: 2,
                pending_drafts: 1,
            },
            IpcRequest::QueueAnkiDraft { draft } => {
                assert_eq!(draft.term, "食べる");
                IpcResponse::DraftQueued { id: 42 }
            }
            IpcRequest::UpdateLastCard {
                sentence,
                tags,
                target,
                ..
            } => {
                assert_eq!(sentence.as_deref(), Some("新しい文"));
                assert_eq!(tags, vec!["mpv".to_string()]);
                match target {
                    UpdateLastCardTarget::Auto | UpdateLastCardTarget::SavedNote => {
                        IpcResponse::CardUpdated {
                            target: "draft".to_string(),
                            id: 42,
                            term: "食べる".to_string(),
                        }
                    }
                    UpdateLastCardTarget::Anki => IpcResponse::CardUpdated {
                        target: "anki".to_string(),
                        id: 99,
                        term: String::new(),
                    },
                }
            }
            IpcRequest::OpenSearch { .. } | IpcRequest::HidePopup { .. } => IpcResponse::Ok,
            IpcRequest::SetPopupSuspended { suspended } => {
                IpcResponse::PopupVisibility { active: !suspended }
            }
            IpcRequest::ShowPopup { byte_offset, .. } => IpcResponse::HoverMatch {
                start_byte: byte_offset.unwrap_or(0),
                matched_text: "finden".to_string(),
                matched_byte_len: 6,
            },
            IpcRequest::Lookup { text, .. } => IpcResponse::LookupResult {
                query: text,
                matched_text: "schaffen".to_string(),
                matched_byte_len: 8,
                entries_json: encode_entries(&[sample_entry.clone()]),
            },
            IpcRequest::HoverSearch { byte_offset, .. } => IpcResponse::HoverMatch {
                start_byte: byte_offset,
                matched_text: "finden".to_string(),
                matched_byte_len: 6,
            },
            IpcRequest::RegisterUiActions { .. }
            | IpcRequest::UnregisterUiActions { .. }
            | IpcRequest::InvokeUiAction { .. } => IpcResponse::Ok,
            IpcRequest::ListUiActions { .. } => IpcResponse::UiActions {
                actions: Vec::new(),
            },
        });

        let server = IpcServer::start("127.0.0.1:0", handler).expect("bind localhost:0");
        let client = IpcClient::new(server.local_addr().to_string());

        client.ping().expect("ping succeeds");

        match client.get_status().expect("status") {
            IpcResponse::Status {
                language,
                dictionary_count,
                pending_drafts,
                ..
            } => {
                assert_eq!(language, "ja");
                assert_eq!(dictionary_count, 2);
                assert_eq!(pending_drafts, 1);
            }
            other => panic!("unexpected status response: {other:?}"),
        }

        let draft_id = client
            .queue_anki_draft(DraftNotePayload {
                term: "食べる".to_string(),
                reading: "たべる".to_string(),
                definition: "to eat".to_string(),
                sentence: Some("ご飯を食べる".to_string()),
                audio_path: None,
                image_path: None,
                tags: vec!["ext".to_string()],
                serialized_entry_json: None,
                profile: None,
            })
            .expect("queue draft");
        assert_eq!(draft_id, 42);

        let (upd_target, upd_id, upd_term) = client
            .update_last_card(
                Some("新しい文".to_string()),
                None,
                None,
                vec!["mpv".to_string()],
            )
            .expect("update_last_card");
        assert_eq!((upd_target.as_str(), upd_id, upd_term.as_str()), ("draft", 42, "食べる"));

        let (saved_target, saved_id, saved_term) = client
            .update_last_card_with_target(
                Some("新しい文".to_string()),
                None,
                None,
                vec!["mpv".to_string()],
                UpdateLastCardTarget::SavedNote,
            )
            .expect("update_last_card_with_target SavedNote");
        assert_eq!(
            (saved_target.as_str(), saved_id, saved_term.as_str()),
            ("draft", 42, "食べる")
        );

        let (anki_target, anki_id, anki_term) = client
            .update_last_card_with_target(
                Some("新しい文".to_string()),
                None,
                None,
                vec!["mpv".to_string()],
                UpdateLastCardTarget::Anki,
            )
            .expect("update_last_card_with_target Anki");
        assert_eq!(
            (anki_target.as_str(), anki_id, anki_term.as_str()),
            ("anki", 99, "")
        );

        client.open_search("食べる").expect("open search");
        client
            .open_search_background("ご飯")
            .expect("open search background");
        let (start, matched, len) = client
            .hover_search(
                "wir finden ihn",
                4,
                false,
                true,
                Some(PopupAnchor {
                    x: 500.0,
                    top_y: 800.0,
                    bottom_y: 900.0,
                }),
            )
            .expect("hover_search");
        assert_eq!((start, matched.as_str(), len), (4, "finden", 6));

        let (p_start, p_matched, p_len) = client
            .show_popup(
                "wir finden ihn",
                Some(4),
                Some("wir finden ihn".to_string()),
                Some(PopupAnchor {
                    x: 500.0,
                    top_y: 800.0,
                    bottom_y: 900.0,
                }),
            )
            .expect("show_popup");
        assert_eq!((p_start, p_matched.as_str(), p_len), (4, "finden", 6));

        client.hide_popup_if_unpinned().expect("hide unpinned");
        client.hide_popup().expect("hide forced");
        assert!(!client.set_popup_suspended(true).expect("suspend popup"));
        assert!(client.set_popup_suspended(false).expect("restore popup"));

        match client.lookup("schaffen", None).expect("lookup") {
            IpcResponse::LookupResult { entries_json, .. } => {
                let decoded = decode_entries(&entries_json);
                assert_eq!(decoded, vec![expected_entry]);
            }
            other => panic!("unexpected lookup response: {other:?}"),
        }

        // Malformed JSON should return IpcResponse::Error cleanly.
        let mut raw = TcpStream::connect(server.local_addr()).expect("raw connect");
        raw.write_all(b"{not_valid_json}\n").unwrap();
        raw.flush().unwrap();
        let mut reader = BufReader::new(raw);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let err_resp: IpcResponse = serde_json::from_str(line.trim()).unwrap();
        assert!(matches!(err_resp, IpcResponse::Error { .. }));
    }

    #[test]
    fn draft_payload_profile_serde_backwards_compat() {
        let legacy_json = json!({
            "term": "Haus",
            "reading": "",
            "definition": "house",
            "sentence": null,
            "audio_path": null,
            "image_path": null,
            "tags": ["ext"],
            "serialized_entry_json": null
        });
        let legacy: DraftNotePayload =
            serde_json::from_value(legacy_json).expect("deserialize legacy payload");
        assert_eq!(legacy.profile, None);

        let scoped_json = json!({
            "term": "Haus",
            "reading": "",
            "definition": "house",
            "sentence": null,
            "audio_path": null,
            "image_path": null,
            "tags": [],
            "serialized_entry_json": null,
            "profile": "German"
        });
        let scoped: DraftNotePayload =
            serde_json::from_value(scoped_json).expect("deserialize scoped payload");
        assert_eq!(scoped.profile.as_deref(), Some("German"));
    }

    #[test]
    fn popup_anchor_accepts_canonical_and_legacy_field_names() {
        let canonical: PopupAnchor = serde_json::from_value(json!({
            "x": 100.0,
            "top_y": 200.0,
            "bottom_y": 240.0
        }))
        .expect("canonical anchor");
        assert_eq!(
            canonical,
            PopupAnchor {
                x: 100.0,
                top_y: 200.0,
                bottom_y: 240.0,
            }
        );

        let legacy: PopupAnchor = serde_json::from_value(json!({
            "word_x": 100.0,
            "bar_top_y": 200.0,
            "bar_bottom_y": 240.0
        }))
        .expect("legacy anchor");
        assert_eq!(legacy, canonical);
    }

    #[test]
    fn computes_popup_origin_for_top_bottom_and_edges() {
        // Bottom bar: opens centered above the hovered word
        let (x, y) = compute_popup_origin(
            Some(PopupAnchor {
                x: 900.0,
                top_y: 900.0,
                bottom_y: 1000.0,
            }),
            680.0,
            380.0,
            0.0,
            0.0,
            1920.0,
            1080.0,
        );
        assert_eq!((x, y), (560.0, 512.0));

        // Top bar: flips below the bar
        let (x_top, y_top) = compute_popup_origin(
            Some(PopupAnchor {
                x: 900.0,
                top_y: 40.0,
                bottom_y: 140.0,
            }),
            680.0,
            380.0,
            0.0,
            0.0,
            1920.0,
            1080.0,
        );
        assert_eq!((x_top, y_top), (560.0, 148.0));

        // Left/right edge clamping
        let (x_left, _) = compute_popup_origin(
            Some(PopupAnchor {
                x: 50.0,
                top_y: 900.0,
                bottom_y: 1000.0,
            }),
            680.0,
            380.0,
            0.0,
            0.0,
            1920.0,
            1080.0,
        );
        assert_eq!(x_left, 12.0);

        let (x_right, _) = compute_popup_origin(
            Some(PopupAnchor {
                x: 1900.0,
                top_y: 900.0,
                bottom_y: 1000.0,
            }),
            680.0,
            380.0,
            0.0,
            0.0,
            1920.0,
            1080.0,
        );
        assert_eq!(x_right, 1920.0 - 680.0 - 12.0);
    }

    #[test]
    fn update_last_card_target_defaults_to_auto_for_legacy_json() {
        let legacy: IpcRequest = serde_json::from_value(json!({
            "type": "update_last_card",
            "sentence": "テスト",
            "tags": ["mpv"]
        }))
        .expect("deserialize legacy update_last_card");
        match legacy {
            IpcRequest::UpdateLastCard { target, .. } => {
                assert_eq!(target, UpdateLastCardTarget::Auto);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn ui_actions_and_extension_action_server_roundtrip() {
        use std::sync::Mutex;

        let captured: Arc<Mutex<Vec<ExtensionActionRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let captured_srv = captured.clone();
        let ext_server = ExtensionActionServer::start(
            "127.0.0.1:0",
            Arc::new(move |req| {
                captured_srv.lock().unwrap().push(req.clone());
                match req {
                    ExtensionActionRequest::Ping => ExtensionActionResponse::Pong,
                    ExtensionActionRequest::SetPopupSuspended { suspended } => {
                        ExtensionActionResponse::PopupVisibility { active: !suspended }
                    }
                    _ => ExtensionActionResponse::Ok,
                }
            }),
        )
        .expect("start extension action server");
        let endpoint = ext_server.local_addr().to_string();

        assert!(matches!(
            send_extension_action(&endpoint, &ExtensionActionRequest::Ping).unwrap(),
            ExtensionActionResponse::Pong
        ));

        let registry: Arc<Mutex<Vec<UiActionDescriptor>>> = Arc::new(Mutex::new(Vec::new()));
        let reg_srv = registry.clone();
        let host = IpcServer::start(
            "127.0.0.1:0",
            Arc::new(move |req| match req {
                IpcRequest::RegisterUiActions { actions, .. } => {
                    *reg_srv.lock().unwrap() = actions;
                    IpcResponse::Ok
                }
                IpcRequest::UnregisterUiActions { .. } => {
                    reg_srv.lock().unwrap().clear();
                    IpcResponse::Ok
                }
                IpcRequest::ListUiActions { slot } => {
                    let actions = reg_srv
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|a| slot.as_ref().is_none_or(|s| a.slots.contains(s)))
                        .cloned()
                        .collect();
                    IpcResponse::UiActions { actions }
                }
                IpcRequest::InvokeUiAction { context } => {
                    match send_extension_action(
                        &endpoint,
                        &ExtensionActionRequest::Invoke { context },
                    ) {
                        Ok(ExtensionActionResponse::Ok) => IpcResponse::Ok,
                        Ok(ExtensionActionResponse::Error { message }) => {
                            IpcResponse::Error { message }
                        }
                        Ok(_) => IpcResponse::Ok,
                        Err(err) => IpcResponse::Error {
                            message: err.to_string(),
                        },
                    }
                }
                _ => IpcResponse::Error {
                    message: "unexpected".to_string(),
                },
            }),
        )
        .expect("start host ipc");

        let client = IpcClient::new(host.local_addr().to_string());
        let desc = UiActionDescriptor {
            id: "ollama.open".to_string(),
            extension_id: "yomichan-ollama".to_string(),
            label: None,
            icon: Some("languages".to_string()),
            tooltip: Some("Translate".to_string()),
            slots: vec![
                SLOT_SEARCH_HEADER.to_string(),
                SLOT_SENTENCE_TOOLBAR.to_string(),
            ],
            endpoint: ext_server.local_addr().to_string(),
            order: 0,
        };
        client
            .register_ui_actions("yomichan-ollama", vec![desc.clone()])
            .expect("register ui actions");

        let search_actions = client
            .list_ui_actions(Some(SLOT_SEARCH_HEADER))
            .expect("list search actions");
        assert_eq!(search_actions, vec![desc]);

        client
            .invoke_ui_action(UiActionContext {
                action_id: "ollama.open".to_string(),
                slot: SLOT_SENTENCE_TOOLBAR.to_string(),
                text: "se ha hecho".to_string(),
                target: Some("se ha".to_string()),
                source_lang: Some("es".to_string()),
                profile: Some("Spanish".to_string()),
                definition_hint: None,
                anchor: None,
                auto_pin: false,
            })
            .expect("invoke ui action");

        send_extension_action(
            &ext_server.local_addr().to_string(),
            &ExtensionActionRequest::HidePopup { force: false },
        )
        .expect("hide popup");
        send_extension_action(
            &ext_server.local_addr().to_string(),
            &ExtensionActionRequest::ProfileChanged {
                profile: "German".to_string(),
                language: "de".to_string(),
            },
        )
        .expect("profile changed");
        assert!(matches!(
            send_extension_action(
                &ext_server.local_addr().to_string(),
                &ExtensionActionRequest::SetPopupSuspended { suspended: true },
            )
            .expect("suspend popup"),
            ExtensionActionResponse::PopupVisibility { active: false }
        ));
        send_extension_action(
            &ext_server.local_addr().to_string(),
            &ExtensionActionRequest::Shutdown,
        )
        .expect("shutdown");

        let seen = captured.lock().unwrap();
        assert!(matches!(seen[0], ExtensionActionRequest::Ping));
        assert!(matches!(seen[1], ExtensionActionRequest::Invoke { .. }));
        assert!(matches!(
            seen[2],
            ExtensionActionRequest::HidePopup { force: false }
        ));
        assert!(matches!(
            seen[3],
            ExtensionActionRequest::ProfileChanged { .. }
        ));
        assert!(matches!(
            seen[4],
            ExtensionActionRequest::SetPopupSuspended { suspended: true }
        ));
        assert!(matches!(seen[5], ExtensionActionRequest::Shutdown));

        client
            .unregister_ui_actions("yomichan-ollama")
            .expect("unregister");
        assert!(
            client
                .list_ui_actions(None)
                .expect("list after unregister")
                .is_empty()
        );
    }

    #[test]
    fn compute_popup_origin_below_prefers_below_when_space_permits() {
        let (x, y) = compute_popup_origin_below(
            Some(PopupAnchor {
                x: 400.0,
                top_y: 40.0,
                bottom_y: 70.0,
            }),
            460.0,
            320.0,
            0.0,
            0.0,
            1920.0,
            1080.0,
        );
        assert_eq!((x, y), (170.0, 78.0));
    }
}
