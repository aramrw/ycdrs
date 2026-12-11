use rapidhash::HashSetExt as _;

use crate::FastHashSet;

use gpui_kit::{
    AsyncApp, Context, WeakEntity, Window,
    component::notification::Notification,
};
use yomichan_rs::anki::core::NoteBuildOptions;

use crate::drafts::SharedLastMinedTarget;
use crate::lookup_view::MineMode;
use crate::service::LookupOutcome;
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
        let ycd = self.ycd.clone();

        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let found: FastHashSet<String> = cx
                    .background_executor()
                    .spawn(async move {
                        ycd.0
                            .read()
                            .anki()
                            .find_existing_terms(&terms)
                            .unwrap_or_default()
                            .into_iter()
                            .collect()
                    })
                    .await;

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

        cx.spawn_in(window, async move |this, cx| {
            let (res, drafts_changed, added_to_anki, toast_msg, is_error) = cx
                .background_executor()
                .spawn(async move {
                    match mode {
                        MineMode::SaveDraft => {
                            let Some(drafts) = drafts_db else {
                                return (
                                    Err("Drafts database unavailable".to_string()),
                                    false,
                                    false,
                                    "Drafts database unavailable.".to_string(),
                                    true,
                                );
                            };
                            match drafts.insert_entry(
                                &entry,
                                sentence.as_deref(),
                                None,
                                None,
                                &profile,
                            ) {
                                Ok(id) => {
                                    if let Some(ref tracker) = last_mined {
                                        tracker.set_draft(id, &profile);
                                    }
                                    (
                                        Ok("Saved".to_string()),
                                        true,
                                        false,
                                        "Saved note to Drafts.".to_string(),
                                        false,
                                    )
                                }
                                Err(e) => (
                                    Err(format!("Draft err: {e}")),
                                    false,
                                    false,
                                    format!("Failed to save draft: {e}"),
                                    true,
                                ),
                            }
                        }
                        MineMode::AddDuplicateToAnki => {
                            let opts = NoteBuildOptions {
                                sentence,
                                allow_duplicates: true,
                                ..Default::default()
                            };
                            let guard = ycd.0.read();
                            let anki = guard.anki();
                            match anki.build_note(&entry, &opts).and_then(|n| anki.add_notes(&[n])) {
                                Ok(ids) => {
                                    if let (Some(tracker), Some(nid)) =
                                        (last_mined.as_ref(), ids.first().copied().flatten())
                                    {
                                        tracker.set_anki_note(nid as i64);
                                    }
                                    (
                                        Ok("Added".to_string()),
                                        false,
                                        true,
                                        "Added duplicate note to Anki.".to_string(),
                                        false,
                                    )
                                }
                                Err(err) => (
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
                                    return match drafts.insert_entry(
                                        &entry,
                                        sentence.as_deref(),
                                        None,
                                        None,
                                        &profile,
                                    ) {
                                        Ok(id) => {
                                            if let Some(ref tracker) = last_mined {
                                                tracker.set_draft(id, &profile);
                                            }
                                            (
                                                Ok("Saved".to_string()),
                                                true,
                                                false,
                                                "Saved note to Drafts.".to_string(),
                                                false,
                                            )
                                        }
                                        Err(e) => (
                                            Err(format!("Draft err: {e}")),
                                            false,
                                            false,
                                            format!("Draft error: {e}"),
                                            true,
                                        ),
                                    };
                                }
                            }

                            match ycd.0.read().anki().add_entry(&entry, sentence.as_deref()) {
                                Ok(ids) => {
                                    if let (Some(tracker), Some(&nid)) =
                                        (last_mined.as_ref(), ids.first())
                                    {
                                        tracker.set_anki_note(nid as i64);
                                    }
                                    (
                                        Ok("Added".to_string()),
                                        false,
                                        true,
                                        "Added note to Anki.".to_string(),
                                        false,
                                    )
                                }
                                Err(err) => {
                                    if let Some(drafts) = drafts_db {
                                        match drafts.insert_entry(
                                            &entry,
                                            sentence.as_deref(),
                                            None,
                                            None,
                                            &profile,
                                        ) {
                                            Ok(id) => {
                                                if let Some(ref tracker) = last_mined {
                                                    tracker.set_draft(id, &profile);
                                                }
                                                (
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
                                                Err(format!("{err} (draft err: {e})")),
                                                false,
                                                false,
                                                format!("Failed to add or draft: {err}"),
                                                true,
                                            ),
                                        }
                                    } else {
                                        (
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
                })
                .await;

            let msg = match res {
                Ok(status) => status,
                Err(err) => format!("Err: {err}"),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let drafted = this.drafted_terms_for_active_profile();
                this.results_view.update(cx, |v, cx| {
                    v.set_anki_status(entry_idx, msg, cx);
                    v.set_drafted_terms(drafted, cx);
                    if added_to_anki {
                        v.mark_term_in_anki(primary_term, cx);
                    }
                });
                if is_error {
                    push_toast(window, cx, Notification::error(toast_msg));
                } else {
                    push_toast(window, cx, Notification::success(toast_msg));
                }
                if drafts_changed {
                    cx.emit(SearchViewEvent::DraftsChanged);
                }
            });
        })
        .detach();
    }

    pub(super) fn open_in_anki(&mut self, term: String, window: &mut Window, cx: &mut Context<Self>) {
        let ycd = self.ycd.clone();
        cx.spawn_in(window, async move |_this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { ycd.0.read().anki().gui_browse_term(&term) })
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
