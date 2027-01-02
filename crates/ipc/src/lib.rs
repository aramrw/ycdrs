//! Cross-platform loopback TCP (`127.0.0.1`) newline-delimited JSON (NDJSON) IPC
//! protocol and headless Extension SDK for connecting external extensions (media players,
//! OCR tools, readers, audio trimmers, Anki add-ons) to a running `ycdrs` host.
//!
//! This crate intentionally compiles on **stable** Rust with **zero** SQLite, HTTP,
//! `yomichan_rs` engine, or GPUI dependencies.

mod anchor;
mod client;
mod extension_server;
mod lifecycle;
mod manifest;
mod paths;
mod payload;
mod protocol;
mod server;
mod theme;
mod transport;

#[cfg(test)]
mod tests;

pub use yomichanrs_models::{
    AnkiNoteMatch, DEFAULT_MAX_HOVER_SCAN_CHARS, TermDictionaryEntry, slice_from_byte_offset,
    snap_byte_offset_to_word_start,
};

pub use anchor::{PopupAnchor, compute_popup_origin, compute_popup_origin_below};
pub use client::IpcClient;
pub use extension_server::{ExtensionActionHandler, ExtensionActionServer, send_extension_action};
pub use lifecycle::HostWatchdog;
pub use manifest::{
    ExtensionAction, ExtensionMode, ExternalExtensionManifest, ManifestError,
    install_current_exe_manifest, install_extension_from_path, load_external_manifests,
    save_external_manifest,
};
pub use paths::{
    default_data_dir, default_db_path, default_drafts_path, default_extension_config_path,
    default_extensions_dir, default_ui_settings_path,
};
pub use payload::{
    entry_from_serialized_json, payload_from_entry, synthetic_entry_from_term_reading,
};
pub use protocol::{
    CardUpdated, DEFAULT_IPC_HOST, DEFAULT_IPC_PORT, DraftNotePayload, ExtensionActionRequest,
    ExtensionActionResponse, ExtensionPopupState, HoverMatch, IpcError, IpcRequest, IpcResponse,
    IpcResult, SLOT_POPUP_HEADER, SLOT_SEARCH_HEADER, SLOT_SENTENCE_TOOLBAR, SLOT_STATS_HEADER,
    SelectedEntrySnapshot, SelectedEntrySource, UiActionContext, UiActionDescriptor,
    UpdateLastCardTarget, default_ipc_addr,
};
pub use server::{IpcServer, RequestHandler};
pub use theme::{AppTheme, read_saved_app_theme, read_saved_app_theme_from};
