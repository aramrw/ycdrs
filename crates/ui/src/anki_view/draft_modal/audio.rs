use std::process::{Command, Stdio};
use std::time::Duration;

use gpui_kit::{
    App, AsyncApp, AsyncWindowContext, Context, WeakEntity, Window,
    component::notification::Notification,
};
use yomichan_rs::audio::{AudioSource, ResolvedAudio};

use crate::audio_picker::{TermAudioButtonState, TermAudioSourcesState};
use crate::drafts::DraftMediaKind;
use crate::term_audio::{SourceEntryState, SourceMenuItem};
use crate::toast::push_toast;

use super::super::AnkiView;

async fn finish_modal_term_audio_playback(
    this: WeakEntity<AnkiView>,
    draft_id: i64,
    gen: u64,
    term: String,
    play_res: Result<(u64, Option<String>), String>,
    cx: &mut AsyncWindowContext,
) {
    match play_res {
        Ok((playback_id, audio_url)) => {
            let _ = this.update_in(cx, |this, _window, cx| {
                if let Some(modal) = this.modal.as_mut() {
                    if modal.draft_id == draft_id && modal.term_audio_gen == gen {
                        if let Some(url) = audio_url {
                            modal.selected_term_audio_url = Some(url);
                        }
                        modal.term_audio_state = TermAudioButtonState::Playing(playback_id);
                        cx.notify();
                    }
                }
            });
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                if !crate::term_audio::is_playback_active(playback_id) {
                    break;
                }
            }
            let _ = this.update_in(cx, |this, _window, cx| {
                if let Some(modal) = this.modal.as_mut() {
                    if modal.draft_id == draft_id
                        && modal.term_audio_state == TermAudioButtonState::Playing(playback_id)
                    {
                        modal.term_audio_state = TermAudioButtonState::Idle;
                        cx.notify();
                    }
                }
            });
        }
        Err(err) => {
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(modal) = this.modal.as_mut() {
                    if modal.draft_id == draft_id && modal.term_audio_gen == gen {
                        modal.term_audio_state = TermAudioButtonState::Unavailable;
                        push_toast(
                            window,
                            cx,
                            Notification::warning(format!("Audio unavailable for '{term}': {err}")),
                        );
                        cx.notify();
                    }
                }
            });
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update_in(cx, |this, _window, cx| {
                if let Some(modal) = this.modal.as_mut() {
                    if modal.draft_id == draft_id
                        && modal.term_audio_gen == gen
                        && modal.term_audio_state == TermAudioButtonState::Unavailable
                    {
                        modal.term_audio_state = TermAudioButtonState::Idle;
                        cx.notify();
                    }
                }
            });
        }
    }
}

