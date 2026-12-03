use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use arc_swap::ArcSwap;
use gpui_kit::Global;
use parking_lot::Mutex;
use rapidhash::{HashMapExt as _, HashSetExt as _};
use rusqlite::{Connection, params};
use yomichan_importer::dictionary_database::TermSourceMatchSource;
use yomichan_ipc::DraftNotePayload;
use yomichan_rs::{TermDictionaryEntry, TermHeadword};

use crate::{FastHashMap, FastHashSet};

type DraftedTermsByProfile = FastHashMap<String, Arc<FastHashSet<String>>>;

static EMPTY_DRAFTED_TERMS: LazyLock<Arc<FastHashSet<String>>> =
    LazyLock::new(|| Arc::new(FastHashSet::new()));

/// Cross-platform canonical data directory shared by `yomichan-app`, extensions, and CLI tools.
pub fn default_data_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Library/Application Support/yomichan_rs");
    }

    #[cfg(target_os = "windows")]
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return PathBuf::from(appdata).join("yomichan_rs");
    }

    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("yomichan_rs");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".local/share/yomichan_rs");
    }
    PathBuf::from(".")
}

/// Canonical `.ycd` database path inside [`default_data_dir`].
pub fn default_db_path() -> PathBuf {
    default_data_dir().join("db.ycd")
}

/// Canonical `pending_notes.db` path inside [`default_data_dir`].
pub fn default_drafts_path() -> PathBuf {
    default_data_dir().join("pending_notes.db")
}

/// Canonical directory containing `*.toml` external extension manifests.
pub fn default_extensions_dir() -> PathBuf {
    default_data_dir().join("extensions")
}

/// Default profile name used when no explicit profile is specified.
pub const DEFAULT_PROFILE: &str = "Default";

fn normalize_profile(profile: Option<&str>) -> &str {
    match profile.map(str::trim) {
        Some(p) if !p.is_empty() => p,
        _ => DEFAULT_PROFILE,
    }
}

/// Persisted draft Anki note queued when AnkiConnect is offline or mined from an extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftNote {
    pub id: i64,
    pub term: String,
    pub reading: String,
    pub definition: String,
    pub sentence: Option<String>,
    pub audio_path: Option<String>,
    pub image_path: Option<String>,
    pub tags: Vec<String>,
    pub serialized_entry_json: Option<String>,
    pub profile: String,
}

fn row_to_draft(row: &rusqlite::Row<'_>) -> rusqlite::Result<DraftNote> {
    let tags_raw: String = row.get(7)?;
    let tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
    Ok(DraftNote {
        id: row.get(0)?,
        term: row.get(1)?,
        reading: row.get(2)?,
        definition: row.get(3)?,
        sentence: row.get(4)?,
        audio_path: row.get(5)?,
        image_path: row.get(6)?,
        tags,
        serialized_entry_json: row.get(8)?,
        profile: row.get(9)?,
    })
}

/// Thread-safe SQLite store for pending Anki card drafts.
#[derive(Clone)]
pub struct PendingNotesDb {
    conn: Arc<Mutex<Connection>>,
    drafted_cache: Arc<ArcSwap<DraftedTermsByProfile>>,
}

impl Global for PendingNotesDb {}

impl PendingNotesDb {
    /// Opens or creates `pending_notes.db` at `path`.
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

