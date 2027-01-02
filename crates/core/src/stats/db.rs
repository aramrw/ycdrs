use std::collections::BTreeSet;
use std::path::Path;

use chrono::{Datelike as _, Duration, Local, NaiveDate, TimeZone as _};
use rapidhash::{HashMapExt as _, HashSetExt as _};
use rusqlite::{Connection, TransactionBehavior, params};

use crate::anki_cache::{CachedKnowledgeState, CachedTermMeta};
use crate::{FastHashMap, FastHashSet};

use super::normalize_profile;
use super::types::{
    CustomEventInput, DayBucket, DayEntryKind, DayInspectorEntry, DayInspectorSnapshot,
    DifficultyBand, EXT_EVENT_DURATION_SEC, EXT_EVENT_SUBJECT_LOOKUP, EXT_EVENT_SUBJECT_MINE,
    ExtensionStatsGroup, ExtensionSubjectStats, FrequencyBandCount, FullStatsSnapshot,
    HeatmapCell, HomeStatsSummary, LookupEventInput, LookupSource, MatureLookupItem, MineAction,
    MineEventInput, SourceBreakdownCount, StatsRange, UnminedRepeatItem, unix_now_secs,
};

const REPEAT_THRESHOLD: u32 = 3;
const HOME_HEATMAP_WEEKS: usize = 26;
const FULL_HEATMAP_WEEKS: usize = 52;

const FREQ_BAND_LABELS: [&str; 6] = [
    "Top 1k",
    "1k–5k",
    "5k–15k",
    "15k–30k",
    "30k+",
    "Unranked",
];

fn freq_band_idx(rank: Option<i64>) -> usize {
    match rank {
        Some(r) if r <= 1_000 => 0,
        Some(r) if r <= 5_000 => 1,
        Some(r) if r <= 15_000 => 2,
        Some(r) if r <= 30_000 => 3,
        Some(_) => 4,
        None => 5,
    }
}

pub(crate) fn open_conn(path: Option<&Path>) -> anyhow::Result<Connection> {
    let conn = match path {
        Some(p) => {
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            Connection::open(p)?
        }
        None => Connection::open_in_memory()?,
    };
    init_schema(&conn)?;
    Ok(conn)
}

fn init_schema(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 3000;

         CREATE TABLE IF NOT EXISTS lookup_events (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             ts INTEGER NOT NULL,
             profile TEXT NOT NULL,
             language TEXT NOT NULL DEFAULT '',
             term TEXT NOT NULL,
             reading TEXT NOT NULL DEFAULT '',
             source TEXT NOT NULL,
             primary_dict TEXT NOT NULL DEFAULT '',
             freq_rank INTEGER,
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
             action TEXT NOT NULL,
             source TEXT NOT NULL,
             deck TEXT NOT NULL DEFAULT '',
             freq_rank INTEGER
         );
         CREATE INDEX IF NOT EXISTS idx_mine_profile_ts ON mine_events (profile, ts);
         CREATE INDEX IF NOT EXISTS idx_mine_profile_term ON mine_events (profile, lower(term));

         CREATE TABLE IF NOT EXISTS ignored_repeat_terms (
             profile TEXT NOT NULL,
             term TEXT NOT NULL,
             created_at INTEGER NOT NULL,
             PRIMARY KEY (profile, term)
         );

         CREATE TABLE IF NOT EXISTS custom_events (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             ts INTEGER NOT NULL,
             profile TEXT NOT NULL,
             extension_id TEXT NOT NULL,
             event_type TEXT NOT NULL,
             subject TEXT NOT NULL DEFAULT '',
             value_num REAL,
             meta_json TEXT
         );
         CREATE INDEX IF NOT EXISTS idx_custom_profile_ts ON custom_events (profile, ts);",
    )?;
    // Safe migration for pre-subject stats.db files.
    let custom_cols: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(custom_events)")?;
        let cols = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .filter_map(Result::ok)
            .collect();
        cols
    };
    if !custom_cols.iter().any(|c| c == "subject") {
        conn.execute(
            "ALTER TABLE custom_events ADD COLUMN subject TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_custom_profile_ext_ts ON custom_events (profile, extension_id, ts)",
        [],
    )?;
    Ok(())
}

