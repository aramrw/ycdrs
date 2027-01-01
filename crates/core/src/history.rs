use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(feature = "gpui")]
use gpui_kit::Global;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use ycdrs_ipc::{TermDictionaryEntry, default_data_dir};

use crate::drafts::DEFAULT_PROFILE;
use crate::service::LookupOutcome;

/// Maximum number of recent lookups retained per profile.
pub const MAX_RECENT_PER_PROFILE: usize = 20;

/// Canonical JSON file path for profile-scoped recent lookup history.
pub fn default_recent_lookups_path() -> PathBuf {
    default_data_dir().join("recent_lookups.json")
}

fn normalize_profile(profile: &str) -> String {
    let trimmed = profile.trim();
    if trimmed.is_empty() {
        DEFAULT_PROFILE.to_string()
    } else {
        trimmed.to_string()
    }
}

fn unix_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    let mut chars = raw.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}…", collected.trim_end())
    } else {
        collected
    }
}

/// Only surfaces a reading when it differs from the headword term (e.g. kanji -> kana).
/// Never attaches raw POS/tag tokens like `"v"`.
fn extract_subtitle(term: &str, reading: &str) -> String {
    let reading_trimmed = reading.trim();
    if !reading_trimmed.is_empty() && reading_trimmed != term.trim() {
        reading_trimmed.to_string()
    } else {
        String::new()
    }
}

fn extract_gloss(entry: &TermDictionaryEntry) -> String {
    for def in &entry.definitions {
        for plain in def.plain_text_entries() {
            let collapsed = plain.split_whitespace().collect::<Vec<_>>().join(" ");
            if !collapsed.is_empty() {
                return truncate_chars(&collapsed, 110);
            }
        }
    }
    String::new()
}

/// A single profile-scoped recent dictionary lookup persisted to `recent_lookups.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentLookupItem {
    pub query: String,
    pub term: String,
    #[serde(default)]
    pub reading: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub gloss: String,
    #[serde(default)]
    pub looked_up_at: i64,
}

impl RecentLookupItem {
    /// Builds a [`RecentLookupItem`] from the primary entry in `outcome`, or `None` if empty.
    pub fn from_outcome(outcome: &LookupOutcome) -> Option<Self> {
        let entry = outcome.entries.first()?;
        let (term, reading) = entry
            .headwords
            .first()
            .map(|hw| (hw.term.trim().to_string(), hw.reading.trim().to_string()))
            .unwrap_or_default();
        let term = if term.is_empty() {
            if !outcome.matched_text.trim().is_empty() {
                outcome.matched_text.trim().to_string()
            } else {
                outcome.query.trim().to_string()
            }
        } else {
            term
        };
        if term.is_empty() {
            return None;
        }
        let subtitle = extract_subtitle(&term, &reading);
        let gloss = extract_gloss(entry);
        let query = if outcome.matched_text.trim().is_empty() {
            term.clone()
        } else {
            outcome.matched_text.trim().to_string()
        };
        Some(Self {
            query,
            term,
            reading,
            subtitle,
            gloss,
            looked_up_at: unix_now_secs(),
        })
    }
}

struct RecentLookupsInner {
    path: Option<PathBuf>,
    by_profile: BTreeMap<String, Vec<RecentLookupItem>>,
}

impl RecentLookupsInner {
    fn persist(&self) {
        let Some(path) = &self.path else {
            return;
        };
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.by_profile) {
            let _ = fs::write(path, json);
        }
    }
}

/// Thread-safe handle to profile-scoped recent lookup history.
///
/// Implements `gpui_kit::Global` when the `gpui` feature is enabled.
#[derive(Clone)]
pub struct SharedRecentLookups(Arc<RwLock<RecentLookupsInner>>);

#[cfg(feature = "gpui")]
impl Global for SharedRecentLookups {}