    /// Creates an in-memory [`PendingNotesDb`] (useful for tests).
    pub fn in_memory() -> anyhow::Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init_conn(conn)
    }

    fn init_conn(conn: Connection) -> anyhow::Result<Self> {
        conn.execute(
            "CREATE TABLE IF NOT EXISTS pending_notes (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                term TEXT NOT NULL,
                reading TEXT NOT NULL,
                definition TEXT NOT NULL,
                sentence TEXT,
                audio_path TEXT,
                image_path TEXT,
                tags_json TEXT NOT NULL,
                serialized_entry_json TEXT,
                profile TEXT NOT NULL DEFAULT 'Default'
            )",
            [],
        )?;

        let has_profile_col = {
            let mut stmt = conn.prepare("PRAGMA table_info(pending_notes)")?;
            let cols = stmt.query_map([], |row| row.get::<_, String>(1))?;
            let mut found = false;
            for col in cols {
                if col? == "profile" {
                    found = true;
                    break;
                }
            }
            found
        };
        if !has_profile_col {
            conn.execute(
                "ALTER TABLE pending_notes ADD COLUMN profile TEXT NOT NULL DEFAULT 'Default'",
                [],
            )?;
        }

        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_pending_notes_profile ON pending_notes (profile)",
            [],
        )?;

        let drafted_cache = Arc::new(ArcSwap::from_pointee(query_drafted_cache(&conn)));

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            drafted_cache,
        })
    }

    /// Inserts a [`DraftNotePayload`] (typically received from an IPC extension).
    pub fn insert_payload(&self, payload: &DraftNotePayload) -> anyhow::Result<i64> {
        let tags_json = serde_json::to_string(&payload.tags)?;
        let profile = normalize_profile(payload.profile.as_deref());
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO pending_notes
                (term, reading, definition, sentence, audio_path, image_path, tags_json, serialized_entry_json, profile)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                payload.term,
                payload.reading,
                payload.definition,
                payload.sentence,
                payload.audio_path,
                payload.image_path,
                tags_json,
                payload.serialized_entry_json,
                profile,
            ],
        )?;
        let id = conn.last_insert_rowid();
        self.drafted_cache.store(Arc::new(query_drafted_cache(&conn)));
        Ok(id)
    }

    /// Serializes a [`TermDictionaryEntry`] and queues it as a draft for `profile`.
    pub fn insert_entry(
        &self,
        entry: &TermDictionaryEntry,
        sentence: Option<&str>,
        audio_path: Option<&str>,
        image_path: Option<&str>,
        profile: &str,
    ) -> anyhow::Result<i64> {
        let mut payload = payload_from_entry(entry, sentence, audio_path, image_path);
        payload.profile = Some(normalize_profile(Some(profile)).to_string());
        self.insert_payload(&payload)
    }

    /// Returns all queued drafts across all profiles ordered newest-first.
    pub fn list_all(&self) -> anyhow::Result<Vec<DraftNote>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, term, reading, definition, sentence, audio_path, image_path, tags_json, serialized_entry_json, profile
             FROM pending_notes
             ORDER BY id DESC",
        )?;
        let rows = stmt.query_map([], row_to_draft)?;

        let mut notes = Vec::new();
        for row in rows {
            notes.push(row?);
        }
        Ok(notes)
    }

    /// Returns queued drafts for `profile` ordered newest-first.
    pub fn list_for_profile(&self, profile: &str) -> anyhow::Result<Vec<DraftNote>> {
        let profile = normalize_profile(Some(profile));
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, term, reading, definition, sentence, audio_path, image_path, tags_json, serialized_entry_json, profile
             FROM pending_notes
             WHERE profile = ?1
             ORDER BY id DESC",
        )?;
        let rows = stmt.query_map(params![profile], row_to_draft)?;

        let mut notes = Vec::new();
        for row in rows {
            notes.push(row?);
        }
        Ok(notes)
    }

    /// Updates a draft's `term` and `sentence` in place and refreshes the drafted terms cache.
    pub fn update_term_and_sentence(
        &self,
        id: i64,
        term: &str,
        sentence: Option<&str>,
    ) -> anyhow::Result<()> {
        let clean_sentence = sentence.map(str::trim).filter(|s| !s.is_empty());
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE pending_notes SET term = ?1, sentence = ?2 WHERE id = ?3",
            params![term, clean_sentence, id],
        )?;
        self.drafted_cache.store(Arc::new(query_drafted_cache(&conn)));
        Ok(())
    }

    /// Removes a draft by row ID.
    pub fn delete(&self, id: i64) -> anyhow::Result<()> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM pending_notes WHERE id = ?1", params![id])?;
        self.drafted_cache.store(Arc::new(query_drafted_cache(&conn)));
        Ok(())
    }

    /// Returns the total number of queued drafts across all profiles.
    pub fn count(&self) -> usize {
        let conn = self.conn.lock();
        conn.query_row("SELECT COUNT(*) FROM pending_notes", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap_or(0)
        .max(0) as usize
    }

    /// Returns the number of queued drafts for `profile`.
    pub fn count_for_profile(&self, profile: &str) -> usize {
        let profile = normalize_profile(Some(profile));
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT COUNT(*) FROM pending_notes WHERE profile = ?1",
            params![profile],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as usize
    }

    /// Returns all currently drafted headword terms across all profiles (both exact trimmed and lowercased).
    pub fn drafted_terms(&self) -> FastHashSet<String> {
        let cache = self.drafted_cache.load();
        let mut out = FastHashSet::new();
        for set in cache.values() {
            out.extend(set.iter().cloned());
        }
        out
    }

    /// Returns currently drafted headword terms for `profile` (both exact trimmed and lowercased)
    /// via a lock-free in-memory cache snapshot.
    pub fn drafted_terms_for_profile(&self, profile: &str) -> Arc<FastHashSet<String>> {
        let profile = normalize_profile(Some(profile));
        let cache = self.drafted_cache.load();
        cache
            .get(profile)
            .map(Arc::clone)
            .unwrap_or_else(|| Arc::clone(&EMPTY_DRAFTED_TERMS))
    }
}