pub(crate) fn insert_batch(
    conn: &mut Connection,
    lookups: &[LookupEventInput],
    mines: &[MineEventInput],
    customs: &[CustomEventInput],
) -> anyhow::Result<()> {
    if lookups.is_empty() && mines.is_empty() && customs.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !lookups.is_empty() {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO lookup_events
             (ts, profile, language, term, reading, source, primary_dict, freq_rank, in_anki, anki_state, in_drafts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )?;
        for ev in lookups {
            stmt.execute(params![
                ev.ts,
                ev.profile,
                ev.language,
                ev.term,
                ev.reading,
                ev.source.as_str(),
                ev.primary_dict,
                ev.freq_rank,
                if ev.in_anki { 1i64 } else { 0i64 },
                ev.anki_state.as_str(),
                if ev.in_drafts { 1i64 } else { 0i64 },
            ])?;
        }
    }
    if !mines.is_empty() {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO mine_events
             (ts, profile, term, reading, action, source, deck, freq_rank)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for ev in mines {
            stmt.execute(params![
                ev.ts,
                ev.profile,
                ev.term,
                ev.reading,
                ev.action.as_str(),
                ev.source.as_str(),
                ev.deck,
                ev.freq_rank,
            ])?;
        }
    }
    if !customs.is_empty() {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO custom_events
             (ts, profile, extension_id, event_type, subject, value_num, meta_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for ev in customs {
            stmt.execute(params![
                ev.ts,
                ev.profile,
                ev.extension_id,
                ev.event_type,
                ev.subject.as_deref().map(str::trim).unwrap_or(""),
                ev.value_num,
                ev.meta_json,
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn ts_to_local_date(ts: i64) -> NaiveDate {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.date_naive())
        .unwrap_or_else(|| Local::now().date_naive())
}

pub(crate) fn today_local_date() -> NaiveDate {
    Local::now().date_naive()
}

fn date_iso(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

fn short_day_label(d: NaiveDate) -> String {
    d.format("%a").to_string()
}

pub(crate) fn compute_streaks(active_dates: &BTreeSet<NaiveDate>, today: NaiveDate) -> (u32, u32) {
    if active_dates.is_empty() {
        return (0, 0);
    }

    let mut current_streak = 0u32;
    let start = if active_dates.contains(&today) {
        Some(today)
    } else {
        let yesterday = today - Duration::days(1);
        active_dates.contains(&yesterday).then_some(yesterday)
    };
    if let Some(mut cursor) = start {
        while active_dates.contains(&cursor) {
            current_streak += 1;
            cursor -= Duration::days(1);
        }
    }

    let mut best_streak = 0u32;
    let mut run = 0u32;
    let mut prev: Option<NaiveDate> = None;
    for &d in active_dates {
        if prev.is_some_and(|p| d - p == Duration::days(1)) {
            run += 1;
        } else {
            run = 1;
        }
        best_streak = best_streak.max(run);
        prev = Some(d);
    }

    (current_streak, best_streak)
}

fn bucket_level(count: u32, max_count: u32) -> u8 {
    if count == 0 || max_count == 0 {
        return 0;
    }
    let ratio = count as f32 / max_count as f32;
    if ratio <= 0.25 {
        1
    } else if ratio <= 0.50 {
        2
    } else if ratio <= 0.75 {
        3
    } else {
        4
    }
}

fn build_heatmap_weeks(
    lookups_by_day: &FastHashMap<NaiveDate, u32>,
    mined_by_day: &FastHashMap<NaiveDate, u32>,
    today: NaiveDate,
    num_weeks: usize,
) -> Vec<[Option<HeatmapCell>; 7]> {
    let today_weekday_idx = today.weekday().num_days_from_monday() as i64;
    let this_monday = today - Duration::days(today_weekday_idx);
    let first_monday = this_monday - Duration::days((num_weeks.saturating_sub(1)) as i64 * 7);

    let mut max_activity = 0u32;
    let mut max_mined = 0u32;
    for w in 0..num_weeks {
        for d in 0..7 {
            let date = first_monday + Duration::days((w * 7 + d) as i64);
            if date > today {
                continue;
            }
            let l = lookups_by_day.get(&date).copied().unwrap_or(0);
            let m = mined_by_day.get(&date).copied().unwrap_or(0);
            max_activity = max_activity.max(l.saturating_add(m));
            max_mined = max_mined.max(m);
        }
    }

    let mut weeks = Vec::with_capacity(num_weeks);
    for w in 0..num_weeks {
        let mut col: [Option<HeatmapCell>; 7] = [None, None, None, None, None, None, None];
        for (d, slot) in col.iter_mut().enumerate() {
            let date = first_monday + Duration::days((w * 7 + d) as i64);
            if date > today {
                continue;
            }
            let lookups = lookups_by_day.get(&date).copied().unwrap_or(0);
            let mined = mined_by_day.get(&date).copied().unwrap_or(0);
            *slot = Some(HeatmapCell {
                date_iso: date_iso(date),
                lookups,
                mined,
                activity_level: bucket_level(lookups.saturating_add(mined), max_activity),
                mined_level: bucket_level(mined, max_mined),
            });
        }
        weeks.push(col);
    }
    weeks
}

fn load_ignored_terms(conn: &Connection, profile: &str) -> FastHashSet<String> {
    let mut set = FastHashSet::new();
    let Ok(mut stmt) = conn.prepare("SELECT term FROM ignored_repeat_terms WHERE profile = ?1")
    else {
        return set;
    };
    if let Ok(rows) = stmt.query_map(params![profile], |row| row.get::<_, String>(0)) {
        for term in rows.flatten() {
            set.insert(term.to_lowercase());
        }
    }
    set
}

fn load_profile_mined_terms(conn: &Connection, profile: &str) -> FastHashSet<String> {
    let mut set = FastHashSet::new();
    let Ok(mut stmt) = conn.prepare("SELECT term, action FROM mine_events WHERE profile = ?1")
    else {
        return set;
    };
    if let Ok(rows) = stmt.query_map(params![profile], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    }) {
        for (term, action_raw) in rows.flatten() {
            let action = MineAction::from_db(&action_raw);
            if matches!(
                action,
                MineAction::AnkiAdd | MineAction::AnkiDuplicate | MineAction::DraftCreate
            ) {
                set.insert(term.trim().to_lowercase());
            }
        }
    }
    set
}

fn local_day_bounds_ts(date: NaiveDate) -> (i64, i64) {
    let start_naive = date.and_hms_opt(0, 0, 0).expect("valid midnight");
    let end_naive = (date + Duration::days(1))
        .and_hms_opt(0, 0, 0)
        .expect("valid next midnight");
    let start = Local
        .from_local_datetime(&start_naive)
        .earliest()
        .or_else(|| Local.from_local_datetime(&start_naive).latest())
        .map(|dt| dt.timestamp())
        .unwrap_or_else(|| start_naive.and_utc().timestamp());
    let end = Local
        .from_local_datetime(&end_naive)
        .earliest()
        .or_else(|| Local.from_local_datetime(&end_naive).latest())
        .map(|dt| dt.timestamp())
        .unwrap_or_else(|| end_naive.and_utc().timestamp());
    (start, end)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn query_home_summary(
    conn: &Connection,
    profile: &str,
    anki_terms: &FastHashSet<String>,
    drafted_terms: &FastHashSet<String>,
    today: NaiveDate,
) -> anyhow::Result<HomeStatsSummary> {
    let profile = normalize_profile(profile);
    let ignored = load_ignored_terms(conn, &profile);
    let mined_terms_ever = load_profile_mined_terms(conn, &profile);

    let mut lookups_by_day: FastHashMap<NaiveDate, u32> = FastHashMap::new();
    let mut unique_by_day: FastHashMap<NaiveDate, FastHashSet<String>> = FastHashMap::new();
    let mut mined_by_day: FastHashMap<NaiveDate, u32> = FastHashMap::new();
    let mut active_dates: BTreeSet<NaiveDate> = BTreeSet::new();
    let mut lookup_counts_by_term: FastHashMap<String, u32> = FastHashMap::new();

    {
        let mut stmt = conn.prepare(
            "SELECT ts, term, in_anki, in_drafts FROM lookup_events WHERE profile = ?1",
        )?;
        let rows = stmt.query_map(params![profile], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)? != 0,
                row.get::<_, i64>(3)? != 0,
            ))
        })?;
        for row in rows.flatten() {
            let (ts, term, _in_anki, _in_drafts) = row;
            let day = ts_to_local_date(ts);
            let lower = term.trim().to_lowercase();
            if lower.is_empty() {
                continue;
            }
            *lookups_by_day.entry(day).or_insert(0) += 1;
            if day >= today - Duration::days(6) {
                unique_by_day.entry(day).or_default().insert(lower.clone());
            }
            active_dates.insert(day);
            *lookup_counts_by_term.entry(lower).or_insert(0) += 1;
        }
    }

    {
        let mut stmt = conn.prepare("SELECT ts, action FROM mine_events WHERE profile = ?1")?;
        let rows = stmt.query_map(params![profile], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows.flatten() {
            let (ts, action_raw) = row;
            if !MineAction::from_db(&action_raw).counts_as_mined() {
                continue;
            }
            let day = ts_to_local_date(ts);
            *mined_by_day.entry(day).or_insert(0) += 1;
            active_dates.insert(day);
        }
    }

    let (streak_days, _) = compute_streaks(&active_dates, today);
    let lookups_today = lookups_by_day.get(&today).copied().unwrap_or(0);
    let unique_lookups_today = unique_by_day.get(&today).map_or(0, |s| s.len() as u32);
    let mined_today = mined_by_day.get(&today).copied().unwrap_or(0);

    let unmined_repeat_count = lookup_counts_by_term
        .iter()
        .filter(|(lower, count)| {
            **count >= REPEAT_THRESHOLD
                && !ignored.contains(*lower)
                && !anki_terms.contains(*lower)
                && !drafted_terms.contains(*lower)
                && !mined_terms_ever.contains(*lower)
        })
        .count() as u32;

    let mut weekly_days = Vec::with_capacity(7);
    for offset in (0..7).rev() {
        let day = today - Duration::days(offset);
        weekly_days.push(DayBucket {
            date_iso: date_iso(day),
            short_label: short_day_label(day),
            lookups: lookups_by_day.get(&day).copied().unwrap_or(0),
            unique_lookups: unique_by_day.get(&day).map_or(0, |s| s.len() as u32),
            mined: mined_by_day.get(&day).copied().unwrap_or(0),
        });
    }

    let heatmap_weeks = build_heatmap_weeks(&lookups_by_day, &mined_by_day, today, HOME_HEATMAP_WEEKS);

    Ok(HomeStatsSummary {
        profile,
        lookups_today,
        unique_lookups_today,
        mined_today,
        streak_days,
        unmined_repeat_count,
        weekly_days,
        heatmap_weeks,
    })
}

pub(crate) fn query_full_stats(
    conn: &Connection,
    profile: &str,
    range: StatsRange,
    anki_terms: &FastHashSet<String>,
    anki_knowledge: &FastHashMap<String, CachedTermMeta>,
    drafted_terms: &FastHashSet<String>,
    today: NaiveDate,
) -> anyhow::Result<FullStatsSnapshot> {
    let profile = normalize_profile(profile);
    let ignored = load_ignored_terms(conn, &profile);
    let mined_terms_ever = load_profile_mined_terms(conn, &profile);

    let range_start_day = range.days().map(|d| today - Duration::days(d - 1));

    let mut lookups_by_day_all: FastHashMap<NaiveDate, u32> = FastHashMap::new();
    let mut mined_by_day_all: FastHashMap<NaiveDate, u32> = FastHashMap::new();
    let mut unique_by_day_range: FastHashMap<NaiveDate, FastHashSet<String>> = FastHashMap::new();
    let mut active_dates_all: BTreeSet<NaiveDate> = BTreeSet::new();

    let mut total_lookups = 0u32;
    let mut unique_words_set: FastHashSet<String> = FastHashSet::new();
    let mut total_mined = 0u32;
    let mut freq_lookups = [0u32; 6];
    let mut freq_mined = [0u32; 6];
    let mut source_counts = [0u32; 5];

    struct RepeatAgg {
        term: String,
        reading: String,
        count: u32,
        last_seen_ts: i64,
        best_freq_rank: Option<i64>,
    }
    struct MatureAgg {
        term: String,
        reading: String,
        count: u32,
        last_seen_ts: i64,
        interval_days: i32,
    }
    let mut repeat_map: FastHashMap<String, RepeatAgg> = FastHashMap::new();
    let mut mature_map: FastHashMap<String, MatureAgg> = FastHashMap::new();

    let mut earliest_day = today;

    {
        let mut stmt = conn.prepare(
            "SELECT ts, term, reading, source, freq_rank, anki_state
             FROM lookup_events
             WHERE profile = ?1",
        )?;
        let rows = stmt.query_map(params![profile], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, String>(5)?,
            ))
        })?;
        for row in rows.flatten() {
            let (ts, term, reading, source_raw, freq_rank, stored_state_raw) = row;
            let trimmed = term.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_lowercase();
            let day = ts_to_local_date(ts);
            if day < earliest_day {
                earliest_day = day;
            }
            *lookups_by_day_all.entry(day).or_insert(0) += 1;
            active_dates_all.insert(day);

            let in_range = range_start_day.is_none_or(|start| day >= start);
            if !in_range {
                continue;
            }

            total_lookups += 1;
            unique_words_set.insert(lower.clone());
            unique_by_day_range
                .entry(day)
                .or_default()
                .insert(lower.clone());
            freq_lookups[freq_band_idx(freq_rank)] += 1;

            let src = LookupSource::from_db(&source_raw);
            let src_idx = match src {
                LookupSource::Search => 0,
                LookupSource::Hover => 1,
                LookupSource::Popup => 2,
                LookupSource::Clipboard => 3,
                LookupSource::Extension => 4,
            };
            source_counts[src_idx] += 1;

            let entry = repeat_map.entry(lower.clone()).or_insert_with(|| RepeatAgg {
                term: trimmed.to_string(),
                reading: reading.clone(),
                count: 0,
                last_seen_ts: ts,
                best_freq_rank: freq_rank,
            });
            entry.count += 1;
            if ts >= entry.last_seen_ts {
                entry.last_seen_ts = ts;
                entry.term = trimmed.to_string();
                if !reading.is_empty() {
                    entry.reading = reading.clone();
                }
            }
            if let Some(r) = freq_rank {
                entry.best_freq_rank = Some(entry.best_freq_rank.map_or(r, |cur| cur.min(r)));
            }

            let live_meta = anki_knowledge.get(&lower).copied();
            let stored_state = CachedKnowledgeState::from_db(&stored_state_raw);
            let is_mature = live_meta
                .is_some_and(|m| m.state == CachedKnowledgeState::Mature)
                || (live_meta.is_none() && stored_state == CachedKnowledgeState::Mature);
            if is_mature {
                let interval = live_meta.map_or(0, |m| m.interval_days);
                let m_entry = mature_map.entry(lower).or_insert_with(|| MatureAgg {
                    term: trimmed.to_string(),
                    reading: reading.clone(),
                    count: 0,
                    last_seen_ts: ts,
                    interval_days: interval,
                });
                m_entry.count += 1;
                if ts >= m_entry.last_seen_ts {
                    m_entry.last_seen_ts = ts;
                    m_entry.term = trimmed.to_string();
                    if !reading.is_empty() {
                        m_entry.reading = reading;
                    }
                }
                m_entry.interval_days = m_entry.interval_days.max(interval);
            }
        }
    }

    {
        let mut stmt =
            conn.prepare("SELECT ts, action, freq_rank FROM mine_events WHERE profile = ?1")?;
        let rows = stmt.query_map(params![profile], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<i64>>(2)?,
            ))
        })?;
        for row in rows.flatten() {
            let (ts, action_raw, freq_rank) = row;
            if !MineAction::from_db(&action_raw).counts_as_mined() {
                continue;
            }
            let day = ts_to_local_date(ts);
            if day < earliest_day {
                earliest_day = day;
            }
            *mined_by_day_all.entry(day).or_insert(0) += 1;
            active_dates_all.insert(day);

            if range_start_day.is_none_or(|start| day >= start) {
                total_mined += 1;
                freq_mined[freq_band_idx(freq_rank)] += 1;
            }
        }
    }

    let (custom_event_count, extension_groups) =
        query_extension_groups(conn, &profile, range_start_day)?;

    let (current_streak, best_streak) = compute_streaks(&active_dates_all, today);
    let heatmap_weeks =
        build_heatmap_weeks(&lookups_by_day_all, &mined_by_day_all, today, FULL_HEATMAP_WEEKS);

    let trend_start = range_start_day.unwrap_or_else(|| earliest_day.max(today - Duration::days(364)));
    let trend_days = (today - trend_start).num_days().max(0) + 1;
    let mut daily_trend = Vec::with_capacity(trend_days as usize);
    for i in 0..trend_days {
        let day = trend_start + Duration::days(i);
        daily_trend.push(DayBucket {
            date_iso: date_iso(day),
            short_label: if trend_days <= 14 {
                short_day_label(day)
            } else {
                day.format("%m/%d").to_string()
            },
            lookups: lookups_by_day_all.get(&day).copied().unwrap_or(0),
            unique_lookups: unique_by_day_range.get(&day).map_or(0, |s| s.len() as u32),
            mined: mined_by_day_all.get(&day).copied().unwrap_or(0),
        });
    }

    let mut unmined_repeats: Vec<UnminedRepeatItem> = repeat_map
        .into_iter()
        .filter(|(lower, agg)| {
            agg.count >= REPEAT_THRESHOLD
                && !ignored.contains(lower)
                && !anki_terms.contains(lower)
                && !drafted_terms.contains(lower)
                && !mined_terms_ever.contains(lower)
        })
        .map(|(_, agg)| UnminedRepeatItem {
            term: agg.term,
            reading: agg.reading,
            lookup_count: agg.count,
            last_seen_ts: agg.last_seen_ts,
            best_freq_rank: agg.best_freq_rank,
        })
        .collect();
    unmined_repeats.sort_by(|a, b| {
        b.lookup_count
            .cmp(&a.lookup_count)
            .then_with(|| b.last_seen_ts.cmp(&a.last_seen_ts))
    });
    unmined_repeats.truncate(100);

    let mut mature_lookups: Vec<MatureLookupItem> = mature_map
        .into_values()
        .map(|agg| MatureLookupItem {
            term: agg.term,
            reading: agg.reading,
            lookup_count: agg.count,
            last_seen_ts: agg.last_seen_ts,
            interval_days: agg.interval_days,
        })
        .collect();
    mature_lookups.sort_by(|a, b| {
        b.lookup_count
            .cmp(&a.lookup_count)
            .then_with(|| b.last_seen_ts.cmp(&a.last_seen_ts))
    });
    mature_lookups.truncate(100);

    let freq_bands = FREQ_BAND_LABELS
        .iter()
        .enumerate()
        .map(|(i, &label)| FrequencyBandCount {
            label,
            lookups: freq_lookups[i],
            mined: freq_mined[i],
        })
        .collect();

    let sources = LookupSource::ALL
        .iter()
        .enumerate()
        .map(|(i, &source)| SourceBreakdownCount {
            source,
            lookups: source_counts[i],
        })
        .collect();

    Ok(FullStatsSnapshot {
        profile,
        range,
        total_lookups,
        unique_words: unique_words_set.len() as u32,
        total_mined,
        current_streak,
        best_streak,
        daily_trend,
        heatmap_weeks,
        unmined_repeats,
        mature_lookups,
        freq_bands,
        sources,
        custom_event_count,
        extension_groups,
    })
}

