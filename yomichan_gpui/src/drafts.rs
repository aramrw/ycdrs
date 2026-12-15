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

/// Maximum number of point-in-time revisions retained per pending draft note.
pub const MAX_REVISIONS_PER_NOTE: usize = 25;

/// Maximum number of soft-deleted notes retained per profile in Recently Deleted.
pub const MAX_DELETED_NOTES_PER_PROFILE: usize = 50;

/// Default profile name used when no explicit profile is specified.
pub const DEFAULT_PROFILE: &str = "Default";

fn unix_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Formats a Unix epoch timestamp (seconds) as a concise human-readable relative string.
pub fn format_relative_time(unix_secs: i64) -> String {
    let now = unix_now_secs();
    let delta = (now - unix_secs).max(0);
    if delta < 60 {
        "Just now".to_string()
    } else if delta < 3600 {
        format!("{}m ago", delta / 60)
    } else if delta < 86_400 {
        format!("{}h ago", delta / 3600)
    } else {
        format!("{}d ago", delta / 86_400)
    }
}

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

/// Reason a point-in-time draft revision snapshot was recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftRevisionReason {
    ExtensionUpdate,
    ManualEdit,
    MediaUpdate,
    Restore,
}

impl DraftRevisionReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExtensionUpdate => "extension_update",
            Self::ManualEdit => "manual_edit",
            Self::MediaUpdate => "media_update",
            Self::Restore => "restore",
        }
    }

    pub fn from_db(raw: &str) -> Self {
        match raw {
            "extension_update" => Self::ExtensionUpdate,
            "manual_edit" => Self::ManualEdit,
            "media_update" => Self::MediaUpdate,
            "restore" => Self::Restore,
            _ => Self::ManualEdit,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ExtensionUpdate => "Before extension update",
            Self::ManualEdit => "Before manual edit",
            Self::MediaUpdate => "Before media update",
            Self::Restore => "Before restore",
        }
    }
}

/// Point-in-time snapshot of a draft note captured prior to an edit or overwrite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftRevision {
    pub id: i64,
    pub note_id: i64,
    pub created_at: i64,
    pub reason: DraftRevisionReason,
    pub term: String,
    pub reading: String,
    pub definition: String,
    pub sentence: Option<String>,
    pub audio_path: Option<String>,
    pub image_path: Option<String>,
    pub audio_blob_id: Option<i64>,
    pub image_blob_id: Option<i64>,
    pub tags: Vec<String>,
    pub serialized_entry_json: Option<String>,
}

impl DraftRevision {
    pub fn has_audio(&self) -> bool {
        self.audio_blob_id.is_some() || self.audio_path.is_some()
    }

    pub fn has_image(&self) -> bool {
        self.image_blob_id.is_some() || self.image_path.is_some()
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
    pub audio_blob_id: Option<i64>,
    pub image_blob_id: Option<i64>,
    pub tags: Vec<String>,
    pub serialized_entry_json: Option<String>,
    pub profile: String,
    pub deleted_at: Option<i64>,
    pub revision_count: usize,
}

impl DraftNote {
    pub fn has_audio(&self) -> bool {
        self.has_audio_blob || self.audio_path.is_some()
    }

    pub fn has_image(&self) -> bool {
        self.has_image_blob || self.image_path.is_some()
    }
}

const DRAFT_SELECT_COLS: &str = "p.id, p.term, p.reading, p.definition, p.sentence, p.audio_path, p.image_path,
     p.tags_json, p.serialized_entry_json, p.profile,
     (SELECT m.blob_id FROM pending_note_media m WHERE m.note_id = p.id AND m.kind = 'audio'),
     (SELECT m.blob_id FROM pending_note_media m WHERE m.note_id = p.id AND m.kind = 'image'),
     p.deleted_at,
     (SELECT COUNT(*) FROM pending_note_revisions r WHERE r.note_id = p.id)";

fn row_to_draft(row: &rusqlite::Row<'_>) -> rusqlite::Result<DraftNote> {
    let tags_raw: String = row.get(7)?;
    let tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
    let audio_blob_id: Option<i64> = row.get(10)?;
    let image_blob_id: Option<i64> = row.get(11)?;
    let deleted_at: Option<i64> = row.get(12)?;
    let revision_count: i64 = row.get(13)?;
    Ok(DraftNote {
        id: row.get(0)?,
        term: row.get(1)?,
        reading: row.get(2)?,
        definition: row.get(3)?,
        sentence: row.get(4)?,
        audio_path: row.get(5)?,
        image_path: row.get(6)?,
        has_audio_blob: audio_blob_id.is_some(),
        has_image_blob: image_blob_id.is_some(),
        audio_blob_id,
        image_blob_id,
        tags,
        serialized_entry_json: row.get(8)?,
        profile: row.get(9)?,
        deleted_at,
        revision_count: revision_count.max(0) as usize,
    })
}

fn row_to_revision(row: &rusqlite::Row<'_>) -> rusqlite::Result<DraftRevision> {
    let reason_raw: String = row.get(3)?;
    let tags_raw: String = row.get(12)?;
    let tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
    Ok(DraftRevision {
        id: row.get(0)?,
        note_id: row.get(1)?,
        created_at: row.get(2)?,
        reason: DraftRevisionReason::from_db(&reason_raw),
        term: row.get(4)?,
        reading: row.get(5)?,
        definition: row.get(6)?,
        sentence: row.get(7)?,
        audio_path: row.get(8)?,
        image_path: row.get(9)?,
        audio_blob_id: row.get(10)?,
        image_blob_id: row.get(11)?,
        tags,
        serialized_entry_json: row.get(13)?,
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

fn insert_blob(
    conn: &Connection,
    kind: DraftMediaKind,
    filename: &str,
    data: &[u8],
) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO pending_note_blobs (kind, filename, data) VALUES (?1, ?2, ?3)",
        params![kind.as_str(), filename, data],
    )?;
    Ok(conn.last_insert_rowid())
}

fn set_note_media_blob(
    conn: &Connection,
    note_id: i64,
    kind: DraftMediaKind,
    blob_id: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO pending_note_media (note_id, kind, blob_id)
         VALUES (?1, ?2, ?3)",
        params![note_id, kind.as_str(), blob_id],
    )?;
    Ok(())
}

fn clear_note_media(
    conn: &Connection,
    note_id: i64,
    kind: DraftMediaKind,
) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM pending_note_media WHERE note_id = ?1 AND kind = ?2",
        params![note_id, kind.as_str()],
    )?;
    Ok(())
}

