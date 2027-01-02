use yomichan_rs::TermDictionaryEntry;

use crate::anki_cache::{CachedKnowledgeState, CachedTermMeta};
use crate::service::LookupOutcome;

use super::normalize_profile;

/// Returns the current Unix epoch timestamp in seconds.
pub fn unix_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Origin surface that triggered an intentional dictionary lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LookupSource {
    Search,
    Hover,
    Popup,
    Clipboard,
    Extension,
}

impl LookupSource {
    pub const ALL: [Self; 5] = [
        Self::Search,
        Self::Hover,
        Self::Popup,
        Self::Clipboard,
        Self::Extension,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Hover => "hover",
            Self::Popup => "popup",
            Self::Clipboard => "clipboard",
            Self::Extension => "extension",
        }
    }

    pub fn from_db(raw: &str) -> Self {
        match raw {
            "hover" => Self::Hover,
            "popup" => Self::Popup,
            "clipboard" => Self::Clipboard,
            "extension" => Self::Extension,
            _ => Self::Search,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Search => "Search",
            Self::Hover => "Hover",
            Self::Popup => "Popup",
            Self::Clipboard => "Clipboard",
            Self::Extension => "Extensions",
        }
    }
}

/// Lifecycle action recorded in `mine_events`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MineAction {
    AnkiAdd,
    AnkiDuplicate,
    AnkiOverwrite,
    DraftCreate,
    DraftPush,
    DraftDelete,
}

impl MineAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AnkiAdd => "anki_add",
            Self::AnkiDuplicate => "anki_dup",
            Self::AnkiOverwrite => "anki_overwrite",
            Self::DraftCreate => "draft_create",
            Self::DraftPush => "draft_push",
            Self::DraftDelete => "draft_delete",
        }
    }

    pub fn from_db(raw: &str) -> Self {
        match raw {
            "anki_dup" => Self::AnkiDuplicate,
            "anki_overwrite" => Self::AnkiOverwrite,
            "draft_create" => Self::DraftCreate,
            "draft_push" => Self::DraftPush,
            "draft_delete" => Self::DraftDelete,
            _ => Self::AnkiAdd,
        }
    }

    /// Returns `true` for actions that represent creating a newly mined card.
    ///
    /// Pushing a previously created draft (`DraftPush`), overwriting an existing note,
    /// or deleting a draft return `false` so mined totals are never double-counted.
    pub const fn counts_as_mined(self) -> bool {
        matches!(self, Self::AnkiAdd | Self::AnkiDuplicate | Self::DraftCreate)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::AnkiAdd => "Added to Anki",
            Self::AnkiDuplicate => "Added (Duplicate)",
            Self::AnkiOverwrite => "Overwrote Anki",
            Self::DraftCreate => "Saved Draft",
            Self::DraftPush => "Pushed Draft",
            Self::DraftDelete => "Deleted Draft",
        }
    }
}

/// Time range selector for the Statistics overview page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StatsRange {
    Days7,
    #[default]
    Days30,
    Days90,
    All,
}

impl StatsRange {
    pub const ALL: [Self; 4] = [Self::Days7, Self::Days30, Self::Days90, Self::All];

    pub const fn days(self) -> Option<i64> {
        match self {
            Self::Days7 => Some(7),
            Self::Days30 => Some(30),
            Self::Days90 => Some(90),
            Self::All => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Days7 => "7D",
            Self::Days30 => "30D",
            Self::Days90 => "90D",
            Self::All => "All",
        }
    }
}

/// Metric displayed by heatmap cells.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HeatmapMetric {
    #[default]
    Activity,
    Mined,
}

/// Input payload for an intentional lookup event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LookupEventInput {
    pub ts: i64,
    pub profile: String,
    pub language: String,
    pub term: String,
    pub reading: String,
    pub source: LookupSource,
    pub primary_dict: String,
    pub freq_rank: Option<i64>,
    pub in_anki: bool,
    pub anki_state: CachedKnowledgeState,
    pub in_drafts: bool,
}

/// Input payload for a mining/draft lifecycle event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MineEventInput {
    pub ts: i64,
    pub profile: String,
    pub term: String,
    pub reading: String,
    pub action: MineAction,
    pub source: LookupSource,
    pub deck: String,
    pub freq_rank: Option<i64>,
}

/// Standard extension custom event type: 1 lookup on `subject` (optional `value_num` = position ratio `0.0..=1.0`).
pub const EXT_EVENT_SUBJECT_LOOKUP: &str = "subject_lookup";
/// Standard extension custom event type: 1 card mined from `subject`.
pub const EXT_EVENT_SUBJECT_MINE: &str = "subject_mine";
/// Standard extension custom event type: active seconds spent on `subject`.
pub const EXT_EVENT_DURATION_SEC: &str = "duration_sec";

/// Normalized immersion difficulty bucket computed from `lookups / 10 min` active time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DifficultyBand {
    Cruising,
    SweetSpot,
    Intensive,
    Unknown,
}

impl DifficultyBand {
    pub fn from_rate(rate: Option<f32>) -> Self {
        match rate {
            Some(r) if r < 3.0 => Self::Cruising,
            Some(r) if r <= 12.0 => Self::SweetSpot,
            Some(_) => Self::Intensive,
            None => Self::Unknown,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Cruising => "Cruising",
            Self::SweetSpot => "Sweet spot",
            Self::Intensive => "Intensive",
            Self::Unknown => "",
        }
    }
}

