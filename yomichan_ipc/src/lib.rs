//! Cross-platform loopback TCP (`127.0.0.1`) newline-delimited JSON (NDJSON) IPC
//! protocol for connecting external extensions (media players, OCR tools, readers, Anki add-ons)
//! to a running `yomichan-app` host.

mod anchor;
mod client;
mod extension_server;
mod protocol;
mod server;
mod transport;

#[cfg(test)]
mod tests;

pub use yomichan_rs::anki::AnkiNoteMatch;

pub use anchor::{PopupAnchor, compute_popup_origin, compute_popup_origin_below};
pub use client::IpcClient;
pub use extension_server::{ExtensionActionHandler, ExtensionActionServer, send_extension_action};
pub use protocol::{
    CardUpdated, DEFAULT_IPC_HOST, DEFAULT_IPC_PORT, DraftNotePayload, ExtensionActionRequest,
    ExtensionActionResponse, ExtensionPopupState, HoverMatch, IpcError, IpcRequest, IpcResponse,
    IpcResult, SLOT_POPUP_HEADER, SLOT_SEARCH_HEADER, SLOT_SENTENCE_TOOLBAR,
    SelectedEntrySnapshot, SelectedEntrySource, UiActionContext, UiActionDescriptor,
    UpdateLastCardTarget, default_ipc_addr,
};
pub use server::{IpcServer, RequestHandler};
