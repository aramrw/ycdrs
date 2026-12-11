use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use arc_swap::ArcSwap;
use gpui_kit::Global;
use parking_lot::Mutex;
use rapidhash::{HashMapExt as _, HashSetExt as _};
use rusqlite::{Connection, OptionalExtension as _, params};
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

/// Kind of binary media blob attached to a queued draft note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftMediaKind {
    Audio,
    Image,
}

impl DraftMediaKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Image => "image",
        }
    }
}

/// Raw media bytes + original filename persisted inside `pending_note_media`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredMedia {
    pub filename: String,
    pub data: Vec<u8>,
}

/// Identifies the most recently mined note or draft so external extensions can attach media to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LastMinedTarget {
    Draft { id: i64, profile: String },
    AnkiNote { note_id: i64 },
}

/// Thread-safe GPUI global tracking the most recently added draft or Anki note.
#[derive(Clone, Default)]
pub struct SharedLastMinedTarget(Arc<Mutex<Option<LastMinedTarget>>>);

impl Global for SharedLastMinedTarget {}

impl SharedLastMinedTarget {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_draft(&self, id: i64, profile: impl Into<String>) {
        let mut guard = self.0.lock();
        *guard = Some(LastMinedTarget::Draft {
            id,
            profile: normalize_profile(Some(&profile.into())).to_string(),
        });
    }

    pub fn set_anki_note(&self, note_id: i64) {
        let mut guard = self.0.lock();
        *guard = Some(LastMinedTarget::AnkiNote { note_id });
    }

    pub fn get(&self) -> Option<LastMinedTarget> {
        self.0.lock().clone()
    }

    pub fn clear_if_draft(&self, id: i64) {
        let mut guard = self.0.lock();
        if matches!(guard.as_ref(), Some(LastMinedTarget::Draft { id: cur, .. }) if *cur == id) {
            *guard = None;
        }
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
    pub has_audio_blob: bool,
    pub has_image_blob: bool,
    pub tags: Vec<String>,
    pub serialized_entry_json: Option<String>,
    pub profile: String,
}

impl DraftNote {
    pub fn has_audio(&self) -> bool {
        self.has_audio_blob || self.audio_path.is_some()
    }

    pub fn has_image(&self) -> bool {
        self.has_image_blob || self.image_path.is_some()
    }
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
        has_audio_blob: row.get(10)?,
        has_image_blob: row.get(11)?,
    })
}

fn read_media_from_path(raw_path: Option<&str>, fallback_name: &str) -> Option<StoredMedia> {
    let path_str = raw_path.map(str::trim).filter(|s| !s.is_empty())?;
    let path = Path::new(path_str);
    if !path.is_file() {
        return None;
    }
    let data = fs::read(path).ok()?;
    if data.is_empty() {
        return None;
    }
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_name)
        .to_string();
    Some(StoredMedia { filename, data })
}