fn gc_orphan_blobs(conn: &Connection) -> rusqlite::Result<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM pending_note_blobs
         WHERE id NOT IN (
             SELECT blob_id FROM pending_note_media
             UNION SELECT audio_blob_id FROM pending_note_revisions WHERE audio_blob_id IS NOT NULL
             UNION SELECT image_blob_id FROM pending_note_revisions WHERE image_blob_id IS NOT NULL
         )",
    )?;
    let orphan_ids: Vec<i64> = stmt
        .query_map([], |row| row.get(0))?
        .filter_map(Result::ok)
        .collect();
    if !orphan_ids.is_empty() {
        conn.execute(
            "DELETE FROM pending_note_blobs
             WHERE id NOT IN (
                 SELECT blob_id FROM pending_note_media
                 UNION SELECT audio_blob_id FROM pending_note_revisions WHERE audio_blob_id IS NOT NULL
                 UNION SELECT image_blob_id FROM pending_note_revisions WHERE image_blob_id IS NOT NULL
             )",
            [],
        )?;
    }
    Ok(orphan_ids)
}

fn remove_blob_preview_files(blob_ids: &[i64]) {
    if blob_ids.is_empty() {
        return;
    }
    let preview_dir = draft_preview_dir();
    let Ok(entries) = fs::read_dir(&preview_dir) else {
        return;
    };
    let prefixes: Vec<String> = blob_ids.iter().map(|id| format!("blob_{id}_")).collect();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let s = name.to_string_lossy();
        if prefixes.iter().any(|p| s.starts_with(p)) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn snapshot_note_tx(
    conn: &Connection,
    note_id: i64,
    reason: DraftRevisionReason,
) -> rusqlite::Result<Option<i64>> {
    #[allow(clippy::type_complexity)]
    let existing: Option<(
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
        Option<i64>,
        Option<i64>,
    )> = conn
        .query_row(
            "SELECT p.term, p.reading, p.definition, p.sentence, p.audio_path, p.image_path, p.tags_json,
                    (SELECT m.blob_id FROM pending_note_media m WHERE m.note_id = p.id AND m.kind = 'audio'),
                    (SELECT m.blob_id FROM pending_note_media m WHERE m.note_id = p.id AND m.kind = 'image')
             FROM pending_notes p
             WHERE p.id = ?1 AND p.deleted_at IS NULL",
            params![note_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                ))
            },
        )
        .optional()?;

    let Some((
        term,
        reading,
        definition,
        sentence,
        audio_path,
        image_path,
        tags_json,
        audio_blob_id,
        image_blob_id,
    )) = existing
    else {
        return Ok(None);
    };

    conn.execute(
        "INSERT INTO pending_note_revisions
            (note_id, created_at, reason, term, reading, definition, sentence, audio_path, image_path,
             audio_blob_id, image_blob_id, tags_json, serialized_entry_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL)",
        params![
            note_id,
            unix_now_secs(),
            reason.as_str(),
            term,
            reading,
            definition,
            sentence,
            audio_path,
            image_path,
            audio_blob_id,
            image_blob_id,
            tags_json,
        ],
    )?;
    let rev_id = conn.last_insert_rowid();

    conn.execute(
        "DELETE FROM pending_note_revisions
         WHERE note_id = ?1
           AND id NOT IN (
               SELECT id FROM pending_note_revisions
               WHERE note_id = ?1
               ORDER BY id DESC
               LIMIT ?2
           )",
        params![note_id, MAX_REVISIONS_PER_NOTE as i64],
    )?;

    Ok(Some(rev_id))
}