impl SharedRecentLookups {
    /// Opens or creates a persisted history store at `path`.
    pub fn open(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let by_profile = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| {
                serde_json::from_str::<BTreeMap<String, Vec<RecentLookupItem>>>(&raw).ok()
            })
            .unwrap_or_default();
        Self(Arc::new(RwLock::new(RecentLookupsInner {
            path: Some(path),
            by_profile,
        })))
    }

    /// Creates an in-memory history store (useful for tests).
    pub fn in_memory() -> Self {
        Self(Arc::new(RwLock::new(RecentLookupsInner {
            path: None,
            by_profile: BTreeMap::new(),
        })))
    }

    /// Records the primary matched entry from `outcome` under `profile`, deduplicating
    /// case-insensitively and moving it to the front.
    pub fn record_outcome(&self, profile: &str, outcome: &LookupOutcome) {
        let Some(item) = RecentLookupItem::from_outcome(outcome) else {
            return;
        };
        self.record_item(profile, item);
    }

    /// Records an explicit [`RecentLookupItem`] under `profile`.
    pub fn record_item(&self, profile: &str, item: RecentLookupItem) {
        let profile = normalize_profile(profile);
        let dedup_key = item.term.trim().to_lowercase();
        let mut guard = self.0.write();
        let list = guard.by_profile.entry(profile).or_default();
        list.retain(|existing| existing.term.trim().to_lowercase() != dedup_key);
        list.insert(0, item);
        if list.len() > MAX_RECENT_PER_PROFILE {
            list.truncate(MAX_RECENT_PER_PROFILE);
        }
        guard.persist();
    }

    /// Returns recent lookups for `profile` ordered most-recent first.
    pub fn list_for_profile(&self, profile: &str) -> Vec<RecentLookupItem> {
        let profile = normalize_profile(profile);
        self.0
            .read()
            .by_profile
            .get(&profile)
            .cloned()
            .unwrap_or_default()
    }

    /// Clears history only for `profile`, leaving all other profiles intact.
    pub fn clear_profile(&self, profile: &str) {
        let profile = normalize_profile(profile);
        let mut guard = self.0.write();
        if guard.by_profile.remove(&profile).is_some() {
            guard.persist();
        }
    }

    /// Counts recorded lookups for `profile` within the last 24 hours.
    pub fn lookups_today_for_profile(&self, profile: &str) -> usize {
        let profile = normalize_profile(profile);
        let cutoff = unix_now_secs().saturating_sub(86_400);
        self.0
            .read()
            .by_profile
            .get(&profile)
            .map(|list| list.iter().filter(|item| item.looked_up_at >= cutoff).count())
            .unwrap_or(0)
    }
}

