use std::collections::BTreeSet;
use std::fs;
use std::sync::Arc;

use chrono::{Duration, Local, NaiveDate};
use rapidhash::{HashMapExt as _, HashSetExt as _};

use crate::anki_cache::{CachedKnowledgeState, CachedTermMeta};
use crate::{FastHashMap, FastHashSet};

use super::db::{compute_streaks, ts_to_local_date};
use super::{
    CustomEventInput, LOOKUP_COOLDOWN_SECS, LookupEventInput, LookupSource, MineAction,
    MineEventInput, SharedStats, StatsRange, unix_now_secs,
};

fn make_lookup(profile: &str, term: &str, ts: i64, freq_rank: Option<i64>) -> LookupEventInput {
    LookupEventInput {
        ts,
        profile: profile.to_string(),
        language: "ja".to_string(),
        term: term.to_string(),
        reading: String::new(),
        source: LookupSource::Search,
        primary_dict: "JMdict".to_string(),
        freq_rank,
        in_anki: false,
        anki_state: CachedKnowledgeState::Unknown,
        in_drafts: false,
    }
}

fn make_mine(profile: &str, term: &str, ts: i64, action: MineAction) -> MineEventInput {
    MineEventInput {
        ts,
        profile: profile.to_string(),
        term: term.to_string(),
        reading: String::new(),
        action,
        source: LookupSource::Search,
        deck: "Mining".to_string(),
        freq_rank: Some(1_200),
    }
}

#[test]
fn cooldown_deduplicates_within_window_and_allows_after_or_other_profile() {
    let stats = SharedStats::in_memory().expect("stats");
    let base = unix_now_secs();

    stats.record_lookup(make_lookup("JP", "食べる", base, Some(500)));
    stats.record_lookup(make_lookup("JP", "食べる", base + 10, Some(500))); // deduped
    stats.record_lookup(make_lookup("JP", "食べる", base + LOOKUP_COOLDOWN_SECS, Some(500))); // allowed
    stats.record_lookup(make_lookup("DE", "食べる", base + 5, Some(500))); // other profile allowed

    let empty_set = Arc::new(FastHashSet::new());
    let empty_map = Arc::new(FastHashMap::new());
    let jp = stats
        .query_full_stats_blocking("JP", StatsRange::Days7, empty_set.clone(), empty_map.clone(), empty_set.clone())
        .expect("jp stats");
    let de = stats
        .query_full_stats_blocking("DE", StatsRange::Days7, empty_set.clone(), empty_map, empty_set)
        .expect("de stats");

    assert_eq!(jp.total_lookups, 2);
    assert_eq!(jp.unique_words, 1);
    assert_eq!(de.total_lookups, 1);
}

#[test]
fn draft_create_and_push_do_not_double_count_mined() {
    let stats = SharedStats::in_memory().expect("stats");
    let now = unix_now_secs();

    stats.record_mine(make_mine("JP", "飲む", now, MineAction::DraftCreate));
    stats.record_mine(make_mine("JP", "飲む", now + 5, MineAction::DraftPush));
    stats.record_mine(make_mine("JP", "走る", now + 10, MineAction::AnkiAdd));
    stats.record_mine(make_mine("JP", "走る", now + 15, MineAction::AnkiOverwrite));

    let empty_set = Arc::new(FastHashSet::new());
    let home = stats
        .refresh_home_summary_blocking("JP", empty_set.clone(), empty_set)
        .expect("home");
    assert_eq!(home.mined_today, 2);
}

#[test]
fn streak_computation_handles_today_yesterday_and_best() {
    let today = NaiveDate::from_ymd_opt(2027, 1, 10).unwrap();
    let mut dates = BTreeSet::new();
    // Old 4-day run
    for d in 1..=4 {
        dates.insert(NaiveDate::from_ymd_opt(2027, 1, d).unwrap());
    }
    // Yesterday-only 2-day run (still active grace window)
    dates.insert(today - Duration::days(2));
    dates.insert(today - Duration::days(1));
    assert_eq!(compute_streaks(&dates, today), (2, 4));

    // Add today -> streak 3
    dates.insert(today);
    assert_eq!(compute_streaks(&dates, today), (3, 4));

    // Gap of 2 days -> broken
    let later = today + Duration::days(3);
    assert_eq!(compute_streaks(&dates, later), (0, 4));
}

