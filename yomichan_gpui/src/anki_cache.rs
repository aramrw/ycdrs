use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};

use arc_swap::ArcSwap;
use gpui_kit::Global;
use parking_lot::Mutex;
use rapidhash::{HashMapExt as _, HashSetExt as _};
use rusqlite::{Connection, TransactionBehavior, params};
use yomichan_rs::TermDictionaryEntry;

use crate::drafts::{DEFAULT_PROFILE, default_data_dir};
use crate::service::SharedYomichan;
use crate::{FastHashMap, FastHashSet};

type ScopedTermsMap = FastHashMap<AnkiCacheScope, Arc<FastHashSet<String>>>;
type SessionTermsByProfile = FastHashMap<String, Arc<FastHashMap<String, SessionTermActivity>>>;

static EMPTY_TERMS: LazyLock<Arc<FastHashSet<String>>> =
    LazyLock::new(|| Arc::new(FastHashSet::new()));
static EMPTY_SESSION_MAP: LazyLock<Arc<FastHashMap<String, SessionTermActivity>>> =
    LazyLock::new(|| Arc::new(FastHashMap::new()));

fn normalize_profile(profile: &str) -> String {
    let trimmed = profile.trim();
    if trimmed.is_empty() {
        DEFAULT_PROFILE.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Canonical `anki_cache.db` path inside [`default_data_dir`].
pub fn default_anki_cache_path() -> PathBuf {
    default_data_dir().join("anki_cache.db")
}

/// Cache key scoping Anki note terms to a specific profile, deck, and mapped `Term` field.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AnkiCacheScope {
    pub profile: String,
    pub deck: String,
    pub term_field: String,
}

impl AnkiCacheScope {
    pub fn new(
        profile: impl AsRef<str>,
        deck: impl AsRef<str>,
        term_field: impl AsRef<str>,
    ) -> Self {
        Self {
            profile: normalize_profile(profile.as_ref()),
            deck: deck.as_ref().trim().to_string(),
            term_field: term_field.as_ref().trim().to_string(),
        }
    }
}

/// Resolves the active profile's Anki cache scope when Anki fields and a `Term` mapping exist.
pub fn active_anki_cache_scope(ycd: &SharedYomichan) -> Option<AnkiCacheScope> {
    let profile = ycd.active_profile_name();
    let (deck, term_field) = ycd.0.read().anki().active_term_cache_scope()?;
    Some(AnkiCacheScope::new(profile, deck, term_field))
}

struct SyncResetGuard<'a>(&'a AtomicBool);

impl Drop for SyncResetGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Persistent SQLite + lock-free in-memory cache of terms already present in Anki.
///
/// Preloads all cached scopes at startup so popup and search lookups render `In Anki`
/// immediately on frame 0 without waiting on AnkiConnect, and continues working offline.
#[derive(Clone)]
pub struct SharedAnkiTermCache {
    conn: Arc<Mutex<Connection>>,
    memory: Arc<ArcSwap<ScopedTermsMap>>,
    syncing: Arc<AtomicBool>,
}

impl Global for SharedAnkiTermCache {}

impl SharedAnkiTermCache {
    /// Opens or creates `anki_cache.db` at `path` and preloads its cached scopes into memory.
    pub fn open(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        Self::init_conn(conn)
    }

