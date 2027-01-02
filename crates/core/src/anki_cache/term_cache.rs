use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};

use arc_swap::ArcSwap;
#[cfg(feature = "gpui")]
use gpui_kit::Global;
use parking_lot::Mutex;
use rapidhash::{HashMapExt as _, HashSetExt as _};
use rusqlite::{Connection, TransactionBehavior, params};

use crate::drafts::default_data_dir;
use crate::service::SharedYomichan;
use crate::{FastHashMap, FastHashSet};

use super::normalize_profile;

type ScopedTermsMap = FastHashMap<AnkiCacheScope, Arc<FastHashSet<String>>>;
type ScopedKnowledgeMap = FastHashMap<AnkiCacheScope, Arc<FastHashMap<String, CachedTermMeta>>>;

static EMPTY_TERMS: LazyLock<Arc<FastHashSet<String>>> =
    LazyLock::new(|| Arc::new(FastHashSet::new()));
static EMPTY_KNOWLEDGE: LazyLock<Arc<FastHashMap<String, CachedTermMeta>>> =
    LazyLock::new(|| Arc::new(FastHashMap::new()));

/// Local cached copy of an Anki card's SRS knowledge state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum CachedKnowledgeState {
    #[default]
    Unknown,
    New,
    Learning,
    Review,
    Mature,
}

impl CachedKnowledgeState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::New => "new",
            Self::Learning => "learning",
            Self::Review => "review",
            Self::Mature => "mature",
        }
    }

    pub fn from_db(raw: &str) -> Self {
        match raw {
            "new" => Self::New,
            "learning" => Self::Learning,
            "review" => Self::Review,
            "mature" => Self::Mature,
            _ => Self::Unknown,
        }
    }
}

impl From<yomichan_rs::anki::KnowledgeState> for CachedKnowledgeState {
    fn from(value: yomichan_rs::anki::KnowledgeState) -> Self {
        match value {
            yomichan_rs::anki::KnowledgeState::Unknown => Self::Unknown,
            yomichan_rs::anki::KnowledgeState::New => Self::New,
            yomichan_rs::anki::KnowledgeState::Learning => Self::Learning,
            yomichan_rs::anki::KnowledgeState::Review => Self::Review,
            yomichan_rs::anki::KnowledgeState::Mature => Self::Mature,
        }
    }
}

/// Cached Anki scheduling summary stored per lowercased term in `anki_cache.db`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CachedTermMeta {
    pub state: CachedKnowledgeState,
    pub interval_days: i32,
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
    knowledge_memory: Arc<ArcSwap<ScopedKnowledgeMap>>,
    syncing: Arc<AtomicBool>,
}

