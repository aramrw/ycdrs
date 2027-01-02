use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use arc_swap::ArcSwap;
#[cfg(feature = "gpui")]
use gpui_kit::Global;
use parking_lot::Mutex;
use rapidhash::{HashMapExt as _, HashSetExt as _};

use crate::anki_cache::CachedTermMeta;
use crate::{FastHashMap, FastHashSet};

use super::db::{
    delete_extension_stats, ignore_repeat_term, insert_batch, open_conn, query_day_inspector,
    query_full_stats, query_home_summary, reset_profile, today_local_date,
};
use super::normalize_profile;
use super::types::{
    CustomEventInput, DayInspectorSnapshot, FullStatsSnapshot, HomeStatsSummary, LookupEventInput,
    MineEventInput, StatsRange,
};

/// Same `(profile, term)` lookup deduplication window in seconds.
pub const LOOKUP_COOLDOWN_SECS: i64 = 60;
/// Periodic background batch flush interval in milliseconds.
pub const WORKER_FLUSH_INTERVAL_MS: u64 = 2_500;
/// Flush immediately when buffered events reach this count.
pub const WORKER_FLUSH_BATCH_SIZE: usize = 32;

type HomeSummaryCache = FastHashMap<String, Arc<HomeStatsSummary>>;

enum WorkerCmd {
    RecordLookup(LookupEventInput),
    RecordMine(MineEventInput),
    RecordCustom(CustomEventInput),
    RefreshHome {
        profile: String,
        anki_terms: Arc<FastHashSet<String>>,
        drafted_terms: Arc<FastHashSet<String>>,
        reply: SyncSender<anyhow::Result<Arc<HomeStatsSummary>>>,
    },
    QueryFull {
        profile: String,
        range: StatsRange,
        anki_terms: Arc<FastHashSet<String>>,
        anki_knowledge: Arc<FastHashMap<String, CachedTermMeta>>,
        drafted_terms: Arc<FastHashSet<String>>,
        reply: SyncSender<anyhow::Result<FullStatsSnapshot>>,
    },
    QueryDayInspector {
        profile: String,
        date_iso: String,
        reply: SyncSender<anyhow::Result<DayInspectorSnapshot>>,
    },
    IgnoreRepeatTerm {
        profile: String,
        term: String,
        reply: SyncSender<anyhow::Result<()>>,
    },
    ResetProfile {
        profile: String,
        reply: SyncSender<anyhow::Result<()>>,
    },
    DeleteExtensionStats {
        profile: String,
        extension_id: String,
        reply: SyncSender<anyhow::Result<usize>>,
    },
    Flush {
        reply: SyncSender<anyhow::Result<()>>,
    },
    Shutdown {
        reply: SyncSender<()>,
    },
}

struct StatsInner {
    path: Option<PathBuf>,
    tx: Sender<WorkerCmd>,
    home_cache: Arc<ArcSwap<HomeSummaryCache>>,
    revision: Arc<AtomicU64>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for StatsInner {
    fn drop(&mut self) {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self.tx.send(WorkerCmd::Shutdown { reply: reply_tx }).is_ok() {
            let _ = reply_rx.recv_timeout(Duration::from_secs(2));
        }
        if let Some(handle) = self.join.lock().take() {
            let _ = handle.join();
        }
    }
}

/// Thread-safe handle to the `stats.db` write-behind worker and lock-free Home summary cache.
///
/// Zero GPUI dependency by default; implements `gpui_kit::Global` when feature `gpui` is enabled.
#[derive(Clone)]
pub struct SharedStats(Arc<StatsInner>);

#[cfg(feature = "gpui")]
impl Global for SharedStats {}

impl SharedStats {
    /// Opens or creates a persisted WAL-mode `stats.db` at `path` and spawns its writer thread.
    pub fn open(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path_buf = path.as_ref().to_path_buf();
        Self::start(Some(path_buf))
    }

    /// Creates an in-memory statistics store (useful for tests and fallback).
    pub fn in_memory() -> anyhow::Result<Self> {
        Self::start(None)
    }

    fn start(path: Option<PathBuf>) -> anyhow::Result<Self> {
        let mut conn = open_conn(path.as_deref())?;
        let (tx, rx) = mpsc::channel::<WorkerCmd>();
        let home_cache = Arc::new(ArcSwap::from_pointee(HomeSummaryCache::new()));
        let revision = Arc::new(AtomicU64::new(0));

        let home_cache_bg = Arc::clone(&home_cache);
        let revision_bg = Arc::clone(&revision);
        let join = std::thread::Builder::new()
            .name("ycdrs-stats-writer".to_string())
            .spawn(move || {
                run_worker(&mut conn, rx, home_cache_bg, revision_bg);
            })?;

        Ok(Self(Arc::new(StatsInner {
            path,
            tx,
            home_cache,
            revision,
            join: Mutex::new(Some(join)),
        })))
    }