fn query_drafted_cache(conn: &Connection) -> DraftedTermsByProfile {
    let Ok(mut stmt) = conn.prepare("SELECT DISTINCT profile, term FROM pending_notes") else {
        return DraftedTermsByProfile::new();
    };
    let Ok(rows) = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    }) else {
        return DraftedTermsByProfile::new();
    };

    let mut grouped: FastHashMap<String, FastHashSet<String>> = FastHashMap::new();
    for (profile_raw, term) in rows.flatten() {
        let trimmed = term.trim();
        if trimmed.is_empty() {
            continue;
        }
        let profile = normalize_profile(Some(&profile_raw)).to_string();
        let set = grouped.entry(profile).or_default();
        set.insert(trimmed.to_lowercase());
        set.insert(trimmed.to_string());
    }

    grouped
        .into_iter()
        .map(|(k, v)| (k, Arc::new(v)))
        .collect()
}

/// Converts a [`TermDictionaryEntry`] into a [`DraftNotePayload`] suitable for IPC or SQLite.
pub fn payload_from_entry(
    entry: &TermDictionaryEntry,
    sentence: Option<&str>,
    audio_path: Option<&str>,
    image_path: Option<&str>,
) -> DraftNotePayload {
    let (term, reading) = entry
        .headwords
        .first()
        .map(|hw| (hw.term.clone(), hw.reading.clone()))
        .unwrap_or_default();

    let definition = entry
        .definitions
        .iter()
        .flat_map(|def| def.plain_text_entries().into_iter())
        .map(|cs| cs.to_string())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");

    DraftNotePayload {
        term,
        reading,
        definition,
        sentence: sentence.map(ToOwned::to_owned),
        audio_path: audio_path.map(ToOwned::to_owned),
        image_path: image_path.map(ToOwned::to_owned),
        tags: Vec::new(),
        serialized_entry_json: serde_json::to_string(entry).ok(),
        profile: None,
    }
}