fn query_extension_groups(
    conn: &Connection,
    profile: &str,
    range_start_day: Option<NaiveDate>,
) -> anyhow::Result<(u32, Vec<ExtensionStatsGroup>)> {
    struct SubjectAgg {
        subject: String,
        lookups: u32,
        mined: u32,
        duration_sec: u64,
        other_events: u32,
        first_seen_ts: i64,
        last_seen_ts: i64,
        spark_buckets: [u16; 10],
        has_spark: bool,
    }
    struct GroupAgg {
        total_events: u32,
        total_lookups: u32,
        total_mined: u32,
        total_duration_sec: u64,
        subjects: FastHashMap<String, SubjectAgg>,
    }

    let min_ts = range_start_day.map(|d| local_day_bounds_ts(d).0);
    let mut groups: FastHashMap<String, GroupAgg> = FastHashMap::new();
    let mut total_count = 0u32;

    let mut process_row =
        |ts: i64, ext_id: String, event_type: String, subject_raw: String, val: Option<f64>| {
            let ext_id = ext_id.trim();
            if ext_id.is_empty() {
                return;
            }
            total_count = total_count.saturating_add(1);
            let group = groups.entry(ext_id.to_string()).or_insert_with(|| GroupAgg {
                total_events: 0,
                total_lookups: 0,
                total_mined: 0,
                total_duration_sec: 0,
                subjects: FastHashMap::new(),
            });
            group.total_events = group.total_events.saturating_add(1);

            let subject_key = {
                let s = subject_raw.trim();
                if s.is_empty() {
                    let et = event_type.trim();
                    if et.is_empty() {
                        "(general)"
                    } else {
                        et
                    }
                } else {
                    s
                }
            };
            let subj = group
                .subjects
                .entry(subject_key.to_string())
                .or_insert_with(|| SubjectAgg {
                    subject: subject_key.to_string(),
                    lookups: 0,
                    mined: 0,
                    duration_sec: 0,
                    other_events: 0,
                    first_seen_ts: ts,
                    last_seen_ts: ts,
                    spark_buckets: [0; 10],
                    has_spark: false,
                });
            subj.first_seen_ts = subj.first_seen_ts.min(ts);
            subj.last_seen_ts = subj.last_seen_ts.max(ts);

            match event_type.as_str() {
                EXT_EVENT_SUBJECT_LOOKUP => {
                    subj.lookups = subj.lookups.saturating_add(1);
                    group.total_lookups = group.total_lookups.saturating_add(1);
                    if let Some(ratio) = val.filter(|v| v.is_finite() && (0.0..=1.0).contains(v)) {
                        let bucket = ((ratio * 10.0).floor() as usize).min(9);
                        subj.spark_buckets[bucket] = subj.spark_buckets[bucket].saturating_add(1);
                        subj.has_spark = true;
                    }
                }
                EXT_EVENT_SUBJECT_MINE => {
                    subj.mined = subj.mined.saturating_add(1);
                    group.total_mined = group.total_mined.saturating_add(1);
                }
                EXT_EVENT_DURATION_SEC => {
                    let secs = val
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .map(|v| v.round() as u64)
                        .unwrap_or(0);
                    subj.duration_sec = subj.duration_sec.saturating_add(secs);
                    group.total_duration_sec = group.total_duration_sec.saturating_add(secs);
                }
                _ => {
                    subj.other_events = subj.other_events.saturating_add(1);
                }
            }
        };

    match min_ts {
        Some(start_ts) => {
            let mut stmt = conn.prepare(
                "SELECT ts, extension_id, event_type, subject, value_num
                 FROM custom_events
                 WHERE profile = ?1 AND ts >= ?2",
            )?;
            let rows = stmt.query_map(params![profile, start_ts], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<f64>>(4)?,
                ))
            })?;
            for (ts, ext, et, subj, val) in rows.flatten() {
                process_row(ts, ext, et, subj, val);
            }
        }
        None => {
            let mut stmt = conn.prepare(
                "SELECT ts, extension_id, event_type, subject, value_num
                 FROM custom_events
                 WHERE profile = ?1",
            )?;
            let rows = stmt.query_map(params![profile], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<f64>>(4)?,
                ))
            })?;
            for (ts, ext, et, subj, val) in rows.flatten() {
                process_row(ts, ext, et, subj, val);
            }
        }
    }

    let mut out: Vec<ExtensionStatsGroup> = groups
        .into_iter()
        .map(|(extension_id, g)| {
            let all_subjects: Vec<ExtensionSubjectStats> = g
                .subjects
                .into_values()
                .map(|s| {
                    let rate = (s.duration_sec >= 60)
                        .then(|| (s.lookups as f32) * 600.0 / (s.duration_sec as f32));
                    let difficulty = DifficultyBand::from_rate(rate);
                    ExtensionSubjectStats {
                        subject: s.subject,
                        lookups: s.lookups,
                        mined: s.mined,
                        duration_sec: s.duration_sec,
                        other_events: s.other_events,
                        first_seen_ts: s.first_seen_ts,
                        last_seen_ts: s.last_seen_ts,
                        lookups_per_10min: rate,
                        difficulty,
                        spark_buckets: s.spark_buckets,
                        has_spark: s.has_spark,
                    }
                })
                .collect();

            let mut subjects_by_lookups = all_subjects.clone();
            subjects_by_lookups.sort_by(|a, b| {
                b.lookups
                    .cmp(&a.lookups)
                    .then_with(|| b.other_events.cmp(&a.other_events))
                    .then_with(|| b.duration_sec.cmp(&a.duration_sec))
                    .then_with(|| b.last_seen_ts.cmp(&a.last_seen_ts))
            });
            subjects_by_lookups.truncate(25);

            let mut subjects_chronological: Vec<ExtensionSubjectStats> = all_subjects
                .into_iter()
                .filter(|s| s.lookups > 0 || s.duration_sec >= 60)
                .collect();
            subjects_chronological.sort_by(|a, b| a.first_seen_ts.cmp(&b.first_seen_ts));
            if subjects_chronological.len() > 20 {
                let drop_count = subjects_chronological.len() - 20;
                subjects_chronological.drain(..drop_count);
            }

            ExtensionStatsGroup {
                extension_id,
                total_events: g.total_events,
                total_lookups: g.total_lookups,
                total_mined: g.total_mined,
                total_duration_sec: g.total_duration_sec,
                subjects_by_lookups,
                subjects_chronological,
            }
        })
        .collect();

    out.sort_by(|a, b| {
        b.total_events
            .cmp(&a.total_events)
            .then_with(|| a.extension_id.cmp(&b.extension_id))
    });

    Ok((total_count, out))
}

