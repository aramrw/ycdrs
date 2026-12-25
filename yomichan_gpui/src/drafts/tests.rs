use rusqlite::Connection;
use yomichan_ipc::DraftNotePayload;

use super::{DEFAULT_PROFILE, DraftMediaKind, DraftRevisionReason, MAX_REVISIONS_PER_NOTE, PendingNotesDb};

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

#[test]
fn attach_term_audio_if_matching_isolates_from_sentence_audio_and_clears_on_term_change() {
    use super::DraftMediaKind;

    let db = PendingNotesDb::in_memory().expect("in-memory db");
    let id = db
        .insert_payload(&sample_payload("食べる", Some("Default")))
        .expect("insert draft");
    db.put_media(id, DraftMediaKind::Audio, "sentence.mp3", b"SENTENCE_CLIP")
        .unwrap();
    assert_eq!(db.list_revisions(id).unwrap().len(), 1);

    // Mismatched term or empty data is ignored silently
    assert!(
        !db.attach_term_audio_if_matching(id, "飲む", "word.mp3", b"WORD_AUDIO")
            .unwrap()
    );
    assert!(
        !db.attach_term_audio_if_matching(id, "食べる", "word.mp3", b"")
            .unwrap()
    );

    // Matching term attaches TermAudio without touching sentence Audio or creating a revision
    assert!(
        db.attach_term_audio_if_matching(id, "食べる", "word.mp3", b"WORD_AUDIO")
            .unwrap()
    );
    assert_eq!(db.list_revisions(id).unwrap().len(), 1);
    assert_eq!(
        db.get_media(id, DraftMediaKind::Audio).unwrap().unwrap().data,
        b"SENTENCE_CLIP"
    );
    let term_audio = db
        .get_media(id, DraftMediaKind::TermAudio)
        .unwrap()
        .unwrap();
    assert_eq!(term_audio.filename, "word.mp3");
    assert_eq!(term_audio.data, b"WORD_AUDIO");

    // Subsequent background attach does not overwrite an existing TermAudio blob
    assert!(
        !db.attach_term_audio_if_matching(id, "食べる", "late.mp3", b"LATE_PREFETCH")
            .unwrap()
    );
    let still_original = db
        .get_media(id, DraftMediaKind::TermAudio)
        .unwrap()
        .unwrap();
    assert_eq!(still_original.filename, "word.mp3");
    assert_eq!(still_original.data, b"WORD_AUDIO");

    // Explicit replace updates TermAudio without touching sentence Audio or revisions
    assert!(
        db.replace_term_audio_if_matching(id, "食べる", "picked.ogg", b"PICKED_SPEAKER")
            .unwrap()
    );
    assert_eq!(db.list_revisions(id).unwrap().len(), 1);
    assert_eq!(
        db.get_media(id, DraftMediaKind::Audio).unwrap().unwrap().data,
        b"SENTENCE_CLIP"
    );
    let replaced = db
        .get_media(id, DraftMediaKind::TermAudio)
        .unwrap()
        .unwrap();
    assert_eq!(replaced.filename, "picked.ogg");
    assert_eq!(replaced.data, b"PICKED_SPEAKER");

    // Editing the draft's term clears stale TermAudio
    assert!(
        db.update_term_and_sentence_with_history(id, "飲む", Some("水を飲む"), false)
            .unwrap()
    );
    assert!(db.get_media(id, DraftMediaKind::TermAudio).unwrap().is_none());

    // Soft-deleted drafts cannot receive late prefetch attachments
    assert!(db.soft_delete(id).unwrap());
    assert!(
        !db.attach_term_audio_if_matching(id, "飲む", "word2.mp3", b"LATE_AUDIO")
            .unwrap()
    );

    db.delete(id).unwrap();
}

#[test]
fn update_entry_with_history_swaps_definition_and_preserves_revision_entry() {
    let db = PendingNotesDb::in_memory().expect("in-memory drafts db");
    let mut entry_a = super::synthetic_entry_from_term_reading("seltsam", "");
    entry_a.score = 10;
    let mut entry_b = super::synthetic_entry_from_term_reading("Tag", "tag");
    entry_b.score = 20;

    let mut payload_a = super::payload_from_entry(&entry_a, Some("Eines Tages ..."), None, None);
    payload_a.tags = vec!["mpv".to_string(), "ep02".to_string()];
    payload_a.profile = Some("German".to_string());
    let id = db.insert_payload(&payload_a).expect("insert draft");
    assert!(
        db.replace_term_audio_if_matching(id, "seltsam", "seltsam.mp3", b"AUDIO_A")
            .unwrap()
    );

    let updated = db
        .update_entry_with_history(id, &entry_b, true)
        .expect("update entry")
        .expect("updated draft");
    assert_eq!(updated.term, "Tag");
    assert_eq!(updated.reading, "tag");
    assert_eq!(updated.sentence.as_deref(), Some("Eines Tages ..."));
    assert_eq!(updated.tags, vec!["mpv", "ep02"]);
    assert!(db.get_media(id, DraftMediaKind::TermAudio).unwrap().is_none());
    let parsed_updated: yomichan_rs::TermDictionaryEntry =
        serde_json::from_str(updated.serialized_entry_json.as_deref().unwrap()).unwrap();
    assert_eq!(parsed_updated.score, 20);

    let revs = db.list_revisions(id).expect("list revisions");
    assert_eq!(revs.len(), 1);
    assert_eq!(revs[0].term, "seltsam");
    let rev_entry: yomichan_rs::TermDictionaryEntry =
        serde_json::from_str(revs[0].serialized_entry_json.as_deref().unwrap()).unwrap();
    assert_eq!(rev_entry.score, 10);

    let restored = db
        .restore_revision(id, revs[0].id)
        .expect("restore revision")
        .expect("restored draft");
    assert_eq!(restored.term, "seltsam");
    assert_eq!(restored.sentence.as_deref(), Some("Eines Tages ..."));
    assert_eq!(restored.tags, vec!["mpv", "ep02"]);
    let parsed_restored: yomichan_rs::TermDictionaryEntry =
        serde_json::from_str(restored.serialized_entry_json.as_deref().unwrap()).unwrap();
    assert_eq!(parsed_restored.score, 10);
}
