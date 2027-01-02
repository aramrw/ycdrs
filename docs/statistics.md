# Statistics Architecture (`ycdrs`)

This document records the v1 architecture, data flow, schema, toggles, extensibility hooks, and known trade-offs/future optimization points for `ycdrs` statistics.

## Product Philosophy & Non-Goals

> **Rule of thumb:** Track what only `ycdrs` can see (immersion lookups, repeat unmined words, mining behavior, frequency difficulty, and cached mature-card lookups). Leave SRS scheduling and review history to Anki.

**Intentionally out of scope (non-goals):**
- Anki retention %, ease distribution, review counts/day, and review history syncing (`getNumCardsReviewedByDay` / `cardReviews`).
- Card richness vanity metrics (% with audio/image) and draft queue throughput.
- Configurable daily goals or streaks (left for extensions like `ycdrs-statplus`).
- Cross-profile aggregate views (v1 is strictly per-profile).

---

## Architecture & Data Flow

```text
  SearchView / Popup / Hover / IPC / Mining
         │
         ├──► O(1) read: SharedAnkiTermCache (ArcSwap)
         │       (zero AnkiConnect calls on hot path)
         │
         ▼ (~50ns non-blocking enqueue)
  mpsc::Sender<WorkerCmd>
         │
         ▼
  ycdrs-stats-writer thread (owns SQLite conn)
    ├─ 60s same-(profile, term) lookup cooldown
    ├─ Immediate flush on Mine events (or >= 32 buffered)
    ├─ Periodic batch flush every 2.5s
    ├─ Clean flush on shutdown (on_app_quit)
    └─ Single Immediate transaction per batch
         │
         ├──► stats.db (SQLite WAL mode) ◄─── direct read-only access
         │                                     for ycdrs-statplus / scripts
         └──► ArcSwap<HomeStatsSummary> + revision counter
                 (lock-free O(1) reads for Home & Status Bar)
```

### Key Performance Guardrails
- **Zero AnkiConnect calls on the lookup/click/render hot path.** Every `in_anki` and `anki_state` read comes from `SharedAnkiTermCache` (`ArcSwap`), persisted locally in `anki_cache.db`.
- **Sparing AnkiConnect sync:** Runs once on startup (background thread, short timeout), on manual Refresh, and via optimistic local cache inserts when mining (`New` state, never downgrading existing `Review` or `Mature` entries).
- **Non-blocking UI writes:** UI and IPC threads never touch `stats.db` directly for writes; they push tiny events over `mpsc`.
- **Single-writer SQLite:** The `ycdrs-stats-writer` thread owns the sole writable `rusqlite::Connection` to `stats.db`, eliminating lock contention across UI and IPC threads.

---

## SQLite Schema (`stats.db`)

Located in `default_data_dir()/stats.db` (alongside `pending_notes.db` and `anki_cache.db`). Opened with:
```sql
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA busy_timeout = 3000;
```

```sql
CREATE TABLE IF NOT EXISTS lookup_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts INTEGER NOT NULL,                -- raw Unix seconds (UTC)
    profile TEXT NOT NULL,
    language TEXT NOT NULL DEFAULT '',
    term TEXT NOT NULL,
    reading TEXT NOT NULL DEFAULT '',
    source TEXT NOT NULL,               -- search | hover | popup | clipboard | extension
    primary_dict TEXT NOT NULL DEFAULT '',
    freq_rank INTEGER,                  -- minimum positive rank across frequency dicts
    in_anki INTEGER NOT NULL DEFAULT 0,
    anki_state TEXT NOT NULL DEFAULT 'unknown',
    in_drafts INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_lookup_profile_ts ON lookup_events (profile, ts);
CREATE INDEX IF NOT EXISTS idx_lookup_profile_term ON lookup_events (profile, lower(term));

CREATE TABLE IF NOT EXISTS mine_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts INTEGER NOT NULL,
    profile TEXT NOT NULL,
    term TEXT NOT NULL,
    reading TEXT NOT NULL DEFAULT '',
    action TEXT NOT NULL,               -- anki_add | anki_dup | anki_overwrite | draft_create | draft_push | draft_delete
    source TEXT NOT NULL,
    deck TEXT NOT NULL DEFAULT '',
    freq_rank INTEGER
);
CREATE INDEX IF NOT EXISTS idx_mine_profile_ts ON mine_events (profile, ts);
CREATE INDEX IF NOT EXISTS idx_mine_profile_term ON mine_events (profile, lower(term));

CREATE TABLE IF NOT EXISTS ignored_repeat_terms (
    profile TEXT NOT NULL,
    term TEXT NOT NULL,                 -- lowercased trimmed term
    created_at INTEGER NOT NULL,
    PRIMARY KEY (profile, term)
);

CREATE TABLE IF NOT EXISTS custom_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts INTEGER NOT NULL,
    profile TEXT NOT NULL,
    extension_id TEXT NOT NULL,
    event_type TEXT NOT NULL,           -- subject_lookup | subject_mine | duration_sec | custom
    subject TEXT NOT NULL DEFAULT '',   -- e.g. episode title, book title, model name
    value_num REAL,                     -- pos_ratio (0..1), duration seconds, or custom metric
    meta_json TEXT
);
CREATE INDEX IF NOT EXISTS idx_custom_profile_ts ON custom_events (profile, ts);
CREATE INDEX IF NOT EXISTS idx_custom_profile_ext_ts ON custom_events (profile, extension_id, ts);
```

