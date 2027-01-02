use std::sync::Arc;

use rapidhash::HashSetExt as _;

use crate::FastHashSet;

use gpui_kit::{
    AsyncApp, Context, WeakEntity, Window,
    component::notification::Notification,
};
use yomichan_rs::anki::core::NoteBuildOptions;

use crate::anki_cache::{
    SessionMineKind, SharedAnkiTermCache, SharedSessionMinedTerms, active_anki_cache_scope,
};
use crate::drafts::SharedLastMinedTarget;
use crate::lookup_view::MineMode;
use crate::service::LookupOutcome;
use crate::stats::{
    LookupSource, MineAction, MineEventInput, SharedStats, best_freq_rank_from_entry,
    unix_now_secs,
};
use crate::toast::push_toast;
use crate::ui_config::SharedUiSettings;

use super::{SearchView, SearchViewEvent};

impl SearchView {
    pub(super) fn check_anki_existence_for_outcome(
        &mut self,
        outcome: &LookupOutcome,
        cx: &mut Context<Self>,
    ) {
        let mut terms = Vec::new();
        let mut seen = FastHashSet::new();
        for entry in &outcome.entries {
            for hw in &entry.headwords {
                if !hw.term.is_empty() && seen.insert(hw.term.clone()) {
                    terms.push(hw.term.clone());
                }
            }
        }
        if terms.is_empty() {
            return;
        }

        self.anki_check_gen = self.anki_check_gen.wrapping_add(1);
        let gen = self.anki_check_gen;
        let anki = self.ycd.0.read().anki().clone();
        let scope = active_anki_cache_scope(&self.ycd);
        let anki_cache = cx.try_global::<SharedAnkiTermCache>().cloned();

        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let updated: Option<Arc<FastHashSet<String>>> = cx
                    .background_executor()
                    .spawn(async move {
                        let Ok(found_std) = anki.find_existing_terms(&terms) else {
                            return None;
                        };
                        let found: FastHashSet<String> = found_std.into_iter().collect();
                        if let (Some(cache), Some(scope)) = (&anki_cache, &scope) {
                            cache.reconcile_checked_terms(scope, &terms, &found);
                            Some(cache.terms_for_scope(scope))
                        } else {
                            Some(Arc::new(found))
                        }
                    })
                    .await;

                let Some(found) = updated else {
                    return;
                };

                let _ = this.update(&mut cx, |this, cx| {
                    if this.anki_check_gen != gen {
                        return;
                    }
                    this.results_view.update(cx, |v, cx| {
                        v.set_existing_anki_terms(found, cx);
                    });
                });
            }
        })
        .detach();
    }

    pub(super) fn mine_entry(
        &mut self,
        entry_idx: usize,
        entry: yomichan_rs::TermDictionaryEntry,
        sentence: Option<String>,
        mode: MineMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ycd = self.ycd.clone();
        let drafts_db = self.drafts_db.clone();
        let last_mined = cx.try_global::<SharedLastMinedTarget>().cloned();
        let anki_cache = cx.try_global::<SharedAnkiTermCache>().cloned();
        let session_mined = cx.try_global::<SharedSessionMinedTerms>().cloned();
        let stats = cx.try_global::<SharedStats>().cloned();
        let track_mining = self
            .ui_settings
            .as_ref()
            .or_else(|| cx.try_global::<SharedUiSettings>())
            .is_none_or(|s| s.stats().is_mining_tracking_active());
        let cache_scope = active_anki_cache_scope(&this_ycd_ref(&self.ycd));
        let deck_name = cache_scope
            .as_ref()
            .map(|s| s.deck.clone())
            .unwrap_or_default();
        let freq_rank = best_freq_rank_from_entry(&entry);
        let profile = self.ycd.active_profile_name();
        let queue_default = self
            .ui_settings
            .as_ref()
            .map(SharedUiSettings::queue_notes_by_default)
            .unwrap_or(true);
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

        cx.spawn_in(window, async move |this, cx| {
            let primary_for_bg = primary_term.clone();
            let primary_reading_bg = primary_reading.clone();
            let profile_for_bg = profile.clone();
            let anki_cache_bg = anki_cache.clone();
            let session_mined_bg = session_mined.clone();
            let stats_bg = stats.clone();
            let deck_bg = deck_name.clone();
            let scope_bg = cache_scope.clone();

            let (ok_kind, res, drafts_changed, added_to_anki, toast_msg, is_error, session_count) = cx
                .background_executor()
                .spawn(async move {
                    let (ok_kind, res, drafts_changed, added_to_anki, toast_msg, is_error) =
                        match mode {
                            MineMode::SaveDraft => {
                                if let Some(drafts) = drafts_db {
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
                                                Ok("Saved".to_string()),
                                                true,
                                                false,
                                                "Saved note to Drafts.".to_string(),
                                                false,
                                            )
                                        }
                                        Err(e) => (
                                            None,
                                            Err(format!("Draft err: {e}")),
                                            false,
                                            false,
                                            format!("Failed to save draft: {e}"),
                                            true,
                                        ),
                                    }
                                } else {
                                    (
                                        None,
                                        Err("Drafts database unavailable".to_string()),
                                        false,
                                        false,
                                        "Drafts database unavailable.".to_string(),
                                        true,
                                    )
                                }
                            }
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
                                match anki.build_note(&entry, &opts).and_then(|n| anki.add_notes(&[n])) {
                                    Ok(ids) => {
                                        if let (Some(tracker), Some(nid)) =
                                            (last_mined.as_ref(), ids.first().copied().flatten())
                                        {
                                            tracker.set_anki_note(nid as i64);
                                        }
                                        (
                                            Some(SessionMineKind::AnkiDuplicate),
                                            Ok("Added".to_string()),
                                            false,
                                            true,
                                            "Added duplicate note to Anki.".to_string(),
                                            false,
                                        )
                                    }
                                    Err(err) => (
                                        None,
                                        Err(err.to_string()),
                                        false,
                                        false,
                                        format!("Failed to add duplicate note: {err}"),
                                        true,
                                    ),
                                }
                            }
                            MineMode::Default => {
                                if queue_default {
                                    if let Some(drafts) = drafts_db {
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
                                                    Ok("Saved".to_string()),
                                                    true,
                                                    false,
                                                    "Saved note to Drafts.".to_string(),
                                                    false,
                                                )
                                            }
                                            Err(e) => (
                                                None,
                                                Err(format!("Draft err: {e}")),
                                                false,
                                                false,
                                                format!("Draft error: {e}"),
                                                true,
                                            ),
                                        }
                                    } else {
                                        (
                                            None,
                                            Err("Drafts database unavailable".to_string()),
                                            false,
                                            false,
                                            "Drafts database unavailable.".to_string(),
                                            true,
                                        )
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
                                    match anki.build_note(&entry, &opts).and_then(|n| anki.add_notes(&[n])) {
                                        Ok(ids) => {
                                            if let Some(nid) = ids.first().copied().flatten() {
                                                if let Some(ref tracker) = last_mined {
                                                    tracker.set_anki_note(nid as i64);
                                                }
                                                (
                                                    Some(SessionMineKind::AnkiAdd),
                                                    Ok("Added".to_string()),
                                                    false,
                                                    true,
                                                    "Added note to Anki.".to_string(),
                                                    false,
                                                )
                                            } else {
                                                (
                                                    None,
                                                    Err("Duplicate note in Anki".to_string()),
                                                    false,
                                                    false,
                                                    "Duplicate note already exists in Anki."
                                                        .to_string(),
                                                    true,
                                                )
                                            }
                                        }
                                        Err(err) => {
                                            if let Some(drafts) = drafts_db {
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
                                                            Ok("Drafted".to_string()),
                                                            true,
                                                            false,
                                                            format!(
                                                                "Anki unavailable ({err}); saved to Drafts."
                                                            ),
                                                            false,
                                                        )
                                                    }
                                                    Err(e) => (
                                                        None,
                                                        Err(format!("{err} (draft err: {e})")),
                                                        false,
                                                        false,
                                                        format!("Failed to add or draft: {err}"),
                                                        true,
                                                    ),
                                                }
                                            } else {
                                                (
                                                    None,
                                                    Err(err.to_string()),
                                                    false,
                                                    false,
                                                    format!("Failed to add note: {err}"),
                                                    true,
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        };

                    let session_count = if let Some(kind) = ok_kind {
                        if added_to_anki {
                            if let (Some(cache), Some(scope)) = (&anki_cache_bg, &scope_bg) {
                                cache.insert_term(scope, &primary_for_bg);
                            }
                        }
                        if track_mining {
                            if let Some(stats) = &stats_bg {
                                let action = match kind {
                                    SessionMineKind::AnkiAdd => MineAction::AnkiAdd,
                                    SessionMineKind::AnkiDuplicate => MineAction::AnkiDuplicate,
                                    SessionMineKind::DraftSave => MineAction::DraftCreate,
                                };
                                stats.record_mine(MineEventInput {
                                    ts: unix_now_secs(),
                                    profile: profile_for_bg.clone(),
                                    term: primary_for_bg.clone(),
                                    reading: primary_reading_bg.clone(),
                                    action,
                                    source: LookupSource::Search,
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

                    (
                        ok_kind,
                        res,
                        drafts_changed,
                        added_to_anki,
                        toast_msg,
                        is_error,
                        session_count,
                    )
                })
                .await;

            let msg = match res {
                Ok(status) => status,
                Err(err) => format!("Err: {err}"),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let active_profile = this.ycd.active_profile_name();
                let drafted = this.drafted_terms_for_active_profile();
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
                    v.set_drafted_terms(drafted, cx);
                    if let Some(terms) = updated_anki {
                        v.set_existing_anki_terms(terms, cx);
                    } else if added_to_anki {
                        v.mark_term_in_anki(primary_term.clone(), cx);
                    }
                    if let Some(snapshot) = session_snapshot {
                        v.set_session_mined(snapshot, cx);
                    }
                    if let Some(kind) = ok_kind {
                        v.clear_anki_status(entry_idx, cx);
                        let verb = match kind {
                            SessionMineKind::AnkiDuplicate => "Duplicated",
                            SessionMineKind::AnkiAdd => "Added",
                            SessionMineKind::DraftSave => "Saved",
                        };
                        v.flash_mine_feedback(entry_idx, format!("{verb} ×{session_count}"), cx);
                    } else {
                        v.set_anki_status(entry_idx, msg, cx);
                    }
                });
                if is_error {
                    push_toast(window, cx, Notification::error(toast_msg));
                } else {
                    let final_toast = if session_count > 1 {
                        format!("{toast_msg} (×{session_count})")
                    } else {
                        toast_msg
                    };
                    push_toast(window, cx, Notification::success(final_toast));
                }
                if drafts_changed {
                    cx.emit(SearchViewEvent::DraftsChanged);
                }
            });
        })
        .detach();
    }

    pub(super) fn open_in_anki(&mut self, term: String, window: &mut Window, cx: &mut Context<Self>) {
        let anki = self.ycd.0.read().anki().clone();
        cx.spawn_in(window, async move |_this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { anki.gui_browse_term(&term) })
                .await;

            if let Err(err) = res {
                let _ = cx.update(|window, cx| {
                    push_toast(
                        window,
                        cx,
                        Notification::error(format!("Could not open in Anki: {err}")),
                    );
                });
            }
        })
        .detach();
    }
}

fn this_ycd_ref(ycd: &crate::service::SharedYomichan) -> &crate::service::SharedYomichan {
    ycd
}