fn query_draft_by_id(conn: &Connection, id: i64, active_only: bool) -> rusqlite::Result<Option<DraftNote>> {
    let sql = if active_only {
        format!(
            "SELECT {DRAFT_SELECT_COLS} FROM pending_notes p WHERE p.id = ?1 AND p.deleted_at IS NULL"
        )
    } else {
        format!("SELECT {DRAFT_SELECT_COLS} FROM pending_notes p WHERE p.id = ?1")
    };
    conn.query_row(&sql, params![id], row_to_draft).optional()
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
                let blob_id = insert_blob(conn, DraftMediaKind::Audio, &media.filename, &media.data)?;
                set_note_media_blob(conn, note_id, DraftMediaKind::Audio, blob_id)?;
            }
        }
        if !has_image {
            if let Some(media) = read_media_from_path(image_path.as_deref(), "image.bin") {
                let blob_id = insert_blob(conn, DraftMediaKind::Image, &media.filename, &media.data)?;
                set_note_media_blob(conn, note_id, DraftMediaKind::Image, blob_id)?;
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

    fn init_conn(mut conn: Connection) -> anyhow::Result<Self> {
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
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
                profile TEXT NOT NULL DEFAULT 'Default',
                deleted_at INTEGER
            )",
            [],
        )?;

        let (has_profile_col, has_deleted_at_col) = {
            let mut stmt = conn.prepare("PRAGMA table_info(pending_notes)")?;
            let cols = stmt.query_map([], |row| row.get::<_, String>(1))?;
            let mut has_profile = false;
            let mut has_deleted_at = false;
            for col in cols {
                match col?.as_str() {
                    "profile" => has_profile = true,
                    "deleted_at" => has_deleted_at = true,
                    _ => {}
                }
            }
            (has_profile, has_deleted_at)
        };
        if !has_profile_col {
            conn.execute(
                "ALTER TABLE pending_notes ADD COLUMN profile TEXT NOT NULL DEFAULT 'Default'",
                [],
            )?;
        }
        if !has_deleted_at_col {
            conn.execute("ALTER TABLE pending_notes ADD COLUMN deleted_at INTEGER", [])?;
        }

        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_pending_notes_profile ON pending_notes (profile)",
            [],
        )?;
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_pending_notes_profile_deleted ON pending_notes (profile, deleted_at)",
            [],
        )?;

        conn.execute(
            "CREATE TABLE IF NOT EXISTS pending_note_blobs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                filename TEXT NOT NULL,
                data BLOB NOT NULL
            )",
            [],
        )?;

        let media_cols: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(pending_note_media)")?;
            let cols = stmt
                .query_map([], |row| row.get::<_, String>(1))?
                .filter_map(Result::ok)
                .collect();
            cols
        };

        if media_cols.is_empty() {
            conn.execute(
                "CREATE TABLE IF NOT EXISTS pending_note_media (
                    note_id INTEGER NOT NULL,
                    kind TEXT NOT NULL,
                    blob_id INTEGER NOT NULL,
                    PRIMARY KEY (note_id, kind),
                    FOREIGN KEY (note_id) REFERENCES pending_notes(id) ON DELETE CASCADE,
                    FOREIGN KEY (blob_id) REFERENCES pending_note_blobs(id)
                )",
                [],
            )?;
        } else if !media_cols.iter().any(|c| c == "blob_id") {
            let tx = conn.transaction()?;
            let legacy_rows: Vec<(i64, String, String, Vec<u8>)> = {
                let mut stmt = tx.prepare(
                    "SELECT note_id, kind, filename, data FROM pending_note_media",
                )?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                    })?
                    .filter_map(Result::ok)
                    .collect();
                rows
            };
            tx.execute("DROP TABLE pending_note_media", [])?;
            tx.execute(
                "CREATE TABLE pending_note_media (
                    note_id INTEGER NOT NULL,
                    kind TEXT NOT NULL,
                    blob_id INTEGER NOT NULL,
                    PRIMARY KEY (note_id, kind),
                    FOREIGN KEY (note_id) REFERENCES pending_notes(id) ON DELETE CASCADE,
                    FOREIGN KEY (blob_id) REFERENCES pending_note_blobs(id)
                )",
                [],
            )?;
            for (note_id, kind, filename, data) in legacy_rows {
                tx.execute(
                    "INSERT INTO pending_note_blobs (kind, filename, data) VALUES (?1, ?2, ?3)",
                    params![kind, filename, data],
                )?;
                let blob_id = tx.last_insert_rowid();
                tx.execute(
                    "INSERT OR REPLACE INTO pending_note_media (note_id, kind, blob_id)
                     VALUES (?1, ?2, ?3)",
                    params![note_id, kind, blob_id],
                )?;
            }
            tx.commit()?;
        }

        conn.execute(
            "CREATE TABLE IF NOT EXISTS pending_note_revisions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                note_id INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                reason TEXT NOT NULL,
                term TEXT NOT NULL,
                reading TEXT NOT NULL,
                definition TEXT NOT NULL,
                sentence TEXT,
                audio_path TEXT,
                image_path TEXT,
                audio_blob_id INTEGER REFERENCES pending_note_blobs(id),
                image_blob_id INTEGER REFERENCES pending_note_blobs(id),
                tags_json TEXT NOT NULL,
                serialized_entry_json TEXT,
                FOREIGN KEY (note_id) REFERENCES pending_notes(id) ON DELETE CASCADE
            )",
            [],
        )?;
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_pending_note_revisions_note
             ON pending_note_revisions (note_id, id DESC)",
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

        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO pending_notes
                (term, reading, definition, sentence, audio_path, image_path, tags_json, serialized_entry_json, profile, deleted_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL)",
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
        let id = tx.last_insert_rowid();
        if let Some(media) = audio_media {
            let blob_id = insert_blob(&tx, DraftMediaKind::Audio, &media.filename, &media.data)?;
            set_note_media_blob(&tx, id, DraftMediaKind::Audio, blob_id)?;
        }
        if let Some(media) = image_media {
            let blob_id = insert_blob(&tx, DraftMediaKind::Image, &media.filename, &media.data)?;
            set_note_media_blob(&tx, id, DraftMediaKind::Image, blob_id)?;
        }
        tx.commit()?;
        self.drafted_cache.store(Arc::new(query_drafted_cache(&conn)));
        Ok(id)
    }

    /// Persists or replaces a binary media blob for an existing active draft note.
    pub fn put_media(
        &self,
        note_id: i64,
        kind: DraftMediaKind,
        filename: &str,
        data: &[u8],
    ) -> anyhow::Result<()> {
        let orphan_blobs = {
            let mut conn = self.conn.lock();
            let tx = conn.transaction()?;
            if snapshot_note_tx(&tx, note_id, DraftRevisionReason::MediaUpdate)?.is_none() {
                return Ok(());
            }
            let blob_id = insert_blob(&tx, kind, filename, data)?;
            set_note_media_blob(&tx, note_id, kind, blob_id)?;
            let orphan_blobs = gc_orphan_blobs(&tx)?;
            tx.commit()?;
            orphan_blobs
        };
        remove_blob_preview_files(&orphan_blobs);
        Ok(())
    }

    /// Fetches a persisted binary media blob by `blob_id`, if present.
    pub fn get_blob(&self, blob_id: i64) -> anyhow::Result<Option<StoredMedia>> {
        let conn = self.conn.lock();
        let res = conn
            .query_row(
                "SELECT filename, data FROM pending_note_blobs WHERE id = ?1",
                params![blob_id],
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

    /// Fetches a persisted binary media blob for `note_id` and `kind`, if present.
    pub fn get_media(
        &self,
        note_id: i64,
        kind: DraftMediaKind,
    ) -> anyhow::Result<Option<StoredMedia>> {
        let conn = self.conn.lock();
        let res = conn
            .query_row(
                "SELECT b.filename, b.data
                 FROM pending_note_media m
                 JOIN pending_note_blobs b ON b.id = m.blob_id
                 WHERE m.note_id = ?1 AND m.kind = ?2",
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

    /// Materializes a persisted SQLite media blob by `blob_id` into an immutable preview cache file.
    pub fn materialize_blob_file(
        &self,
        blob_id: i64,
        kind: DraftMediaKind,
    ) -> anyhow::Result<Option<PathBuf>> {
        let Some(media) = self.get_blob(blob_id)? else {
            return Ok(None);
        };
        let preview_dir = draft_preview_dir();
        fs::create_dir_all(&preview_dir)?;
        let default_name = match kind {
            DraftMediaKind::Audio => "audio.mp3",
            DraftMediaKind::Image => "image.bin",
        };
        let safe_name = sanitize_preview_filename(&media.filename, default_name);
        let out_path = preview_dir.join(format!("blob_{blob_id}_{safe_name}"));
        let needs_write = match fs::metadata(&out_path) {
            Ok(meta) => meta.len() != media.data.len() as u64,
            Err(_) => true,
        };
        if needs_write {
            fs::write(&out_path, &media.data)?;
        }
        Ok(Some(out_path))
    }

    /// Ensures a local file exists for UI preview/playback, materializing the persisted SQLite
    /// blob into a cache file if present (or falling back to `fallback_path` when still on disk).
    pub fn materialize_media_file(
        &self,
        note_id: i64,
        kind: DraftMediaKind,
        fallback_path: Option<&str>,
    ) -> anyhow::Result<Option<PathBuf>> {
        let blob_id: Option<i64> = {
            let conn = self.conn.lock();
            conn.query_row(
                "SELECT blob_id FROM pending_note_media WHERE note_id = ?1 AND kind = ?2",
                params![note_id, kind.as_str()],
                |row| row.get(0),
            )
            .optional()?
        };
        if let Some(blob_id) = blob_id {
            if let Some(path) = self.materialize_blob_file(blob_id, kind)? {
                return Ok(Some(path));
            }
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

    /// Returns all active queued drafts across all profiles ordered newest-first.
    pub fn list_all(&self) -> anyhow::Result<Vec<DraftNote>> {
        let conn = self.conn.lock();
        let sql = format!(
            "SELECT {DRAFT_SELECT_COLS}
             FROM pending_notes p
             WHERE p.deleted_at IS NULL
             ORDER BY p.id DESC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_draft)?;

        let mut notes = Vec::new();
        for row in rows {
            notes.push(row?);
        }
        Ok(notes)
    }

    /// Returns active queued drafts for `profile` ordered newest-first.
    pub fn list_for_profile(&self, profile: &str) -> anyhow::Result<Vec<DraftNote>> {
        let profile = normalize_profile(Some(profile));
        let conn = self.conn.lock();
        let sql = format!(
            "SELECT {DRAFT_SELECT_COLS}
             FROM pending_notes p
             WHERE p.profile = ?1 AND p.deleted_at IS NULL
             ORDER BY p.id DESC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![profile], row_to_draft)?;

        let mut notes = Vec::new();
        for row in rows {
            notes.push(row?);
        }
        Ok(notes)
    }

    /// Returns soft-deleted drafts for `profile` ordered most-recently-deleted-first.
    pub fn list_deleted_for_profile(&self, profile: &str) -> anyhow::Result<Vec<DraftNote>> {
        let profile = normalize_profile(Some(profile));
        let conn = self.conn.lock();
        let sql = format!(
            "SELECT {DRAFT_SELECT_COLS}
             FROM pending_notes p
             WHERE p.profile = ?1 AND p.deleted_at IS NOT NULL
             ORDER BY p.deleted_at DESC, p.id DESC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![profile], row_to_draft)?;

        let mut notes = Vec::new();
        for row in rows {
            notes.push(row?);
        }
        Ok(notes)
    }

    /// Updates a draft's `term` and `sentence` in place, optionally recording a prior snapshot.
    ///
    /// Returns `Ok(true)` if the row existed and changed, or `Ok(false)` if missing/unchanged.
    pub fn update_term_and_sentence_with_history(
        &self,
        id: i64,
        term: &str,
        sentence: Option<&str>,
        record_history: bool,
    ) -> anyhow::Result<bool> {
        let clean_sentence = sentence.map(str::trim).filter(|s| !s.is_empty());
        let orphan_blobs = {
            let mut conn = self.conn.lock();
            let tx = conn.transaction()?;
            let existing: Option<(String, Option<String>)> = tx
                .query_row(
                    "SELECT term, sentence FROM pending_notes WHERE id = ?1 AND deleted_at IS NULL",
                    params![id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((prev_term, prev_sentence)) = existing else {
                return Ok(false);
            };
            if prev_term == term && prev_sentence.as_deref() == clean_sentence {
                return Ok(false);
            }

            if record_history {
                snapshot_note_tx(&tx, id, DraftRevisionReason::ManualEdit)?;
            }

            tx.execute(
                "UPDATE pending_notes SET term = ?1, sentence = ?2 WHERE id = ?3",
                params![term, clean_sentence, id],
            )?;
            let orphan_blobs = gc_orphan_blobs(&tx)?;
            tx.commit()?;
            self.drafted_cache.store(Arc::new(query_drafted_cache(&conn)));
            orphan_blobs
        };
        remove_blob_preview_files(&orphan_blobs);
        Ok(true)
    }

    /// Updates a draft's `term` and `sentence` in place, recording a revision snapshot first.
    pub fn update_term_and_sentence(
        &self,
        id: i64,
        term: &str,
        sentence: Option<&str>,
    ) -> anyhow::Result<()> {
        let _ = self.update_term_and_sentence_with_history(id, term, sentence, true)?;
        Ok(())
    }

    /// Returns the newest active draft row ID for `profile`, if any.
    pub fn latest_id_for_profile(&self, profile: &str) -> anyhow::Result<Option<i64>> {
        let profile = normalize_profile(Some(profile));
        let conn = self.conn.lock();
        let id = conn
            .query_row(
                "SELECT id FROM pending_notes WHERE profile = ?1 AND deleted_at IS NULL ORDER BY id DESC LIMIT 1",
                params![profile],
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        Ok(id)
    }

    /// Updates an existing active draft's sentence, media blobs/paths, and tags in place,
    /// recording a revision snapshot beforehand whenever any field or media changes.
    ///
    /// Preserves existing values when incoming fields are `None` or empty, and returns
    /// `Ok(Some(term))` if the active draft row exists or `Ok(None)` if not found.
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

        let (term, orphan_blobs) = {
            let mut conn = self.conn.lock();
            let tx = conn.transaction()?;
            let existing: Option<(String, Option<String>, Option<String>, Option<String>, String)> =
                tx.query_row(
                    "SELECT term, sentence, audio_path, image_path, tags_json
                     FROM pending_notes
                     WHERE id = ?1 AND deleted_at IS NULL",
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
                .or_else(|| prev_sentence.clone());
            let next_audio_path = clean_audio_path
                .map(ToOwned::to_owned)
                .or_else(|| prev_audio_path.clone());
            let next_image_path = clean_image_path
                .map(ToOwned::to_owned)
                .or_else(|| prev_image_path.clone());

            let prev_tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
            let mut merged_tags = prev_tags.clone();
            for tag in extra_tags {
                let trimmed = tag.trim();
                if !trimmed.is_empty() && !merged_tags.iter().any(|t| t == trimmed) {
                    merged_tags.push(trimmed.to_string());
                }
            }
            let tags_json = serde_json::to_string(&merged_tags)?;

            let changed = next_sentence != prev_sentence
                || next_audio_path != prev_audio_path
                || next_image_path != prev_image_path
                || merged_tags != prev_tags
                || audio_media.is_some()
                || image_media.is_some();

            if !changed {
                return Ok(Some(term));
            }

            snapshot_note_tx(&tx, id, DraftRevisionReason::ExtensionUpdate)?;

            tx.execute(
                "UPDATE pending_notes
                 SET sentence = ?1, audio_path = ?2, image_path = ?3, tags_json = ?4
                 WHERE id = ?5",
                params![next_sentence, next_audio_path, next_image_path, tags_json, id],
            )?;

            if let Some(media) = audio_media.as_ref() {
                let blob_id = insert_blob(&tx, DraftMediaKind::Audio, &media.filename, &media.data)?;
                set_note_media_blob(&tx, id, DraftMediaKind::Audio, blob_id)?;
            }
            if let Some(media) = image_media.as_ref() {
                let blob_id = insert_blob(&tx, DraftMediaKind::Image, &media.filename, &media.data)?;
                set_note_media_blob(&tx, id, DraftMediaKind::Image, blob_id)?;
            }
            let orphan_blobs = gc_orphan_blobs(&tx)?;
            tx.commit()?;
            (term, orphan_blobs)
        };

        remove_blob_preview_files(&orphan_blobs);

        Ok(Some(term))
    }

    /// Lists saved point-in-time revisions for `note_id`, ordered newest-first.
    pub fn list_revisions(&self, note_id: i64) -> anyhow::Result<Vec<DraftRevision>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, note_id, created_at, reason, term, reading, definition, sentence,
                    audio_path, image_path, audio_blob_id, image_blob_id, tags_json, serialized_entry_json
             FROM pending_note_revisions
             WHERE note_id = ?1
             ORDER BY id DESC",
        )?;
        let rows = stmt.query_map(params![note_id], row_to_revision)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Restores an active draft note to a previously captured revision, snapshotting the
    /// current state first so the restore itself can be undone.
    pub fn restore_revision(
        &self,
        note_id: i64,
        revision_id: i64,
    ) -> anyhow::Result<Option<DraftNote>> {
        let (restored, orphan_blobs) = {
            let mut conn = self.conn.lock();
            let tx = conn.transaction()?;
            let rev: Option<DraftRevision> = tx
                .query_row(
                    "SELECT id, note_id, created_at, reason, term, reading, definition, sentence,
                            audio_path, image_path, audio_blob_id, image_blob_id, tags_json, serialized_entry_json
                     FROM pending_note_revisions
                     WHERE id = ?1 AND note_id = ?2",
                    params![revision_id, note_id],
                    row_to_revision,
                )
                .optional()?;
            let Some(rev) = rev else {
                return Ok(None);
            };

            if snapshot_note_tx(&tx, note_id, DraftRevisionReason::Restore)?.is_none() {
                return Ok(None);
            }

            let tags_json = serde_json::to_string(&rev.tags)?;
            tx.execute(
                "UPDATE pending_notes
                 SET term = ?1,
                     reading = ?2,
                     definition = ?3,
                     sentence = ?4,
                     audio_path = ?5,
                     image_path = ?6,
                     tags_json = ?7,
                     serialized_entry_json = COALESCE(?8, serialized_entry_json)
                 WHERE id = ?9 AND deleted_at IS NULL",
                params![
                    rev.term,
                    rev.reading,
                    rev.definition,
                    rev.sentence,
                    rev.audio_path,
                    rev.image_path,
                    tags_json,
                    rev.serialized_entry_json,
                    note_id,
                ],
            )?;

            match rev.audio_blob_id {
                Some(blob_id) => set_note_media_blob(&tx, note_id, DraftMediaKind::Audio, blob_id)?,
                None => clear_note_media(&tx, note_id, DraftMediaKind::Audio)?,
            }
            match rev.image_blob_id {
                Some(blob_id) => set_note_media_blob(&tx, note_id, DraftMediaKind::Image, blob_id)?,
                None => clear_note_media(&tx, note_id, DraftMediaKind::Image)?,
            }

            let orphan_blobs = gc_orphan_blobs(&tx)?;
            let restored = query_draft_by_id(&tx, note_id, true)?;
            tx.commit()?;
            self.drafted_cache.store(Arc::new(query_drafted_cache(&conn)));
            (restored, orphan_blobs)
        };
        remove_blob_preview_files(&orphan_blobs);
        Ok(restored)
    }

    /// Moves an active draft note to Recently Deleted, preserving its revisions and media blobs.
    pub fn soft_delete(&self, id: i64) -> anyhow::Result<bool> {
        let (deleted, orphan_blobs) = {
            let mut conn = self.conn.lock();
            let tx = conn.transaction()?;
            let profile: Option<String> = tx
                .query_row(
                    "SELECT profile FROM pending_notes WHERE id = ?1 AND deleted_at IS NULL",
                    params![id],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(profile) = profile else {
                return Ok(false);
            };

            tx.execute(
                "UPDATE pending_notes SET deleted_at = ?1 WHERE id = ?2",
                params![unix_now_secs(), id],
            )?;

            tx.execute(
                "DELETE FROM pending_notes
                 WHERE profile = ?1
                   AND deleted_at IS NOT NULL
                   AND id NOT IN (
                       SELECT id FROM pending_notes
                       WHERE profile = ?1 AND deleted_at IS NOT NULL
                       ORDER BY deleted_at DESC, id DESC
                       LIMIT ?2
                   )",
                params![profile, MAX_DELETED_NOTES_PER_PROFILE as i64],
            )?;

            let orphan_blobs = gc_orphan_blobs(&tx)?;
            tx.commit()?;
            self.drafted_cache.store(Arc::new(query_drafted_cache(&conn)));
            (true, orphan_blobs)
        };
        remove_blob_preview_files(&orphan_blobs);
        Ok(deleted)
    }

    /// Restores a soft-deleted draft note back to the active queue.
    pub fn restore_deleted(&self, id: i64) -> anyhow::Result<Option<DraftNote>> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let updated = tx.execute(
            "UPDATE pending_notes SET deleted_at = NULL WHERE id = ?1 AND deleted_at IS NOT NULL",
            params![id],
        )?;
        if updated == 0 {
            return Ok(None);
        }
        let restored = query_draft_by_id(&tx, id, true)?;
        tx.commit()?;
        self.drafted_cache.store(Arc::new(query_drafted_cache(&conn)));
        Ok(restored)
    }

    /// Permanently removes all soft-deleted drafts for `profile`, returning the count removed.
    pub fn purge_deleted_for_profile(&self, profile: &str) -> anyhow::Result<usize> {
        let profile = normalize_profile(Some(profile));
        let (removed, orphan_blobs) = {
            let mut conn = self.conn.lock();
            let tx = conn.transaction()?;
            let removed = tx.execute(
                "DELETE FROM pending_notes WHERE profile = ?1 AND deleted_at IS NOT NULL",
                params![profile],
            )?;
            let orphan_blobs = gc_orphan_blobs(&tx)?;
            tx.commit()?;
            (removed, orphan_blobs)
        };
        remove_blob_preview_files(&orphan_blobs);
        Ok(removed)
    }

    /// Permanently removes a draft by row ID (along with its revisions, orphaned media blobs,
    /// and preview cache files).
    pub fn delete(&self, id: i64) -> anyhow::Result<()> {
        let orphan_blobs = {
            let mut conn = self.conn.lock();
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM pending_note_media WHERE note_id = ?1", params![id])?;
            tx.execute("DELETE FROM pending_notes WHERE id = ?1", params![id])?;
            let orphan_blobs = gc_orphan_blobs(&tx)?;
            tx.commit()?;
            self.drafted_cache.store(Arc::new(query_drafted_cache(&conn)));
            orphan_blobs
        };

        remove_blob_preview_files(&orphan_blobs);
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

    /// Returns the total number of active queued drafts across all profiles.
    pub fn count(&self) -> usize {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT COUNT(*) FROM pending_notes WHERE deleted_at IS NULL",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as usize
    }

    /// Returns the number of active queued drafts for `profile`.
    pub fn count_for_profile(&self, profile: &str) -> usize {
        let profile = normalize_profile(Some(profile));
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT COUNT(*) FROM pending_notes WHERE profile = ?1 AND deleted_at IS NULL",
            params![profile],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as usize
    }

    /// Returns the number of soft-deleted drafts in Recently Deleted for `profile`.
    pub fn count_deleted_for_profile(&self, profile: &str) -> usize {
        let profile = normalize_profile(Some(profile));
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT COUNT(*) FROM pending_notes WHERE profile = ?1 AND deleted_at IS NOT NULL",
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
    let Ok(mut stmt) =
        conn.prepare("SELECT DISTINCT profile, term FROM pending_notes WHERE deleted_at IS NULL")
    else {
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

    #[test]
    fn extension_overwrite_snapshots_and_restore_restores_text_media_and_clears_absent_media() {
        use super::{DraftMediaKind, DraftRevisionReason};

        let dir = std::env::temp_dir().join(format!(
            "yomichan_draft_rev_restore_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let audio_v1 = dir.join("v1.mp3");
        let audio_v2 = dir.join("v2.mp3");
        let image_v2 = dir.join("v2.webp");
        std::fs::write(&audio_v1, b"AUDIO_V1").unwrap();
        std::fs::write(&audio_v2, b"AUDIO_V2").unwrap();
        std::fs::write(&image_v2, b"IMAGE_V2").unwrap();

        let db = PendingNotesDb::in_memory().expect("in-memory db");
        let id = db
            .insert_payload(&DraftNotePayload {
                term: "agua".to_string(),
                reading: String::new(),
                definition: "water".to_string(),
                sentence: Some("Original sentence".to_string()),
                audio_path: Some(audio_v1.to_string_lossy().into_owned()),
                image_path: None,
                tags: vec!["base".to_string()],
                serialized_entry_json: Some("{\"keep\":true}".to_string()),
                profile: Some("Spanish".to_string()),
            })
            .expect("insert");

        // No-op extension update creates no revision
        db.update_media_and_sentence(id, Some("   "), None, None, &["base".to_string()])
            .expect("noop update");
        assert!(db.list_revisions(id).unwrap().is_empty());

        // Overwrite with v2 audio, v2 image, and new sentence
        db.update_media_and_sentence(
            id,
            Some("Accidental overwrite sentence"),
            Some(audio_v2.to_string_lossy().as_ref()),
            Some(image_v2.to_string_lossy().as_ref()),
            &["mpv".to_string()],
        )
        .expect("overwrite");

        let revs = db.list_revisions(id).unwrap();
        assert_eq!(revs.len(), 1);
        assert_eq!(revs[0].reason, DraftRevisionReason::ExtensionUpdate);
        assert_eq!(revs[0].sentence.as_deref(), Some("Original sentence"));
        assert_eq!(revs[0].tags, vec!["base".to_string()]);
        assert!(revs[0].audio_blob_id.is_some());
        assert!(revs[0].image_blob_id.is_none());

        // Restore v1: brings back v1 audio & sentence, clears v2 image, snapshots v2 as Restore
        let restored = db
            .restore_revision(id, revs[0].id)
            .expect("restore")
            .expect("restored draft");
        assert_eq!(restored.sentence.as_deref(), Some("Original sentence"));
        assert_eq!(restored.tags, vec!["base".to_string()]);
        assert_eq!(
            restored.serialized_entry_json.as_deref(),
            Some("{\"keep\":true}")
        );
        assert!(restored.has_audio_blob);
        assert!(!restored.has_image_blob);
        assert_eq!(
            db.get_media(id, DraftMediaKind::Audio).unwrap().unwrap().data,
            b"AUDIO_V1"
        );
        assert!(db.get_media(id, DraftMediaKind::Image).unwrap().is_none());

        // Undo the restore itself!
        let revs_after = db.list_revisions(id).unwrap();
        assert_eq!(revs_after.len(), 2);
        assert_eq!(revs_after[0].reason, DraftRevisionReason::Restore);
        let re_restored = db
            .restore_revision(id, revs_after[0].id)
            .expect("re-restore")
            .expect("draft");
        assert_eq!(
            re_restored.sentence.as_deref(),
            Some("Accidental overwrite sentence")
        );
        assert_eq!(
            db.get_media(id, DraftMediaKind::Image).unwrap().unwrap().data,
            b"IMAGE_V2"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manual_edit_coalescing_and_blob_deduplication() {
        let dir = std::env::temp_dir().join(format!(
            "yomichan_draft_coalesce_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let img = dir.join("frame.webp");
        std::fs::write(&img, b"IMAGE_BYTES").unwrap();

        let db = PendingNotesDb::in_memory().expect("in-memory db");
        let id = db
            .insert_payload(&DraftNotePayload {
                term: "casa".to_string(),
                reading: String::new(),
                definition: "house".to_string(),
                sentence: Some("Mi casa".to_string()),
                audio_path: None,
                image_path: Some(img.to_string_lossy().into_owned()),
                tags: Vec::new(),
                serialized_entry_json: None,
                profile: None,
            })
            .expect("insert");

        // First edit in session records snapshot
        assert!(
            db.update_term_and_sentence_with_history(id, "casa", Some("Mi casa nueva"), true)
                .unwrap()
        );
        // Subsequent keystrokes in same session coalesce without creating new revisions
        assert!(
            db.update_term_and_sentence_with_history(id, "casa", Some("Mi casa nueva!"), false)
                .unwrap()
        );
        assert!(
            db.update_term_and_sentence_with_history(id, "casas", Some("Mis casas"), false)
                .unwrap()
        );

        let revs = db.list_revisions(id).unwrap();
        assert_eq!(revs.len(), 1);
        assert_eq!(revs[0].term, "casa");
        assert_eq!(revs[0].sentence.as_deref(), Some("Mi casa"));

        // Blob was NOT duplicated across text edits
        let blob_count: i64 = db
            .conn
            .lock()
            .query_row("SELECT COUNT(*) FROM pending_note_blobs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(blob_count, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn revision_cap_prunes_oldest_and_garbage_collects_orphan_blobs() {
        use super::{DraftMediaKind, MAX_REVISIONS_PER_NOTE};

        let db = PendingNotesDb::in_memory().expect("in-memory db");
        let id = db
            .insert_payload(&sample_payload("tiempo", None))
            .expect("insert");

        for i in 0..(MAX_REVISIONS_PER_NOTE + 5) {
            db.put_media(
                id,
                DraftMediaKind::Audio,
                &format!("clip_{i}.mp3"),
                format!("BYTES_{i}").as_bytes(),
            )
            .expect("put media");
        }

        let revs = db.list_revisions(id).unwrap();
        assert_eq!(revs.len(), MAX_REVISIONS_PER_NOTE);

        // Live media holds 1 blob + 25 revisions hold 25 distinct blobs = 26 total;
        // the 5 pruned blobs must have been garbage-collected.
        let blob_count: i64 = db
            .conn
            .lock()
            .query_row("SELECT COUNT(*) FROM pending_note_blobs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(blob_count, (MAX_REVISIONS_PER_NOTE + 1) as i64);
    }

    #[test]
    fn soft_delete_list_restore_and_purge_lifecycle() {
        let db = PendingNotesDb::in_memory().expect("in-memory db");
        let id1 = db
            .insert_payload(&sample_payload("sol", Some("Spanish")))
            .expect("insert 1");
        let id2 = db
            .insert_payload(&sample_payload("luna", Some("Spanish")))
            .expect("insert 2");
        db.update_term_and_sentence(id1, "sol", Some("El sol brilla"))
            .expect("edit 1");

        assert!(db.soft_delete(id1).expect("soft delete"));
        assert!(!db.soft_delete(id1).expect("already deleted"));

        // Excluded from active queries, cache, and extension updates
        assert_eq!(db.count_for_profile("Spanish"), 1);
        assert_eq!(db.count_deleted_for_profile("Spanish"), 1);
        assert_eq!(db.latest_id_for_profile("Spanish").unwrap(), Some(id2));
        assert!(!db.drafted_terms_for_profile("Spanish").contains("sol"));
        assert!(
            db.update_media_and_sentence(id1, Some("nope"), None, None, &[])
                .unwrap()
                .is_none()
        );

        let deleted = db.list_deleted_for_profile("Spanish").unwrap();
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].id, id1);
        assert!(deleted[0].deleted_at.is_some());
        assert_eq!(deleted[0].revision_count, 1);

        // Restore brings it back with its revision history intact
        let restored = db.restore_deleted(id1).unwrap().expect("restored");
        assert_eq!(restored.deleted_at, None);
        assert_eq!(restored.revision_count, 1);
        assert_eq!(db.count_for_profile("Spanish"), 2);
        assert_eq!(db.count_deleted_for_profile("Spanish"), 0);
        assert!(db.drafted_terms_for_profile("Spanish").contains("sol"));

        // Soft-delete again and purge
        assert!(db.soft_delete(id1).unwrap());
        let purged = db.purge_deleted_for_profile("Spanish").unwrap();
        assert_eq!(purged, 1);
        assert_eq!(db.count_deleted_for_profile("Spanish"), 0);
        assert!(db.list_revisions(id1).unwrap().is_empty());
    }

    #[test]
    fn migrates_legacy_media_table_to_deduped_blobs_and_adds_deleted_at() {
        use super::DraftMediaKind;

        let dir = std::env::temp_dir().join(format!(
            "yomichan_draft_legacy_media_{}_{}",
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
                    serialized_entry_json TEXT,
                    profile TEXT NOT NULL DEFAULT 'Default'
                )",
                [],
            )
            .unwrap();
            conn.execute(
                "CREATE TABLE pending_note_media (
                    note_id INTEGER NOT NULL,
                    kind TEXT NOT NULL,
                    filename TEXT NOT NULL,
                    data BLOB NOT NULL,
                    PRIMARY KEY (note_id, kind)
                )",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO pending_notes
                    (term, reading, definition, sentence, audio_path, image_path, tags_json, serialized_entry_json, profile)
                 VALUES ('fuego', '', 'fire', 'El fuego', NULL, NULL, '[]', NULL, 'Spanish')",
                [],
            )
            .unwrap();
            let nid = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO pending_note_media (note_id, kind, filename, data)
                 VALUES (?1, 'audio', 'fuego.mp3', ?2)",
                rusqlite::params![nid, b"LEGACY_BLOB_AUDIO".as_slice()],
            )
            .unwrap();
        }

        let db = PendingNotesDb::open(&db_path).expect("open migrated db");
        let rows = db.list_for_profile("Spanish").unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].audio_blob_id.is_some());
        assert_eq!(rows[0].deleted_at, None);
        let stored = db.get_media(rows[0].id, DraftMediaKind::Audio).unwrap().unwrap();
        assert_eq!(stored.filename, "fuego.mp3");
        assert_eq!(stored.data, b"LEGACY_BLOB_AUDIO");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
