mod view;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::{
    App, AppContext as _, AsyncApp, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, Styled, Subscription, Task, WeakEntity, Window,
    component::{
        ActiveTheme,
        input::{InputEvent, InputState},
        slider::{SliderEvent, SliderState, SliderValue},
        v_flex,
    },
    div,
};
use ycdrs_ext_ui::{
    AnkiNoteMatch, AnkiTermSearchEvent, AnkiTermSearchInput, ipc_anki_search_fn,
};
use ycdrs_ipc::{TermDictionaryEntry, UpdateLastCardTarget};

use crate::config::{MediaImageFormat, PostMineSeekMode, SharedMpvConfig};
use crate::media_mine::{ClipExtractOptions, LookupBackend};
use crate::mpv_ipc::{MpvClient, MpvCommand, MpvState};
use crate::sub_tracks::{SubtitleCue, load_subtitle_cues, merge_cues_in_range};

use view::{
    render_footer, render_header, render_media_row, render_nudge_row, render_sentence_section,
    render_slider_section, render_term_section,
};

/// Initial data to populate [`TrimPopupView`].
#[derive(Clone)]
pub struct TrimPopupRequest {
    pub entry_idx: Option<usize>,
    pub entry: Option<TermDictionaryEntry>,
    pub initial_term: String,
    pub initial_sentence: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub mpv_state: MpvState,
}

/// Callback invoked once mining succeeds (`(entry_idx, status_message, cx)`).
pub type TrimDoneCallback = Rc<dyn Fn(Option<usize>, String, &mut App)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TrimSubmitAction {
    MineNew,
    OverwriteAnkiNote,
    UpdateLastSavedNote,
    UpdateLastAnkiNote,
}

