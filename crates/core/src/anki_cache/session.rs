use std::sync::{Arc, LazyLock};

use arc_swap::ArcSwap;
#[cfg(feature = "gpui")]
use gpui_kit::Global;
use parking_lot::Mutex;
use rapidhash::HashMapExt as _;
use yomichan_rs::TermDictionaryEntry;

use crate::FastHashMap;

use super::normalize_profile;

type SessionTermsByProfile = FastHashMap<String, Arc<FastHashMap<String, SessionTermActivity>>>;

static EMPTY_SESSION_MAP: LazyLock<Arc<FastHashMap<String, SessionTermActivity>>> =
    LazyLock::new(|| Arc::new(FastHashMap::new()));

/// Kind of mining action recorded during the current app session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionMineKind {
    AnkiAdd,
    AnkiDuplicate,
    DraftSave,
}

/// Per-term mining activity accumulated during the current app session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionTermActivity {
    pub anki_count: u32,
    pub draft_count: u32,
    pub last_kind: Option<SessionMineKind>,
}

impl SessionTermActivity {
    pub fn total_count(&self) -> u32 {
        self.anki_count.saturating_add(self.draft_count)
    }
}

/// In-memory per-profile tracker of terms mined, duplicated, or drafted during the current session.
///
/// Survives popup closes and reopens so cards retain their Yomitan-pink session indicator
/// without getting overwritten back to green by Anki existence checks.
#[derive(Clone, Default)]
pub struct SharedSessionMinedTerms {
    write_lock: Arc<Mutex<()>>,
    state: Arc<ArcSwap<SessionTermsByProfile>>,
}

#[cfg(feature = "gpui")]
impl Global for SharedSessionMinedTerms {}

impl SharedSessionMinedTerms {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a mining action for `term` under `profile` and returns its new session total count.
    pub fn record(&self, profile: &str, term: &str, kind: SessionMineKind) -> u32 {
        let key = term.trim().to_lowercase();
        if key.is_empty() {
            return 0;
        }
        let profile = normalize_profile(profile);

        let _guard = self.write_lock.lock();
        let current = self.state.load();
        let mut next_profiles = (**current).clone();
        let profile_map_arc = next_profiles
            .entry(profile)
            .or_insert_with(|| Arc::new(FastHashMap::new()));
        let profile_map = Arc::make_mut(profile_map_arc);
        let activity = profile_map.entry(key).or_default();
        match kind {
            SessionMineKind::AnkiAdd | SessionMineKind::AnkiDuplicate => {
                activity.anki_count = activity.anki_count.saturating_add(1);
            }
            SessionMineKind::DraftSave => {
                activity.draft_count = activity.draft_count.saturating_add(1);
            }
        }
        activity.last_kind = Some(kind);
        let total = activity.total_count();
        self.state.store(Arc::new(next_profiles));
        total
    }

    /// Decrements the session draft count when a queued draft is deleted before being pushed.
    pub fn decrement_draft(&self, profile: &str, term: &str) {
        let key = term.trim().to_lowercase();
        if key.is_empty() {
            return;
        }
        let profile = normalize_profile(profile);

        let _guard = self.write_lock.lock();
        let current = self.state.load();
        let Some(existing_map) = current.get(&profile) else {
            return;
        };
        let Some(existing_act) = existing_map.get(&key) else {
            return;
        };
        if existing_act.draft_count == 0 {
            return;
        }

        let mut next_profiles = (**current).clone();
        if let Some(profile_map_arc) = next_profiles.get_mut(&profile) {
            let profile_map = Arc::make_mut(profile_map_arc);
            if let Some(activity) = profile_map.get_mut(&key) {
                activity.draft_count = activity.draft_count.saturating_sub(1);
                if activity.total_count() == 0 {
                    profile_map.remove(&key);
                }
            }
        }
        self.state.store(Arc::new(next_profiles));
    }

    /// Returns a lock-free snapshot of session-mined terms for `profile`.
    pub fn snapshot_for_profile(
        &self,
        profile: &str,
    ) -> Arc<FastHashMap<String, SessionTermActivity>> {
        let profile = normalize_profile(profile);
        let current = self.state.load();
        current
            .get(&profile)
            .map(Arc::clone)
            .unwrap_or_else(|| Arc::clone(&EMPTY_SESSION_MAP))
    }

    /// Returns the total number of mining actions recorded for `profile` this session.
    pub fn total_mined_for_profile(&self, profile: &str) -> usize {
        let profile = normalize_profile(profile);
        let current = self.state.load();
        current
            .get(&profile)
            .map(|map| map.values().map(|act| act.total_count() as usize).sum())
            .unwrap_or(0)
    }

    /// Finds the strongest session activity matching any headword of `entry`.
    pub fn lookup_entry_activity(
        entry: &TermDictionaryEntry,
        map: &FastHashMap<String, SessionTermActivity>,
    ) -> Option<SessionTermActivity> {
        let mut best: Option<SessionTermActivity> = None;
        for hw in &entry.headwords {
            let key = hw.term.trim().to_lowercase();
            if key.is_empty() {
                continue;
            }
            if let Some(&act) = map.get(&key) {
                let replace = best.is_none_or(|cur| act.total_count() > cur.total_count());
                if replace {
                    best = Some(act);
                }
            }
        }
        best
    }
}