    /// Filesystem path to `stats.db`, or `None` when running in-memory.
    pub fn path(&self) -> Option<&Path> {
        self.0.path.as_deref()
    }

    /// Monotonic counter incremented whenever a batch flush or mutation commits.
    pub fn revision(&self) -> u64 {
        self.0.revision.load(Ordering::Acquire)
    }

    /// Non-blocking enqueue of an intentional lookup event (~50ns, zero SQLite I/O).
    pub fn record_lookup(&self, event: LookupEventInput) {
        let _ = self.0.tx.send(WorkerCmd::RecordLookup(event));
    }

    /// Non-blocking enqueue of a mining event (flushed immediately by the writer thread).
    pub fn record_mine(&self, event: MineEventInput) {
        let _ = self.0.tx.send(WorkerCmd::RecordMine(event));
    }

    /// Non-blocking enqueue of an extension custom stat event.
    pub fn record_custom_event(&self, event: CustomEventInput) {
        let _ = self.0.tx.send(WorkerCmd::RecordCustom(event));
    }

    /// Lock-free O(1) read of the cached Home summary snapshot for `profile`.
    pub fn cached_home_summary(&self, profile: &str) -> Option<Arc<HomeStatsSummary>> {
        let key = normalize_profile(profile);
        self.0.home_cache.load().get(&key).map(Arc::clone)
    }

    /// Lock-free O(1) read of persisted mined-today count for `profile` (status bar).
    pub fn mined_today_for_profile(&self, profile: &str) -> u32 {
        self.cached_home_summary(profile)
            .map_or(0, |s| s.mined_today)
    }

    /// Flushes pending writes and recomputes the cached [`HomeStatsSummary`] for `profile`.
    pub fn refresh_home_summary_blocking(
        &self,
        profile: &str,
        anki_terms: Arc<FastHashSet<String>>,
        drafted_terms: Arc<FastHashSet<String>>,
    ) -> anyhow::Result<Arc<HomeStatsSummary>> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.0
            .tx
            .send(WorkerCmd::RefreshHome {
                profile: normalize_profile(profile),
                anki_terms,
                drafted_terms,
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("stats writer stopped"))?;
        reply_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("stats writer dropped reply"))?
    }

    /// Flushes pending writes and computes the full [`FullStatsSnapshot`] for `profile` and `range`.
    pub fn query_full_stats_blocking(
        &self,
        profile: &str,
        range: StatsRange,
        anki_terms: Arc<FastHashSet<String>>,
        anki_knowledge: Arc<FastHashMap<String, CachedTermMeta>>,
        drafted_terms: Arc<FastHashSet<String>>,
    ) -> anyhow::Result<FullStatsSnapshot> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.0
            .tx
            .send(WorkerCmd::QueryFull {
                profile: normalize_profile(profile),
                range,
                anki_terms,
                anki_knowledge,
                drafted_terms,
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("stats writer stopped"))?;
        reply_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("stats writer dropped reply"))?
    }

    /// Flushes pending writes and fetches all lookup/mine events for `date_iso` (`YYYY-MM-DD`).
    pub fn query_day_inspector_blocking(
        &self,
        profile: &str,
        date_iso: &str,
    ) -> anyhow::Result<DayInspectorSnapshot> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.0
            .tx
            .send(WorkerCmd::QueryDayInspector {
                profile: normalize_profile(profile),
                date_iso: date_iso.to_string(),
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("stats writer stopped"))?;
        reply_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("stats writer dropped reply"))?
    }

    /// Marks `term` ignored so it no longer appears in Unmined Repeats for `profile`.
    pub fn ignore_repeat_term_blocking(&self, profile: &str, term: &str) -> anyhow::Result<()> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.0
            .tx
            .send(WorkerCmd::IgnoreRepeatTerm {
                profile: normalize_profile(profile),
                term: term.to_string(),
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("stats writer stopped"))?;
        reply_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("stats writer dropped reply"))?
    }

    /// Deletes all recorded statistics and ignored repeat terms for `profile`.
    pub fn reset_profile_blocking(&self, profile: &str) -> anyhow::Result<()> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.0
            .tx
            .send(WorkerCmd::ResetProfile {
                profile: normalize_profile(profile),
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("stats writer stopped"))?;
        reply_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("stats writer dropped reply"))?
    }

    /// Permanently deletes all custom stat events for `extension_id` in `profile`.
    pub fn delete_extension_stats_blocking(
        &self,
        profile: &str,
        extension_id: &str,
    ) -> anyhow::Result<usize> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.0
            .tx
            .send(WorkerCmd::DeleteExtensionStats {
                profile: normalize_profile(profile),
                extension_id: extension_id.trim().to_string(),
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("stats writer stopped"))?;
        reply_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("stats writer dropped reply"))?
    }

    /// Flushes all buffered events synchronously (e.g., during app quit).
    pub fn flush_blocking(&self) -> anyhow::Result<()> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.0
            .tx
            .send(WorkerCmd::Flush { reply: reply_tx })
            .map_err(|_| anyhow::anyhow!("stats writer stopped"))?;
        reply_rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| anyhow::anyhow!("stats flush timed out"))?
    }
}