#[test]
fn unmined_repeats_ignore_and_mature_lookups_and_day_inspector() {
    let stats = SharedStats::in_memory().expect("stats");
    let now = unix_now_secs();

    // 3x unmined word "繰り返す"
    for i in 0..3 {
        stats.record_lookup(make_lookup("JP", "繰り返す", now - 300 + i * 120, Some(3_000)));
    }
    // 3x ignored word "これ"
    for i in 0..3 {
        stats.record_lookup(make_lookup("JP", "これ", now - 300 + i * 120, Some(200)));
    }
    // 3x word already in Anki as Mature
    let mut mature_lookup = make_lookup("JP", "食べる", now - 300, Some(150));
    mature_lookup.in_anki = true;
    mature_lookup.anki_state = CachedKnowledgeState::Mature;
    stats.record_lookup(mature_lookup);

    stats.ignore_repeat_term_blocking("JP", "これ").expect("ignore");
    stats.record_custom_event(CustomEventInput {
        ts: now,
        profile: "JP".to_string(),
        extension_id: "mpv".to_string(),
        event_type: "watch_seconds".to_string(),
        subject: None,
        value_num: Some(60.0),
        meta_json: None,
    });

    let mut anki_terms = FastHashSet::new();
    anki_terms.insert("食べる".to_string());
    let mut anki_knowledge = FastHashMap::new();
    anki_knowledge.insert(
        "食べる".to_string(),
        CachedTermMeta {
            state: CachedKnowledgeState::Mature,
            interval_days: 60,
        },
    );

    let full = stats
        .query_full_stats_blocking(
            "JP",
            StatsRange::Days30,
            Arc::new(anki_terms),
            Arc::new(anki_knowledge),
            Arc::new(FastHashSet::new()),
        )
        .expect("full stats");

    assert_eq!(full.unmined_repeats.len(), 1);
    assert_eq!(full.unmined_repeats[0].term, "繰り返す");
    assert_eq!(full.unmined_repeats[0].lookup_count, 3);
    assert_eq!(full.mature_lookups.len(), 1);
    assert_eq!(full.mature_lookups[0].term, "食べる");
    assert_eq!(full.mature_lookups[0].interval_days, 60);
    assert_eq!(full.custom_event_count, 1);
    assert_eq!(full.freq_bands[0].lookups, 4); // 3x rank 200 + 1x rank 150
    assert_eq!(full.freq_bands[1].lookups, 3); // 3x rank 3000

    let today_iso = ts_to_local_date(now).format("%Y-%m-%d").to_string();
    let day = stats
        .query_day_inspector_blocking("JP", &today_iso)
        .expect("day inspector");
    let expected_today = Local::now().date_naive();
    if ts_to_local_date(now) == expected_today {
        assert_eq!(day.lookups.len(), 7);
    }
}

