use std::sync::Arc;

#[cfg(feature = "gpui")]
use gpui_kit::Global;
use parking_lot::Mutex;
use ycdrs_ipc::TermDictionaryEntry;
pub use ycdrs_ipc::{
    entry_from_serialized_json, payload_from_entry, synthetic_entry_from_term_reading,
};

use super::normalize_profile;

/// Kind of binary media blob attached to a queued draft note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftMediaKind {
    Audio,
    Image,
    TermAudio,
}

impl DraftMediaKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Image => "image",
            Self::TermAudio => "term_audio",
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

#[cfg(feature = "gpui")]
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



/// Synthesizes a minimal [`TermDictionaryEntry`] for drafts captured without a dictionary hit
/// (e.g., sentence-only media clips) so Anki field formatting can still run cleanly.
pub fn synthetic_entry_from_draft(draft: &DraftNote) -> TermDictionaryEntry {
    synthetic_entry_from_term_reading(&draft.term, &draft.reading)
}