struct WorkerState {
    pending_lookups: Vec<LookupEventInput>,
    pending_mines: Vec<MineEventInput>,
    pending_customs: Vec<CustomEventInput>,
    cooldown: FastHashMap<(String, String), i64>,
    last_scopes: FastHashMap<String, (Arc<FastHashSet<String>>, Arc<FastHashSet<String>>)>,
}

impl WorkerState {
    fn new() -> Self {
        Self {
            pending_lookups: Vec::new(),
            pending_mines: Vec::new(),
            pending_customs: Vec::new(),
            cooldown: FastHashMap::new(),
            last_scopes: FastHashMap::new(),
        }
    }

    fn total_pending(&self) -> usize {
        self.pending_lookups.len() + self.pending_mines.len() + self.pending_customs.len()
    }

    fn should_record_lookup(&mut self, ev: &LookupEventInput) -> bool {
        let lower = ev.term.trim().to_lowercase();
        if lower.is_empty() {
            return false;
        }
        let key = (normalize_profile(&ev.profile), lower);
        if let Some(&last_ts) = self.cooldown.get(&key) {
            if ev.ts >= last_ts && (ev.ts - last_ts) < LOOKUP_COOLDOWN_SECS {
                return false;
            }
        }
        self.cooldown.insert(key, ev.ts);
        // Periodically prune stale cooldown entries so memory stays bounded.
        if self.cooldown.len() > 2_048 {
            let cutoff = ev.ts - LOOKUP_COOLDOWN_SECS;
            self.cooldown.retain(|_, ts| *ts >= cutoff);
        }
        true
    }

