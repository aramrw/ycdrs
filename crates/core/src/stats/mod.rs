//! Decoupled, GPUI-free statistics storage, aggregation, and write-behind worker.
//!
//! Tracks immersion lookups, mining actions, repeat unmined words, frequency difficulty,
//! cached mature-card lookups, and extension custom events in a WAL-mode SQLite database
//! (`stats.db`) so external tools like `ycdrs-statplus` can open it read-only directly.

mod db;
mod types;
mod worker;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

use crate::drafts::DEFAULT_PROFILE;
use ycdrs_ipc::default_data_dir;

pub use types::{
    CustomEventInput, DayBucket, DayEntryKind, DayInspectorEntry, DayInspectorSnapshot,
    DifficultyBand, EXT_EVENT_DURATION_SEC, EXT_EVENT_SUBJECT_LOOKUP, EXT_EVENT_SUBJECT_MINE,
    ExtensionStatsGroup, ExtensionSubjectStats, FrequencyBandCount, FullStatsSnapshot,
    HeatmapCell, HeatmapMetric, HomeStatsSummary, LookupEventInput, LookupSource, MatureLookupItem,
    MineAction, MineEventInput, SourceBreakdownCount, StatsRange, UnminedRepeatItem,
    best_freq_rank_from_entry, lookup_event_from_outcome, unix_now_secs,
};
pub use worker::{
    LOOKUP_COOLDOWN_SECS, SharedStats, WORKER_FLUSH_BATCH_SIZE, WORKER_FLUSH_INTERVAL_MS,
};

/// Canonical SQLite path for profile-scoped statistics inside `default_data_dir()`.
pub fn default_stats_path() -> PathBuf {
    default_data_dir().join("stats.db")
}

pub(crate) fn normalize_profile(profile: &str) -> String {
    let trimmed = profile.trim();
    if trimmed.is_empty() {
        DEFAULT_PROFILE.to_string()
    } else {
        trimmed.to_string()
    }
}
