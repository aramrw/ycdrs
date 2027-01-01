mod db;
mod media;
mod types;

#[cfg(test)]
mod tests;

pub use db::PendingNotesDb;
pub use types::{
    DraftMediaKind, DraftNote, DraftRevision, DraftRevisionReason, LastMinedTarget,
    SharedLastMinedTarget, StoredMedia, synthetic_entry_from_draft,
};
pub use ycdrs_ipc::{
    default_data_dir, default_db_path, default_drafts_path, default_extensions_dir,
    entry_from_serialized_json, payload_from_entry, synthetic_entry_from_term_reading,
};

/// Maximum number of point-in-time revisions retained per pending draft note.
pub const MAX_REVISIONS_PER_NOTE: usize = 25;

/// Maximum number of soft-deleted notes retained per profile in Recently Deleted.
pub const MAX_DELETED_NOTES_PER_PROFILE: usize = 50;

/// Default profile name used when no explicit profile is specified.
pub const DEFAULT_PROFILE: &str = "Default";

pub(super) fn unix_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Formats a Unix epoch timestamp (seconds) as a concise human-readable relative string.
pub fn format_relative_time(unix_secs: i64) -> String {
    let now = unix_now_secs();
    let delta = (now - unix_secs).max(0);
    if delta < 60 {
        "Just now".to_string()
    } else if delta < 3600 {
        format!("{}m ago", delta / 60)
    } else if delta < 86_400 {
        format!("{}h ago", delta / 3600)
    } else {
        format!("{}d ago", delta / 86_400)
    }
}

pub(super) fn normalize_profile(profile: Option<&str>) -> &str {
    match profile.map(str::trim) {
        Some(p) if !p.is_empty() => p,
        _ => DEFAULT_PROFILE,
    }
}
