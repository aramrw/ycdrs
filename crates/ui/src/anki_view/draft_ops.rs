use std::path::PathBuf;

use gpui_kit::{
    AsyncApp, Context, WeakEntity, Window,
    component::notification::Notification,
};
use yomichan_rs::anki::core::{InMemoryMedia, MediaInput, NoteBuildOptions};
use yomichan_rs::{TermDictionaryEntry, TermHeadword};

use crate::anki_cache::{
    SessionMineKind, SharedAnkiTermCache, SharedSessionMinedTerms, active_anki_cache_scope,
};
use crate::anki_term_search::AnkiNoteMatch;
use crate::drafts::{DraftMediaKind, DraftNote, PendingNotesDb, SharedLastMinedTarget};
use crate::service::SharedYomichan;
use crate::toast::push_toast;

use super::{AnkiView, AnkiViewEvent};

impl AnkiView {
    pub(crate) fn push_drafts(
        &mut self,
        only_id: Option<i64>,
        allow_duplicates: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.auto_save_modal(cx);
        let target_profile = self.ycd.active_profile_name();
        let to_push: Vec<DraftNote> = match only_id {
            Some(id) => self
                .drafts
                .iter()
                .filter(|d| d.id == id && d.profile == target_profile)
                .cloned()
                .collect(),
            None => self
                .drafts
                .iter()
                .filter(|d| d.profile == target_profile)
                .cloned()
                .collect(),
        };
        if to_push.is_empty() {
            return;
        }

        let ycd = self.ycd.clone();
        let drafts_db = self.drafts_db.clone();
        let last_mined = cx.try_global::<SharedLastMinedTarget>().cloned();
        let anki_cache = cx.try_global::<SharedAnkiTermCache>().cloned();
        let session_mined = cx.try_global::<SharedSessionMinedTerms>().cloned();
        let stats = cx.try_global::<crate::stats::SharedStats>().cloned();
        let track_mining = self
            .ui_settings
            .as_ref()
            .or_else(|| cx.try_global::<crate::ui_config::SharedUiSettings>())
            .is_none_or(|s| s.stats().is_mining_tracking_active());
        let cache_scope = active_anki_cache_scope(&self.ycd);
        let deck_name = cache_scope
            .as_ref()
            .map(|s| s.deck.clone())
            .unwrap_or_default();
        self.busy = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let resolved: Vec<(DraftNote, TermDictionaryEntry, Option<String>)> = to_push
                        .iter()
                        .map(|draft| {
                            let (entry, def_override) = resolve_draft_entry(&ycd, draft);
                            (draft.clone(), entry, def_override)
                        })
                        .collect();

                    let anki = ycd.0.read().anki().clone();
                    let mut pushed = 0usize;
                    let mut skipped_duplicates = 0usize;
                    let mut failed = 0usize;
                    let mut last_err = None;
                    let mut added_ids = Vec::new();
                    let mut pushed_terms = Vec::new();
                    let mut marked_in_anki = Vec::new();

                    for (draft, entry, definition_override) in &resolved {
                        let current_profile = ycd.active_profile_name();
                        if current_profile != target_profile {
                            failed += 1;
                            last_err = Some(format!(
                                "Active profile changed from '{}' to '{}' during push; skipped remaining notes.",
                                target_profile, current_profile
                            ));
                            continue;
                        }

                        let opts = build_draft_note_options(
                            &ycd,
                            &drafts_db,
                            draft,
                            definition_override.clone(),
                            allow_duplicates,
                        );

                        match anki
                            .build_note(entry, &opts)
                            .and_then(|note| anki.add_notes(&[note]))
                        {
                            Ok(ids) => {
                                if let Some(nid) = ids.first().copied().flatten() {
                                    if let Some(ref tracker) = last_mined {
                                        tracker.set_anki_note(nid as i64);
                                    }
                                    let _ = drafts_db.delete(draft.id);
                                    pushed += 1;
                                    added_ids.push(draft.id);
                                    pushed_terms.push(draft.term.clone());
                                    marked_in_anki.push(draft.term.clone());
                                } else {
                                    skipped_duplicates += 1;
                                    marked_in_anki.push(draft.term.clone());
                                }
                            }
                            Err(err) => {
                                let msg = err.to_string();
                                if msg.to_ascii_lowercase().contains("duplicate") {
                                    skipped_duplicates += 1;
                                    marked_in_anki.push(draft.term.clone());
                                } else {
                                    failed += 1;
                                    last_err = Some(msg);
                                }
                            }
                        }
                    }

                    if let (Some(cache), Some(scope)) = (&anki_cache, &cache_scope) {
                        for term in &marked_in_anki {
                            cache.insert_term(scope, term);
                        }
                    }
                    if let Some(session) = &session_mined {
                        let kind = if allow_duplicates {
                            SessionMineKind::AnkiDuplicate
                        } else {
                            SessionMineKind::AnkiAdd
                        };
                        for term in &pushed_terms {
                            session.record(&target_profile, term, kind);
                        }
                    }
                    if track_mining {
                        if let Some(stats) = &stats {
                            for term in &pushed_terms {
                                stats.record_mine(crate::stats::MineEventInput {
                                    ts: crate::stats::unix_now_secs(),
                                    profile: target_profile.clone(),
                                    term: term.clone(),
                                    reading: String::new(),
                                    action: crate::stats::MineAction::DraftPush,
                                    source: crate::stats::LookupSource::Search,
                                    deck: deck_name.clone(),
                                    freq_rank: None,
                                });
                            }
                        }
                    }

                    (pushed, skipped_duplicates, failed, last_err, added_ids, marked_in_anki)
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                let (pushed, skipped_duplicates, failed, last_err, added_ids, marked_in_anki) = res;
                for term in marked_in_anki {
                    let trimmed = term.trim();
                    if !trimmed.is_empty() {
                        this.existing_anki_terms.insert(trimmed.to_string());
                        this.existing_anki_terms.insert(trimmed.to_lowercase());
                    }
                }
                if this
                    .modal
                    .as_ref()
                    .is_some_and(|m| added_ids.contains(&m.draft_id))
                {
                    this.close_draft_modal(cx);
                }
                this.reload_drafts();
                if failed == 0 && skipped_duplicates == 0 {
                    push_toast(
                        window,
                        cx,
                        Notification::success(format!("Pushed {pushed} note(s) to Anki.")),
                    );
                } else if failed == 0 && skipped_duplicates > 0 && pushed > 0 {
                    push_toast(
                        window,
                        cx,
                        Notification::warning(format!(
                            "Pushed {pushed} note(s), skipped {skipped_duplicates} duplicate(s)."
                        )),
                    );
                } else if failed == 0 && skipped_duplicates > 0 {
                    push_toast(
                        window,
                        cx,
                        Notification::warning(format!(
                            "Skipped {skipped_duplicates} duplicate note(s) already in Anki."
                        )),
                    );
                } else if let Some(err) = last_err {
                    push_toast(
                        window,
                        cx,
                        Notification::error(format!(
                            "Pushed {pushed}, skipped {skipped_duplicates}, failed {failed}: {err}"
                        )),
                    );
                } else {
                    push_toast(
                        window,
                        cx,
                        Notification::warning(format!(
                            "Pushed {pushed}, skipped {skipped_duplicates}, failed {failed}."
                        )),
                    );
                }
                if pushed > 0 {
                    cx.emit(AnkiViewEvent::DraftsChanged);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn overwrite_draft_in_anki(
        &mut self,
        draft_id: i64,
        target: AnkiNoteMatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.auto_save_modal(cx);
        let target_profile = self.ycd.active_profile_name();
        let Some(draft) = self
            .drafts
            .iter()
            .find(|d| d.id == draft_id && d.profile == target_profile)
            .cloned()
        else {
            return;
        };

        let ycd = self.ycd.clone();
        let drafts_db = self.drafts_db.clone();
        let last_mined = cx.try_global::<SharedLastMinedTarget>().cloned();
        let anki_cache = cx.try_global::<SharedAnkiTermCache>().cloned();
        let session_mined = cx.try_global::<SharedSessionMinedTerms>().cloned();
        let stats = cx.try_global::<crate::stats::SharedStats>().cloned();
        let track_mining = self
            .ui_settings
            .as_ref()
            .or_else(|| cx.try_global::<crate::ui_config::SharedUiSettings>())
            .is_none_or(|s| s.stats().is_mining_tracking_active());
        let cache_scope = active_anki_cache_scope(&self.ycd);
        let deck_name = cache_scope
            .as_ref()
            .map(|s| s.deck.clone())
            .unwrap_or_default();
        self.busy = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let target_bg = target.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    let current_profile = ycd.active_profile_name();
                    if current_profile != target_profile {
                        anyhow::bail!(
                            "Active profile changed from '{}' to '{}' before overwrite.",
                            target_profile,
                            current_profile
                        );
                    }

                    let (entry, definition_override) = resolve_draft_entry(&ycd, &draft);
                    let opts = build_draft_note_options(
                        &ycd,
                        &drafts_db,
                        &draft,
                        definition_override,
                        false,
                    );
                    let anki = ycd.0.read().anki().clone();
                    anki.overwrite_note_preserving_term(
                        target_bg.note_id as isize,
                        &entry,
                        &opts,
                    )?;

                    if let Some(ref tracker) = last_mined {
                        tracker.set_anki_note(target_bg.note_id);
                    }
                    let _ = drafts_db.delete(draft.id);
                    if let (Some(cache), Some(scope)) = (&anki_cache, &cache_scope) {
                        cache.insert_term(scope, &target_bg.term);
                    }
                    if let Some(session) = &session_mined {
                        session.record(&target_profile, &target_bg.term, SessionMineKind::AnkiAdd);
                    }
                    if track_mining {
                        if let Some(stats) = &stats {
                            stats.record_mine(crate::stats::MineEventInput {
                                ts: crate::stats::unix_now_secs(),
                                profile: target_profile.clone(),
                                term: target_bg.term.clone(),
                                reading: String::new(),
                                action: crate::stats::MineAction::AnkiOverwrite,
                                source: crate::stats::LookupSource::Search,
                                deck: deck_name.clone(),
                                freq_rank: crate::stats::best_freq_rank_from_entry(&entry),
                            });
                        }
                    }
                    Ok::<(), anyhow::Error>(())
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match res {
                    Ok(()) => {
                        let trimmed = target.term.trim();
                        if !trimmed.is_empty() {
                            this.existing_anki_terms.insert(trimmed.to_string());
                            this.existing_anki_terms.insert(trimmed.to_lowercase());
                        }
                        if this.modal.as_ref().is_some_and(|m| m.draft_id == draft_id) {
                            this.close_draft_modal(cx);
                        }
                        this.reload_drafts();
                        push_toast(
                            window,
                            cx,
                            Notification::success(format!(
                                "Overwrote {} in Anki ({}).",
                                target.term, target.note_id
                            )),
                        );
                        cx.emit(AnkiViewEvent::DraftsChanged);
                    }
                    Err(err) => {
                        push_toast(
                            window,
                            cx,
                            Notification::error(format!(
                                "Failed to overwrite {} in Anki: {err}",
                                target.term
                            )),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn delete_draft(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.as_ref().is_some_and(|m| m.draft_id == id) {
            self.close_draft_modal(cx);
        }
        let deleted_meta = self
            .drafts
            .iter()
            .find(|d| d.id == id)
            .map(|d| (d.profile.clone(), d.term.clone()));
        let _ = self.drafts_db.soft_delete(id);
        if let Some((profile, term)) = deleted_meta {
            if let Some(session) = cx.try_global::<SharedSessionMinedTerms>() {
                session.decrement_draft(&profile, &term);
            }
            let track_mining = self
                .ui_settings
                .as_ref()
                .or_else(|| cx.try_global::<crate::ui_config::SharedUiSettings>())
                .is_none_or(|s| s.stats().is_mining_tracking_active());
            if track_mining {
                if let Some(stats) = cx.try_global::<crate::stats::SharedStats>() {
                    stats.record_mine(crate::stats::MineEventInput {
                        ts: crate::stats::unix_now_secs(),
                        profile,
                        term,
                        reading: String::new(),
                        action: crate::stats::MineAction::DraftDelete,
                        source: crate::stats::LookupSource::Search,
                        deck: String::new(),
                        freq_rank: None,
                    });
                }
            }
        }
        if let Some(tracker) = cx.try_global::<SharedLastMinedTarget>() {
            tracker.clear_if_draft(id);
        }
        self.reload_drafts();
        push_toast(
            window,
            cx,
            Notification::info("Moved note to Recently Deleted."),
        );
        cx.emit(AnkiViewEvent::DraftsChanged);
        cx.notify();
    }

    pub(crate) fn restore_deleted_draft(
        &mut self,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.as_ref().is_some_and(|m| m.draft_id == id) {
            self.close_draft_modal(cx);
        }
        match self.drafts_db.restore_deleted(id) {
            Ok(Some(restored)) => {
                self.reload_drafts();
                self.check_single_draft_duplicate(restored.term, cx);
                push_toast(window, cx, Notification::success("Restored note to Drafts."));
                cx.emit(AnkiViewEvent::DraftsChanged);
                cx.notify();
            }
            Ok(None) => {
                self.reload_drafts();
                cx.notify();
            }
            Err(err) => {
                push_toast(
                    window,
                    cx,
                    Notification::error(format!("Failed to restore note: {err}")),
                );
            }
        }
    }

    pub(crate) fn permanently_delete_draft(
        &mut self,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.as_ref().is_some_and(|m| m.draft_id == id) {
            self.close_draft_modal(cx);
        }
        let _ = self.drafts_db.delete(id);
        self.reload_drafts();
        push_toast(window, cx, Notification::info("Permanently deleted note."));
        cx.emit(AnkiViewEvent::DraftsChanged);
        cx.notify();
    }

    pub(crate) fn empty_deleted_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.as_ref().is_some_and(|m| m.is_deleted) {
            self.close_draft_modal(cx);
        }
        let _ = self.drafts_db.purge_deleted_for_profile(&self.active_profile);
        self.showing_deleted = false;
        self.reload_drafts();
        push_toast(window, cx, Notification::info("Cleared Recently Deleted."));
        cx.emit(AnkiViewEvent::DraftsChanged);
        cx.notify();
    }
}

fn resolve_draft_entry(
    ycd: &SharedYomichan,
    draft: &DraftNote,
) -> (TermDictionaryEntry, Option<String>) {
    let from_json = draft
        .serialized_entry_json
        .as_deref()
        .and_then(crate::drafts::entry_from_serialized_json);
    if let Some(mut entry) = from_json {
        let trimmed = draft.term.trim();
        if !trimmed.is_empty()
            && entry.headwords.first().map(|h| h.term.as_str()) != Some(draft.term.as_str())
        {
            entry.headwords = vec![TermHeadword {
                index: 0,
                term: draft.term.clone(),
                reading: draft.reading.clone(),
                sources: Vec::new(),
                tags: Vec::new(),
                word_classes: Vec::new(),
            }];
        }
        return (entry, None);
    }

    if !draft.term.trim().is_empty() {
        if let Ok(outcome) = crate::service::lookup_text(ycd, draft.term.trim()) {
            if let Some(entry) = outcome.entries.into_iter().next() {
                return (entry, None);
            }
        }
    }

    let def_override = (!draft.definition.trim().is_empty()).then(|| draft.definition.clone());
    let synthetic = crate::drafts::synthetic_entry_from_draft(draft);
    (synthetic, def_override)
}

fn build_draft_note_options(
    ycd: &SharedYomichan,
    drafts_db: &PendingNotesDb,
    draft: &DraftNote,
    definition_override: Option<String>,
    allow_duplicates: bool,
) -> NoteBuildOptions {
    let has_term_audio_mapping = ycd.0.read().anki().has_term_audio_mapping();
    let term_audio = if has_term_audio_mapping {
        drafts_db
            .get_media(draft.id, DraftMediaKind::TermAudio)
            .ok()
            .flatten()
            .map(|m| {
                MediaInput::Bytes(InMemoryMedia {
                    filename: m.filename,
                    data: m.data,
                })
            })
            .or_else(|| crate::term_audio::fetch_for_anki_note(ycd, &draft.term, &draft.reading))
    } else {
        None
    };
    let audio_blob = drafts_db
        .get_media(draft.id, DraftMediaKind::Audio)
        .ok()
        .flatten();
    let image_blob = drafts_db
        .get_media(draft.id, DraftMediaKind::Image)
        .ok()
        .flatten();

    NoteBuildOptions {
        sentence: draft.sentence.clone(),
        definition_override,
        term_audio,
        sentence_audio: audio_blob
            .map(|m| {
                MediaInput::Bytes(InMemoryMedia {
                    filename: m.filename,
                    data: m.data,
                })
            })
            .or_else(|| {
                draft
                    .audio_path
                    .as_ref()
                    .map(|p| MediaInput::Path(PathBuf::from(p)))
            }),
        image: image_blob
            .map(|m| {
                MediaInput::Bytes(InMemoryMedia {
                    filename: m.filename,
                    data: m.data,
                })
            })
            .or_else(|| {
                draft
                    .image_path
                    .as_ref()
                    .map(|p| MediaInput::Path(PathBuf::from(p)))
            }),
        extra_tags: draft.tags.clone(),
        allow_duplicates,
        ..Default::default()
    }
}