/// asbplayer-style clip trim & live preview popup with 10ms precision.
pub struct TrimPopupView {
    backend: LookupBackend,
    mpv_client: MpvClient,
    shared_mpv_state: Rc<RefCell<MpvState>>,
    config: SharedMpvConfig,
    request: TrimPopupRequest,
    term_search: Entity<AnkiTermSearchInput>,
    overwrite_target: Option<AnkiNoteMatch>,
    sentence_input: Entity<InputState>,
    slider_state: Entity<SliderState>,
    window_origin: f64,
    window_span: f64,
    start_sec: f64,
    end_sec: f64,
    cues: Vec<SubtitleCue>,
    merged_cue_count: usize,
    user_edited_sentence: bool,
    programmatic_sentence_update: bool,
    image_format: MediaImageFormat,
    record_audio: bool,
    record_image: bool,
    is_previewing: bool,
    preview_gen: u64,
    preview_task: Option<Task<()>>,
    preview_end_bits: Arc<AtomicU64>,
    warmed_start: Option<f64>,
    warm_gen: u64,
    warm_task: Option<Task<()>>,
    is_mining: bool,
    active_action: Option<TrimSubmitAction>,
    status_msg: Option<String>,
    on_done: Option<TrimDoneCallback>,
    focus_handle: FocusHandle,
    _term_sub: Subscription,
    _slider_sub: Subscription,
    _sentence_sub: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreviewTickAction {
    Continue { saw_in_range: bool },
    Stop,
}

fn evaluate_preview_tick(
    live_pos: Option<f64>,
    start: f64,
    end: f64,
    saw_in_range: bool,
    elapsed: Duration,
) -> PreviewTickAction {
    let duration = (end - start).max(0.05);
    if elapsed >= Duration::from_secs_f64(duration + 2.5) {
        return PreviewTickAction::Stop;
    }

    if let Some(pos) = live_pos {
        if saw_in_range {
            if pos >= end - 0.015 {
                PreviewTickAction::Stop
            } else {
                PreviewTickAction::Continue { saw_in_range: true }
            }
        } else if pos >= start - 0.25 && pos < end - 0.015 {
            PreviewTickAction::Continue { saw_in_range: true }
        } else if elapsed >= Duration::from_secs_f64((duration + 0.6).max(0.8)) {
            PreviewTickAction::Stop
        } else {
            PreviewTickAction::Continue {
                saw_in_range: false,
            }
        }
    } else if elapsed >= Duration::from_secs_f64(duration) {
        PreviewTickAction::Stop
    } else {
        PreviewTickAction::Continue { saw_in_range }
    }
}

fn post_mine_seek_target(mode: PostMineSeekMode, start_sec: f64, end_sec: f64) -> f64 {
    match mode {
        PostMineSeekMode::ClipEnd => end_sec,
        PostMineSeekMode::RewindToStart => start_sec,
    }
}

fn round_10ms(sec: f64) -> f64 {
    ((sec.max(0.0)) * 100.0).round() / 100.0
}

fn build_slider_state(
    window_origin: f64,
    window_span: f64,
    start_sec: f64,
    end_sec: f64,
    window: &mut Window,
    cx: &mut Context<TrimPopupView>,
) -> (Entity<SliderState>, Subscription) {
    let rel_start = (start_sec - window_origin).clamp(0.0, window_span) as f32;
    let rel_end = (end_sec - window_origin).clamp(rel_start as f64, window_span) as f32;
    let state = cx.new(|_| {
        SliderState::new()
            .min(0.0)
            .max(window_span as f32)
            .step(0.01)
            .default_value(SliderValue::Range(rel_start, rel_end))
    });
    let sub = cx.subscribe_in(&state, window, |this, _, ev: &SliderEvent, window, cx| {
        let (is_release, val) = match ev {
            SliderEvent::Change(v) => (false, v),
            SliderEvent::Release(v) => (true, v),
        };
        if let SliderValue::Range(s, e) = val {
            let new_start = round_10ms(this.window_origin + f64::from(*s));
            let new_end = round_10ms(this.window_origin + f64::from(*e)).max(new_start + 0.05);
            let start_changed = (this.start_sec - new_start).abs() > 1e-4;
            let end_changed = (this.end_sec - new_end).abs() > 1e-4;
            if start_changed || end_changed {
                this.start_sec = new_start;
                this.end_sec = new_end;
                if end_changed {
                    this.preview_end_bits
                        .store(new_end.to_bits(), Ordering::Relaxed);
                }
                if start_changed {
                    this.schedule_warm_seek(120, cx);
                }
                this.sync_sentence_from_cues(window, cx);
                cx.notify();
            }
            if is_release
                && !this.is_previewing
                && this
                    .warmed_start
                    .is_none_or(|w| (w - this.start_sec).abs() > 1e-4)
            {
                this.warm_seek_now();
            }
        }
    });
    (state, sub)
}

impl TrimPopupView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        backend: LookupBackend,
        mpv_client: MpvClient,
        shared_mpv_state: Rc<RefCell<MpvState>>,
        config: SharedMpvConfig,
        request: TrimPopupRequest,
        on_done: Option<TrimDoneCallback>,
        on_window_deactivated: Option<Rc<dyn Fn(&mut App)>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let start_sec = round_10ms(request.start_sec);
        let end_sec = round_10ms(request.end_sec).max(start_sec + 0.10);
        let window_origin = round_10ms((start_sec - 4.0).max(0.0));
        let window_span = ((end_sec + 4.0) - window_origin).max(10.0);

        let term_val = request.initial_term.clone();
        let sentence_val = request.initial_sentence.clone();