pub(crate) fn query_day_inspector(
    conn: &Connection,
    profile: &str,
    date_str: &str,
) -> anyhow::Result<DayInspectorSnapshot> {
    let profile = normalize_profile(profile);
    let date = NaiveDate::parse_from_str(date_str, "%Y-%m-%d")?;
    let (start_ts, end_ts) = local_day_bounds_ts(date);

    let mut lookups = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT ts, term, reading, source
             FROM lookup_events
             WHERE profile = ?1 AND ts >= ?2 AND ts < ?3
             ORDER BY ts DESC",
        )?;
        let rows = stmt.query_map(params![profile, start_ts, end_ts], |row| {
            Ok(DayInspectorEntry {
                ts: row.get(0)?,
                term: row.get(1)?,
                reading: row.get(2)?,
                source: LookupSource::from_db(&row.get::<_, String>(3)?)
                    .label()
                    .to_string(),
                kind: DayEntryKind::Lookup,
            })
        })?;
        for item in rows.flatten() {
            lookups.push(item);
        }
    }

    let mut mined = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT ts, term, reading, source, action
             FROM mine_events
             WHERE profile = ?1 AND ts >= ?2 AND ts < ?3
             ORDER BY ts DESC",
        )?;
        let rows = stmt.query_map(params![profile, start_ts, end_ts], |row| {
            let action = MineAction::from_db(&row.get::<_, String>(4)?);
            Ok(DayInspectorEntry {
                ts: row.get(0)?,
                term: row.get(1)?,
                reading: row.get(2)?,
                source: LookupSource::from_db(&row.get::<_, String>(3)?)
                    .label()
                    .to_string(),
                kind: DayEntryKind::Mined(action),
            })
        })?;
        for item in rows.flatten() {
            if matches!(item.kind, DayEntryKind::Mined(a) if a.counts_as_mined()) {
                mined.push(item);
            }
        }
    }

    Ok(DayInspectorSnapshot {
        date_iso: date_iso(date),
        lookups,
        mined,
    })
}

