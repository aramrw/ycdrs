//! Headless application core for `ycdrs`: drafts SQLite DB, Anki term cache,
//! lightweight HTML glossary DOM parser, `SharedYomichan` service, UI settings,
//! and settings backup.
//!
//! Zero GPUI dependency by default so mobile clients (Android/iOS) and headless tools
//! can share core logic directly. Enable the `gpui` feature to add `gpui_kit::Global`
//! marker impls and `gpui_kit::Modifiers` helpers.

pub type FastHashMap<K, V> = rapidhash::RapidHashMap<K, V>;
pub type FastHashSet<T> = rapidhash::RapidHashSet<T>;

pub mod anki_cache;
pub mod dom;
pub mod drafts;
pub mod history;
pub mod service;
pub mod settings_backup;
pub mod stats;
pub mod ui_config;

pub use anki_cache::{
    AnkiCacheScope, CachedKnowledgeState, CachedTermMeta, SessionMineKind, SessionTermActivity,
    SharedAnkiTermCache, SharedSessionMinedTerms, active_anki_cache_scope, default_anki_cache_path,
};
pub use dom::{
    Declaration, DomNode, ElementNode, parse_html, parse_inline_declarations,
    rfind_ascii_ignore_case, split_outside_parens_and_quotes,
};
pub use drafts::{
    DEFAULT_PROFILE, DraftMediaKind, DraftNote, DraftRevision, DraftRevisionReason,
    LastMinedTarget, MAX_DELETED_NOTES_PER_PROFILE, MAX_REVISIONS_PER_NOTE, PendingNotesDb,
    SharedLastMinedTarget, StoredMedia, default_data_dir, default_db_path, default_drafts_path,
    default_extensions_dir, entry_from_serialized_json, format_relative_time, payload_from_entry,
    synthetic_entry_from_draft, synthetic_entry_from_term_reading,
};
pub use history::{
    MAX_RECENT_PER_PROFILE, RecentLookupItem, SharedRecentLookups, default_recent_lookups_path,
};
pub use service::{
    LookupOutcome, SharedYomichan, lookup_at_byte_offset, lookup_text, parse_outcome_doms,
    slice_from_byte_offset, snap_byte_offset_to_word_start,
};
pub use settings_backup::{
    DEFAULT_EXPORT_FILENAME, SETTINGS_BACKUP_SCHEMA_VERSION, SettingsBackup,
    capture_settings_backup, export_settings_to_path, import_settings_from_path,
};
pub use stats::{
    CustomEventInput, DayBucket, DayEntryKind, DayInspectorEntry, DayInspectorSnapshot,
    DifficultyBand, EXT_EVENT_DURATION_SEC, EXT_EVENT_SUBJECT_LOOKUP, EXT_EVENT_SUBJECT_MINE,
    ExtensionStatsGroup, ExtensionSubjectStats, FrequencyBandCount, FullStatsSnapshot,
    HeatmapCell, HeatmapMetric, HomeStatsSummary, LOOKUP_COOLDOWN_SECS, LookupEventInput,
    LookupSource, MatureLookupItem, MineAction, MineEventInput, SharedStats, SourceBreakdownCount,
    StatsRange, UnminedRepeatItem, best_freq_rank_from_entry, default_stats_path,
    lookup_event_from_outcome, unix_now_secs,
};
pub use ui_config::{
    AppTheme, DictGroup, HoverPopupMode, HoverScanTrigger, ResolvedPopupSurface, SharedUiSettings,
    StatsSettings, UiSettings, default_ui_settings_path,
};