### Schema Rationale
- **Raw Unix `ts` (seconds):** Avoids baking UTC `YYYY-MM-DD` strings into rows. Local calendar days are derived at query time via `chrono::Local`, so timezone travel works seamlessly and adding an Anki-style day-rollover hour (e.g. `04:00`) later requires no migration.
- **Avoiding double-counting mined cards:** `MineAction::counts_as_mined()` returns `true` only for `anki_add`, `anki_dup`, and `draft_create`. `draft_push`, `anki_overwrite`, and `draft_delete` are logged for audit/history but excluded from "Mined Today" and total mined counts so queuing a draft and pushing it later counts as **1** card, not 2.
- **Decoupled from GPUI:** `ycdrs_core::stats` has zero GPUI dependency by default so `yomichan_rs_mobile` can share the schema and worker directly.

---

## Intent-Based Lookup Trigger Rules

To prevent noisy inflation from typing prefixes (`た` → `たべ` → `たべる`), pasting multi-word sentences, or sweeping the cursor across subtitles:

| Interaction | Recorded? | Rule |
|---|---|---|
| Single-word search (`matched_segments == 1`) | **Yes** | 700ms idle settle timer (no Enter required) |
| Multi-word / sentence paste (`matched_segments > 1`) | **No** | Loading text into workspace never auto-logs word #1 |
| Clicking a segment chip (`select_segment`) | **Yes** | Immediate (including explicitly clicking chip `0`) |
| Recursive lookup inside definitions | **Yes** | Immediate |
| Hover popup (`HoverPopupOverlay`) | **Yes** | 400ms dwell while popup stays open on same result |
| IPC / floating popup (`DictionaryPopupView`) | **Yes** | 400ms dwell while popup stays open on same result |
| Mining / drafting a card | **Yes** | Immediate mine event + immediate batch flush |
| Repeat same `(profile, term)` within 60s | **Deduplicated** | Filtered inside `ycdrs-stats-writer` |

`SharedRecentLookups` shares the exact same intent-based triggers so pasted sentences no longer pollute the Recent Lookups grid with word #1.

---

## `SharedAnkiTermCache` Knowledge Extension

`anki_term_cache` in `anki_cache.db` adds two columns via safe `ALTER TABLE` migration:
- `state TEXT NOT NULL DEFAULT 'unknown'` (`unknown | new | learning | review | mature`)
- `interval_days INTEGER NOT NULL DEFAULT 0`

In memory, a parallel `ArcSwap` map stores `CachedTermMeta { state, interval_days }` keyed by lowercased trimmed term. When `stats.sync_anki_knowledge` is enabled, `sync_active_profile_with_knowledge_blocking(ycd, true)` fetches `fetch_knowledge_map` in a **single** AnkiConnect pass on startup or manual Refresh. When disabled, it falls back to the lightweight `fetch_all_existing_terms` path so `In Anki` badges continue working without scheduling metadata overhead.

---

## Granular Feature Toggles (`StatsSettings`)

Stored under `[stats]` in `ui_settings.toml` (all `true` by default for backward compatibility). Exposed in the **Statistics → Settings** sub-tab, mirroring `AnkiView`'s `Drafts | Anki Setup` layout:

- **Master:** `enabled` (plus one-click **Turn Everything Off** and **Enable All** buttons)
- **Collection:** `track_lookups`, `track_mining`, `sync_anki_knowledge`, `track_custom_events`
- **Display:** `show_home_stats`, `show_heatmap`, `show_day_inspector`, `show_trend_chart`, `show_unmined_repeats`, `show_mature_lookups`, `show_frequency_bands`, `show_source_breakdown`, `show_extension_stats`
- **Fold state:** `collapsed_stat_extensions` (`extension_id -> bool`, preserved across `disable_all` / `enable_all`)