    /// Creates an in-memory [`SharedAnkiTermCache`] (useful for tests or fallback).
    pub fn in_memory() -> anyhow::Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init_conn(conn)
    }

    fn init_conn(conn: Connection) -> anyhow::Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;",
        )?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS anki_term_cache (
                profile TEXT NOT NULL,
                deck TEXT NOT NULL,
                term_field TEXT NOT NULL,
                term TEXT NOT NULL,
                PRIMARY KEY (profile, deck, term_field, term)
            )",
            [],
        )?;
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_anki_term_cache_scope
             ON anki_term_cache (profile, deck, term_field)",
            [],
        )?;

        let preloaded = load_all_scopes(&conn);
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            memory: Arc::new(ArcSwap::from_pointee(preloaded)),
            syncing: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Returns a lock-free snapshot of cached terms (exact + lowercased) for `scope`.
    pub fn terms_for_scope(&self, scope: &AnkiCacheScope) -> Arc<FastHashSet<String>> {
        let normalized = AnkiCacheScope::new(&scope.profile, &scope.deck, &scope.term_field);
        let map = self.memory.load();
        map.get(&normalized)
            .map(Arc::clone)
            .unwrap_or_else(|| Arc::clone(&EMPTY_TERMS))
    }

    /// Returns a lock-free snapshot of cached terms for the currently active profile's Anki scope.
    pub fn terms_for_active_profile(&self, ycd: &SharedYomichan) -> Arc<FastHashSet<String>> {
        let Some(scope) = active_anki_cache_scope(ycd) else {
            return Arc::clone(&EMPTY_TERMS);
        };
        self.terms_for_scope(&scope)
    }

    /// Replaces the entire cached term set for `scope` in both SQLite and memory.
    pub fn replace_scope_terms(
        &self,
        scope: AnkiCacheScope,
        terms: impl IntoIterator<Item = String>,
    ) -> anyhow::Result<()> {
        let scope = AnkiCacheScope::new(&scope.profile, &scope.deck, &scope.term_field);
        let mut db_terms = FastHashSet::new();
        let mut mem_terms = FastHashSet::new();
        for raw in terms {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            db_terms.insert(trimmed.to_string());
            mem_terms.insert(trimmed.to_lowercase());
            mem_terms.insert(trimmed.to_string());
        }

        {
            let mut conn = self.conn.lock();
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "DELETE FROM anki_term_cache
                 WHERE profile = ?1 AND deck = ?2 AND term_field = ?3",
                params![scope.profile, scope.deck, scope.term_field],
            )?;
            {
                let mut stmt = tx.prepare_cached(
                    "INSERT OR IGNORE INTO anki_term_cache (profile, deck, term_field, term)
                     VALUES (?1, ?2, ?3, ?4)",
                )?;
                for term in &db_terms {
                    stmt.execute(params![scope.profile, scope.deck, scope.term_field, term])?;
                }
            }
            tx.commit()?;
        }

        let current = self.memory.load();
        let mut next = (**current).clone();
        next.insert(scope, Arc::new(mem_terms));
        self.memory.store(Arc::new(next));
        Ok(())
    }

    /// Inserts a newly mined/pushed `term` into `scope` immediately in memory and SQLite.
    pub fn insert_term(&self, scope: &AnkiCacheScope, term: &str) {
        let trimmed = term.trim();
        if trimmed.is_empty() {
            return;
        }
        let scope = AnkiCacheScope::new(&scope.profile, &scope.deck, &scope.term_field);
        let lower = trimmed.to_lowercase();

        {
            let conn = self.conn.lock();
            let _ = conn.execute(
                "INSERT OR IGNORE INTO anki_term_cache (profile, deck, term_field, term)
                 VALUES (?1, ?2, ?3, ?4)",
                params![scope.profile, scope.deck, scope.term_field, trimmed],
            );
        }

        let current = self.memory.load();
        let already_present = current
            .get(&scope)
            .is_some_and(|set| set.contains(trimmed) && set.contains(&lower));
        if !already_present {
            let mut next = (**current).clone();
            let entry = next
                .entry(scope)
                .or_insert_with(|| Arc::new(FastHashSet::new()));
            let set_mut = Arc::make_mut(entry);
            set_mut.insert(trimmed.to_string());
            set_mut.insert(lower);
            self.memory.store(Arc::new(next));
        }
    }

    /// Reconciles a targeted `find_existing_terms` response against `scope`, adding newly found
    /// terms and pruning `queried_terms` that no longer exist in Anki.
    ///
    /// Returns `true` if the cached set for `scope` changed.
    pub fn reconcile_checked_terms(
        &self,
        scope: &AnkiCacheScope,
        queried_terms: &[String],
        found: &FastHashSet<String>,
    ) -> bool {
        let scope = AnkiCacheScope::new(&scope.profile, &scope.deck, &scope.term_field);

        let mut to_add_db = Vec::new();
        let mut to_add_mem = FastHashSet::new();
        for raw in found {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            to_add_db.push(trimmed.to_string());
            to_add_mem.insert(trimmed.to_string());
            to_add_mem.insert(trimmed.to_lowercase());
        }

        let mut missing_queries = Vec::new();
        for q in queried_terms {
            let trimmed = q.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_lowercase();
            if !found.contains(trimmed) && !found.contains(&lower) {
                missing_queries.push((trimmed.to_string(), lower));
            }
        }

        let current = self.memory.load();
        let existing_set = current.get(&scope);
        let needs_add = to_add_mem
            .iter()
            .any(|t| !existing_set.is_some_and(|s| s.contains(t)));
        let needs_remove = missing_queries.iter().any(|(exact, lower)| {
            existing_set.is_some_and(|s| s.contains(exact) || s.contains(lower))
        });

        if !needs_add && !needs_remove {
            return false;
        }

        {
            let mut conn = self.conn.lock();
            if let Ok(tx) = conn.transaction_with_behavior(TransactionBehavior::Immediate) {
                if needs_remove {
                    if let Ok(mut del_stmt) = tx.prepare_cached(
                        "DELETE FROM anki_term_cache
                         WHERE profile = ?1 AND deck = ?2 AND term_field = ?3
                           AND (term = ?4 OR lower(term) = ?5)",
                    ) {
                        for (exact, lower) in &missing_queries {
                            let _ = del_stmt.execute(params![
                                scope.profile,
                                scope.deck,
                                scope.term_field,
                                exact,
                                lower
                            ]);
                        }
                    }
                }
                if needs_add {
                    if let Ok(mut ins_stmt) = tx.prepare_cached(
                        "INSERT OR IGNORE INTO anki_term_cache (profile, deck, term_field, term)
                         VALUES (?1, ?2, ?3, ?4)",
                    ) {
                        for term in &to_add_db {
                            let _ = ins_stmt.execute(params![
                                scope.profile,
                                scope.deck,
                                scope.term_field,
                                term
                            ]);
                        }
                    }
                }
                let _ = tx.commit();
            };
        }

        let mut next = (**current).clone();
        let entry = next
            .entry(scope)
            .or_insert_with(|| Arc::new(FastHashSet::new()));
        let set_mut = Arc::make_mut(entry);
        let mut mem_changed = false;
        for (exact, lower) in &missing_queries {
            mem_changed |= set_mut.remove(exact);
            mem_changed |= set_mut.remove(lower);
        }
        for term in to_add_mem {
            mem_changed |= set_mut.insert(term);
        }
        self.memory.store(Arc::new(next));
        mem_changed
    }

    /// Queries AnkiConnect for every term in the active profile's deck/field and replaces the
    /// persisted + in-memory cache snapshot for that scope.
    ///
    /// Returns `Ok(true)` if a sync ran and updated the cache, or `Ok(false)` if another sync is
    /// already running or Anki fields are unconfigured.
    pub fn sync_active_profile_blocking(&self, ycd: &SharedYomichan) -> anyhow::Result<bool> {
        if self
            .syncing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(false);
        }
        let _guard = SyncResetGuard(&self.syncing);

        let profile = ycd.active_profile_name();
        let anki = ycd.0.read().anki().clone();
        let Some((deck, term_field, terms)) = anki.fetch_all_existing_terms()? else {
            return Ok(false);
        };

        let scope = AnkiCacheScope::new(profile, deck, term_field);
        self.replace_scope_terms(scope, terms)?;
        Ok(true)
    }
}

