use yomichanrs_models::{TermDictionaryEntry, TermHeadword, TermSourceMatchSource};

use crate::protocol::DraftNotePayload;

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

/// Parses a serialized `TermDictionaryEntry` JSON string stored in a draft payload.
pub fn entry_from_serialized_json(raw: &str) -> Option<TermDictionaryEntry> {
    serde_json::from_str::<TermDictionaryEntry>(raw).ok()
}

/// Synthesizes a minimal [`TermDictionaryEntry`] for a bare `(term, reading)` pair
/// so Anki field formatting can still run cleanly without a dictionary hit.
pub fn synthetic_entry_from_term_reading(term: &str, reading: &str) -> TermDictionaryEntry {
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
        max_original_text_length: term.chars().count(),
        headwords: vec![TermHeadword {
            index: 0,
            term: term.to_string(),
            reading: reading.to_string(),
            sources: Vec::new(),
            tags: Vec::new(),
            word_classes: Vec::new(),
        }],
        definitions: Vec::new(),
        pronunciations: Vec::new(),
        frequencies: Vec::new(),
    }
}