    fn flush(
        &mut self,
        conn: &mut rusqlite::Connection,
        home_cache: &ArcSwap<HomeSummaryCache>,
        revision: &AtomicU64,
    ) -> anyhow::Result<()> {
        if self.total_pending() == 0 {
            return Ok(());
        }
        let mut dirty_profiles: FastHashSet<String> = FastHashSet::new();
        for ev in &self.pending_lookups {
            dirty_profiles.insert(normalize_profile(&ev.profile));
        }
        for ev in &self.pending_mines {
            dirty_profiles.insert(normalize_profile(&ev.profile));
        }

        let res = insert_batch(
            conn,
            &self.pending_lookups,
            &self.pending_mines,
            &self.pending_customs,
        );
        self.pending_lookups.clear();
        self.pending_mines.clear();
        self.pending_customs.clear();
        res?;

        if !dirty_profiles.is_empty() {
            let today = today_local_date();
            let current = home_cache.load();
            let mut next = (**current).clone();
            for profile in dirty_profiles {
                let (anki, drafts) = self
                    .last_scopes
                    .get(&profile)
                    .cloned()
                    .unwrap_or_else(|| {
                        (
                            Arc::new(FastHashSet::new()),
                            Arc::new(FastHashSet::new()),
                        )
                    });
                if let Ok(summary) = query_home_summary(conn, &profile, &anki, &drafts, today) {
                    next.insert(profile, Arc::new(summary));
                }
            }
            home_cache.store(Arc::new(next));
        }
        revision.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
}

fn run_worker(
    conn: &mut rusqlite::Connection,
    rx: mpsc::Receiver<WorkerCmd>,
    home_cache: Arc<ArcSwap<HomeSummaryCache>>,
    revision: Arc<AtomicU64>,
) {
    let mut state = WorkerState::new();
    let flush_interval = Duration::from_millis(WORKER_FLUSH_INTERVAL_MS);

    loop {
        match rx.recv_timeout(flush_interval) {
            Ok(WorkerCmd::RecordLookup(ev)) => {
                if state.should_record_lookup(&ev) {
                    state.pending_lookups.push(ev);
                    if state.total_pending() >= WORKER_FLUSH_BATCH_SIZE {
                        if let Err(err) = state.flush(conn, &home_cache, &revision) {
                            tracing::warn!("Failed to flush lookup stats batch: {err}");
                        }
                    }
                }
            }
            Ok(WorkerCmd::RecordMine(ev)) => {
                state.pending_mines.push(ev);
                if let Err(err) = state.flush(conn, &home_cache, &revision) {
                    tracing::warn!("Failed to flush mine stat event: {err}");
                }
            }
            Ok(WorkerCmd::RecordCustom(ev)) => {
                state.pending_customs.push(ev);
                if state.total_pending() >= WORKER_FLUSH_BATCH_SIZE {
                    if let Err(err) = state.flush(conn, &home_cache, &revision) {
                        tracing::warn!("Failed to flush custom stat batch: {err}");
                    }
                }
            }
            Ok(WorkerCmd::RefreshHome {
                profile,
                anki_terms,
                drafted_terms,
                reply,
            }) => {
                let _ = state.flush(conn, &home_cache, &revision);
                state
                    .last_scopes
                    .insert(profile.clone(), (Arc::clone(&anki_terms), Arc::clone(&drafted_terms)));
                let res = query_home_summary(
                    conn,
                    &profile,
                    &anki_terms,
                    &drafted_terms,
                    today_local_date(),
                )
                .map(Arc::new);
                if let Ok(ref summary) = res {
                    let current = home_cache.load();
                    let mut next = (**current).clone();
                    next.insert(profile, Arc::clone(summary));
                    home_cache.store(Arc::new(next));
                }
                let _ = reply.send(res);
            }
            Ok(WorkerCmd::QueryFull {
                profile,
                range,
                anki_terms,
                anki_knowledge,
                drafted_terms,
                reply,
            }) => {
                let _ = state.flush(conn, &home_cache, &revision);
                state
                    .last_scopes
                    .insert(profile.clone(), (Arc::clone(&anki_terms), Arc::clone(&drafted_terms)));
                let res = query_full_stats(
                    conn,
                    &profile,
                    range,
                    &anki_terms,
                    &anki_knowledge,
                    &drafted_terms,
                    today_local_date(),
                );
                let _ = reply.send(res);
            }
            Ok(WorkerCmd::QueryDayInspector {
                profile,
                date_iso,
                reply,
            }) => {
                let _ = state.flush(conn, &home_cache, &revision);
                let res = query_day_inspector(conn, &profile, &date_iso);
                let _ = reply.send(res);
            }
            Ok(WorkerCmd::IgnoreRepeatTerm {
                profile,
                term,
                reply,
            }) => {
                let _ = state.flush(conn, &home_cache, &revision);
                let res = ignore_repeat_term(conn, &profile, &term);
                if res.is_ok() {
                    if let Some((anki, drafts)) = state.last_scopes.get(&profile).cloned() {
                        if let Ok(summary) =
                            query_home_summary(conn, &profile, &anki, &drafts, today_local_date())
                        {
                            let current = home_cache.load();
                            let mut next = (**current).clone();
                            next.insert(profile, Arc::new(summary));
                            home_cache.store(Arc::new(next));
                        }
                    }
                    revision.fetch_add(1, Ordering::AcqRel);
                }
                let _ = reply.send(res);
            }
            Ok(WorkerCmd::ResetProfile { profile, reply }) => {
                let _ = state.flush(conn, &home_cache, &revision);
                let res = reset_profile(conn, &profile);
                if res.is_ok() {
                    state.cooldown.retain(|(p, _), _| p != &profile);
                    let current = home_cache.load();
                    let mut next = (**current).clone();
                    next.remove(&profile);
                    home_cache.store(Arc::new(next));
                    revision.fetch_add(1, Ordering::AcqRel);
                }
                let _ = reply.send(res);
            }
            Ok(WorkerCmd::DeleteExtensionStats {
                profile,
                extension_id,
                reply,
            }) => {
                let _ = state.flush(conn, &home_cache, &revision);
                let res = delete_extension_stats(conn, &profile, &extension_id);
                if res.is_ok() {
                    revision.fetch_add(1, Ordering::AcqRel);
                }
                let _ = reply.send(res);
            }
            Ok(WorkerCmd::Flush { reply }) => {
                let res = state.flush(conn, &home_cache, &revision);
                let _ = reply.send(res);
            }
            Ok(WorkerCmd::Shutdown { reply }) => {
                let _ = state.flush(conn, &home_cache, &revision);
                let _ = reply.send(());
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Err(err) = state.flush(conn, &home_cache, &revision) {
                    tracing::warn!("Failed to flush stats batch on timer: {err}");
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = state.flush(conn, &home_cache, &revision);
                break;
            }
        }
    }
}