/// Profile-scoped stats snapshot rendered by the Stats & Analytics panel.
///
/// Currently backed by [`Self::preview_for_profile`] placeholder chart data while
/// surfacing real `lookups_today` and `anki_cards_today`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileStatsSnapshot {
    pub profile: String,
    pub lookups_today: usize,
    pub anki_cards_today: usize,
    pub streak_days: u32,
    pub retention_pct: u8,
    pub weekly_activity: [(&'static str, u32); 7],
    /// Horizontal GitHub/Anki-style calendar grid: `weeks[w][day]` (`day` 0=Mon..6=Sun, intensity 0..=4).
    pub heatmap_weeks: Vec<[u8; 7]>,
    pub is_preview: bool,
}

impl ProfileStatsSnapshot {
    /// Builds a clean preview snapshot for `profile`, substituting real daily counts
    /// whenever available.
    pub fn preview_for_profile(
        profile: &str,
        real_lookups_today: usize,
        real_anki_cards_today: usize,
    ) -> Self {
        let heatmap_weeks: Vec<[u8; 7]> = vec![
            [0, 0, 1, 0, 0, 0, 0],
            [0, 1, 0, 0, 0, 0, 0],
            [0, 0, 0, 0, 0, 0, 0],
            [1, 0, 0, 0, 1, 0, 0],
            [0, 0, 1, 0, 2, 0, 1],
            [0, 2, 0, 1, 0, 0, 0],
            [1, 0, 0, 2, 1, 0, 0],
            [0, 1, 3, 1, 0, 2, 1],
            [0, 2, 1, 2, 1, 0, 3],
            [1, 0, 2, 0, 3, 2, 1],
            [0, 3, 1, 1, 2, 1, 0],
            [2, 1, 0, 2, 1, 0, 2],
            [1, 2, 4, 1, 0, 1, 1],
            [0, 0, 2, 3, 1, 0, 0],
            [0, 1, 0, 0, 2, 1, 0],
            [1, 0, 1, 1, 0, 0, 1],
            [2, 2, 1, 2, 1, 0, 0],
            [1, 3, 2, 4, 2, 1, 2],
            [2, 1, 3, 2, 3, 2, 1],
            [0, 2, 1, 3, 2, 0, 1],
            [1, 3, 2, 1, 4, 2, 2],
            [2, 2, 4, 3, 2, 1, 3],
            [1, 0, 2, 1, 3, 2, 2],
            [3, 2, 1, 2, 1, 4, 1],
            [2, 4, 3, 2, 3, 2, 3],
            [1, 2, 3, 4, 2, 1, 2],
        ];
        Self {
            profile: normalize_profile(profile),
            lookups_today: real_lookups_today,
            anki_cards_today: real_anki_cards_today,
            streak_days: 12,
            retention_pct: 86,
            weekly_activity: [
                ("Mon", 14),
                ("Tue", 22),
                ("Wed", 18),
                ("Thu", 31),
                ("Fri", 24),
                ("Sat", 12),
                ("Sun", 9),
            ],
            heatmap_weeks,
            is_preview: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_item(term: &str, gloss: &str, ts: i64) -> RecentLookupItem {
        RecentLookupItem {
            query: term.to_string(),
            term: term.to_string(),
            reading: String::new(),
            subtitle: String::new(),
            gloss: gloss.to_string(),
            looked_up_at: ts,
        }
    }

    #[test]
    fn isolates_profiles_dedups_and_caps_history() {
        let store = SharedRecentLookups::in_memory();
        let now = unix_now_secs();

        store.record_item("Spanish", sample_item("aprovechar", "to take advantage of", now));
        store.record_item("German", sample_item("laufen", "to run", now));
        store.record_item("Spanish", sample_item("quizás", "perhaps", now));
        store.record_item("Spanish", sample_item("Aprovechar", "to use well", now));

        let es = store.list_for_profile("Spanish");
        let de = store.list_for_profile("German");
        assert_eq!(es.len(), 2);
        assert_eq!(es[0].term, "Aprovechar");
        assert_eq!(es[1].term, "quizás");
        assert_eq!(de.len(), 1);
        assert_eq!(de[0].term, "laufen");

        for i in 0..25 {
            store.record_item("Spanish", sample_item(&format!("word{i}"), "gloss", now));
        }
        assert_eq!(
            store.list_for_profile("Spanish").len(),
            MAX_RECENT_PER_PROFILE
        );

        store.clear_profile("Spanish");
        assert!(store.list_for_profile("Spanish").is_empty());
        assert_eq!(store.list_for_profile("German").len(), 1);
    }

    #[test]
    fn roundtrips_json_and_counts_today() {
        let dir = std::env::temp_dir().join(format!(
            "ycdrs_recent_lookups_test_{}",
            std::process::id()
        ));
        let path = dir.join("recent_lookups.json");
        let _ = fs::remove_dir_all(&dir);

        let now = unix_now_secs();
        {
            let store = SharedRecentLookups::open(&path);
            store.record_item("Japanese", sample_item("古い", "old", now - 200_000));
            store.record_item("Japanese", sample_item("食べる", "to eat", now));
            assert_eq!(store.lookups_today_for_profile("Japanese"), 1);
        }

        let reopened = SharedRecentLookups::open(&path);
        let list = reopened.list_for_profile("Japanese");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].term, "食べる");
        assert_eq!(reopened.lookups_today_for_profile("Japanese"), 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
