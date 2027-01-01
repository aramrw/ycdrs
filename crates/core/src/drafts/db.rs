use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use arc_swap::ArcSwap;
#[cfg(feature = "gpui")]
use gpui_kit::Global;
use parking_lot::Mutex;
use rapidhash::{HashMapExt as _, HashSetExt as _};
use rusqlite::{Connection, OptionalExtension as _, params};
use ycdrs_ipc::DraftNotePayload;
use yomichan_rs::TermDictionaryEntry;

use crate::{FastHashMap, FastHashSet};

use super::media::{
    backfill_existing_media_files, clear_note_media, draft_preview_dir, gc_orphan_blobs,
    insert_blob, read_media_from_path, remove_blob_preview_files, sanitize_preview_filename,
    set_note_media_blob,
};
use super::types::{
    DraftMediaKind, DraftNote, DraftRevision, DraftRevisionReason, StoredMedia, payload_from_entry,
};
use super::{MAX_DELETED_NOTES_PER_PROFILE, MAX_REVISIONS_PER_NOTE, normalize_profile, unix_now_secs};

type DraftedTermsByProfile = FastHashMap<String, Arc<FastHashSet<String>>>;

static EMPTY_DRAFTED_TERMS: LazyLock<Arc<FastHashSet<String>>> =
    LazyLock::new(|| Arc::new(FastHashSet::new()));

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
        Option<String>,
    )> = conn
        .query_row(
            "SELECT p.term, p.reading, p.definition, p.sentence, p.audio_path, p.image_path, p.tags_json,
                    (SELECT m.blob_id FROM pending_note_media m WHERE m.note_id = p.id AND m.kind = 'audio'),
                    (SELECT m.blob_id FROM pending_note_media m WHERE m.note_id = p.id AND m.kind = 'image'),
                    p.serialized_entry_json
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
                    row.get(9)?,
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
        serialized_entry_json,
    )) = existing
    else {
        return Ok(None);
    };

    conn.execute(
        "INSERT INTO pending_note_revisions
            (note_id, created_at, reason, term, reading, definition, sentence, audio_path, image_path,
             audio_blob_id, image_blob_id, tags_json, serialized_entry_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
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
            serialized_entry_json,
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


/// Thread-safe SQLite store for pending Anki card drafts.
#[derive(Clone)]
pub struct PendingNotesDb {
    pub(super) conn: Arc<Mutex<Connection>>,
    drafted_cache: Arc<ArcSwap<DraftedTermsByProfile>>,
}

#[cfg(feature = "gpui")]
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

    /// Silently attaches prefetched [`DraftMediaKind::TermAudio`] bytes to an active draft
    /// without recording a revision snapshot, only when its current `term` still matches
    /// `expected_term` and no `TermAudio` blob is already stored.
    /// Returns `Ok(true)` if stored, `Ok(false)` if skipped.
    pub fn attach_term_audio_if_matching(
        &self,
        note_id: i64,
        expected_term: &str,
        filename: &str,
        data: &[u8],
    ) -> anyhow::Result<bool> {
        self.store_term_audio_if_matching(note_id, expected_term, filename, data, false)
    }

    /// Explicitly replaces [`DraftMediaKind::TermAudio`] bytes on an active draft without
    /// recording a revision snapshot, only when its current `term` still matches `expected_term`.
    /// Returns `Ok(true)` if stored, `Ok(false)` if skipped.
    pub fn replace_term_audio_if_matching(
        &self,
        note_id: i64,
        expected_term: &str,
        filename: &str,
        data: &[u8],
    ) -> anyhow::Result<bool> {
        self.store_term_audio_if_matching(note_id, expected_term, filename, data, true)
    }

    fn store_term_audio_if_matching(
        &self,
        note_id: i64,
        expected_term: &str,
        filename: &str,
        data: &[u8],
        overwrite: bool,
    ) -> anyhow::Result<bool> {
        let expected_trimmed = expected_term.trim();
        if expected_trimmed.is_empty() || data.is_empty() {
            return Ok(false);
        }

        let (attached, orphan_blobs) = {
            let mut conn = self.conn.lock();
            let tx = conn.transaction()?;
            let current_term: Option<String> = tx
                .query_row(
                    "SELECT term FROM pending_notes WHERE id = ?1 AND deleted_at IS NULL",
                    params![note_id],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(current_term) = current_term else {
                return Ok(false);
            };
            if current_term.trim() != expected_trimmed {
                return Ok(false);
            }

            if !overwrite {
                let already_exists: Option<i64> = tx
                    .query_row(
                        "SELECT 1 FROM pending_note_media WHERE note_id = ?1 AND kind = 'term_audio'",
                        params![note_id],
                        |row| row.get(0),
                    )
                    .optional()?;
                if already_exists.is_some() {
                    return Ok(false);
                }
            }

            let blob_id = insert_blob(&tx, DraftMediaKind::TermAudio, filename, data)?;
            set_note_media_blob(&tx, note_id, DraftMediaKind::TermAudio, blob_id)?;
            let orphan_blobs = gc_orphan_blobs(&tx)?;
            tx.commit()?;
            (true, orphan_blobs)
        };
        remove_blob_preview_files(&orphan_blobs);
        Ok(attached)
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
            DraftMediaKind::TermAudio => "term_audio.mp3",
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
            if prev_term.trim() != term.trim() {
                clear_note_media(&tx, id, DraftMediaKind::TermAudio)?;
            }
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

    /// Replaces an active draft's term, reading, plain definition, and serialized dictionary entry
    /// while preserving its sentence, media attachments, and tags.
    ///
    /// Clears any cached `TermAudio` blob if the headword term changed. Returns `Ok(Some(updated))`
    /// if the active draft existed, or `Ok(None)` if not found.
    pub fn update_entry_with_history(
        &self,
        id: i64,
        entry: &TermDictionaryEntry,
        record_history: bool,
    ) -> anyhow::Result<Option<DraftNote>> {
        let payload = payload_from_entry(entry, None, None, None);
        let (updated, orphan_blobs) = {
            let mut conn = self.conn.lock();
            let tx = conn.transaction()?;
            let prev_term: Option<String> = tx
                .query_row(
                    "SELECT term FROM pending_notes WHERE id = ?1 AND deleted_at IS NULL",
                    params![id],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(prev_term) = prev_term else {
                return Ok(None);
            };

            if record_history {
                snapshot_note_tx(&tx, id, DraftRevisionReason::ManualEdit)?;
            }

            tx.execute(
                "UPDATE pending_notes
                 SET term = ?1, reading = ?2, definition = ?3, serialized_entry_json = ?4
                 WHERE id = ?5 AND deleted_at IS NULL",
                params![
                    payload.term,
                    payload.reading,
                    payload.definition,
                    payload.serialized_entry_json,
                    id,
                ],
            )?;

            if prev_term.trim() != payload.term.trim() {
                clear_note_media(&tx, id, DraftMediaKind::TermAudio)?;
            }

            let orphan_blobs = gc_orphan_blobs(&tx)?;
            let updated = query_draft_by_id(&tx, id, true)?;
            tx.commit()?;
            self.drafted_cache.store(Arc::new(query_drafted_cache(&conn)));
            (updated, orphan_blobs)
        };
        remove_blob_preview_files(&orphan_blobs);
        Ok(updated)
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

            let prev_term: Option<String> = tx
                .query_row(
                    "SELECT term FROM pending_notes WHERE id = ?1 AND deleted_at IS NULL",
                    params![note_id],
                    |row| row.get(0),
                )
                .optional()?;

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
            if prev_term
                .as_deref()
                .is_some_and(|prev| prev.trim() != rev.term.trim())
            {
                clear_note_media(&tx, note_id, DraftMediaKind::TermAudio)?;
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
