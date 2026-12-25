use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

use super::types::{DraftMediaKind, StoredMedia};

pub(super) fn read_media_from_path(raw_path: Option<&str>, fallback_name: &str) -> Option<StoredMedia> {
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

pub(super) fn sanitize_preview_filename(filename: &str, fallback: &str) -> String {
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

pub(super) fn draft_preview_dir() -> PathBuf {
    std::env::temp_dir().join("yomichan_draft_preview")
}

pub(super) fn insert_blob(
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

pub(super) fn set_note_media_blob(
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

pub(super) fn clear_note_media(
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

pub(super) fn gc_orphan_blobs(conn: &Connection) -> rusqlite::Result<Vec<i64>> {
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

pub(super) fn remove_blob_preview_files(blob_ids: &[i64]) {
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


pub(super) fn backfill_existing_media_files(conn: &Connection) -> anyhow::Result<()> {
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
