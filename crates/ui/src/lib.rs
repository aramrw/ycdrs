//! Desktop GPUI views, CSS/HTML glossary renderer, term audio, and extensible shell for `ycdrs`.
//!
//! Built directly on `gpui-kit` (GPUI + GPUI Base + GPUI Component) with zero JavaScript
//! and zero WebView dependencies.

pub use ycdrs_core::{FastHashMap, FastHashSet};

pub use ycdrs_core::{anki_cache, drafts, history, service, settings_backup, stats, ui_config};
pub use ycdrs_ext_ui::{anki_term_search, hover_text, scan_text};

pub mod anki_view;
pub(crate) mod audio_picker;
pub mod css;
pub mod dictionaries_view;
pub mod extension;
pub mod extensions_view;
pub mod glossary;
pub mod hover_popup;
pub mod html;
pub mod lookup_view;
pub mod popup_view;
pub mod search_view;
pub mod settings_view;
pub mod shell;
pub mod stats_view;
pub mod term_audio;
pub mod toast;
pub mod ui_actions;

pub use anki_view::{AnkiView, AnkiViewEvent};
pub use dictionaries_view::{DictionariesView, DictionariesViewEvent};
pub use extension::{
    ExtensionAction, ExtensionMode, ExternalExtensionManifest, HostContext, YomichanPageExtension,
    install_current_exe_manifest, install_extension_from_path, load_external_manifests,
    save_external_manifest,
};
pub use extensions_view::{ExtensionsView, ExtensionsViewEvent, SharedExtensionsManager};
pub use hover_popup::{
    HoverPopupOverlay, HoverScanConfig, HoverScanTracker, ScanAction, compute_in_window_popup_rect,
    lookup_hover_hit,
};
pub use lookup_view::{LookupResultsEvent, LookupResultsView, MineMode};
pub use popup_view::{
    DictionaryPopupView, MineEntryInterceptor, PopupCallbacks, PopupController,
    popup_bounds_for_anchor, popup_bounds_for_anchor_below,
};
pub use search_view::{SearchView, SearchViewEvent};
pub use settings_view::{SettingsView, SettingsViewEvent};
pub use shell::AppShell;
pub use stats_view::{StatsView, StatsViewEvent};
pub use ui_actions::{SharedUiActionRegistry, format_definition_hint, resolve_icon_name};
pub use ycdrs_core::{
    AnkiCacheScope, AppTheme, CachedKnowledgeState, CachedTermMeta, CustomEventInput,
    DEFAULT_EXPORT_FILENAME, DayBucket, DayEntryKind, DayInspectorEntry, DayInspectorSnapshot,
    DictGroup, DifficultyBand, DraftMediaKind, DraftNote, DraftRevision, DraftRevisionReason,
    EXT_EVENT_DURATION_SEC, EXT_EVENT_SUBJECT_LOOKUP, EXT_EVENT_SUBJECT_MINE, ExtensionStatsGroup,
    ExtensionSubjectStats, FrequencyBandCount, FullStatsSnapshot, HeatmapCell, HeatmapMetric,
    HomeStatsSummary, HoverPopupMode, HoverScanTrigger, LOOKUP_COOLDOWN_SECS, LastMinedTarget,
    LookupEventInput, LookupOutcome, LookupSource, MAX_RECENT_PER_PROFILE, MatureLookupItem,
    MineAction, MineEventInput, PendingNotesDb, RecentLookupItem, ResolvedPopupSurface,
    SETTINGS_BACKUP_SCHEMA_VERSION, SessionMineKind, SessionTermActivity, SettingsBackup,
    SharedAnkiTermCache, SharedLastMinedTarget, SharedRecentLookups, SharedSessionMinedTerms,
    SharedStats, SharedUiSettings, SharedYomichan, SourceBreakdownCount, StatsRange, StatsSettings,
    StoredMedia, UiSettings, UnminedRepeatItem, active_anki_cache_scope, best_freq_rank_from_entry,
    capture_settings_backup, default_anki_cache_path, default_data_dir, default_db_path,
    default_drafts_path, default_extensions_dir, default_recent_lookups_path, default_stats_path,
    default_ui_settings_path, export_settings_to_path, format_relative_time,
    import_settings_from_path, lookup_at_byte_offset, lookup_event_from_outcome, lookup_text,
    slice_from_byte_offset, snap_byte_offset_to_word_start, unix_now_secs,
};
pub use ycdrs_ext_ui::{
    ActiveScanHighlight, AnkiNoteMatch, AnkiNoteSearchFn, AnkiTermInputStyle, AnkiTermSearchEvent,
    AnkiTermSearchInput, HoverText, OnScanHover, ScanHoverHit, ScanText, activate_app,
    active_app_theme, apply_app_theme, apply_saved_app_theme, apply_sharp_theme, char_range_at,
    ipc_anki_search_fn,
};

/// Builds an [`AnkiNoteSearchFn`] backed directly by a local [`SharedYomichan`] instance.
pub fn yomichan_anki_search_fn(ycd: SharedYomichan) -> AnkiNoteSearchFn {
    std::sync::Arc::new(move |term: &str| {
        ycd.0
            .read()
            .anki()
            .find_notes_by_term(term)
            .map_err(|e| e.to_string())
    })
}