/// Synthesizes a minimal [`TermDictionaryEntry`] for drafts captured without a dictionary hit
/// (e.g., sentence-only media clips) so Anki field formatting can still run cleanly.
pub fn synthetic_entry_from_draft(draft: &DraftNote) -> TermDictionaryEntry {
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
        max_original_text_length: draft.term.chars().count(),
        headwords: vec![TermHeadword {
            index: 0,
            term: draft.term.clone(),
            reading: draft.reading.clone(),
            sources: Vec::new(),
            tags: Vec::new(),
            word_classes: Vec::new(),
        }],
        definitions: Vec::new(),
        pronunciations: Vec::new(),
        frequencies: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;
    use yomichan_ipc::DraftNotePayload;

    use super::{DEFAULT_PROFILE, PendingNotesDb};

    fn sample_payload(term: &str, profile: Option<&str>) -> DraftNotePayload {
        DraftNotePayload {
            term: term.to_string(),
            reading: String::new(),
            definition: format!("def of {term}"),
            sentence: None,
            audio_path: None,
            image_path: None,
            tags: Vec::new(),
            serialized_entry_json: None,
            profile: profile.map(ToOwned::to_owned),
        }
    }

    #[test]
    fn insert_list_count_and_delete_drafts() {
        let db = PendingNotesDb::in_memory().expect("in-memory drafts db");
        assert_eq!(db.count(), 0);

        let id = db
            .insert_payload(&DraftNotePayload {
                term: "日本語".to_string(),
                reading: "にほんご".to_string(),
                definition: "Japanese language".to_string(),
                sentence: Some("日本語を勉強する".to_string()),
                audio_path: Some("/tmp/clip.mp3".to_string()),
                image_path: Some("/tmp/frame.jpg".to_string()),
                tags: vec!["ext".to_string()],
                serialized_entry_json: None,
                profile: None,
            })
            .expect("insert");

        assert_eq!(db.count(), 1);
        assert_eq!(db.count_for_profile(DEFAULT_PROFILE), 1);
        let terms = db.drafted_terms();
        assert!(terms.contains("日本語"));

        let list = db.list_all().expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, id);
        assert_eq!(list[0].term, "日本語");
        assert_eq!(list[0].audio_path.as_deref(), Some("/tmp/clip.mp3"));
        assert_eq!(list[0].tags, vec!["ext"]);
        assert_eq!(list[0].profile, DEFAULT_PROFILE);

        db.delete(id).expect("delete");
        assert_eq!(db.count(), 0);
        assert!(db.drafted_terms().is_empty());
        assert_eq!(db.count_for_profile(DEFAULT_PROFILE), 0);
    }

    #[test]
    fn update_term_and_sentence_refreshes_row_and_cache() {
        let db = PendingNotesDb::in_memory().expect("in-memory drafts db");
        let id = db
            .insert_payload(&DraftNotePayload {
                term: "食べる".to_string(),
                reading: "たべる".to_string(),
                definition: "to eat".to_string(),
                sentence: Some("ご飯を食べる。".to_string()),
                audio_path: None,
                image_path: None,
                tags: Vec::new(),
                serialized_entry_json: None,
                profile: Some("Japanese".to_string()),
            })
            .expect("insert");

        assert!(db.drafted_terms_for_profile("Japanese").contains("食べる"));

        db.update_term_and_sentence(id, "飲む", Some("  水を飲む。  "))
            .expect("update");

        let rows = db.list_for_profile("Japanese").expect("list");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].term, "飲む");
        assert_eq!(rows[0].sentence.as_deref(), Some("水を飲む。"));
        let cached = db.drafted_terms_for_profile("Japanese");
        assert!(!cached.contains("食べる"));
        assert!(cached.contains("飲む"));

        db.update_term_and_sentence(id, "飲む", Some("   "))
            .expect("clear sentence");
        let rows = db.list_for_profile("Japanese").expect("list after clear");
        assert_eq!(rows[0].sentence, None);
    }

    #[test]
    fn isolates_drafts_by_profile() {
        let db = PendingNotesDb::in_memory().expect("in-memory drafts db");

        let de_id = db
            .insert_payload(&sample_payload("Haus", Some("German")))
            .expect("insert German");
        let es_id = db
            .insert_payload(&sample_payload("casa", Some("Spanish")))
            .expect("insert Spanish");
        let default_none_id = db
            .insert_payload(&sample_payload("本", None))
            .expect("insert None profile");
        let default_empty_id = db
            .insert_payload(&sample_payload("木", Some("   ")))
            .expect("insert blank profile");

        assert_eq!(db.count(), 4);
        assert_eq!(db.count_for_profile("German"), 1);
        assert_eq!(db.count_for_profile("Spanish"), 1);
        assert_eq!(db.count_for_profile("Default"), 2);
        assert_eq!(db.count_for_profile("Japanese"), 0);

        let de_list = db.list_for_profile("German").expect("list German");
        assert_eq!(de_list.len(), 1);
        assert_eq!(de_list[0].id, de_id);
        assert_eq!(de_list[0].term, "Haus");
        assert_eq!(de_list[0].profile, "German");

        let es_list = db.list_for_profile("Spanish").expect("list Spanish");
        assert_eq!(es_list.len(), 1);
        assert_eq!(es_list[0].id, es_id);
        assert_eq!(es_list[0].term, "casa");

        let def_list = db.list_for_profile("Default").expect("list Default");
        assert_eq!(def_list.len(), 2);
        assert_eq!(def_list[0].id, default_empty_id);
        assert_eq!(def_list[1].id, default_none_id);

        let de_terms = db.drafted_terms_for_profile("German");
        assert!(de_terms.contains("Haus"));
        assert!(de_terms.contains("haus"));
        assert!(!de_terms.contains("casa"));

        let es_terms = db.drafted_terms_for_profile("Spanish");
        assert!(es_terms.contains("casa"));
        assert!(!es_terms.contains("Haus"));

        db.delete(de_id).expect("delete German");
        assert_eq!(db.count_for_profile("German"), 0);
        assert!(db.drafted_terms_for_profile("German").is_empty());
        assert_eq!(db.count_for_profile("Spanish"), 1);
        assert_eq!(db.count_for_profile("Default"), 2);
        assert_eq!(db.count(), 3);

        // Duplicate terms in the same profile keep the term cached until the last copy is deleted.
        let es_dup_id = db
            .insert_payload(&sample_payload("casa", Some("Spanish")))
            .expect("insert duplicate Spanish");
        assert!(db.drafted_terms_for_profile("Spanish").contains("casa"));
        db.delete(es_id).expect("delete first Spanish copy");
        assert!(db.drafted_terms_for_profile("Spanish").contains("casa"));
        db.delete(es_dup_id).expect("delete second Spanish copy");
        assert!(!db.drafted_terms_for_profile("Spanish").contains("casa"));
    }

    #[test]
    fn migrates_legacy_table_without_profile_column() {
        let dir = std::env::temp_dir().join(format!(
            "yomichan_drafts_migrate_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let db_path = dir.join("pending_notes.db");

        {
            let conn = Connection::open(&db_path).expect("open raw sqlite");
            conn.execute(
                "CREATE TABLE pending_notes (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    term TEXT NOT NULL,
                    reading TEXT NOT NULL,
                    definition TEXT NOT NULL,
                    sentence TEXT,
                    audio_path TEXT,
                    image_path TEXT,
                    tags_json TEXT NOT NULL,
                    serialized_entry_json TEXT
                )",
                [],
            )
            .expect("create legacy table");
            conn.execute(
                "INSERT INTO pending_notes
                    (term, reading, definition, sentence, audio_path, image_path, tags_json, serialized_entry_json)
                 VALUES (?1, ?2, ?3, NULL, NULL, NULL, '[]', NULL)",
                ["猫", "ねこ", "cat"],
            )
            .expect("insert legacy row");
        }

        let db = PendingNotesDb::open(&db_path).expect("open migrated db");
        let default_list = db.list_for_profile("Default").expect("list Default");
        assert_eq!(default_list.len(), 1);
        assert_eq!(default_list[0].term, "猫");
        assert_eq!(default_list[0].profile, "Default");
        assert!(db.list_for_profile("Spanish").expect("list Spanish").is_empty());

        db.insert_payload(&sample_payload("perro", Some("Spanish")))
            .expect("insert Spanish after migration");
        assert_eq!(db.count_for_profile("Default"), 1);
        assert_eq!(db.count_for_profile("Spanish"), 1);
        assert_eq!(db.count(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
