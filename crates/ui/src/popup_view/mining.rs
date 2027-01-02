use gpui_kit::{AsyncApp, Context};
use yomichan_rs::TermDictionaryEntry;
use yomichan_rs::anki::core::NoteBuildOptions;

use crate::anki_cache::{
    SessionMineKind, SharedAnkiTermCache, SharedSessionMinedTerms, active_anki_cache_scope,
};
use crate::drafts::SharedLastMinedTarget;
use crate::lookup_view::MineMode;

use super::DictionaryPopupView;

impl DictionaryPopupView {
    pub(super) fn mine_entry(
        &mut self,
        entry_idx: usize,
        entry: TermDictionaryEntry,
        sentence: Option<String>,
        mode: MineMode,
        cx: &mut Context<Self>,
    ) {
        let ycd = self.ycd.clone();
        let drafts = self.drafts.clone();
        let last_mined = cx.try_global::<SharedLastMinedTarget>().cloned();
        let anki_cache = cx.try_global::<SharedAnkiTermCache>().cloned();
        let session_mined = cx.try_global::<SharedSessionMinedTerms>().cloned();
        let stats = cx.try_global::<crate::stats::SharedStats>().cloned();
        let track_mining = self.ui_settings.stats().is_mining_tracking_active();
        let cache_scope = active_anki_cache_scope(&self.ycd);
        let deck_name = cache_scope
            .as_ref()
            .map(|s| s.deck.clone())
            .unwrap_or_default();
        let freq_rank = crate::stats::best_freq_rank_from_entry(&entry);
        let profile = self.ycd.active_profile_name();
        let on_drafts_changed = self.callbacks.on_drafts_changed.clone();
        let queue_default = self.ui_settings.queue_notes_by_default();
        let idx = entry_idx;
        let primary_term = entry
            .headwords
            .first()
            .map(|hw| hw.term.clone())
            .unwrap_or_default();
        let primary_reading = entry
            .headwords
            .first()
            .map(|hw| hw.reading.clone())
            .unwrap_or_default();

        cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let primary_for_bg = primary_term.clone();
                let primary_reading_bg = primary_reading.clone();
                let profile_for_bg = profile.clone();
                let anki_cache_bg = anki_cache.clone();
                let session_mined_bg = session_mined.clone();
                let stats_bg = stats.clone();
                let deck_bg = deck_name.clone();
                let scope_bg = cache_scope.clone();

                let (ok_kind, status, added_to_anki, drafted, session_count) = cx
                    .background_executor()
                    .spawn(async move {
                        let (ok_kind, status, added_to_anki, drafted) = match mode {
                            MineMode::SaveDraft => match drafts.insert_entry(
                                &entry,
                                sentence.as_deref(),
                                None,
                                None,
                                &profile_for_bg,
                            ) {
                                Ok(id) => {
                                    crate::term_audio::spawn_prefetch_draft_term_audio(
                                        &ycd,
                                        &drafts,
                                        id,
                                        primary_for_bg.clone(),
                                        primary_reading_bg.clone(),
                                    );
                                    if let Some(ref tracker) = last_mined {
                                        tracker.set_draft(id, &profile_for_bg);
                                    }
                                    (
                                        Some(SessionMineKind::DraftSave),
                                        "Saved".to_string(),
                                        false,
                                        true,
                                    )
                                }
                                Err(derr) => {
                                    (None, format!("Draft err: {derr}"), false, false)
                                }
                            },
                            MineMode::AddDuplicateToAnki => {
                                let term_audio = crate::term_audio::fetch_for_anki_note(
                                    &ycd,
                                    &primary_for_bg,
                                    &primary_reading_bg,
                                );
                                let opts = NoteBuildOptions {
                                    sentence,
                                    term_audio,
                                    allow_duplicates: true,
                                    ..Default::default()
                                };
                                let anki = ycd.0.read().anki().clone();
                                match anki
                                    .build_note(&entry, &opts)
                                    .and_then(|n| anki.add_notes(&[n]))
                                {
                                    Ok(ids) => {
                                        if let (Some(tracker), Some(nid)) = (
                                            last_mined.as_ref(),
                                            ids.first().copied().flatten(),
                                        ) {
                                            tracker.set_anki_note(nid as i64);
                                        }
                                        (
                                            Some(SessionMineKind::AnkiDuplicate),
                                            "Added".to_string(),
                                            true,
                                            false,
                                        )
                                    }
                                    Err(err) => {
                                        (None, format!("Err: {err}"), false, false)
                                    }
                                }
                            }
                            MineMode::Default => {
                                if queue_default {
                                    match drafts.insert_entry(
                                        &entry,
                                        sentence.as_deref(),
                                        None,
                                        None,
                                        &profile_for_bg,
                                    ) {
                                        Ok(id) => {
                                            crate::term_audio::spawn_prefetch_draft_term_audio(
                                                &ycd,
                                                &drafts,
                                                id,
                                                primary_for_bg.clone(),
                                                primary_reading_bg.clone(),
                                            );
                                            if let Some(ref tracker) = last_mined {
                                                tracker.set_draft(id, &profile_for_bg);
                                            }
                                            (
                                                Some(SessionMineKind::DraftSave),
                                                "Saved".to_string(),
                                                false,
                                                true,
                                            )
                                        }
                                        Err(derr) => (
                                            None,
                                            format!("Draft err: {derr}"),
                                            false,
                                            false,
                                        ),
                                    }
                                } else {
                                    let term_audio = crate::term_audio::fetch_for_anki_note(
                                        &ycd,
                                        &primary_for_bg,
                                        &primary_reading_bg,
                                    );
                                    let opts = NoteBuildOptions {
                                        sentence: sentence.clone(),
                                        term_audio,
                                        ..Default::default()
                                    };
                                    let anki = ycd.0.read().anki().clone();
                                    match anki
                                        .build_note(&entry, &opts)
                                        .and_then(|n| anki.add_notes(&[n]))
                                    {
                                        Ok(ids) => {
                                            if let Some(nid) = ids.first().copied().flatten()
                                            {
                                                if let Some(ref tracker) = last_mined {
                                                    tracker.set_anki_note(nid as i64);
                                                }
                                                (
                                                    Some(SessionMineKind::AnkiAdd),
                                                    "Added".to_string(),
                                                    true,
                                                    false,
                                                )
                                            } else {
                                                (
                                                    None,
                                                    "Duplicate".to_string(),
                                                    false,
                                                    false,
                                                )
                                            }
                                        }
                                        Err(err) => match drafts.insert_entry(
                                            &entry,
                                            sentence.as_deref(),
                                            None,
                                            None,
                                            &profile_for_bg,
                                        ) {
                                            Ok(id) => {
                                                crate::term_audio::spawn_prefetch_draft_term_audio(
                                                    &ycd,
                                                    &drafts,
                                                    id,
                                                    primary_for_bg.clone(),
                                                    primary_reading_bg.clone(),
                                                );
                                                if let Some(ref tracker) = last_mined {
                                                    tracker.set_draft(id, &profile_for_bg);
                                                }
                                                (
                                                    Some(SessionMineKind::DraftSave),
                                                    "Drafted".to_string(),
                                                    false,
                                                    true,
                                                )
                                            }
                                            Err(derr) => (
                                                None,
                                                format!("Err: {err} / {derr}"),
                                                false,
                                                false,
                                            ),
                                        },
                                    }
                                }
                            }
                        };

                        let session_count = if let Some(kind) = ok_kind {
                            if added_to_anki {
                                if let (Some(cache), Some(scope)) =
                                    (&anki_cache_bg, &scope_bg)
                                {
                                    cache.insert_term(scope, &primary_for_bg);
                                }
                            }
                            if track_mining {
                                if let Some(stats) = &stats_bg {
                                    let action = match kind {
                                        SessionMineKind::AnkiAdd => crate::stats::MineAction::AnkiAdd,
                                        SessionMineKind::AnkiDuplicate => {
                                            crate::stats::MineAction::AnkiDuplicate
                                        }
                                        SessionMineKind::DraftSave => {
                                            crate::stats::MineAction::DraftCreate
                                        }
                                    };
                                    stats.record_mine(crate::stats::MineEventInput {
                                        ts: crate::stats::unix_now_secs(),
                                        profile: profile_for_bg.clone(),
                                        term: primary_for_bg.clone(),
                                        reading: primary_reading_bg.clone(),
                                        action,
                                        source: crate::stats::LookupSource::Popup,
                                        deck: deck_bg.clone(),
                                        freq_rank,
                                    });
                                }
                            }
                            session_mined_bg
                                .as_ref()
                                .map(|s| s.record(&profile_for_bg, &primary_for_bg, kind))
                                .unwrap_or(1)
                        } else {
                            0
                        };

                        (ok_kind, status, added_to_anki, drafted, session_count)
                    })
                    .await;

                if drafted {
                    if let Some(cb) = on_drafts_changed {
                        let _ = cx.update(|cx| cb(cx));
                    }
                }

                let _ = this.update(&mut cx, |this, cx| {
                    let active_profile = this.ycd.active_profile_name();
                    let drafted_terms =
                        this.drafts.drafted_terms_for_profile(&active_profile);
                    let updated_anki = if added_to_anki {
                        match (&anki_cache, &cache_scope) {
                            (Some(cache), Some(scope)) => Some(cache.terms_for_scope(scope)),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    let session_snapshot = session_mined
                        .as_ref()
                        .map(|s| s.snapshot_for_profile(&active_profile));

                    this.results_view.update(cx, |v, cx| {
                        v.set_drafted_terms(drafted_terms, cx);
                        if let Some(terms) = updated_anki {
                            v.set_existing_anki_terms(terms, cx);
                        } else if added_to_anki {
                            v.mark_term_in_anki(primary_term.clone(), cx);
                        }
                        if let Some(snapshot) = session_snapshot {
                            v.set_session_mined(snapshot, cx);
                        }

                        if let Some(kind) = ok_kind {
                            v.clear_anki_status(idx, cx);
                            let verb = match kind {
                                SessionMineKind::AnkiDuplicate => "Duplicated",
                                SessionMineKind::AnkiAdd => "Added",
                                SessionMineKind::DraftSave => "Saved",
                            };
                            v.flash_mine_feedback(
                                idx,
                                format!("{verb} ×{session_count}"),
                                cx,
                            );
                        } else {
                            v.set_anki_status(idx, status.clone(), cx);
                        }
                    });

                    if let Some(kind) = ok_kind {
                        let verb = match kind {
                            SessionMineKind::AnkiDuplicate => "Duplicated",
                            SessionMineKind::AnkiAdd => "Added",
                            SessionMineKind::DraftSave => "Saved",
                        };
                        let banner = if primary_term.trim().is_empty() {
                            format!("{verb} ×{session_count}")
                        } else {
                            format!("{verb} 「{primary_term}」 ×{session_count}")
                        };
                        this.show_feedback_banner(banner, false, session_count, cx);
                    } else {
                        this.show_feedback_banner(status, true, 0, cx);
                    }
                });
            }
        })
        .detach();
    }
}