/// Aggregated statistics for one extension subject (e.g., an episode watched in `mpv`).
#[derive(Clone, Debug, PartialEq)]
pub struct ExtensionSubjectStats {
    pub subject: String,
    pub lookups: u32,
    pub mined: u32,
    pub duration_sec: u64,
    pub other_events: u32,
    pub first_seen_ts: i64,
    pub last_seen_ts: i64,
    pub lookups_per_10min: Option<f32>,
    pub difficulty: DifficultyBand,
    /// 10-bucket within-subject lookup density histogram (`0%..100%` of duration).
    pub spark_buckets: [u16; 10],
    pub has_spark: bool,
}

/// Aggregated statistics grouped by extension ID (`custom_events.extension_id`).
#[derive(Clone, Debug, PartialEq)]
pub struct ExtensionStatsGroup {
    pub extension_id: String,
    pub total_events: u32,
    pub total_lookups: u32,
    pub total_mined: u32,
    pub total_duration_sec: u64,
    pub subjects_by_lookups: Vec<ExtensionSubjectStats>,
    pub subjects_chronological: Vec<ExtensionSubjectStats>,
}

/// Input payload for an extension-submitted custom metric event (`RecordStatEvent` IPC).
#[derive(Clone, Debug, PartialEq)]
pub struct CustomEventInput {
    pub ts: i64,
    pub profile: String,
    pub extension_id: String,
    pub event_type: String,
    pub subject: Option<String>,
    pub value_num: Option<f64>,
    pub meta_json: Option<String>,
}

/// Returns the smallest positive frequency rank attached to `entry`, if any.
pub fn best_freq_rank_from_entry(entry: &TermDictionaryEntry) -> Option<i64> {
    entry
        .frequencies
        .iter()
        .map(|f| f.frequency)
        .filter(|&v| v > 0)
        .min()
}

/// Builds a [`LookupEventInput`] from the primary entry of `outcome` using local cache state.
///
/// Never calls AnkiConnect; `anki_meta` must come from `SharedAnkiTermCache`.
pub fn lookup_event_from_outcome(
    outcome: &LookupOutcome,
    profile: &str,
    language: &str,
    source: LookupSource,
    anki_meta: Option<CachedTermMeta>,
    in_drafts: bool,
) -> Option<LookupEventInput> {
    let entry = outcome.entries.first()?;
    let (term, reading) = entry
        .headwords
        .first()
        .map(|hw| (hw.term.trim().to_string(), hw.reading.trim().to_string()))
        .unwrap_or_default();
    let term = if term.is_empty() {
        let fallback = if !outcome.matched_text.trim().is_empty() {
            outcome.matched_text.trim()
        } else {
            outcome.query.trim()
        };
        fallback.to_string()
    } else {
        term
    };
    if term.is_empty() {
        return None;
    }

    let primary_dict = entry.dictionary_alias.trim().to_string();
    let freq_rank = best_freq_rank_from_entry(entry);
    let in_anki = anki_meta.is_some();
    let anki_state = anki_meta.map(|m| m.state).unwrap_or_default();

    Some(LookupEventInput {
        ts: unix_now_secs(),
        profile: normalize_profile(profile),
        language: language.trim().to_string(),
        term,
        reading,
        source,
        primary_dict,
        freq_rank,
        in_anki,
        anki_state,
        in_drafts,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayBucket {
    pub date_iso: String,
    pub short_label: String,
    pub lookups: u32,
    pub unique_lookups: u32,
    pub mined: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeatmapCell {
    pub date_iso: String,
    pub lookups: u32,
    pub mined: u32,
    pub activity_level: u8,
    pub mined_level: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnminedRepeatItem {
    pub term: String,
    pub reading: String,
    pub lookup_count: u32,
    pub last_seen_ts: i64,
    pub best_freq_rank: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatureLookupItem {
    pub term: String,
    pub reading: String,
    pub lookup_count: u32,
    pub last_seen_ts: i64,
    pub interval_days: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrequencyBandCount {
    pub label: &'static str,
    pub lookups: u32,
    pub mined: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceBreakdownCount {
    pub source: LookupSource,
    pub lookups: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DayEntryKind {
    Lookup,
    Mined(MineAction),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayInspectorEntry {
    pub ts: i64,
    pub term: String,
    pub reading: String,
    pub source: String,
    pub kind: DayEntryKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayInspectorSnapshot {
    pub date_iso: String,
    pub lookups: Vec<DayInspectorEntry>,
    pub mined: Vec<DayInspectorEntry>,
}

/// Compact profile-scoped snapshot cached via `ArcSwap` for lock-free Home & Status Bar reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeStatsSummary {
    pub profile: String,
    pub lookups_today: u32,
    pub unique_lookups_today: u32,
    pub mined_today: u32,
    pub streak_days: u32,
    pub unmined_repeat_count: u32,
    pub weekly_days: Vec<DayBucket>,
    /// 26 weeks aligned Mon (`[0]`) .. Sun (`[6]`); future days in final week are `None`.
    pub heatmap_weeks: Vec<[Option<HeatmapCell>; 7]>,
}

/// Full profile-scoped snapshot rendered by `StatsView`.
#[derive(Clone, Debug, PartialEq)]
pub struct FullStatsSnapshot {
    pub profile: String,
    pub range: StatsRange,
    pub total_lookups: u32,
    pub unique_words: u32,
    pub total_mined: u32,
    pub current_streak: u32,
    pub best_streak: u32,
    pub daily_trend: Vec<DayBucket>,
    /// 52 weeks aligned Mon (`[0]`) .. Sun (`[6]`); future days in final week are `None`.
    pub heatmap_weeks: Vec<[Option<HeatmapCell>; 7]>,
    pub unmined_repeats: Vec<UnminedRepeatItem>,
    pub mature_lookups: Vec<MatureLookupItem>,
    pub freq_bands: Vec<FrequencyBandCount>,
    pub sources: Vec<SourceBreakdownCount>,
    pub custom_event_count: u32,
    pub extension_groups: Vec<ExtensionStatsGroup>,
}