#[cfg(feature = "gpui")]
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
                state TEXT NOT NULL DEFAULT 'unknown',
                interval_days INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (profile, deck, term_field, term)
            )",
            [],
        )?;
        // Safe migration for pre-knowledge-state anki_cache.db files.
        let existing_cols: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(anki_term_cache)")?;
            let cols = stmt
                .query_map([], |row| row.get::<_, String>(1))?
                .filter_map(Result::ok)
                .collect();
            cols
        };
        if !existing_cols.iter().any(|c| c == "state") {
            conn.execute(
                "ALTER TABLE anki_term_cache ADD COLUMN state TEXT NOT NULL DEFAULT 'unknown'",
                [],
            )?;
        }
        if !existing_cols.iter().any(|c| c == "interval_days") {
            conn.execute(
                "ALTER TABLE anki_term_cache ADD COLUMN interval_days INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_anki_term_cache_scope
             ON anki_term_cache (profile, deck, term_field)",
            [],
        )?;

        let (preloaded_terms, preloaded_knowledge) = load_all_scopes(&conn);
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            memory: Arc::new(ArcSwap::from_pointee(preloaded_terms)),
            knowledge_memory: Arc::new(ArcSwap::from_pointee(preloaded_knowledge)),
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

    /// Returns a lock-free snapshot of cached Anki knowledge metadata for `scope`.
    pub fn knowledge_for_scope(
        &self,
        scope: &AnkiCacheScope,
    ) -> Arc<FastHashMap<String, CachedTermMeta>> {
        let normalized = AnkiCacheScope::new(&scope.profile, &scope.deck, &scope.term_field);
        let map = self.knowledge_memory.load();
        map.get(&normalized)
            .map(Arc::clone)
            .unwrap_or_else(|| Arc::clone(&EMPTY_KNOWLEDGE))
    }

    /// O(1) lock-free lookup of a single term's cached Anki metadata for `scope`.
    pub fn term_meta_for_scope(&self, scope: &AnkiCacheScope, term: &str) -> Option<CachedTermMeta> {
        let key = term.trim().to_lowercase();
        if key.is_empty() {
            return None;
        }
        let normalized = AnkiCacheScope::new(&scope.profile, &scope.deck, &scope.term_field);
        self.knowledge_memory
            .load()
            .get(&normalized)
            .and_then(|map| map.get(&key).copied())
    }

    /// O(1) lock-free lookup of a single term's cached Anki metadata for the active profile.
    pub fn term_meta_for_active_profile(
        &self,
        ycd: &SharedYomichan,
        term: &str,
    ) -> Option<CachedTermMeta> {
        let scope = active_anki_cache_scope(ycd)?;
        self.term_meta_for_scope(&scope, term)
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

        // Hold `conn` across the `ArcSwap` publish so concurrent writers cannot lose updates.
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

        let current = self.memory.load();
        let mut next = (**current).clone();
        next.insert(scope.clone(), Arc::new(mem_terms));
        self.memory.store(Arc::new(next));

        let k_current = self.knowledge_memory.load();
        let mut k_next = (**k_current).clone();
        let mut k_map = FastHashMap::new();
        for term in db_terms {
            k_map.entry(term.to_lowercase()).or_default();
        }
        k_next.insert(scope, Arc::new(k_map));
        self.knowledge_memory.store(Arc::new(k_next));
        Ok(())
    }

    /// Replaces both cached terms and Anki knowledge metadata for `scope` atomically.
    pub fn replace_scope_knowledge(
        &self,
        scope: AnkiCacheScope,
        entries: impl IntoIterator<Item = (String, CachedTermMeta)>,
    ) -> anyhow::Result<()> {
        let scope = AnkiCacheScope::new(&scope.profile, &scope.deck, &scope.term_field);
        let mut db_entries: FastHashMap<String, CachedTermMeta> = FastHashMap::new();
        let mut mem_terms = FastHashSet::new();
        let mut mem_knowledge: FastHashMap<String, CachedTermMeta> = FastHashMap::new();

        for (raw, meta) in entries {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_lowercase();
            mem_terms.insert(trimmed.to_string());
            mem_terms.insert(lower.clone());
            db_entries
                .entry(lower.clone())
                .and_modify(|existing| {
                    if meta.state > existing.state {
                        existing.state = meta.state;
                    }
                    existing.interval_days = existing.interval_days.max(meta.interval_days);
                })
                .or_insert(meta);
            mem_knowledge
                .entry(lower)
                .and_modify(|existing| {
                    if meta.state > existing.state {
                        existing.state = meta.state;
                    }
                    existing.interval_days = existing.interval_days.max(meta.interval_days);
                })
                .or_insert(meta);
        }

        let mut conn = self.conn.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM anki_term_cache
             WHERE profile = ?1 AND deck = ?2 AND term_field = ?3",
            params![scope.profile, scope.deck, scope.term_field],
        )?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO anki_term_cache
                 (profile, deck, term_field, term, state, interval_days)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for (term, meta) in &db_entries {
                stmt.execute(params![
                    scope.profile,
                    scope.deck,
                    scope.term_field,
                    term,
                    meta.state.as_str(),
                    meta.interval_days
                ])?;
            }
        }
        tx.commit()?;

        let current = self.memory.load();
        let mut next = (**current).clone();
        next.insert(scope.clone(), Arc::new(mem_terms));
        self.memory.store(Arc::new(next));

        let k_current = self.knowledge_memory.load();
        let mut k_next = (**k_current).clone();
        k_next.insert(scope, Arc::new(mem_knowledge));
        self.knowledge_memory.store(Arc::new(k_next));
        Ok(())
    }

    /// Inserts a newly mined/pushed `term` into `scope` immediately in memory and SQLite.
    ///
    /// Optimistically records `(New, 0)` when the term is absent from the knowledge map,
    /// without downgrading existing `Learning`/`Review`/`Mature` entries.
    pub fn insert_term(&self, scope: &AnkiCacheScope, term: &str) {
        let trimmed = term.trim();
        if trimmed.is_empty() {
            return;
        }
        let scope = AnkiCacheScope::new(&scope.profile, &scope.deck, &scope.term_field);
        let lower = trimmed.to_lowercase();

        // Hold `conn` across the `ArcSwap` publish so concurrent writers cannot lose updates.
        let conn = self.conn.lock();
        let _ = conn.execute(
            "INSERT OR IGNORE INTO anki_term_cache
             (profile, deck, term_field, term, state, interval_days)
             VALUES (?1, ?2, ?3, ?4, 'new', 0)",
            params![scope.profile, scope.deck, scope.term_field, trimmed],
        );

        let current = self.memory.load();
        let already_present = current
            .get(&scope)
            .is_some_and(|set| set.contains(trimmed) && set.contains(&lower));
        if !already_present {
            let mut next = (**current).clone();
            let entry = next
                .entry(scope.clone())
                .or_insert_with(|| Arc::new(FastHashSet::new()));
            let set_mut = Arc::make_mut(entry);
            set_mut.insert(trimmed.to_string());
            set_mut.insert(lower.clone());
            self.memory.store(Arc::new(next));
        }

        let k_current = self.knowledge_memory.load();
        let k_present = k_current
            .get(&scope)
            .is_some_and(|m| m.contains_key(&lower));
        if !k_present {
            let mut k_next = (**k_current).clone();
            let entry = k_next
                .entry(scope)
                .or_insert_with(|| Arc::new(FastHashMap::new()));
            let map_mut = Arc::make_mut(entry);
            map_mut.insert(
                lower,
                CachedTermMeta {
                    state: CachedKnowledgeState::New,
                    interval_days: 0,
                },
            );
            self.knowledge_memory.store(Arc::new(k_next));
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

        // Fast lock-free exit for the common unchanged case.
        let snapshot = self.memory.load();
        if !scope_needs_reconcile(snapshot.get(&scope), &to_add_mem, &missing_queries) {
            return false;
        }

        // Re-check and publish while holding `conn` so concurrent mutations are serialized.
        let mut conn = self.conn.lock();
        let current = self.memory.load();
        let (needs_add, needs_remove) =
            scope_reconcile_flags(current.get(&scope), &to_add_mem, &missing_queries);
        if !needs_add && !needs_remove {
            return false;
        }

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
        }

        let mut next = (**current).clone();
        let entry = next
            .entry(scope.clone())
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

        let k_current = self.knowledge_memory.load();
        let mut k_next = (**k_current).clone();
        let k_entry = k_next
            .entry(scope)
            .or_insert_with(|| Arc::new(FastHashMap::new()));
        let k_mut = Arc::make_mut(k_entry);
        for (_, lower) in &missing_queries {
            k_mut.remove(lower);
        }
        for term in &to_add_db {
            k_mut.entry(term.to_lowercase()).or_default();
        }
        self.knowledge_memory.store(Arc::new(k_next));
        mem_changed
    }

    /// Queries AnkiConnect for every term in the active profile's deck/field and replaces the
    /// persisted + in-memory cache snapshot for that scope.
    ///
    /// Returns `Ok(true)` if a sync ran and updated the cache, or `Ok(false)` if another sync is
    /// already running or Anki fields are unconfigured.
    pub fn sync_active_profile_blocking(&self, ycd: &SharedYomichan) -> anyhow::Result<bool> {
        self.sync_active_profile_with_knowledge_blocking(ycd, false)
    }

    /// Queries AnkiConnect once for the active profile's deck/field, optionally including card
    /// scheduling knowledge states (`New`/`Learning`/`Review`/`Mature` + `interval_days`).
    ///
    /// Runs strictly on demand (startup / manual refresh), never on lookup hot paths.
    pub fn sync_active_profile_with_knowledge_blocking(
        &self,
        ycd: &SharedYomichan,
        include_knowledge: bool,
    ) -> anyhow::Result<bool> {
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
        if include_knowledge {
            let Some((deck, term_field)) = anki.active_term_cache_scope() else {
                return Ok(false);
            };
            let escape_anki = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
            let query = if !deck.is_empty() {
                format!("deck:\"{}\"", escape_anki(&deck))
            } else {
                format!("{term_field}:*")
            };
            let map = anki.fetch_knowledge_map(&query, &term_field)?;
            let scope = AnkiCacheScope::new(profile, deck, term_field);
            let entries = map.into_iter().map(|(term, k)| {
                (
                    term,
                    CachedTermMeta {
                        state: k.state.into(),
                        interval_days: k.interval,
                    },
                )
            });
            self.replace_scope_knowledge(scope, entries)?;
            return Ok(true);
        }

        let Some((deck, term_field, terms)) = anki.fetch_all_existing_terms()? else {
            return Ok(false);
        };

        let scope = AnkiCacheScope::new(profile, deck, term_field);
        self.replace_scope_terms(scope, terms)?;
        Ok(true)
    }
}