impl AnkiView {
    pub(crate) fn toggle_modal_audio(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        if modal.is_playing_audio {
            modal.stop_audio();
            modal.is_playing_audio = false;
            cx.notify();
            return;
        }

        modal.stop_audio();
        modal.stop_term_audio();

        #[cfg(target_os = "macos")]
        let spawn_res = Command::new("afplay")
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();

        #[cfg(not(target_os = "macos"))]
        let spawn_res = Command::new("ffplay")
            .args(["-nodisp", "-autoexit", "-loglevel", "quiet", &path])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();

        let Ok(child) = spawn_res else {
            return;
        };

        let child_slot = modal.audio_child.clone();
        *child_slot.lock() = Some(child);
        modal.is_playing_audio = true;
        let target_id = modal.draft_id;
        cx.notify();

        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(80))
                        .await;
                    let finished = {
                        let mut guard = child_slot.lock();
                        match guard.as_mut() {
                            Some(child) => match child.try_wait() {
                                Ok(Some(_)) | Err(_) => {
                                    *guard = None;
                                    true
                                }
                                Ok(None) => false,
                            },
                            None => true,
                        }
                    };
                    if finished {
                        let _ = this.update(&mut cx, |this, cx| {
                            if let Some(modal) = this.modal.as_mut() {
                                if modal.draft_id == target_id && modal.is_playing_audio {
                                    modal.is_playing_audio = false;
                                    cx.notify();
                                }
                            }
                        });
                        break;
                    }
                }
            }
        })
        .detach();
    }

    fn modal_active_term_reading(&self, cx: &App) -> Option<(String, String, bool, bool)> {
        let modal = self.modal.as_ref()?;
        let draft = if modal.is_deleted {
            self.deleted_drafts.iter().find(|d| d.id == modal.draft_id)?
        } else {
            self.drafts.iter().find(|d| d.id == modal.draft_id)?
        };
        if let Some(rev) = modal
            .viewing_revision_id
            .and_then(|rid| modal.revisions.iter().find(|r| r.id == rid))
        {
            Some((rev.term.clone(), rev.reading.clone(), true, false))
        } else if modal.is_deleted || modal.term_picker.is_some() {
            Some((draft.term.clone(), draft.reading.clone(), modal.is_deleted, true))
        } else {
            let term = modal.term_search.read(cx).value(cx);
            let use_saved_blob = term.trim() == draft.term.trim();
            Some((term, draft.reading.clone(), false, use_saved_blob))
        }
    }

    pub(crate) fn toggle_modal_term_audio(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_ref() else {
            return;
        };
        match modal.term_audio_state {
            TermAudioButtonState::Playing(_) => {
                if let Some(modal) = self.modal.as_mut() {
                    modal.stop_term_audio();
                }
                cx.notify();
                return;
            }
            TermAudioButtonState::Loading => return,
            TermAudioButtonState::Idle | TermAudioButtonState::Unavailable => {}
        }

        let Some((term, reading, read_only, use_saved_blob)) = self.modal_active_term_reading(cx)
        else {
            return;
        };
        if term.trim().is_empty() {
            return;
        }

        let (draft_id, gen) = {
            let Some(modal) = self.modal.as_mut() else {
                return;
            };
            modal.stop_audio();
            modal.is_playing_audio = false;
            modal.term_audio_gen = modal.term_audio_gen.wrapping_add(1);
            modal.term_audio_state = TermAudioButtonState::Loading;
            (modal.draft_id, modal.term_audio_gen)
        };
        let ycd = self.ycd.clone();
        let drafts_db = self.drafts_db.clone();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let term_bg = term.clone();
            let reading_bg = reading.clone();
            let play_res = cx
                .background_executor()
                .spawn(async move {
                    if use_saved_blob {
                        if let Ok(Some(stored)) =
                            drafts_db.get_media(draft_id, DraftMediaKind::TermAudio)
                        {
                            if !stored.data.is_empty() {
                                let ext = std::path::Path::new(&stored.filename)
                                    .extension()
                                    .and_then(|e| e.to_str())
                                    .unwrap_or("mp3");
                                let volume = crate::term_audio::profile_audio_volume(&ycd);
                                if let Ok(playback_id) =
                                    crate::term_audio::play_audio_bytes(stored.data, ext, volume)
                                {
                                    let preferred = crate::term_audio::get_preferred_url(
                                        &ycd,
                                        &term_bg,
                                        &reading_bg,
                                    );
                                    return Ok::<(u64, Option<String>), String>((
                                        playback_id,
                                        preferred,
                                    ));
                                }
                            }
                        }
                    }

                    let (audio, volume) =
                        crate::term_audio::fetch_term_audio(&ycd, &term_bg, &reading_bg)?;
                    if !read_only {
                        let _ = drafts_db.attach_term_audio_if_matching(
                            draft_id,
                            &term_bg,
                            &audio.suggested_filename(),
                            &audio.data,
                        );
                    }
                    let audio_url = audio.url.clone();
                    let playback_id = crate::term_audio::play_audio(&audio, volume)?;
                    Ok::<(u64, Option<String>), String>((playback_id, Some(audio_url)))
                })
                .await;

            finish_modal_term_audio_playback(this, draft_id, gen, term, play_res, cx).await;
        })
        .detach();
    }

    pub(crate) fn load_modal_term_audio_sources(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((term, reading, _, _)) = self.modal_active_term_reading(cx) else {
            return;
        };
        let term = term.trim().to_string();
        let reading = reading.trim().to_string();
        if term.is_empty() {
            return;
        }
        let query = (term.clone(), reading.clone());

        let draft_id = {
            let Some(modal) = self.modal.as_mut() else {
                return;
            };
            if modal.term_audio_query.as_ref() == Some(&query)
                && !matches!(modal.term_audio_sources, TermAudioSourcesState::NotLoaded)
            {
                return;
            }
            modal.term_audio_query = Some(query.clone());
            modal.term_audio_sources = TermAudioSourcesState::Loading;
            modal.draft_id
        };
        let ycd = self.ycd.clone();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let term_bg = term.clone();
            let reading_bg = reading.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    let list = crate::term_audio::resolve_term_audio_sources(
                        &ycd,
                        &term_bg,
                        &reading_bg,
                    )?;
                    let preferred =
                        crate::term_audio::get_preferred_url(&ycd, &term_bg, &reading_bg);
                    Ok::<(Vec<SourceMenuItem>, Option<String>), String>((list, preferred))
                })
                .await;

            let _ = this.update_in(cx, |this, _window, cx| {
                if let Some(modal) = this.modal.as_mut() {
                    if modal.draft_id == draft_id && modal.term_audio_query.as_ref() == Some(&query)
                    {
                        match res {
                            Ok((list, preferred)) => {
                                if modal.selected_term_audio_url.is_none() {
                                    modal.selected_term_audio_url = preferred;
                                }
                                modal.term_audio_sources = TermAudioSourcesState::Loaded(list);
                            }
                            Err(err) => {
                                modal.term_audio_sources = TermAudioSourcesState::Error(err);
                            }
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn query_modal_term_audio_source(
        &mut self,
        source: AudioSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((term, reading, _, _)) = self.modal_active_term_reading(cx) else {
            return;
        };
        let term = term.trim().to_string();
        let reading = reading.trim().to_string();
        if term.is_empty() {
            return;
        }
        let query = (term.clone(), reading.clone());

        let draft_id = {
            let Some(modal) = self.modal.as_mut() else {
                return;
            };
            modal
                .term_audio_sources
                .set_source_state(&source, SourceEntryState::Loading);
            modal.draft_id
        };
        let ycd = self.ycd.clone();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let term_bg = term.clone();
            let reading_bg = reading.clone();
            let src_bg = source.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    crate::term_audio::resolve_single_term_audio_source(
                        &ycd,
                        &src_bg,
                        &term_bg,
                        &reading_bg,
                    )
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                let first_candidate = {
                    let Some(modal) = this.modal.as_mut() else {
                        return;
                    };
                    if modal.draft_id != draft_id || modal.term_audio_query.as_ref() != Some(&query)
                    {
                        return;
                    }
                    let resolved = match res {
                        Ok(state) => state,
                        Err(err) => SourceEntryState::Resolved {
                            entries: Vec::new(),
                            error: Some(err),
                        },
                    };
                    let first = match &resolved {
                        SourceEntryState::Resolved {
                            entries,
                            error: None,
                        } => entries.first().cloned(),
                        _ => None,
                    };
                    modal
                        .term_audio_sources
                        .set_source_state(&source, resolved);
                    cx.notify();
                    first
                };
                if let Some(cand) = first_candidate {
                    this.select_modal_term_audio_candidate(cand, window, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn select_modal_term_audio_candidate(
        &mut self,
        candidate: ResolvedAudio,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.auto_save_modal(cx);
        let Some((term, reading, read_only, _)) = self.modal_active_term_reading(cx) else {
            return;
        };
        if term.trim().is_empty() {
            return;
        }

        let (draft_id, gen) = {
            let Some(modal) = self.modal.as_mut() else {
                return;
            };
            modal.stop_audio();
            modal.is_playing_audio = false;
            modal.term_audio_gen = modal.term_audio_gen.wrapping_add(1);
            modal.term_audio_state = TermAudioButtonState::Loading;
            modal.selected_term_audio_url = Some(candidate.url.clone());
            (modal.draft_id, modal.term_audio_gen)
        };
        let ycd = self.ycd.clone();
        let drafts_db = self.drafts_db.clone();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let term_bg = term.clone();
            let reading_bg = reading.clone();
            let cand_url = candidate.url.clone();
            let play_res = cx
                .background_executor()
                .spawn(async move {
                    if !read_only {
                        let (audio, volume) = crate::term_audio::fetch_candidate_and_pin(
                            &ycd,
                            &candidate,
                            &term_bg,
                            &reading_bg,
                        )?;
                        let filename = audio.suggested_filename();
                        drafts_db
                            .replace_term_audio_if_matching(
                                draft_id,
                                &term_bg,
                                &filename,
                                &audio.data,
                            )
                            .map_err(|e| format!("Failed to save selected audio: {e}"))?;
                        crate::term_audio::play_audio(&audio, volume)
                    } else {
                        let (audio, volume) = crate::term_audio::fetch_candidate_preview(
                            &ycd,
                            &candidate,
                            &term_bg,
                            &reading_bg,
                        )?;
                        crate::term_audio::play_audio(&audio, volume)
                    }
                })
                .await;

            let play_res = play_res.map(|id| (id, Some(cand_url)));
            finish_modal_term_audio_playback(this, draft_id, gen, term, play_res, cx).await;
        })
        .detach();
    }

}
