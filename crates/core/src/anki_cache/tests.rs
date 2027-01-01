use std::fs;

use rapidhash::HashSetExt as _;
use yomichanrs_importer::dictionary_database::TermSourceMatchSource;
use yomichan_rs::{TermDictionaryEntry, TermHeadword};

use crate::FastHashSet;

use super::{AnkiCacheScope, SessionMineKind, SharedAnkiTermCache, SharedSessionMinedTerms};

fn sample_entry(terms: &[&str]) -> TermDictionaryEntry {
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
        max_original_text_length: 2,
        headwords: terms
            .iter()
            .enumerate()
            .map(|(i, t)| TermHeadword {
                index: i,
                term: (*t).to_string(),
                reading: String::new(),
                sources: Vec::new(),
                tags: Vec::new(),
                word_classes: Vec::new(),
            })
            .collect(),
        definitions: Vec::new(),
        pronunciations: Vec::new(),
        frequencies: Vec::new(),
    }
}

#[test]
fn sqlite_cache_persists_across_reopen_and_isolates_scopes() {
    let tmp = std::env::temp_dir().join(format!(
        "yomichan_anki_cache_test_{}.db",
        std::process::id()
    ));
    let _ = fs::remove_file(&tmp);

    let scope_ja = AnkiCacheScope::new("Default", "Mining", "Word");
    let scope_es = AnkiCacheScope::new("Spanish", "SpanishDeck", "Front");
    let scope_other_field = AnkiCacheScope::new("Default", "Mining", "Expression");

    {
        let cache = SharedAnkiTermCache::open(&tmp).expect("open cache");
        cache
            .replace_scope_terms(
                scope_ja.clone(),
                vec!["食べる".to_string(), " 飲む ".to_string()],
            )
            .expect("replace ja");
        cache
            .replace_scope_terms(scope_es.clone(), vec!["Comer".to_string()])
            .expect("replace es");
        cache.insert_term(&scope_other_field, "走る");

        let ja_set = cache.terms_for_scope(&scope_ja);
        assert!(ja_set.contains("食べる"));
        assert!(ja_set.contains("飲む"));
        assert!(!ja_set.contains("Comer"));
        assert!(!ja_set.contains("走る"));
    }

    // Reopen from disk and verify preloaded memory matches persisted scopes.
    let reopened = SharedAnkiTermCache::open(&tmp).expect("reopen cache");
    let ja_reloaded = reopened.terms_for_scope(&scope_ja);
    assert!(ja_reloaded.contains("食べる"));
    assert!(ja_reloaded.contains("飲む"));
    assert!(!ja_reloaded.contains("Comer"));

    let es_reloaded = reopened.terms_for_scope(&scope_es);
    assert!(es_reloaded.contains("Comer"));
    assert!(es_reloaded.contains("comer"));
    assert!(!es_reloaded.contains("食べる"));

    let field_reloaded = reopened.terms_for_scope(&scope_other_field);
    assert!(field_reloaded.contains("走る"));

    let _ = fs::remove_file(&tmp);
}

#[test]
fn reconcile_checked_terms_adds_missing_prunes_deleted_and_noops_when_unchanged() {
    let cache = SharedAnkiTermCache::in_memory().expect("in-memory cache");
    let scope = AnkiCacheScope::new("Default", "Deck", "Word");

    cache
        .replace_scope_terms(
            scope.clone(),
            vec!["食べる".to_string(), "古い".to_string(), "Casa".to_string()],
        )
        .expect("seed");

    // Unchanged check returns false.
    let mut found_same = FastHashSet::new();
    found_same.insert("食べる".to_string());
    assert!(!cache.reconcile_checked_terms(&scope, &["食べる".to_string()], &found_same));

    // Add "新しい" and prune "古い" + "Casa" (case-insensitive query "casa").
    let mut found_updated = FastHashSet::new();
    found_updated.insert("食べる".to_string());
    found_updated.insert("新しい".to_string());
    found_updated.insert("casa".to_string()); // keep Casa
    assert!(cache.reconcile_checked_terms(
        &scope,
        &[
            "食べる".to_string(),
            "古い".to_string(),
            "新しい".to_string(),
            "casa".to_string()
        ],
        &found_updated,
    ));

    let snapshot = cache.terms_for_scope(&scope);
    assert!(snapshot.contains("食べる"));
    assert!(snapshot.contains("新しい"));
    assert!(snapshot.contains("casa"));
    assert!(!snapshot.contains("古い"));

    // Re-running same reconciliation returns false.
    assert!(!cache.reconcile_checked_terms(
        &scope,
        &[
            "食べる".to_string(),
            "古い".to_string(),
            "新しい".to_string(),
            "casa".to_string()
        ],
        &found_updated,
    ));
}

#[test]
fn session_mined_terms_accumulates_and_handles_draft_deletions() {
    let session = SharedSessionMinedTerms::new();

    assert_eq!(
        session.record("Default", "Casa", SessionMineKind::DraftSave),
        1
    );
    assert_eq!(
        session.record("Default", "casa", SessionMineKind::AnkiDuplicate),
        2
    );
    assert_eq!(
        session.record("Default", "食べる", SessionMineKind::DraftSave),
        1
    );

    // Isolated by profile.
    assert_eq!(session.record("Other", "Casa", SessionMineKind::AnkiAdd), 1);

    let snap = session.snapshot_for_profile("Default");
    let casa = snap.get("casa").expect("casa activity");
    assert_eq!(casa.draft_count, 1);
    assert_eq!(casa.anki_count, 1);
    assert_eq!(casa.total_count(), 2);
    assert_eq!(casa.last_kind, Some(SessionMineKind::AnkiDuplicate));

    // Deleting a draft reduces draft_count, keeping Anki activity intact for "Casa",
    // while completely removing draft-only "食べる".
    session.decrement_draft("Default", "Casa");
    session.decrement_draft("Default", "食べる");

    let snap2 = session.snapshot_for_profile("Default");
    let casa2 = snap2.get("casa").expect("casa stays due to anki_count");
    assert_eq!(casa2.draft_count, 0);
    assert_eq!(casa2.anki_count, 1);
    assert_eq!(casa2.total_count(), 1);
    assert!(!snap2.contains_key("食べる"));

    let entry = sample_entry(&["別", "CASA"]);
    let matched = SharedSessionMinedTerms::lookup_entry_activity(&entry, &snap2)
        .expect("matches second headword case-insensitively");
    assert_eq!(matched.total_count(), 1);
}