        let search_fn = ipc_anki_search_fn(backend.client().clone());
        let term_search = cx.new(|cx| {
            AnkiTermSearchInput::new(
                "trim-term",
                term_val,
                "Target word (optional)…",
                search_fn,
                window,
                cx,
            )
        });
        let _term_sub = cx.subscribe(&term_search, |this, _, ev: &AnkiTermSearchEvent, cx| {
            if let AnkiTermSearchEvent::TargetChanged(target) = ev {
                this.overwrite_target = target.clone();
                cx.notify();
            }
        });
        let sentence_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("Sentence context…");
            st.set_value(sentence_val, window, cx);
            st
        });

        let _sentence_sub = cx.subscribe(&sentence_input, |this, _, ev: &InputEvent, _cx| {
            if matches!(ev, InputEvent::Change) && !this.programmatic_sentence_update {
                this.user_edited_sentence = true;
            }
        });

        let (slider_state, _slider_sub) =
            build_slider_state(window_origin, window_span, start_sec, end_sec, window, cx);

        let mpv_state_bg = request.mpv_state.clone();
        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let loaded = cx
                    .background_executor()
                    .spawn(async move { load_subtitle_cues(&mpv_state_bg) })
                    .await;
                if !loaded.is_empty() {
                    let _ = this.update(&mut cx, |this, cx| {
                        let (_, count) = merge_cues_in_range(
                            &loaded,
                            this.start_sec,
                            this.end_sec,
                            this.request.mpv_state.sub_delay,
                        );
                        this.cues = loaded;
                        this.merged_cue_count = count;
                        cx.notify();
                    });
                }
            }
        })
        .detach();

        let cfg = config.get();
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        cx.observe_window_activation(window, move |this, window, cx| {
            if window.is_window_active() {
                if window.focused(cx).is_none() {
                    window.focus(&this.focus_handle, cx);
                }
            } else if let Some(cb) = &on_window_deactivated {
                cb(cx);
            }
        })
        .detach();

        let mut view = Self {
            backend,
            mpv_client,
            shared_mpv_state,
            config,
            request,
            term_search,
            overwrite_target: None,
            sentence_input,
            slider_state,
            window_origin,
            window_span,
            start_sec,
            end_sec,
            cues: Vec::new(),
            merged_cue_count: 1,
            user_edited_sentence: false,
            programmatic_sentence_update: false,
            image_format: cfg.image_format,
            record_audio: cfg.record_audio,
            record_image: cfg.record_image,
            is_previewing: false,
            preview_gen: 0,
            preview_task: None,
            preview_end_bits: Arc::new(AtomicU64::new(end_sec.to_bits())),
            warmed_start: None,
            warm_gen: 0,
            warm_task: None,
            is_mining: false,
            active_action: None,
            status_msg: None,
            on_done,
            focus_handle,
            _term_sub,
            _slider_sub,
            _sentence_sub,
        };
        view.warm_seek_now();
        view
    }

    fn sync_sentence_from_cues(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cues.is_empty() || self.user_edited_sentence {
            return;
        }
        let (merged, count) = merge_cues_in_range(
            &self.cues,
            self.start_sec,
            self.end_sec,
            self.request.mpv_state.sub_delay,
        );
        self.merged_cue_count = count;
        if !merged.is_empty() && self.sentence_input.read(cx).value().as_ref() != merged {
            self.programmatic_sentence_update = true;
            self.sentence_input.update(cx, |s, cx| {
                s.set_value(merged, window, cx);
            });
            self.programmatic_sentence_update = false;
        }
    }

    fn sync_slider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let min_origin = round_10ms((self.start_sec - 2.0).max(0.0));
        let max_end = self.window_origin + self.window_span;
        if self.start_sec < self.window_origin || self.end_sec > max_end {
            if self.start_sec < self.window_origin {
                self.window_origin = min_origin;
            }
            let needed_end = (self.end_sec + 2.0).max(self.window_origin + self.window_span);
            self.window_span = (needed_end - self.window_origin).max(10.0);
            let (state, sub) = build_slider_state(
                self.window_origin,
                self.window_span,
                self.start_sec,
                self.end_sec,
                window,
                cx,
            );
            self.slider_state = state;
            self._slider_sub = sub;
        } else {
            let rel_s = (self.start_sec - self.window_origin) as f32;
            let rel_e = (self.end_sec - self.window_origin) as f32;
            self.slider_state.update(cx, |s, cx| {
                s.set_value(SliderValue::Range(rel_s, rel_e), window, cx);
            });
        }
    }

    fn expand_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prev_origin = self.window_origin;
        self.window_origin = round_10ms((self.window_origin - 4.0).max(0.0));
        let extra_left = prev_origin - self.window_origin;
        self.window_span = (self.window_span + extra_left + 4.0).max(10.0);
        let (state, sub) = build_slider_state(
            self.window_origin,
            self.window_span,
            self.start_sec,
            self.end_sec,
            window,
            cx,
        );
        self.slider_state = state;
        self._slider_sub = sub;
        cx.notify();
    }

    fn warm_seek_now(&mut self) {
        if self.is_previewing || !self.request.mpv_state.connected {
            return;
        }
        self.warm_task.take();
        self.warm_gen = self.warm_gen.wrapping_add(1);
        if self
            .warmed_start
            .is_some_and(|w| (w - self.start_sec).abs() <= 1e-4)
            && self
                .mpv_client
                .time_pos()
                .is_some_and(|p| (p - self.start_sec).abs() <= 0.08)
        {
            return;
        }
        self.mpv_client.send(MpvCommand::SeekAbsolute(self.start_sec));
        self.warmed_start = Some(self.start_sec);
    }

    fn schedule_warm_seek(&mut self, delay_ms: u64, cx: &mut Context<Self>) {
        self.warmed_start = None;
        self.warm_task.take();
        if self.is_previewing || !self.request.mpv_state.connected {
            return;
        }
        if delay_ms == 0 {
            self.warm_seek_now();
            return;
        }
        self.warm_gen = self.warm_gen.wrapping_add(1);
        let gen = self.warm_gen;
        self.warm_task = Some(cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                cx.background_executor()
                    .timer(Duration::from_millis(delay_ms))
                    .await;
                let _ = this.update(&mut cx, |this, _cx| {
                    if this.warm_gen == gen && !this.is_previewing {
                        this.warm_seek_now();
                    }
                });
            }
        }));
    }

    fn set_start(&mut self, next: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.start_sec = round_10ms(next.max(0.0)).min(self.end_sec - 0.05);
        self.sync_slider(window, cx);
        self.sync_sentence_from_cues(window, cx);
        self.schedule_warm_seek(80, cx);
        cx.notify();
    }

    fn set_end(&mut self, next: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.end_sec = round_10ms(next).max(self.start_sec + 0.05);
        self.preview_end_bits
            .store(self.end_sec.to_bits(), Ordering::Relaxed);
        self.sync_slider(window, cx);
        self.sync_sentence_from_cues(window, cx);
        cx.notify();
    }

    fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        if self.is_previewing {
            self.preview_gen = self.preview_gen.wrapping_add(1);
            self.is_previewing = false;
            self.preview_task.take();
            self.warmed_start = None;
            self.mpv_client.send(MpvCommand::SetPause(true));
            cx.notify();
            return;
        }

        self.warm_task.take();
        self.warm_gen = self.warm_gen.wrapping_add(1);
        let start = self.start_sec;
        self.preview_end_bits
            .store(self.end_sec.to_bits(), Ordering::Relaxed);
        self.preview_gen = self.preview_gen.wrapping_add(1);
        let gen = self.preview_gen;

        let already_at_start = self
            .warmed_start
            .is_some_and(|w| (w - start).abs() <= 0.015)
            && self
                .mpv_client
                .time_pos()
                .is_some_and(|pos| (pos - start).abs() <= 0.08);
        self.is_previewing = true;
        self.warmed_start = None;

        if !already_at_start {
            self.mpv_client.send(MpvCommand::SeekAbsolute(start));
        }
        self.mpv_client.send(MpvCommand::SetPause(false));
        cx.notify();

        let mpv_client = self.mpv_client.clone();
        let live_time_pos = self.mpv_client.live_time_pos();
        let preview_end_bits = self.preview_end_bits.clone();
        self.preview_task = Some(cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let started_at = Instant::now();
                let mut saw_in_range = already_at_start;
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(10))
                        .await;
                    let end = f64::from_bits(preview_end_bits.load(Ordering::Relaxed));
                    let pos = live_time_pos.get();
                    match evaluate_preview_tick(pos, start, end, saw_in_range, started_at.elapsed())
                    {
                        PreviewTickAction::Continue {
                            saw_in_range: next_saw,
                        } => {
                            saw_in_range = next_saw;
                        }
                        PreviewTickAction::Stop => {
                            mpv_client.send(MpvCommand::SetPause(true));
                            let _ = this.update(&mut cx, |this, cx| {
                                if this.preview_gen == gen && this.is_previewing {
                                    this.is_previewing = false;
                                    this.preview_task = None;
                                    this.warm_seek_now();
                                    cx.notify();
                                }
                            });
                            break;
                        }
                    }
                }
            }
        }));
    }

    fn stop_preview_and_close(&mut self, window: &mut Window) {
        self.warm_task.take();
        self.warm_gen = self.warm_gen.wrapping_add(1);
        self.preview_task.take();
        if self.is_previewing {
            self.preview_gen = self.preview_gen.wrapping_add(1);
            self.is_previewing = false;
            self.mpv_client.send(MpvCommand::SetPause(true));
        }
        window.remove_window();
    }

    fn submit_now(
        &mut self,
        action: TrimSubmitAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_mining {
            return;
        }
        self.warm_task.take();
        self.warm_gen = self.warm_gen.wrapping_add(1);
        self.preview_task.take();
        if self.is_previewing {
            self.preview_gen = self.preview_gen.wrapping_add(1);
            self.is_previewing = false;
            self.mpv_client.send(MpvCommand::SetPause(true));
        }

        self.is_mining = true;
        self.active_action = Some(action);
        self.status_msg = Some(match action {
            TrimSubmitAction::MineNew => "Encoding clip…".to_string(),
            TrimSubmitAction::OverwriteAnkiNote => "Overwriting Anki note…".to_string(),
            TrimSubmitAction::UpdateLastSavedNote => "Updating last saved note…".to_string(),
            TrimSubmitAction::UpdateLastAnkiNote => "Updating last Anki note…".to_string(),
        });
        cx.notify();

        let cfg = self.config.get();
        let clip = ClipExtractOptions {
            start_sec: self.start_sec,
            end_sec: self.end_sec,
            image_format: self.image_format,
            anim_fps: cfg.anim_fps,
            media_width: cfg.media_width,
            anim_max_duration_ms: cfg.anim_max_duration_ms,
            record_audio: self.record_audio,
            record_image: self.record_image,
        };

        let sentence = self.sentence_input.read(cx).value().to_string();
        let term = self.term_search.read(cx).value(cx);
        let overwrite_note_id = self.overwrite_target.as_ref().map(|t| t.note_id);
        let backend = self.backend.clone();
        let mpv_client = self.mpv_client.clone();
        let post_mine_seek_mode = cfg.post_mine_seek_mode;
        let mpv_connected =
            self.request.mpv_state.connected || self.shared_mpv_state.borrow().connected;
        let mpv_state = self.request.mpv_state.clone();
        let entry_idx = self.request.entry_idx;
        let effective_entry = self.request.entry.clone().filter(|_| {
            let cur = term.trim();
            cur.is_empty() || cur == self.request.initial_term.trim()
        });
        let on_done = self.on_done.clone();
        let any_window = window.window_handle();
        let seek_start = clip.start_sec;
        let seek_end = clip.end_sec;

        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        match action {
                            TrimSubmitAction::MineNew => {
                                if let Some(entry) = effective_entry {
                                    let sentence_opt =
                                        (!sentence.trim().is_empty()).then_some(sentence.as_str());
                                    backend.mine_entry(
                                        &entry,
                                        sentence_opt,
                                        &mpv_state,
                                        &cfg,
                                        Some(&clip),
                                    )
                                } else {
                                    backend.mine_clip_card(&term, &sentence, &mpv_state, &cfg, &clip)
                                }
                            }
                            TrimSubmitAction::OverwriteAnkiNote => {
                                let Some(note_id) = overwrite_note_id else {
                                    anyhow::bail!("No Anki note selected to overwrite.");
                                };
                                backend.overwrite_anki_note(
                                    note_id,
                                    effective_entry.as_ref(),
                                    &term,
                                    &sentence,
                                    &mpv_state,
                                    &clip,
                                )
                            }
                            TrimSubmitAction::UpdateLastSavedNote => backend.update_last_card(
                                &sentence,
                                &mpv_state,
                                &clip,
                                UpdateLastCardTarget::SavedNote,
                            ),
                            TrimSubmitAction::UpdateLastAnkiNote => backend.update_last_card(
                                &sentence,
                                &mpv_state,
                                &clip,
                                UpdateLastCardTarget::Anki,
                            ),
                        }
                    })
                    .await;

                match res {
                    Ok(status) => {
                        if mpv_connected {
                            let target =
                                post_mine_seek_target(post_mine_seek_mode, seek_start, seek_end);
                            mpv_client.send(MpvCommand::SeekAbsolute(target));
                        }
                        if let Some(cb) = on_done {
                            cx.update(|cx| {
                                cb(entry_idx, status, cx);
                            });
                        }
                        let _ = any_window.update(&mut cx, |_, window, _| {
                            window.remove_window();
                        });
                    }
                    Err(err) => {
                        let _ = this.update(&mut cx, |this, cx| {
                            this.is_mining = false;
                            this.active_action = None;
                            this.status_msg = Some(format!("Err: {err}"));
                            cx.notify();
                        });
                    }
                }
            }
        })
        .detach();
    }
}