fn sanitize_preview_filename(filename: &str, fallback: &str) -> String {
    let clean: String = filename
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = clean.trim_matches('.');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn draft_preview_dir() -> PathBuf {
    std::env::temp_dir().join("yomichan_draft_preview")
}

fn backfill_existing_media_files(conn: &Connection) -> anyhow::Result<()> {
    let mut stmt = conn.prepare(
        "SELECT id, audio_path, image_path,
                EXISTS(SELECT 1 FROM pending_note_media m WHERE m.note_id = pending_notes.id AND m.kind = 'audio'),
                EXISTS(SELECT 1 FROM pending_note_media m WHERE m.note_id = pending_notes.id AND m.kind = 'image')
         FROM pending_notes
         WHERE audio_path IS NOT NULL OR image_path IS NOT NULL",
    )?;
    let candidates: Vec<(i64, Option<String>, Option<String>, bool, bool)> = stmt
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?
        .filter_map(Result::ok)
        .collect();

    for (note_id, audio_path, image_path, has_audio, has_image) in candidates {
        if !has_audio {
            if let Some(media) = read_media_from_path(audio_path.as_deref(), "audio.mp3") {
                conn.execute(
                    "INSERT OR REPLACE INTO pending_note_media (note_id, kind, filename, data)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![note_id, DraftMediaKind::Audio.as_str(), media.filename, media.data],
                )?;
            }
        }
        if !has_image {
            if let Some(media) = read_media_from_path(image_path.as_deref(), "image.bin") {
                conn.execute(
                    "INSERT OR REPLACE INTO pending_note_media (note_id, kind, filename, data)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![note_id, DraftMediaKind::Image.as_str(), media.filename, media.data],
                )?;
            }
        }
    }
    Ok(())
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
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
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

        conn.execute(
            "CREATE TABLE IF NOT EXISTS pending_note_media (
                note_id INTEGER NOT NULL,
                kind TEXT NOT NULL,
                filename TEXT NOT NULL,
                data BLOB NOT NULL,
                PRIMARY KEY (note_id, kind),
                FOREIGN KEY (note_id) REFERENCES pending_notes(id) ON DELETE CASCADE
            )",
            [],
        )?;

        backfill_existing_media_files(&conn)?;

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
        let audio_media = read_media_from_path(payload.audio_path.as_deref(), "audio.mp3");
        let image_media = read_media_from_path(payload.image_path.as_deref(), "image.bin");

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
        if let Some(media) = audio_media {
            conn.execute(
                "INSERT OR REPLACE INTO pending_note_media (note_id, kind, filename, data)
                 VALUES (?1, ?2, ?3, ?4)",
                params![id, DraftMediaKind::Audio.as_str(), media.filename, media.data],
            )?;
        }
        if let Some(media) = image_media {
            conn.execute(
                "INSERT OR REPLACE INTO pending_note_media (note_id, kind, filename, data)
                 VALUES (?1, ?2, ?3, ?4)",
                params![id, DraftMediaKind::Image.as_str(), media.filename, media.data],
            )?;
        }
        self.drafted_cache.store(Arc::new(query_drafted_cache(&conn)));
        Ok(id)
    }

    /// Persists or replaces a binary media blob for an existing draft note.
    pub fn put_media(
        &self,
        note_id: i64,
        kind: DraftMediaKind,
        filename: &str,
        data: &[u8],
    ) -> anyhow::Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT OR REPLACE INTO pending_note_media (note_id, kind, filename, data)
             VALUES (?1, ?2, ?3, ?4)",
            params![note_id, kind.as_str(), filename, data],
        )?;
        Ok(())
    }

    /// Fetches a persisted binary media blob for `note_id` and `kind`, if present.
    pub fn get_media(
        &self,
        note_id: i64,
        kind: DraftMediaKind,
    ) -> anyhow::Result<Option<StoredMedia>> {
        let conn = self.conn.lock();
        let res = conn
            .query_row(
                "SELECT filename, data FROM pending_note_media WHERE note_id = ?1 AND kind = ?2",
                params![note_id, kind.as_str()],
                |row| {
                    Ok(StoredMedia {
                        filename: row.get(0)?,
                        data: row.get(1)?,
                    })
                },
            )
            .optional()?;
        Ok(res)
    }

    /// Ensures a local file exists for UI preview/playback, materializing the persisted SQLite
    /// blob into a cache file if present (or falling back to `fallback_path` when still on disk).
    pub fn materialize_media_file(
        &self,
        note_id: i64,
        kind: DraftMediaKind,
        fallback_path: Option<&str>,
    ) -> anyhow::Result<Option<PathBuf>> {
        if let Some(media) = self.get_media(note_id, kind)? {
            let preview_dir = draft_preview_dir();
            fs::create_dir_all(&preview_dir)?;
            let default_name = match kind {
                DraftMediaKind::Audio => "audio.mp3",
                DraftMediaKind::Image => "image.bin",
            };
            let safe_name = sanitize_preview_filename(&media.filename, default_name);
            let out_path = preview_dir.join(format!("draft_{note_id}_{}_{safe_name}", kind.as_str()));
            let needs_write = match fs::metadata(&out_path) {
                Ok(meta) => meta.len() != media.data.len() as u64,
                Err(_) => true,
            };
            if needs_write {
                fs::write(&out_path, &media.data)?;
            }
            return Ok(Some(out_path));
        }

        Ok(fallback_path
            .map(str::trim)
            .filter(|p| !p.is_empty() && Path::new(p).is_file())
            .map(PathBuf::from))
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
            "SELECT p.id, p.term, p.reading, p.definition, p.sentence, p.audio_path, p.image_path,
                    p.tags_json, p.serialized_entry_json, p.profile,
                    EXISTS(SELECT 1 FROM pending_note_media m WHERE m.note_id = p.id AND m.kind = 'audio'),
                    EXISTS(SELECT 1 FROM pending_note_media m WHERE m.note_id = p.id AND m.kind = 'image')
             FROM pending_notes p
             ORDER BY p.id DESC",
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
            "SELECT p.id, p.term, p.reading, p.definition, p.sentence, p.audio_path, p.image_path,
                    p.tags_json, p.serialized_entry_json, p.profile,
                    EXISTS(SELECT 1 FROM pending_note_media m WHERE m.note_id = p.id AND m.kind = 'audio'),
                    EXISTS(SELECT 1 FROM pending_note_media m WHERE m.note_id = p.id AND m.kind = 'image')
             FROM pending_notes p
             WHERE p.profile = ?1
             ORDER BY p.id DESC",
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

    /// Returns the newest draft row ID for `profile`, if any.
    pub fn latest_id_for_profile(&self, profile: &str) -> anyhow::Result<Option<i64>> {
        let profile = normalize_profile(Some(profile));
        let conn = self.conn.lock();
        let id = conn
            .query_row(
                "SELECT id FROM pending_notes WHERE profile = ?1 ORDER BY id DESC LIMIT 1",
                params![profile],
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        Ok(id)
    }

    /// Updates an existing draft's sentence, media blobs/paths, and tags in place.
    ///
    /// Preserves existing values when incoming fields are `None` or empty, and returns
    /// `Ok(Some(term))` if the draft row exists or `Ok(None)` if not found.
    pub fn update_media_and_sentence(
        &self,
        id: i64,
        sentence: Option<&str>,
        audio_path: Option<&str>,
        image_path: Option<&str>,
        extra_tags: &[String],
    ) -> anyhow::Result<Option<String>> {
        let clean_audio_path = audio_path.map(str::trim).filter(|s| !s.is_empty());
        let clean_image_path = image_path.map(str::trim).filter(|s| !s.is_empty());
        let audio_media = read_media_from_path(clean_audio_path, "audio.mp3");
        let image_media = read_media_from_path(clean_image_path, "image.bin");

        let term = {
            let conn = self.conn.lock();
            let existing: Option<(String, Option<String>, Option<String>, Option<String>, String)> =
                conn.query_row(
                    "SELECT term, sentence, audio_path, image_path, tags_json
                     FROM pending_notes
                     WHERE id = ?1",
                    params![id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
                )
                .optional()?;
            let Some((term, prev_sentence, prev_audio_path, prev_image_path, tags_raw)) = existing
            else {
                return Ok(None);
            };

            let next_sentence = sentence
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or(prev_sentence);
            let next_audio_path = clean_audio_path.map(ToOwned::to_owned).or(prev_audio_path);
            let next_image_path = clean_image_path.map(ToOwned::to_owned).or(prev_image_path);

            let mut merged_tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
            for tag in extra_tags {
                let trimmed = tag.trim();
                if !trimmed.is_empty() && !merged_tags.iter().any(|t| t == trimmed) {
                    merged_tags.push(trimmed.to_string());
                }
            }
            let tags_json = serde_json::to_string(&merged_tags)?;

            conn.execute(
                "UPDATE pending_notes
                 SET sentence = ?1, audio_path = ?2, image_path = ?3, tags_json = ?4
                 WHERE id = ?5",
                params![next_sentence, next_audio_path, next_image_path, tags_json, id],
            )?;

            if let Some(media) = audio_media.as_ref() {
                conn.execute(
                    "INSERT OR REPLACE INTO pending_note_media (note_id, kind, filename, data)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![id, DraftMediaKind::Audio.as_str(), media.filename, media.data],
                )?;
            }
            if let Some(media) = image_media.as_ref() {
                conn.execute(
                    "INSERT OR REPLACE INTO pending_note_media (note_id, kind, filename, data)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![id, DraftMediaKind::Image.as_str(), media.filename, media.data],
                )?;
            }
            term
        };

        if audio_media.is_some() || image_media.is_some() {
            let preview_dir = draft_preview_dir();
            if let Ok(entries) = fs::read_dir(&preview_dir) {
                let audio_prefix = format!("draft_{id}_{}_", DraftMediaKind::Audio.as_str());
                let image_prefix = format!("draft_{id}_{}_", DraftMediaKind::Image.as_str());
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    let s = name.to_string_lossy();
                    if (audio_media.is_some() && s.starts_with(&audio_prefix))
                        || (image_media.is_some() && s.starts_with(&image_prefix))
                    {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
        }

        Ok(Some(term))
    }

    /// Removes a draft by row ID (along with any persisted media blobs and preview cache files).
    pub fn delete(&self, id: i64) -> anyhow::Result<()> {
        {
            let conn = self.conn.lock();
            conn.execute("DELETE FROM pending_note_media WHERE note_id = ?1", params![id])?;
            conn.execute("DELETE FROM pending_notes WHERE id = ?1", params![id])?;
            self.drafted_cache.store(Arc::new(query_drafted_cache(&conn)));
        }

        let preview_dir = draft_preview_dir();
        if let Ok(entries) = fs::read_dir(&preview_dir) {
            let prefix = format!("draft_{id}_");
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with(&prefix) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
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

    #[test]
    fn persists_media_blobs_across_temp_file_deletion_and_cleans_up_on_delete() {
        use super::DraftMediaKind;

        let dir = std::env::temp_dir().join(format!(
            "yomichan_draft_media_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let db_path = dir.join("pending_notes.db");
        let audio_src = dir.join("clip_999.mp3");
        let image_src = dir.join("clip_999.webp");
        let audio_bytes = b"FAKE_MP3_BYTES_FOR_SQLITE".to_vec();
        let image_bytes = b"FAKE_WEBP_BYTES_FOR_SQLITE".to_vec();
        std::fs::write(&audio_src, &audio_bytes).expect("write audio");
        std::fs::write(&image_src, &image_bytes).expect("write image");

        let db = PendingNotesDb::open(&db_path).expect("open db");
        let id = db
            .insert_payload(&DraftNotePayload {
                term: "paradero".to_string(),
                reading: String::new(),
                definition: "whereabouts".to_string(),
                sentence: Some("¿Se conoce ya su paradero?".to_string()),
                audio_path: Some(audio_src.to_string_lossy().into_owned()),
                image_path: Some(image_src.to_string_lossy().into_owned()),
                tags: vec!["mpv".to_string(), "ep1_01:23".to_string()],
                serialized_entry_json: None,
                profile: Some("Spanish".to_string()),
            })
            .expect("insert payload");

        // Simulate macOS wiping $TMPDIR after closing the app.
        std::fs::remove_file(&audio_src).expect("delete original audio");
        std::fs::remove_file(&image_src).expect("delete original image");
        drop(db);

        let reopened = PendingNotesDb::open(&db_path).expect("reopen db");
        let listed = reopened.list_for_profile("Spanish").expect("list");
        assert_eq!(listed.len(), 1);
        assert!(listed[0].has_audio_blob);
        assert!(listed[0].has_image_blob);
        assert!(listed[0].has_audio());
        assert!(listed[0].has_image());

        let stored_audio = reopened
            .get_media(id, DraftMediaKind::Audio)
            .expect("get audio")
            .expect("audio exists");
        assert_eq!(stored_audio.filename, "clip_999.mp3");
        assert_eq!(stored_audio.data, audio_bytes);

        let stored_image = reopened
            .get_media(id, DraftMediaKind::Image)
            .expect("get image")
            .expect("image exists");
        assert_eq!(stored_image.filename, "clip_999.webp");
        assert_eq!(stored_image.data, image_bytes);

        let preview_img = reopened
            .materialize_media_file(id, DraftMediaKind::Image, listed[0].image_path.as_deref())
            .expect("materialize image")
            .expect("preview image path");
        assert!(preview_img.is_file());
        assert_eq!(std::fs::read(&preview_img).unwrap(), image_bytes);

        let preview_aud = reopened
            .materialize_media_file(id, DraftMediaKind::Audio, listed[0].audio_path.as_deref())
            .expect("materialize audio")
            .expect("preview audio path");
        assert!(preview_aud.is_file());
        assert_eq!(std::fs::read(&preview_aud).unwrap(), audio_bytes);

        reopened.delete(id).expect("delete draft");
        assert!(reopened.get_media(id, DraftMediaKind::Audio).unwrap().is_none());
        assert!(reopened.get_media(id, DraftMediaKind::Image).unwrap().is_none());
        assert!(!preview_img.exists());
        assert!(!preview_aud.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backfills_existing_media_files_when_opening_legacy_db() {
        use super::DraftMediaKind;

        let dir = std::env::temp_dir().join(format!(
            "yomichan_draft_backfill_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let db_path = dir.join("pending_notes.db");
        let img_src = dir.join("legacy_frame.jpg");
        let img_bytes = b"LEGACY_JPG_BYTES".to_vec();
        std::fs::write(&img_src, &img_bytes).expect("write legacy img");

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
                    serialized_entry_json TEXT,
                    profile TEXT NOT NULL DEFAULT 'Default'
                )",
                [],
            )
            .expect("create legacy table");
            conn.execute(
                "INSERT INTO pending_notes
                    (term, reading, definition, sentence, audio_path, image_path, tags_json, serialized_entry_json, profile)
                 VALUES (?1, '', 'def', NULL, NULL, ?2, '[\"mpv\"]', NULL, 'Spanish')",
                rusqlite::params!["gota", img_src.to_string_lossy().as_ref()],
            )
            .expect("insert legacy row");
        }

        let db = PendingNotesDb::open(&db_path).expect("open and backfill");
        std::fs::remove_file(&img_src).expect("delete original file after backfill");

        let rows = db.list_for_profile("Spanish").expect("list");
        assert_eq!(rows.len(), 1);
        assert!(rows[0].has_image_blob);
        assert!(!rows[0].has_audio_blob);
        let stored = db
            .get_media(rows[0].id, DraftMediaKind::Image)
            .expect("get backfilled image")
            .expect("image blob present");
        assert_eq!(stored.filename, "legacy_frame.jpg");
        assert_eq!(stored.data, img_bytes);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn latest_id_and_update_media_and_sentence_preserve_and_replace_fields() {
        use super::DraftMediaKind;

        let dir = std::env::temp_dir().join(format!(
            "yomichan_draft_update_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let audio_src = dir.join("clip_new.mp3");
        let image_src = dir.join("clip_new.webp");
        std::fs::write(&audio_src, b"NEW_AUDIO_BYTES").expect("write audio");
        std::fs::write(&image_src, b"NEW_IMAGE_BYTES").expect("write image");

        let db = PendingNotesDb::in_memory().expect("in-memory db");
        assert_eq!(db.latest_id_for_profile("Spanish").unwrap(), None);

        let id1 = db
            .insert_payload(&DraftNotePayload {
                term: "escaso".to_string(),
                reading: String::new(),
                definition: "scarce".to_string(),
                sentence: Some("Original sentence".to_string()),
                audio_path: None,
                image_path: None,
                tags: vec!["existing".to_string()],
                serialized_entry_json: None,
                profile: Some("Spanish".to_string()),
            })
            .expect("insert first");
        let id2 = db
            .insert_payload(&DraftNotePayload {
                term: "paradero".to_string(),
                reading: String::new(),
                definition: "whereabouts".to_string(),
                sentence: Some("Old sentence".to_string()),
                audio_path: None,
                image_path: None,
                tags: vec!["existing".to_string(), "mpv".to_string()],
                serialized_entry_json: None,
                profile: Some("Spanish".to_string()),
            })
            .expect("insert second");

        assert_eq!(db.latest_id_for_profile("Spanish").unwrap(), Some(id2));
        assert_eq!(db.latest_id_for_profile("German").unwrap(), None);

        // Missing ID returns Ok(None)
        assert_eq!(
            db.update_media_and_sentence(99999, Some("x"), None, None, &[])
                .unwrap(),
            None
        );

        // Update with empty sentence & no image preserves old sentence, replaces audio, merges tags
        let updated_term = db
            .update_media_and_sentence(
                id1,
                Some("   "),
                Some(audio_src.to_string_lossy().as_ref()),
                None,
                &["mpv".to_string(), "existing".to_string()],
            )
            .expect("update id1")
            .expect("id1 exists");
        assert_eq!(updated_term, "escaso");

        let rows = db.list_for_profile("Spanish").unwrap();
        let row1 = rows.iter().find(|r| r.id == id1).unwrap();
        assert_eq!(row1.sentence.as_deref(), Some("Original sentence"));
        assert!(row1.has_audio_blob);
        assert!(!row1.has_image_blob);
        assert_eq!(row1.tags, vec!["existing".to_string(), "mpv".to_string()]);

        // Update id2 with new sentence, audio, image, and tags
        let updated_term2 = db
            .update_media_and_sentence(
                id2,
                Some("  Updated sentence  "),
                Some(audio_src.to_string_lossy().as_ref()),
                Some(image_src.to_string_lossy().as_ref()),
                &["mpv".to_string(), "ep2_01:10".to_string()],
            )
            .expect("update id2")
            .expect("id2 exists");
        assert_eq!(updated_term2, "paradero");

        let rows2 = db.list_for_profile("Spanish").unwrap();
        let row2 = rows2.iter().find(|r| r.id == id2).unwrap();
        assert_eq!(row2.sentence.as_deref(), Some("Updated sentence"));
        assert_eq!(
            row2.tags,
            vec![
                "existing".to_string(),
                "mpv".to_string(),
                "ep2_01:10".to_string()
            ]
        );
        assert_eq!(
            db.get_media(id2, DraftMediaKind::Audio).unwrap().unwrap().data,
            b"NEW_AUDIO_BYTES"
        );
        assert_eq!(
            db.get_media(id2, DraftMediaKind::Image).unwrap().unwrap().data,
            b"NEW_IMAGE_BYTES"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