#[test]
fn persists_to_disk_and_resets_profile() {
    let tmp = std::env::temp_dir().join(format!("ycdrs_stats_persist_{}.db", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let now = unix_now_secs();

    {
        let stats = SharedStats::open(&tmp).expect("open stats");
        stats.record_lookup(make_lookup("JP", "水", now, Some(400)));
        stats.record_lookup(make_lookup("EN", "water", now, Some(200)));
        stats.flush_blocking().expect("flush");
    }

    let reopened = SharedStats::open(&tmp).expect("reopen stats");
    let empty_set = Arc::new(FastHashSet::new());
    let empty_map = Arc::new(FastHashMap::new());
    let jp = reopened
        .query_full_stats_blocking("JP", StatsRange::All, empty_set.clone(), empty_map.clone(), empty_set.clone())
        .expect("jp");
    assert_eq!(jp.total_lookups, 1);

    reopened.reset_profile_blocking("JP").expect("reset jp");
    let jp_after = reopened
        .query_full_stats_blocking("JP", StatsRange::All, empty_set.clone(), empty_map.clone(), empty_set.clone())
        .expect("jp after");
    let en_after = reopened
        .query_full_stats_blocking("EN", StatsRange::All, empty_set.clone(), empty_map, empty_set)
        .expect("en after");
    assert_eq!(jp_after.total_lookups, 0);
    assert_eq!(en_after.total_lookups, 1);

    drop(reopened);
    let _ = fs::remove_file(&tmp);
    let _ = fs::remove_file(tmp.with_extension("db-wal"));
    let _ = fs::remove_file(tmp.with_extension("db-shm"));
}

#[test]
fn extension_groups_migrate_aggregate_sparkbar_and_delete_per_profile() {
    use super::{
        DifficultyBand, EXT_EVENT_DURATION_SEC, EXT_EVENT_SUBJECT_LOOKUP, EXT_EVENT_SUBJECT_MINE,
    };

    let tmp = std::env::temp_dir().join(format!("ycdrs_stats_ext_test_{}.db", std::process::id()));
    let _ = fs::remove_file(&tmp);

    // Seed a legacy custom_events table without the `subject` column.
    {
        let conn = rusqlite::Connection::open(&tmp).expect("create legacy db");
        conn.execute_batch(
            "CREATE TABLE custom_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts INTEGER NOT NULL,
                profile TEXT NOT NULL,
                extension_id TEXT NOT NULL,
                event_type TEXT NOT NULL,
                value_num REAL,
                meta_json TEXT
            );",
        )
        .expect("legacy custom_events");
        conn.execute(
            "INSERT INTO custom_events (ts, profile, extension_id, event_type, value_num, meta_json)
             VALUES (?1, 'JP', 'ollama', 'explain', 1.0, NULL)",
            rusqlite::params![unix_now_secs()],
        )
        .expect("legacy row");
    }

    let stats = SharedStats::open(&tmp).expect("open migrated stats");
    let now = unix_now_secs();

    // Ep 1: 1200s (20m), 2 lookups (1.0/10m -> Cruising) at pos 0.05 and 0.95
    stats.record_custom_event(CustomEventInput {
        ts: now - 300,
        profile: "JP".to_string(),
        extension_id: "ycdrs-mpv".to_string(),
        event_type: EXT_EVENT_DURATION_SEC.to_string(),
        subject: Some("Ep 01".to_string()),
        value_num: Some(1200.0),
        meta_json: None,
    });
    stats.record_custom_event(CustomEventInput {
        ts: now - 290,
        profile: "JP".to_string(),
        extension_id: "ycdrs-mpv".to_string(),
        event_type: EXT_EVENT_SUBJECT_LOOKUP.to_string(),
        subject: Some("Ep 01".to_string()),
        value_num: Some(0.05),
        meta_json: None,
    });
    stats.record_custom_event(CustomEventInput {
        ts: now - 280,
        profile: "JP".to_string(),
        extension_id: "ycdrs-mpv".to_string(),
        event_type: EXT_EVENT_SUBJECT_LOOKUP.to_string(),
        subject: Some("Ep 01".to_string()),
        value_num: Some(0.95),
        meta_json: None,
    });

    // Ep 2: 600s (10m), 5 lookups (5.0/10m -> SweetSpot), 1 mine
    stats.record_custom_event(CustomEventInput {
        ts: now - 100,
        profile: "JP".to_string(),
        extension_id: "ycdrs-mpv".to_string(),
        event_type: EXT_EVENT_DURATION_SEC.to_string(),
        subject: Some("Ep 02".to_string()),
        value_num: Some(600.0),
        meta_json: None,
    });
    for i in 0..5 {
        stats.record_custom_event(CustomEventInput {
            ts: now - 90 + i,
            profile: "JP".to_string(),
            extension_id: "ycdrs-mpv".to_string(),
            event_type: EXT_EVENT_SUBJECT_LOOKUP.to_string(),
            subject: Some("Ep 02".to_string()),
            value_num: Some(0.5),
            meta_json: None,
        });
    }
    stats.record_custom_event(CustomEventInput {
        ts: now - 80,
        profile: "JP".to_string(),
        extension_id: "ycdrs-mpv".to_string(),
        event_type: EXT_EVENT_SUBJECT_MINE.to_string(),
        subject: Some("Ep 02".to_string()),
        value_num: Some(1.0),
        meta_json: None,
    });

    // Other profile row must survive deleting JP's mpv stats.
    stats.record_custom_event(CustomEventInput {
        ts: now,
        profile: "DE".to_string(),
        extension_id: "ycdrs-mpv".to_string(),
        event_type: EXT_EVENT_SUBJECT_LOOKUP.to_string(),
        subject: Some("Dark S01E01".to_string()),
        value_num: Some(0.2),
        meta_json: None,
    });

    let empty_set = Arc::new(FastHashSet::new());
    let empty_map = Arc::new(FastHashMap::new());
    let jp = stats
        .query_full_stats_blocking("JP", StatsRange::Days30, empty_set.clone(), empty_map.clone(), empty_set.clone())
        .expect("jp full");
    assert_eq!(jp.extension_groups.len(), 2);

    let mpv = jp
        .extension_groups
        .iter()
        .find(|g| g.extension_id == "ycdrs-mpv")
        .expect("mpv group");
    assert_eq!(mpv.total_lookups, 7);
    assert_eq!(mpv.total_mined, 1);
    assert_eq!(mpv.total_duration_sec, 1800);
    assert_eq!(mpv.subjects_by_lookups[0].subject, "Ep 02");
    assert_eq!(mpv.subjects_by_lookups[0].difficulty, DifficultyBand::SweetSpot);
    assert_eq!(mpv.subjects_by_lookups[0].spark_buckets[5], 5);
    assert_eq!(mpv.subjects_by_lookups[1].subject, "Ep 01");
    assert_eq!(mpv.subjects_by_lookups[1].difficulty, DifficultyBand::Cruising);
    assert_eq!(mpv.subjects_by_lookups[1].spark_buckets[0], 1);
    assert_eq!(mpv.subjects_by_lookups[1].spark_buckets[9], 1);
    assert_eq!(mpv.subjects_chronological[0].subject, "Ep 01");
    assert_eq!(mpv.subjects_chronological[1].subject, "Ep 02");

    let ollama = jp
        .extension_groups
        .iter()
        .find(|g| g.extension_id == "ollama")
        .expect("ollama group");
    assert_eq!(ollama.subjects_by_lookups[0].subject, "explain");
    assert_eq!(ollama.subjects_by_lookups[0].other_events, 1);

    let deleted = stats
        .delete_extension_stats_blocking("JP", "ycdrs-mpv")
        .expect("delete mpv jp");
    assert_eq!(deleted, 10);

    let jp_after = stats
        .query_full_stats_blocking("JP", StatsRange::Days30, empty_set.clone(), empty_map.clone(), empty_set.clone())
        .expect("jp after");
    assert_eq!(jp_after.extension_groups.len(), 1);
    assert_eq!(jp_after.extension_groups[0].extension_id, "ollama");

    let de_after = stats
        .query_full_stats_blocking("DE", StatsRange::Days30, empty_set.clone(), empty_map, empty_set)
        .expect("de after");
    assert_eq!(de_after.extension_groups.len(), 1);
    assert_eq!(de_after.extension_groups[0].total_lookups, 1);

    drop(stats);
    let _ = fs::remove_file(&tmp);
    let _ = fs::remove_file(tmp.with_extension("db-wal"));
    let _ = fs::remove_file(tmp.with_extension("db-shm"));
}