fn load_all_scopes(conn: &Connection) -> ScopedTermsMap {
    let Ok(mut stmt) = conn.prepare("SELECT profile, deck, term_field, term FROM anki_term_cache")
    else {
        return ScopedTermsMap::new();
    };
    let Ok(rows) = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    }) else {
        return ScopedTermsMap::new();
    };

    let mut grouped: FastHashMap<AnkiCacheScope, FastHashSet<String>> = FastHashMap::new();
    for (profile, deck, term_field, term) in rows.flatten() {
        let trimmed = term.trim();
        if trimmed.is_empty() {
            continue;
        }
        let scope = AnkiCacheScope::new(profile, deck, term_field);
        let set = grouped.entry(scope).or_default();
        set.insert(trimmed.to_lowercase());
        set.insert(trimmed.to_string());
    }

    grouped
        .into_iter()
        .map(|(scope, set)| (scope, Arc::new(set)))
        .collect()
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use yomichan_importer::dictionary_database::TermSourceMatchSource;
    use yomichan_rs::TermHeadword;

    fn sample_entry(terms: &[&str]) -> TermDictionaryEntry {
        TermDictionaryEntry {
            entry_type: TermSourceMatchSource::Term,
            is_primary: true,
            text_processor_rule_chain_candidates: Vec::new(),
            inflection_rule_chain_candidates: Vec::new(),
            score: 0,
            frequency_order: 0,
            dictionary_alias: String::new(),
            dictionary_index: 0,
            source_term_exact_match_count: 1,
            match_primary_reading: true,
            max_original_text_length: 2,
            headwords: terms
                .iter()
                .enumerate()
                .map(|(i, t)| TermHeadword {
                    index: i,
                    term: (*t).to_string(),
                    reading: String::new(),
                    sources: Vec::new(),
                    tags: Vec::new(),
                    word_classes: Vec::new(),
                })
                .collect(),
            definitions: Vec::new(),
            pronunciations: Vec::new(),
            frequencies: Vec::new(),
        }
    }

    #[test]
    fn sqlite_cache_persists_across_reopen_and_isolates_scopes() {
        let tmp = std::env::temp_dir().join(format!(
            "yomichan_anki_cache_test_{}.db",
            std::process::id()
        ));
        let _ = fs::remove_file(&tmp);

        let scope_ja = AnkiCacheScope::new("Default", "Mining", "Word");
        let scope_es = AnkiCacheScope::new("Spanish", "SpanishDeck", "Front");
        let scope_other_field = AnkiCacheScope::new("Default", "Mining", "Expression");

        {
            let cache = SharedAnkiTermCache::open(&tmp).expect("open cache");
            cache
                .replace_scope_terms(
                    scope_ja.clone(),
                    vec!["食べる".to_string(), " 飲む ".to_string()],
                )
                .expect("replace ja");
            cache
                .replace_scope_terms(scope_es.clone(), vec!["Comer".to_string()])
                .expect("replace es");
            cache.insert_term(&scope_other_field, "走る");

            let ja_set = cache.terms_for_scope(&scope_ja);
            assert!(ja_set.contains("食べる"));
            assert!(ja_set.contains("飲む"));
            assert!(!ja_set.contains("Comer"));
            assert!(!ja_set.contains("走る"));
        }

        // Reopen from disk and verify preloaded memory matches persisted scopes.
        let reopened = SharedAnkiTermCache::open(&tmp).expect("reopen cache");
        let ja_reloaded = reopened.terms_for_scope(&scope_ja);
        assert!(ja_reloaded.contains("食べる"));
        assert!(ja_reloaded.contains("飲む"));
        assert!(!ja_reloaded.contains("Comer"));

        let es_reloaded = reopened.terms_for_scope(&scope_es);
        assert!(es_reloaded.contains("Comer"));
        assert!(es_reloaded.contains("comer"));
        assert!(!es_reloaded.contains("食べる"));

        let field_reloaded = reopened.terms_for_scope(&scope_other_field);
        assert!(field_reloaded.contains("走る"));

        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn reconcile_checked_terms_adds_missing_prunes_deleted_and_noops_when_unchanged() {
        let cache = SharedAnkiTermCache::in_memory().expect("in-memory cache");
        let scope = AnkiCacheScope::new("Default", "Deck", "Word");

        cache
            .replace_scope_terms(
                scope.clone(),
                vec!["食べる".to_string(), "古い".to_string(), "Casa".to_string()],
            )
            .expect("seed");

        // Unchanged check returns false.
        let mut found_same = FastHashSet::new();
        found_same.insert("食べる".to_string());
        assert!(!cache.reconcile_checked_terms(&scope, &["食べる".to_string()], &found_same));

        // Add "新しい" and prune "古い" + "Casa" (case-insensitive query "casa").
        let mut found_updated = FastHashSet::new();
        found_updated.insert("食べる".to_string());
        found_updated.insert("新しい".to_string());
        found_updated.insert("casa".to_string()); // keep Casa
        assert!(cache.reconcile_checked_terms(
            &scope,
            &["食べる".to_string(), "古い".to_string(), "新しい".to_string(), "casa".to_string()],
            &found_updated,
        ));

        let snapshot = cache.terms_for_scope(&scope);
        assert!(snapshot.contains("食べる"));
        assert!(snapshot.contains("新しい"));
        assert!(snapshot.contains("casa"));
        assert!(!snapshot.contains("古い"));

        // Re-running same reconciliation returns false.
        assert!(!cache.reconcile_checked_terms(
            &scope,
            &["食べる".to_string(), "古い".to_string(), "新しい".to_string(), "casa".to_string()],
            &found_updated,
        ));
    }

    #[test]
    fn session_mined_terms_accumulates_and_handles_draft_deletions() {
        let session = SharedSessionMinedTerms::new();

        assert_eq!(session.record("Default", "Casa", SessionMineKind::DraftSave), 1);
        assert_eq!(
            session.record("Default", "casa", SessionMineKind::AnkiDuplicate),
            2
        );
        assert_eq!(session.record("Default", "食べる", SessionMineKind::DraftSave), 1);

        // Isolated by profile.
        assert_eq!(session.record("Other", "Casa", SessionMineKind::AnkiAdd), 1);

        let snap = session.snapshot_for_profile("Default");
        let casa = snap.get("casa").expect("casa activity");
        assert_eq!(casa.draft_count, 1);
        assert_eq!(casa.anki_count, 1);
        assert_eq!(casa.total_count(), 2);
        assert_eq!(casa.last_kind, Some(SessionMineKind::AnkiDuplicate));

        // Deleting a draft reduces draft_count, keeping Anki activity intact for "Casa",
        // while completely removing draft-only "食べる".
        session.decrement_draft("Default", "Casa");
        session.decrement_draft("Default", "食べる");

        let snap2 = session.snapshot_for_profile("Default");
        let casa2 = snap2.get("casa").expect("casa stays due to anki_count");
        assert_eq!(casa2.draft_count, 0);
        assert_eq!(casa2.anki_count, 1);
        assert_eq!(casa2.total_count(), 1);
        assert!(!snap2.contains_key("食べる"));

        let entry = sample_entry(&["別", "CASA"]);
        let matched = SharedSessionMinedTerms::lookup_entry_activity(&entry, &snap2)
            .expect("matches second headword case-insensitively");
        assert_eq!(matched.total_count(), 1);
    }
}
