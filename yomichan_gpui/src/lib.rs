//! Reusable pure-Rust GPUI UI components and extensible application shell for `yomichan_rs`.
//!
//! Built directly on `gpui-kit` (GPUI + GPUI Base + GPUI Component) with zero JavaScript
//! and zero WebView dependencies.

pub type FastHashMap<K, V> = rapidhash::RapidHashMap<K, V>;
pub type FastHashSet<T> = rapidhash::RapidHashSet<T>;

pub mod anki_cache;
pub mod anki_term_search;
pub mod anki_view;
pub(crate) mod audio_picker;
pub mod css;
pub mod dictionaries_view;
pub mod drafts;
pub mod extension;
pub mod extensions_view;
pub mod glossary;
pub mod hover_popup;
pub mod hover_text;
pub mod html;
pub mod lookup_view;
pub mod popup_view;
pub mod scan_text;
pub mod search_view;
pub mod service;
pub mod settings_backup;
pub mod settings_view;
pub mod shell;
pub mod term_audio;
pub mod toast;
pub mod ui_actions;
pub mod ui_config;

pub use anki_cache::{
    AnkiCacheScope, SessionMineKind, SessionTermActivity, SharedAnkiTermCache,
    SharedSessionMinedTerms, active_anki_cache_scope, default_anki_cache_path,
};
pub use anki_term_search::{
    AnkiNoteMatch, AnkiNoteSearchFn, AnkiTermInputStyle, AnkiTermSearchEvent, AnkiTermSearchInput,
    ipc_anki_search_fn, yomichan_anki_search_fn,
};
pub use anki_view::{AnkiView, AnkiViewEvent};
pub use dictionaries_view::{DictionariesView, DictionariesViewEvent};
pub use drafts::{
    DraftMediaKind, DraftNote, DraftRevision, DraftRevisionReason, LastMinedTarget, PendingNotesDb,
    SharedLastMinedTarget, StoredMedia, default_data_dir, default_db_path, default_drafts_path,
    default_extensions_dir, format_relative_time,
};
pub use extension::{
    ExtensionAction, ExtensionMode, ExternalExtensionManifest, HostContext, YomichanPageExtension,
    install_extension_from_path, load_external_manifests, save_external_manifest,
};
pub use extensions_view::{ExtensionsView, ExtensionsViewEvent, SharedExtensionsManager};
pub use hover_popup::{
    HoverPopupOverlay, HoverScanConfig, HoverScanTracker, ScanAction, compute_in_window_popup_rect,
    lookup_hover_hit,
};
pub use hover_text::{HoverText, char_range_at};
pub use lookup_view::{LookupResultsEvent, LookupResultsView, MineMode};
pub use popup_view::{
    DictionaryPopupView, MineEntryInterceptor, PopupCallbacks, PopupController,
    popup_bounds_for_anchor, popup_bounds_for_anchor_below,
};
pub use scan_text::{ActiveScanHighlight, OnScanHover, ScanHoverHit, ScanText};
pub use search_view::{SearchView, SearchViewEvent};
pub use service::{
    LookupOutcome, SharedYomichan, lookup_at_byte_offset, lookup_text, slice_from_byte_offset,
    snap_byte_offset_to_word_start,
};
pub use settings_backup::{
    DEFAULT_EXPORT_FILENAME, SETTINGS_BACKUP_SCHEMA_VERSION, SettingsBackup,
    capture_settings_backup, export_settings_to_path, import_settings_from_path,
};
pub use settings_view::{SettingsView, SettingsViewEvent};
pub use shell::AppShell;
pub use ui_actions::{SharedUiActionRegistry, format_definition_hint, resolve_icon_name};
pub use ui_config::{
    DictGroup, HoverPopupMode, HoverScanTrigger, ResolvedPopupSurface, SharedUiSettings,
    UiSettings, default_ui_settings_path,
};