pub(crate) fn ignore_repeat_term(
    conn: &Connection,
    profile: &str,
    term: &str,
) -> anyhow::Result<()> {
    let profile = normalize_profile(profile);
    let lower = term.trim().to_lowercase();
    if lower.is_empty() {
        return Ok(());
    }
    conn.execute(
        "INSERT OR IGNORE INTO ignored_repeat_terms (profile, term, created_at)
         VALUES (?1, ?2, ?3)",
        params![profile, lower, unix_now_secs()],
    )?;
    Ok(())
}

pub(crate) fn delete_extension_stats(
    conn: &mut Connection,
    profile: &str,
    extension_id: &str,
) -> anyhow::Result<usize> {
    let profile = normalize_profile(profile);
    let ext = extension_id.trim();
    if ext.is_empty() {
        return Ok(0);
    }
    let deleted = conn.execute(
        "DELETE FROM custom_events WHERE profile = ?1 AND extension_id = ?2",
        params![profile, ext],
    )?;
    Ok(deleted)
}

pub(crate) fn reset_profile(conn: &mut Connection, profile: &str) -> anyhow::Result<()> {
    let profile = normalize_profile(profile);
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("DELETE FROM lookup_events WHERE profile = ?1", params![profile])?;
    tx.execute("DELETE FROM mine_events WHERE profile = ?1", params![profile])?;
    tx.execute(
        "DELETE FROM ignored_repeat_terms WHERE profile = ?1",
        params![profile],
    )?;
    tx.execute("DELETE FROM custom_events WHERE profile = ?1", params![profile])?;
    tx.commit()?;
    Ok(())
}