impl Render for TrimPopupView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let duration = (self.end_sec - self.start_sec).max(0.0);

        v_flex()
            .id("trim-popup-root")
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key.eq_ignore_ascii_case("escape")
                    && !ev.keystroke.modifiers.platform
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.alt
                {
                    cx.stop_propagation();
                    this.stop_preview_and_close(window);
                }
            }))
            .size_full()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .p_3()
            .gap_2()
            .child(render_header(self, duration, &theme, cx))
            .child(render_term_section(self, &theme))
            .child(render_sentence_section(self, &theme, cx))
            .child(render_slider_section(self, &theme, cx))
            .child(render_nudge_row(self, true, &theme, cx))
            .child(render_nudge_row(self, false, &theme, cx))
            .child(render_media_row(self, &theme, cx))
            .child(div().flex_1())
            .child(render_footer(self, &theme, cx))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        PostMineSeekMode, PreviewTickAction, evaluate_preview_tick, post_mine_seek_target,
    };

    #[test]
    fn post_mine_seek_target_matches_mode() {
        assert_eq!(
            post_mine_seek_target(PostMineSeekMode::ClipEnd, 12.3, 15.8),
            15.8
        );
        assert_eq!(
            post_mine_seek_target(PostMineSeekMode::RewindToStart, 12.3, 15.8),
            12.3
        );
    }

    #[test]
    fn preview_tick_stops_on_time_pos_and_waits_for_unwarmed_seek() {
        // Warmed preview: already in range, continues until reaching end - 0.015.
        assert_eq!(
            evaluate_preview_tick(Some(10.5), 10.0, 12.0, true, Duration::from_millis(500)),
            PreviewTickAction::Continue { saw_in_range: true }
        );
        assert_eq!(
            evaluate_preview_tick(Some(11.99), 10.0, 12.0, true, Duration::from_secs(2)),
            PreviewTickAction::Stop
        );

        // Unwarmed preview: stale position past `end` before seek completes does not stop immediately.
        assert_eq!(
            evaluate_preview_tick(Some(15.0), 10.0, 12.0, false, Duration::from_millis(50)),
            PreviewTickAction::Continue {
                saw_in_range: false
            }
        );
        // Once seek lands near `start`, it enters range and then stops at `end`.
        assert_eq!(
            evaluate_preview_tick(Some(9.95), 10.0, 12.0, false, Duration::from_millis(120)),
            PreviewTickAction::Continue { saw_in_range: true }
        );
        assert_eq!(
            evaluate_preview_tick(Some(12.0), 10.0, 12.0, true, Duration::from_millis(2150)),
            PreviewTickAction::Stop
        );

        // Fallback when live time-pos is unavailable uses wall-clock duration.
        assert_eq!(
            evaluate_preview_tick(None, 10.0, 12.0, false, Duration::from_millis(1900)),
            PreviewTickAction::Continue {
                saw_in_range: false
            }
        );
        assert_eq!(
            evaluate_preview_tick(None, 10.0, 12.0, false, Duration::from_millis(2000)),
            PreviewTickAction::Stop
        );

        // Hard safety cap stops even if `pos` is stuck below `end`.
        assert_eq!(
            evaluate_preview_tick(Some(10.5), 10.0, 12.0, true, Duration::from_millis(4500)),
            PreviewTickAction::Stop
        );
    }
}