When `enabled == false` or `show_home_stats == false`, the Search Home dashboard hides the right-hand stats column entirely and expands Recent Lookups to full width.

---

## Extensibility (`ycdrs-statplus`, `mpv`, etc.)

1. **Single-writer IPC ingestion:** `IpcRequest::RecordStatEvent` writes into `custom_events` through the host's writer thread (gated by `stats.is_custom_events_active()`). Optional `subject` identifies the media/item (e.g. episode title).
2. **Standard extension event types (rendered automatically in `StatsView`):**
   - `subject_lookup`: 1 lookup on `subject` (optional `value_num` = playback position ratio `0.0..=1.0`, populates the 10-bucket Scene Density Sparkbar).
   - `subject_mine`: 1 card mined on `subject`.
   - `duration_sec`: active seconds spent on `subject` (used to compute `lookups / 10 min` and `Cruising` / `Sweet spot` / `Intensive` difficulty badges).
   - Any other `event_type` falls back to a ranked count bar chart under that extension's group.
3. **Foldable extension groups & uninstall safety:** Each extension renders inside its own collapsible card in `StatsView → Overview` (persisted fold state, zero child elements built while folded). Removing an extension preserves its history (marked `Not installed`); clicking the Trash button permanently deletes that extension's events for the **active profile only** (2-click confirm).
4. **UI slot on the Statistics header:** `SLOT_STATS_HEADER` (`"stats.header"`) allows extensions to inject action buttons alongside `Refresh` and range toggles.
5. **Direct WAL read-only SQLite access:** External extensions (e.g., `ycdrs-statplus` for goals, streaks, custom charts, or exports) can open `stats.db` in read-only mode directly for arbitrary SQL queries without IPC overhead.
6. **`mpv` non-blocking reporter (`extensions/mpv/src/stats_reporter.rs`):** Uses a bounded `SyncSender` (`try_send`, never blocks shaders/Anime4K/overlay), flushes `duration_sec` once per 60s while `connected && !paused` (plus on episode switch/exit), observes `duration` once per load, and debounces `subject_lookup` with a 400ms dwell + 60s `(episode, term)` cooldown. Skips `chars_seen` so the subtitle callback path stays untouched.

---

## Known Trade-offs, Bottlenecks & Future Improvements

1. **Direct event-table aggregation vs. materialized rollups:**
   Querying raw `lookup_events` and `mine_events` with `(profile, ts)` and `(profile, lower(term))` indexes is ~1–2 ms up to ~100k–300k rows. If heavy multi-year users exceed ~500k rows, introduce a `daily_rollups` summary table maintained on flush or lazily rebuilt.
2. **WAL checkpointing with external readers:**
   A long-lived read-only transaction held by an external extension (`ycdrs-statplus`) can prevent SQLite from checkpointing the `-wal` file. Extensions should keep read transactions short-lived (query and close/commit immediately).
3. **Full `cardsInfo` sync on startup/refresh:**
   `fetch_knowledge_map` fetches cards in 500-card chunks. For very large Anki decks (50k+ cards), startup or manual sync can take noticeable time inside Anki's Python/Qt thread. Future optimization: incremental sync using Anki's `mod` timestamp (`edited:N`) or storing a `last_sync_ts`.
4. **Heuristic `best_freq_rank`:**
   v1 takes the minimum positive `TermFrequency::frequency` across all installed frequency dictionaries. That works cleanly for rank-based dicts (lower = more common), but occurrence-count dicts invert the semantics. Future improvement: let users select a primary frequency dictionary per profile (and respect occurrence vs. rank mode).
5. **Fixed midnight local day rollover:**
   v1 splits calendar days at local `00:00`. Adding an Anki-style configurable rollover hour (e.g. `04:00`) later only requires subtracting `rollover_hour * 3600` before calling `chrono::Local` date conversion—no schema migration needed.
6. **Per-profile view only:**
   v1 scopes every query and streak to the active profile. A future "All Profiles" toggle can query without the `WHERE profile = ?1` filter.
7. **Hover dwell timer behavior:**
   Dwell timers reset whenever `DictionaryPopupView` or `HoverPopupOverlay` switches results or hides. Rapidly jumping between two words <400ms apart intentionally logs neither. Future improvement: make dwell duration (`400ms`), settle delay (`700ms`), and cooldown (`60s`) configurable if users want tighter tuning.