fn scope_reconcile_flags(
    existing_set: Option<&Arc<FastHashSet<String>>>,
    to_add_mem: &FastHashSet<String>,
    missing_queries: &[(String, String)],
) -> (bool, bool) {
    let needs_add = to_add_mem
        .iter()
        .any(|t| !existing_set.is_some_and(|s| s.contains(t)));
    let needs_remove = missing_queries
        .iter()
        .any(|(exact, lower)| existing_set.is_some_and(|s| s.contains(exact) || s.contains(lower)));
    (needs_add, needs_remove)
}

fn scope_needs_reconcile(
    existing_set: Option<&Arc<FastHashSet<String>>>,
    to_add_mem: &FastHashSet<String>,
    missing_queries: &[(String, String)],
) -> bool {
    let (needs_add, needs_remove) =
        scope_reconcile_flags(existing_set, to_add_mem, missing_queries);
    needs_add || needs_remove
}

fn load_all_scopes(conn: &Connection) -> (ScopedTermsMap, ScopedKnowledgeMap) {
    let Ok(mut stmt) = conn.prepare(
        "SELECT profile, deck, term_field, term, state, interval_days FROM anki_term_cache",
    ) else {
        return (ScopedTermsMap::new(), ScopedKnowledgeMap::new());
    };
    let Ok(rows) = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, i32>(5)?,
        ))
    }) else {
        return (ScopedTermsMap::new(), ScopedKnowledgeMap::new());
    };

    let mut grouped_terms: FastHashMap<AnkiCacheScope, FastHashSet<String>> = FastHashMap::new();
    let mut grouped_knowledge: FastHashMap<AnkiCacheScope, FastHashMap<String, CachedTermMeta>> =
        FastHashMap::new();
    for (profile, deck, term_field, term, state_raw, interval_days) in rows.flatten() {
        let trimmed = term.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_lowercase();
        let scope = AnkiCacheScope::new(profile, deck, term_field);
        let set = grouped_terms.entry(scope.clone()).or_default();
        set.insert(lower.clone());
        set.insert(trimmed.to_string());

        let meta = CachedTermMeta {
            state: CachedKnowledgeState::from_db(&state_raw),
            interval_days,
        };
        grouped_knowledge
            .entry(scope)
            .or_default()
            .entry(lower)
            .and_modify(|existing| {
                if meta.state > existing.state {
                    existing.state = meta.state;
                }
                existing.interval_days = existing.interval_days.max(meta.interval_days);
            })
            .or_insert(meta);
    }

    (
        grouped_terms
            .into_iter()
            .map(|(scope, set)| (scope, Arc::new(set)))
            .collect(),
        grouped_knowledge
            .into_iter()
            .map(|(scope, map)| (scope, Arc::new(map)))
            .collect(),
    )
}
