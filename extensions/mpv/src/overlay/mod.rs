mod controls;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{
    AnyWindowHandle, App, AppContext, AsyncApp, Bounds, ClipboardItem, Context, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent, ModifiersChangedEvent, MouseButton,
    MouseMoveEvent, ParentElement, PathPromptOptions, Pixels, Point, Render, Styled, Task,
    WeakEntity, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
    component::v_flex,
    px, transparent_black,
};
use ycdrs_ext_ui::{activate_app, char_range_at, popup_bounds_for_anchor};
use ycdrs_ipc::{
    PopupAnchor, SLOT_SENTENCE_TOOLBAR, SelectedEntrySnapshot, SelectedEntrySource,
    UiActionContext, UiActionDescriptor, snap_byte_offset_to_word_start,
};

use crate::config::{
    MpvConfig, SharedMpvConfig, TrimPopupMode, key_up_matches_keybind, matches_keybind,
};
use crate::config_window::ConfigWindowView;
use crate::media_mine::{ClipExtractOptions, LookupBackend};
use crate::mpv_ipc::{MpvClient, MpvCommand, MpvEvent, MpvState, SubtitleTrackInfo};
use crate::mpv_launcher::collect_videos_in_folder;
use crate::sub_tracks::{
    SubtitleCue, find_subtitle_seek_stop, format_recent_history_context, load_subtitle_cues,
    merge_cues_in_range, surrounding_subtitle_context,
};
use crate::trim_popup::{TrimPopupRequest, TrimPopupView};

use controls::{render_controls_slot, render_subtitle_pill};

gpui_kit::actions!(
    yomichan_mpv,
    [
        DismissPopup,
        OpenSearchWindow,
        ToggleAutoHover,
        TogglePause,
        SubSeekPrev,
        SubSeekNext,
        SubSeekNextAppend,
        SeekBackShort,
        SeekForwardShort,
        SeekBackLong,
        SeekForwardLong,
        SubDelayEarlier,
        SubDelayLater,
        SubDelayReset,
        ToggleControls,
        CopySelection,
    ]
);

#[cfg(target_os = "macos")]
fn is_shift_key_down() -> bool {
    extern "C" {
        fn CGEventSourceFlagsState(state_id: i32) -> u64;
    }
    const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION_STATE: i32 = 0;
    const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
    // SAFETY: Read-only CoreGraphics query for current session modifier flags.
    let flags = unsafe { CGEventSourceFlagsState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION_STATE) };
    (flags & K_CG_EVENT_FLAG_MASK_SHIFT) != 0
}

#[cfg(not(target_os = "macos"))]
fn is_shift_key_down() -> bool {
    false
}

#[derive(Clone, Copy, Debug)]
struct PendingSeek {
    origin: f64,
    target: f64,
    at: Instant,
}

#[derive(Clone, Debug)]
struct PendingAppendSub {
    remaining: usize,
    last_sub_text: String,
    expires_at: Instant,
}

type CueCacheKey = (Option<String>, Option<String>, Option<SubtitleTrackInfo>);

/// Always-on-top transparent GPUI overlay sitting over `mpv` subtitles.
///
/// Connects to a running `yomichan-app` host over loopback TCP IPC.
pub struct MpvOverlayView {
    backend: LookupBackend,
    mpv_client: MpvClient,
    mpv_state: MpvState,
    shared_mpv_state: Rc<RefCell<MpvState>>,
    config: SharedMpvConfig,
    launch_mpv: Rc<dyn Fn(Vec<PathBuf>) -> anyhow::Result<()>>,
    launch_error: Option<String>,
    picker_open: bool,
    on_window_deactivated: Option<Rc<dyn Fn(&mut App)>>,
    focus_handle: FocusHandle,
    host_popup_shown: bool,
    hover_popup_active: bool,
    action_key_held: bool,
    last_anchor: Option<PopupAnchor>,
    last_bar_bounds: Option<Bounds<Pixels>>,
    trim_popup: Option<AnyWindowHandle>,
    config_window: Option<AnyWindowHandle>,
    paused_by_us: bool,
    last_hovered_char_start: Option<usize>,
    last_hovered_term: String,
    highlight_range: Option<Range<usize>>,
    is_selecting: bool,
    last_hover_byte: Option<usize>,
    last_hover_pos: Option<Point<Pixels>>,
    last_observed_shift: bool,
    shift_watch_task: Option<Task<()>>,
    selection_anchor: Option<usize>,
    selection_range: Option<Range<usize>>,
    lookup_gen: u64,
    hover_task: Option<Task<()>>,
    cues: Vec<SubtitleCue>,
    cues_key: Option<CueCacheKey>,
    cues_gen: u64,
    recent_sub_history: VecDeque<String>,
    pending_seek: Option<PendingSeek>,
    preserve_pinned_popups_until: Option<Instant>,
    pending_append_sub: Option<PendingAppendSub>,
    append_popup_queue: VecDeque<String>,
    append_popup_in_flight: bool,
    pub(super) recording_start_sec: Option<f64>,
    recording_tick_task: Option<Task<()>>,
    pub(super) ui_actions: Vec<UiActionDescriptor>,
    ui_actions_poll_task: Option<Task<()>>,
}

impl MpvOverlayView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        backend: LookupBackend,
        mpv_client: MpvClient,
        shared_mpv_state: Rc<RefCell<MpvState>>,
        config: SharedMpvConfig,
        launch_mpv: Rc<dyn Fn(Vec<PathBuf>) -> anyhow::Result<()>>,
        on_window_deactivated: Option<Rc<dyn Fn(&mut App)>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let initial_state = shared_mpv_state.borrow().clone();

        let on_deact_obs = on_window_deactivated.clone();
        cx.observe_window_activation(window, move |this, window, cx| {
            if window.is_window_active() {
                this.config.reload_from_disk();
                this.refresh_ui_actions(cx);
                if window.focused(cx).is_none() {
                    window.focus(&this.focus_handle, cx);
                }
                cx.notify();
            } else {
                this.action_key_held = false;
                if let Some(cb) = &on_deact_obs {
                    cb(cx);
                }
            }
        })
        .detach();

        let mut view = Self {
            backend,
            mpv_client,
            mpv_state: initial_state,
            shared_mpv_state,
            config,
            launch_mpv,
            launch_error: None,
            picker_open: false,
            on_window_deactivated,
            focus_handle,
            host_popup_shown: false,
            hover_popup_active: false,
            action_key_held: false,
            last_anchor: None,
            last_bar_bounds: None,
            trim_popup: None,
            config_window: None,
            paused_by_us: false,
            last_hovered_char_start: None,
            last_hovered_term: String::new(),
            highlight_range: None,
            is_selecting: false,
            last_hover_byte: None,
            last_hover_pos: None,
            last_observed_shift: false,
            shift_watch_task: None,
            selection_anchor: None,
            selection_range: None,
            lookup_gen: 0,
            hover_task: None,
            cues: Vec::new(),
            cues_key: None,
            cues_gen: 0,
            recent_sub_history: VecDeque::new(),
            pending_seek: None,
            preserve_pinned_popups_until: None,
            pending_append_sub: None,
            append_popup_queue: VecDeque::new(),
            append_popup_in_flight: false,
            recording_start_sec: None,
            recording_tick_task: None,
            ui_actions: Vec::new(),
            ui_actions_poll_task: None,
        };
        view.maybe_reload_cues(cx);
        view.refresh_ui_actions(cx);
        view.start_ui_actions_poll(cx);
        view
    }

    fn start_ui_actions_poll(&mut self, cx: &mut Context<Self>) {
        self.ui_actions_poll_task =
            Some(cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                let mut cx = cx.clone();
                async move {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_secs(3))
                            .await;
                        let alive = this
                            .update(&mut cx, |this, cx| {
                                this.refresh_ui_actions(cx);
                            })
                            .is_ok();
                        if !alive {
                            break;
                        }
                    }
                }
            }));
    }

    fn refresh_ui_actions(&mut self, cx: &mut Context<Self>) {
        let client = self.backend.client().clone();
        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let actions = cx
                    .background_executor()
                    .spawn(async move {
                        client
                            .list_ui_actions(Some(SLOT_SENTENCE_TOOLBAR))
                            .unwrap_or_default()
                    })
                    .await;
                let _ = this.update(&mut cx, |this, cx| {
                    if this.ui_actions != actions {
                        this.ui_actions = actions;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn trigger_ui_action(
        &mut self,
        action_id: String,
        anchor: Option<PopupAnchor>,
        cx: &mut Context<Self>,
    ) {
        let text = {
            let sub = self.mpv_state.sub_text.trim();
            if !sub.is_empty() {
                sub.to_string()
            } else {
                self.last_hovered_term.clone()
            }
        };
        let target = (!self.last_hovered_term.is_empty()).then(|| self.last_hovered_term.clone());
        let anchor = anchor.or(self.last_anchor).or_else(|| {
            self.last_bar_bounds.map(|wb| PopupAnchor {
                x: f32::from(wb.origin.x + wb.size.width * 0.5),
                top_y: f32::from(wb.origin.y),
                bottom_y: f32::from(wb.origin.y + wb.size.height),
            })
        });

        let cfg = self.config.get();
        if cfg.pause_on_action_popup && !self.mpv_state.paused {
            self.mpv_client.send(MpvCommand::SetPause(true));
            self.mpv_state.paused = true;
            self.paused_by_us = true;
        }
        self.host_popup_shown = true;

        let surrounding_context = self.build_surrounding_context(&text, &cfg);
        let client = self.backend.client().clone();
        let ctx = UiActionContext {
            action_id,
            slot: SLOT_SENTENCE_TOOLBAR.to_string(),
            text,
            target,
            source_lang: None,
            profile: None,
            definition_hint: None,
            anchor,
            auto_pin: cfg.auto_pin_action_popup,
            surrounding_context,
        };
        cx.background_executor()
            .spawn(async move {
                let _ = client.invoke_ui_action(ctx);
            })
            .detach();
        cx.notify();
    }

    fn build_surrounding_context(&mut self, current_text: &str, cfg: &MpvConfig) -> Option<String> {
        let before = cfg.surrounding_context_before as usize;
        let after = cfg.surrounding_context_after as usize;
        if before == 0 && after == 0 {
            return None;
        }
        if !self.cues.is_empty() {
            let pos = self
                .resolve_seek_origin(Instant::now())
                .or(self.mpv_state.sub_start);
            if let Some(pos) = pos {
                if let Some(ctx) = surrounding_subtitle_context(
                    &self.cues,
                    pos,
                    self.mpv_state.sub_delay,
                    current_text,
                    before,
                    after,
                ) {
                    return Some(ctx);
                }
            }
        }
        let history = self.recent_sub_history.make_contiguous();
        format_recent_history_context(history, current_text, before)
    }

    fn maybe_reload_cues(&mut self, cx: &mut Context<Self>) {
        if !self.mpv_state.connected {
            self.cues.clear();
            self.cues_key = None;
            self.pending_seek = None;
            self.cues_gen = self.cues_gen.wrapping_add(1);
            return;
        }

        let key: CueCacheKey = (
            self.mpv_state.working_directory.clone(),
            self.mpv_state.media_path.clone(),
            self.mpv_state.active_sub_track.clone(),
        );
        if self.cues_key.as_ref() == Some(&key) {
            return;
        }

        self.cues_key = Some(key);
        self.cues.clear();
        self.pending_seek = None;
        self.cues_gen = self.cues_gen.wrapping_add(1);

        if self.mpv_state.media_path.is_none() && self.mpv_state.active_sub_track.is_none() {
            return;
        }

        let snapshot = self.mpv_state.clone();
        let gen = self.cues_gen;
        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let loaded = cx
                    .background_executor()
                    .spawn(async move { load_subtitle_cues(&snapshot) })
                    .await;
                let _ = this.update(&mut cx, |this, _cx| {
                    if this.cues_gen == gen {
                        this.cues = loaded;
                    }
                });
            }
        })
        .detach();
    }

    pub fn handle_mpv_event(&mut self, ev: MpvEvent, cx: &mut Context<Self>) {
        let changed = self.mpv_state.apply_event(&ev);
        match ev {
            MpvEvent::Disconnected => {
                self.hover_task.take();
                self.shift_watch_task.take();
                self.action_key_held = false;
                self.hover_popup_active = false;
                self.last_hovered_char_start = None;
                self.highlight_range = None;
                self.is_selecting = false;
                self.last_hover_byte = None;
                self.last_hover_pos = None;
                self.selection_anchor = None;
                self.selection_range = None;
                self.cues.clear();
                self.cues_key = None;
                self.recent_sub_history.clear();
                self.pending_seek = None;
                self.preserve_pinned_popups_until = None;
                self.pending_append_sub = None;
                self.append_popup_queue.clear();
                self.cues_gen = self.cues_gen.wrapping_add(1);
                self.cancel_custom_recording(cx);
            }
            MpvEvent::MediaPath(_) => {
                self.recent_sub_history.clear();
                self.maybe_reload_cues(cx);
            }
            MpvEvent::Connected
            | MpvEvent::ActiveSubTrack(_)
            | MpvEvent::WorkingDirectory(_) => {
                self.maybe_reload_cues(cx);
            }
            MpvEvent::TimePos(Some(pos)) => {
                if let Some(p) = self.pending_seek {
                    if ((pos - p.target).abs() <= 0.15
                        && (pos - p.target).abs() < (pos - p.origin).abs())
                        || p.at.elapsed() >= Duration::from_millis(650)
                    {
                        self.pending_seek = None;
                    }
                }
            }
            MpvEvent::SubText(new_text) => {
                self.hover_task.take();
                self.shift_watch_task.take();
                self.action_key_held = false;
                self.hover_popup_active = false;
                self.last_hovered_char_start = None;
                self.highlight_range = None;
                self.is_selecting = false;
                self.last_hover_byte = None;
                self.last_hover_pos = None;
                self.selection_anchor = None;
                self.selection_range = None;
                let normalized_sub = new_text.split_whitespace().collect::<Vec<_>>().join(" ");
                if !normalized_sub.is_empty()
                    && self.recent_sub_history.back() != Some(&normalized_sub)
                {
                    if self.recent_sub_history.len() >= 8 {
                        self.recent_sub_history.pop_front();
                    }
                    self.recent_sub_history.push_back(normalized_sub);
                }
                let now = Instant::now();
                let mut append_text: Option<String> = None;
                if let Some(pending) = self.pending_append_sub.as_mut() {
                    if now > pending.expires_at {
                        self.pending_append_sub = None;
                    } else if !new_text.trim().is_empty()
                        && new_text.trim() != pending.last_sub_text.trim()
                    {
                        pending.last_sub_text = new_text.clone();
                        pending.remaining = pending.remaining.saturating_sub(1);
                        if pending.remaining == 0 {
                            self.pending_append_sub = None;
                        }
                        append_text = Some(new_text);
                    }
                }
                if let Some(text) = append_text {
                    self.enqueue_append_popup_text(text, cx);
                }
                let preserve_pinned = self.pending_append_sub.is_some()
                    || self
                        .preserve_pinned_popups_until
                        .is_some_and(|until| now <= until);
                if preserve_pinned {
                    self.hide_unpinned_popups(cx);
                } else {
                    self.preserve_pinned_popups_until = None;
                    self.hide_all_popups(cx);
                }
            }
            MpvEvent::Paused(false) => {
                self.hover_task.take();
                self.paused_by_us = false;
                self.hide_all_popups(cx);
            }
            MpvEvent::WindowMinimized(true) => {
                self.hide_all_popups(cx);
            }
            _ => {}
        }

        if changed {
            cx.notify();
        }
    }

    fn on_subtitle_hover(
        &mut self,
        byte_ix: Option<usize>,
        event: MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let wb = window.window_bounds().get_bounds();
        self.last_bar_bounds = Some(wb);
        self.last_hover_byte = byte_ix;
        self.last_hover_pos = byte_ix.map(|_| event.position);
        self.sync_shift_watcher(cx);

        if self.is_selecting {
            if event.pressed_button == Some(MouseButton::Left) {
                if let Some(byte_ix) = byte_ix {
                    if let Some(cur) = char_range_at(&self.mpv_state.sub_text, byte_ix) {
                        let anchor_byte = *self.selection_anchor.get_or_insert(cur.start);
                        let anchor_span =
                            char_range_at(&self.mpv_state.sub_text, anchor_byte).unwrap_or(cur.clone());
                        let start = anchor_span.start.min(cur.start);
                        let end = anchor_span.end.max(cur.end);
                        if start < end {
                            self.selection_range = Some(start..end);
                            if let Some(slice) = self.mpv_state.sub_text.get(start..end) {
                                let trimmed = slice.trim();
                                if !trimmed.is_empty() {
                                    self.last_hovered_term = trimmed.to_string();
                                }
                            }
                            cx.notify();
                        }
                    }
                }
                return;
            }
            self.is_selecting = false;
        }

        let cfg = self.config.get();
        let shift_down = event.modifiers.shift || is_shift_key_down();
        self.last_observed_shift = shift_down;
        if !cfg.auto_hover && !shift_down {
            self.hover_task.take();
            self.last_hovered_char_start = None;
            if self.hover_popup_active && !self.action_key_held {
                self.hover_popup_active = false;
                self.hide_unpinned_popups(cx);
            }
            return;
        }

        let Some(byte_ix) = byte_ix else {
            self.hover_task.take();
            return;
        };

        self.trigger_hover_lookup(byte_ix, event.position, wb, 25, cx);
    }

    fn sync_shift_watcher(&mut self, cx: &mut Context<Self>) {
        if !cfg!(target_os = "macos")
            || self.last_hover_byte.is_none()
            || self.config.get().auto_hover
        {
            self.shift_watch_task.take();
            return;
        }
        if self.shift_watch_task.is_some() {
            return;
        }
        self.last_observed_shift = is_shift_key_down();
        self.shift_watch_task = Some(cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(20))
                        .await;
                    let shift_now = is_shift_key_down();
                    let keep_watching = this
                        .update(&mut cx, |this, cx| {
                            if this.last_hover_byte.is_none() || this.config.get().auto_hover {
                                this.shift_watch_task = None;
                                return false;
                            }
                            if shift_now != this.last_observed_shift {
                                this.handle_shift_state_change(shift_now, None, cx);
                            }
                            true
                        })
                        .unwrap_or(false);
                    if !keep_watching {
                        break;
                    }
                }
            }
        }));
    }

    fn handle_shift_state_change(
        &mut self,
        shift_down: bool,
        wb: Option<Bounds<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        self.last_observed_shift = shift_down;
        if shift_down {
            if let (Some(byte_ix), Some(pos), Some(wb)) =
                (self.last_hover_byte, self.last_hover_pos, wb.or(self.last_bar_bounds))
            {
                self.trigger_hover_lookup(byte_ix, pos, wb, 0, cx);
            }
        } else if !self.config.get().auto_hover {
            self.hover_task.take();
            self.last_hovered_char_start = None;
            self.hover_popup_active = false;
            if !self.action_key_held {
                self.hide_unpinned_popups(cx);
            }
        }
    }

    fn trigger_hover_lookup(
        &mut self,
        byte_ix: usize,
        pos: Point<Pixels>,
        wb: Bounds<Pixels>,
        debounce_ms: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(char_span) = char_range_at(&self.mpv_state.sub_text, byte_ix) else {
            self.hover_task.take();
            return;
        };
        let snapped_start = snap_byte_offset_to_word_start(&self.mpv_state.sub_text, char_span.start);
        if self.last_hovered_char_start == Some(snapped_start) {
            return;
        }
        self.last_hovered_char_start = Some(snapped_start);

        self.last_bar_bounds = Some(wb);
        let anchor = PopupAnchor {
            x: f32::from(wb.origin.x + pos.x),
            top_y: f32::from(wb.origin.y),
            bottom_y: f32::from(wb.origin.y + wb.size.height),
        };
        self.last_anchor = Some(anchor);

        let cfg = self.config.get();
        if cfg.auto_pause && !self.mpv_state.paused {
            self.mpv_client.send(MpvCommand::SetPause(true));
            self.paused_by_us = true;
        }

        let sentence = self.mpv_state.sub_text.clone();
        self.hover_task.take();
        self.lookup_gen = self.lookup_gen.wrapping_add(1);
        let gen = self.lookup_gen;
        let backend = self.backend.clone();
        let prefer_popup = cfg.prefer_popup;

        self.hover_task = Some(cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                if debounce_ms > 0 {
                    cx.background_executor()
                        .timer(Duration::from_millis(debounce_ms))
                        .await;
                }
                let sentence_bg = sentence.clone();
                let client = backend.client().clone();
                let span = cx
                    .background_executor()
                    .spawn(async move {
                        let rpc = if prefer_popup {
                            client.show_popup(
                                &sentence_bg,
                                Some(snapped_start),
                                Some(sentence_bg.clone()),
                                Some(anchor),
                            )
                        } else {
                            client.hover_search(
                                &sentence_bg,
                                snapped_start,
                                false,
                                false,
                                Some(anchor),
                            )
                        };
                        match rpc {
                            Ok(m) => (m.start_byte, m.matched_text, m.matched_byte_len),
                            Err(_) => {
                                let tok = hovered_token_at(&sentence_bg, snapped_start);
                                if !tok.is_empty() {
                                    let _ = client.open_search_background(tok);
                                }
                                (snapped_start, tok.to_string(), tok.len())
                            }
                        }
                    })
                    .await;

                let _ = this.update(&mut cx, |this, cx| {
                    if this.lookup_gen != gen {
                        return;
                    }
                    let (start_byte, matched_text, matched_len) = span;
                    this.last_hovered_term = if !matched_text.is_empty() {
                        matched_text
                    } else {
                        hovered_token_at(&this.mpv_state.sub_text, start_byte).to_string()
                    };
                    this.highlight_range = if matched_len > 0 {
                        Some(start_byte..(start_byte + matched_len))
                    } else {
                        let tok = hovered_token_at(&this.mpv_state.sub_text, start_byte);
                        if !tok.is_empty() {
                            Some(start_byte..(start_byte + tok.len()))
                        } else {
                            char_range_at(&this.mpv_state.sub_text, start_byte)
                        }
                    };
                    this.host_popup_shown = true;
                    this.hover_popup_active = true;
                    if let Some(reporter) = this.backend.stats_reporter().cloned() {
                        let term = this.last_hovered_term.clone();
                        let subject = crate::media_mine::extract_video_name(&this.mpv_state)
                            .map(ToOwned::to_owned);
                        if let Some(subject) = subject {
                            cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                                let mut cx = cx.clone();
                                async move {
                                    cx.background_executor()
                                        .timer(Duration::from_millis(400))
                                        .await;
                                    let _ = this.update(&mut cx, |this, _| {
                                        if this.lookup_gen == gen && this.host_popup_shown {
                                            let pos_ratio = this
                                                .mpv_client
                                                .live_time_pos()
                                                .get()
                                                .zip(this.mpv_state.duration)
                                                .and_then(|(pos, dur)| {
                                                    (dur > 0.0).then(|| (pos / dur).clamp(0.0, 1.0))
                                                });
                                            reporter.record_lookup(subject, term, pos_ratio);
                                        }
                                    });
                                }
                            })
                            .detach();
                        }
                    }
                    cx.notify();
                });
            }
        }));
    }

    pub fn hide_host_popup_if_needed(&mut self, cx: &mut Context<Self>) {
        self.preserve_pinned_popups_until = None;
        self.pending_append_sub = None;
        self.append_popup_queue.clear();
        if !self.host_popup_shown {
            return;
        }
        self.host_popup_shown = false;
        self.hover_popup_active = false;
        self.action_key_held = false;
        let client = self.backend.client().clone();
        cx.background_executor()
            .spawn(async move {
                let _ = client.hide_popup();
            })
            .detach();
    }

    pub fn hide_unpinned_popups(&mut self, cx: &mut Context<Self>) {
        if self.host_popup_shown {
            self.last_hovered_char_start = None;
            let client = self.backend.client().clone();
            cx.background_executor()
                .spawn(async move {
                    let _ = client.hide_popup_if_unpinned();
                })
                .detach();
        }
    }

    pub fn hide_all_popups(&mut self, cx: &mut Context<Self>) {
        self.hide_host_popup_if_needed(cx);
    }

    pub fn close_auxiliary_windows(&mut self, cx: &mut Context<Self>) {
        if let Some(trim) = self.trim_popup.take() {
            let _ = trim.update(cx, |_, window, _| window.remove_window());
        }
        self.hide_all_popups(cx);
    }

    fn copy_selection(&self, cx: &mut Context<Self>) {
        let text = self
            .selection_range
            .as_ref()
            .and_then(|r| self.mpv_state.sub_text.get(r.clone()))
            .filter(|s| !s.is_empty())
            .unwrap_or(self.mpv_state.sub_text.as_str());
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        }
    }

    fn dismiss_popup(&mut self, cx: &mut Context<Self>) {
        self.hover_task.take();
        self.shift_watch_task.take();
        self.action_key_held = false;
        self.hover_popup_active = false;
        self.last_hover_byte = None;
        self.last_hover_pos = None;
        let mut changed = false;
        if self.highlight_range.is_some() {
            self.highlight_range = None;
            changed = true;
        }
        if self.selection_range.is_some() {
            self.selection_range = None;
            changed = true;
        }
        self.selection_anchor = None;
        self.is_selecting = false;
        self.last_hovered_char_start = None;
        if let Some(trim) = self.trim_popup.take() {
            let _ = trim.update(cx, |_, window, _| window.remove_window());
        }
        self.hide_all_popups(cx);

        if self.paused_by_us {
            self.mpv_client.send(MpvCommand::SetPause(false));
            self.paused_by_us = false;
        }
        self.cancel_custom_recording(cx);

        if changed {
            cx.notify();
        }
    }

    fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        let next_paused = !self.mpv_state.paused;
        self.mpv_client.send(MpvCommand::SetPause(next_paused));
        self.mpv_state.paused = next_paused;
        self.paused_by_us = false;
        if !next_paused {
            self.highlight_range = None;
            self.last_hovered_char_start = None;
            self.hide_all_popups(cx);
        }
        cx.notify();
    }

    fn resolve_seek_origin(&mut self, now: Instant) -> Option<f64> {
        let live_pos = self
            .mpv_client
            .time_pos()
            .or(self.mpv_state.time_pos)
            .or_else(|| self.shared_mpv_state.borrow().time_pos);
        if let (Some(p), Some(pos)) = (self.pending_seek, live_pos) {
            if ((pos - p.target).abs() <= 0.15
                && (pos - p.target).abs() < (pos - p.origin).abs())
                || now.duration_since(p.at) >= Duration::from_millis(650)
            {
                self.pending_seek = None;
            }
        }
        let pending_pos = self.pending_seek.and_then(|p| {
            (now.duration_since(p.at) < Duration::from_millis(650)).then_some(p.target)
        });
        pending_pos.or(live_pos)
    }

    fn enqueue_append_popup_text(&mut self, text: String, cx: &mut Context<Self>) {
        if text.trim().is_empty() {
            return;
        }
        self.append_popup_queue.push_back(text);
        self.drain_append_popup_queue(cx);
    }

    fn drain_append_popup_queue(&mut self, cx: &mut Context<Self>) {
        if self.append_popup_in_flight {
            return;
        }
        let Some(text) = self.append_popup_queue.pop_front() else {
            return;
        };
        self.append_popup_in_flight = true;
        let client = self.backend.client().clone();
        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let updated = cx
                    .background_executor()
                    .spawn(async move { client.append_pinned_popup_text(text).unwrap_or(false) })
                    .await;
                let _ = this.update(&mut cx, |this, cx| {
                    this.append_popup_in_flight = false;
                    if !updated {
                        this.preserve_pinned_popups_until = None;
                        this.pending_append_sub = None;
                        this.append_popup_queue.clear();
                    } else {
                        this.drain_append_popup_queue(cx);
                    }
                });
            }
        })
        .detach();
    }

    fn sub_seek_next_or_append(&mut self, cx: &mut Context<Self>) {
        if !self.mpv_state.connected {
            return;
        }
        let client = self.backend.client().clone();
        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let pinned = cx
                    .background_executor()
                    .spawn(async move {
                        client
                            .get_extension_popup_state()
                            .map(|s| s.pinned)
                            .unwrap_or(false)
                    })
                    .await;
                let _ = this.update(&mut cx, |this, cx| {
                    if pinned {
                        this.sub_seek_next_and_append(cx);
                    } else {
                        this.sub_seek(1, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn sub_seek_next_and_append(&mut self, cx: &mut Context<Self>) {
        self.hover_task.take();
        self.last_hovered_char_start = None;
        self.highlight_range = None;
        self.is_selecting = false;
        self.selection_anchor = None;
        self.selection_range = None;
        self.host_popup_shown = true;

        let now = Instant::now();
        self.preserve_pinned_popups_until = Some(now + Duration::from_millis(1500));
        self.hide_unpinned_popups(cx);

        if !self.cues.is_empty() {
            if let Some(pos) = self.resolve_seek_origin(now) {
                if let Some(stop) =
                    find_subtitle_seek_stop(&self.cues, pos, self.mpv_state.sub_delay, 1)
                {
                    self.pending_seek = Some(PendingSeek {
                        origin: pos,
                        target: stop.target_pos,
                        at: now,
                    });
                    self.mpv_client
                        .send(MpvCommand::SeekAbsolute(stop.target_pos));
                    self.enqueue_append_popup_text(stop.text, cx);
                }
                cx.notify();
                return;
            }
        }

        let expires_at = now + Duration::from_secs(2);
        match self.pending_append_sub.as_mut() {
            Some(pending) => {
                pending.remaining = pending.remaining.saturating_add(1);
                pending.expires_at = expires_at;
            }
            None => {
                self.pending_append_sub = Some(PendingAppendSub {
                    remaining: 1,
                    last_sub_text: self.mpv_state.sub_text.clone(),
                    expires_at,
                });
            }
        }
        self.pending_seek = None;
        self.mpv_client.send(MpvCommand::SubSeek(1));
        cx.notify();
    }

    fn sub_seek(&mut self, delta: i32, cx: &mut Context<Self>) {
        self.hover_task.take();
        self.last_hovered_char_start = None;
        self.highlight_range = None;
        self.is_selecting = false;
        self.selection_anchor = None;
        self.selection_range = None;
        self.hide_all_popups(cx);

        let now = Instant::now();
        let current_pos = self.resolve_seek_origin(now);

        if !self.cues.is_empty() {
            if let Some(pos) = current_pos {
                if let Some(stop) =
                    find_subtitle_seek_stop(&self.cues, pos, self.mpv_state.sub_delay, delta)
                {
                    self.pending_seek = Some(PendingSeek {
                        origin: pos,
                        target: stop.target_pos,
                        at: now,
                    });
                    self.mpv_client
                        .send(MpvCommand::SeekAbsolute(stop.target_pos));
                }
                cx.notify();
                return;
            }
        }

        self.pending_seek = None;
        self.mpv_client.send(MpvCommand::SubSeek(delta));
        cx.notify();
    }

    fn seek_relative(&mut self, seconds: f64, cx: &mut Context<Self>) {
        self.hover_task.take();
        self.pending_seek = None;
        self.mpv_client.send(MpvCommand::SeekRelative(seconds));
        self.last_hovered_char_start = None;
        self.highlight_range = None;
        self.is_selecting = false;
        self.selection_anchor = None;
        self.selection_range = None;
        self.hide_all_popups(cx);
        cx.notify();
    }

    fn shift_sub_delay(&mut self, dir: f64, _cx: &mut Context<Self>) {
        let step = f64::from(self.config.get().sub_delay_step_ms) / 1000.0;
        self.mpv_client.send(MpvCommand::AddSubDelay(dir * step));
    }

    fn reset_sub_delay(&mut self, _cx: &mut Context<Self>) {
        self.mpv_client.send(MpvCommand::SetSubDelay(0.0));
    }

    fn toggle_controls(&mut self, cx: &mut Context<Self>) {
        self.config.update(|c| c.controls_visible = !c.controls_visible);
        cx.notify();
    }

    pub(super) fn cancel_custom_recording(&mut self, cx: &mut Context<Self>) {
        self.recording_tick_task.take();
        if self.recording_start_sec.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn toggle_custom_recording(&mut self, cx: &mut Context<Self>) {
        if !self.mpv_state.connected {
            return;
        }

        let live_pos = self
            .mpv_client
            .time_pos()
            .or(self.mpv_state.time_pos)
            .or_else(|| self.shared_mpv_state.borrow().time_pos);

        if let Some(raw_start) = self.recording_start_sec.take() {
            self.recording_tick_task.take();
            let (start_sec, end_sec) =
                finalize_recording_range(raw_start, live_pos.unwrap_or(raw_start));

            let mut mpv_state = self.mpv_state.clone();
            let live_state = self.shared_mpv_state.borrow().clone();
            mpv_state.time_pos = live_pos.or(live_state.time_pos).or(mpv_state.time_pos);
            if mpv_state.active_sub_track.is_none() {
                mpv_state.active_sub_track = live_state.active_sub_track;
            }

            let merged = merge_cues_in_range(&self.cues, start_sec, end_sec, mpv_state.sub_delay).0;
            let initial_sentence = if merged.is_empty() {
                mpv_state.sub_text.clone()
            } else {
                merged
            };

            let req = TrimPopupRequest {
                entry_idx: None,
                entry: None,
                initial_term: self.last_hovered_term.clone(),
                initial_sentence,
                start_sec,
                end_sec,
                mpv_state,
            };
            self.open_trim_popup(Some(req), cx);
            cx.notify();
            return;
        }

        let start = live_pos.unwrap_or(0.0).max(0.0);
        self.recording_start_sec = Some(start);
        self.hide_all_popups(cx);
        if self.mpv_state.paused || self.shared_mpv_state.borrow().paused {
            self.mpv_client.send(MpvCommand::SetPause(false));
            self.mpv_state.paused = false;
            self.paused_by_us = false;
            self.hover_task.take();
            self.highlight_range = None;
            self.last_hovered_char_start = None;
        }
        self.recording_tick_task =
            Some(cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                let mut cx = cx.clone();
                async move {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(100))
                            .await;
                        let keep_going = this
                            .update(&mut cx, |this, cx| {
                                if this.recording_start_sec.is_some() {
                                    cx.notify();
                                    true
                                } else {
                                    this.recording_tick_task = None;
                                    false
                                }
                            })
                            .unwrap_or(false);
                        if !keep_going {
                            break;
                        }
                    }
                }
            }));
        cx.notify();
    }

    fn default_trim_request(&self) -> TrimPopupRequest {
        let cfg = self.config.get();
        let mut state = self.mpv_state.clone();
        let live_state = self.shared_mpv_state.borrow().clone();
        state.time_pos = self
            .mpv_client
            .time_pos()
            .or(live_state.time_pos)
            .or(state.time_pos);
        if state.active_sub_track.is_none() {
            state.active_sub_track = live_state.active_sub_track;
        }
        let (start_sec, end_sec) = match ClipExtractOptions::from_mpv_state(&state, &cfg) {
            Some(c) => (c.start_sec, c.end_sec),
            None => {
                let pos = state.time_pos.unwrap_or(0.0);
                ((pos - 1.5).max(0.0), pos + 1.5)
            }
        };
        TrimPopupRequest {
            entry_idx: None,
            entry: None,
            initial_term: self.last_hovered_term.clone(),
            initial_sentence: state.sub_text.clone(),
            start_sec,
            end_sec,
            mpv_state: state,
        }
    }

    pub fn open_trim_popup(&mut self, req: Option<TrimPopupRequest>, cx: &mut Context<Self>) {
        if !self.mpv_state.paused {
            self.mpv_client.send(MpvCommand::SetPause(true));
        }

        if let Some(prev) = self.trim_popup.take() {
            let _ = prev.update(cx, |_, window, _| window.remove_window());
        }

        let mut base_req = req.unwrap_or_else(|| self.default_trim_request());
        if base_req.entry.is_some() {
            self.open_trim_popup_window(base_req, cx);
            return;
        }

        let sub_text = base_req.initial_sentence.clone();
        let last_hovered_term = if !base_req.initial_term.trim().is_empty() {
            base_req.initial_term.clone()
        } else {
            self.last_hovered_term.clone()
        };
        let prefer_popup = self.config.get().prefer_popup;
        let client = self.backend.client().clone();

        cx.spawn(move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let selected = cx
                    .background_executor()
                    .spawn(async move { client.get_selected_entry().ok().flatten() })
                    .await;
                if let Some(sel) = selected.filter(|s| {
                    selected_entry_matches_mpv(s, &sub_text, &last_hovered_term, prefer_popup)
                }) {
                    apply_selected_entry_to_trim_request(&mut base_req, sel);
                }
                let _ = this.update(&mut cx, |this, cx| {
                    this.open_trim_popup_window(base_req, cx);
                });
            }
        })
        .detach();
    }

    fn open_trim_popup_window(&mut self, req: TrimPopupRequest, cx: &mut Context<Self>) {
        if let Some(prev) = self.trim_popup.take() {
            let _ = prev.update(cx, |_, window, _| window.remove_window());
        }
        let anchor = self.last_anchor.or_else(|| {
            self.last_bar_bounds.map(|b| PopupAnchor {
                x: f32::from(b.origin.x + b.size.width * 0.5),
                top_y: f32::from(b.origin.y),
                bottom_y: f32::from(b.origin.y + b.size.height),
            })
        });
        let bounds = popup_bounds_for_anchor(anchor, 600.0, 468.0, cx);

        let opts = WindowOptions {
            kind: WindowKind::PopUp,
            focus: true,
            show: true,
            window_background: WindowBackgroundAppearance::Opaque,
            titlebar: None,
            is_movable: true,
            is_resizable: true,
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };

        let backend = self.backend.clone();
        let mpv_client = self.mpv_client.clone();
        let shared_mpv_state = self.shared_mpv_state.clone();
        let config = self.config.clone();
        let on_deact = self.on_window_deactivated.clone();

        if let Ok((handle, _)) = gpui_kit::open_window(opts, cx, move |window, cx| {
            cx.new(|cx| {
                TrimPopupView::new(
                    backend,
                    mpv_client,
                    shared_mpv_state,
                    config,
                    req,
                    None,
                    on_deact,
                    window,
                    cx,
                )
            })
        }) {
            self.trim_popup = Some(handle.into());
        }
    }

    pub fn open_config_window(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.config_window {
            if handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
            {
                return;
            }
            self.config_window = None;
        }

        let bounds = Bounds::centered(None, gpui_kit::size(px(490.0), px(540.0)), cx);
        let opts = WindowOptions {
            kind: WindowKind::PopUp,
            focus: true,
            show: true,
            window_background: WindowBackgroundAppearance::Opaque,
            titlebar: None,
            is_movable: true,
            is_resizable: true,
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };

        let config = self.config.clone();
        let mpv_client = self.mpv_client.clone();
        let on_deact = self.on_window_deactivated.clone();
        let weak = cx.weak_entity();
        let on_changed: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
            let _ = weak.update(cx, |_, cx| cx.notify());
        });

        if let Ok((handle, _)) = gpui_kit::open_window(opts, cx, move |window, cx| {
            cx.new(|cx| {
                ConfigWindowView::new(config, mpv_client, on_changed, on_deact, window, cx)
            })
        }) {
            self.config_window = Some(handle.into());
        }
    }

    fn open_path_picker(
        &mut self,
        options: PathPromptOptions,
        on_picked: impl FnOnce(&mut Self, Vec<PathBuf>, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        activate_app(cx);
        if self.picker_open {
            return;
        }
        self.picker_open = true;

        cx.spawn_in(window, async move |this, cx| {
            // Give WindowServer time to activate this NonactivatingPanel app before
            // NSOpenPanel spawns its remote XPC file browser sheet.
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;

            let Ok(rx) = cx.update(|_, cx| {
                activate_app(cx);
                let rx = cx.prompt_for_paths(options);
                cx.spawn(move |cx: &mut AsyncApp| {
                    let mut cx = cx.clone();
                    async move {
                        cx.background_executor()
                            .timer(Duration::from_millis(60))
                            .await;
                        cx.update(|cx| activate_app(cx));
                    }
                })
                .detach();
                rx
            }) else {
                let _ = this.update(cx, |this, _| {
                    this.picker_open = false;
                });
                return;
            };

            let selected: Option<Vec<PathBuf>> = rx.await.ok().and_then(|r| r.ok()).flatten();
            let _ = this.update(cx, |this, cx| {
                this.picker_open = false;
                if let Some(paths) = selected.filter(|p| !p.is_empty()) {
                    on_picked(this, paths, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn pick_video_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_path_picker(
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some("Select video file(s) for mpv".into()),
            },
            |this, paths, cx| {
                this.launch_mpv_targets(paths, cx);
            },
            window,
            cx,
        );
    }

    pub(super) fn pick_video_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_path_picker(
            PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some("Select folder of videos for mpv".into()),
            },
            |this, mut paths, cx| {
                let Some(dir) = paths.pop() else {
                    return;
                };
                let videos = collect_videos_in_folder(&dir);
                if videos.is_empty() {
                    this.launch_error =
                        Some("No video files found in selected folder".to_string());
                } else {
                    this.launch_mpv_targets(videos, cx);
                }
            },
            window,
            cx,
        );
    }

    pub(super) fn play_last_video(&mut self, cx: &mut Context<Self>) {
        let Some(raw) = self.config.get().last_video_path else {
            return;
        };
        let path = PathBuf::from(&raw);
        if !path.exists() {
            self.launch_error = Some(format!("Last video not found: {raw}"));
            cx.notify();
            return;
        }
        self.launch_mpv_targets(vec![path], cx);
    }

    fn launch_mpv_targets(&mut self, targets: Vec<PathBuf>, cx: &mut Context<Self>) {
        let first = targets.first().cloned();
        match (self.launch_mpv)(targets) {
            Ok(()) => {
                self.launch_error = None;
                if let Some(path) = first {
                    self.config.record_last_video_path(&path);
                }
            }
            Err(err) => {
                self.launch_error = Some(format!("Failed to launch mpv: {err}"));
            }
        }
        cx.notify();
    }

    fn open_search_window(&self, cx: &mut App) {
        self.open_search_window_with_query(self.last_hovered_term.clone(), cx);
    }

    fn open_search_window_with_query(&self, initial_query: String, _cx: &mut App) {
        let _ = self.backend.client().open_search(initial_query);
    }
}

impl Render for MpvOverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.last_bar_bounds = Some(window.window_bounds().get_bounds());
        let cfg = self.config.get();
        let subtitle_pill = render_subtitle_pill(self, &cfg, cx);
        let controls_slot = render_controls_slot(self, &cfg, cx);

        let root = v_flex()
            .id("mpv-overlay-root")
            .track_focus(&self.focus_handle)
            .key_context("MpvOverlay")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus_handle, cx);
                }),
            )
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, window, cx| {
                this.handle_shift_state_change(
                    ev.modifiers.shift,
                    Some(window.window_bounds().get_bounds()),
                    cx,
                );
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                let cfg = this.config.get();
                if matches_keybind(ev, &cfg.record_clip_keybind) {
                    this.toggle_custom_recording(cx);
                } else if cfg.trim_popup_mode != TrimPopupMode::Never
                    && matches_keybind(ev, &cfg.trim_popup_keybind)
                {
                    this.open_trim_popup(None, cx);
                } else if matches_keybind(ev, &cfg.action_popup_keybind)
                    && !this.ui_actions.is_empty()
                {
                    if ev.is_held || this.action_key_held {
                        return;
                    }
                    this.action_key_held = true;
                    let action_id = this.ui_actions[0].id.clone();
                    this.trigger_ui_action(action_id, None, cx);
                }
            }))
            .on_key_up(cx.listener(|this, ev: &KeyUpEvent, _, cx| {
                if this.action_key_held
                    && key_up_matches_keybind(ev, &this.config.get().action_popup_keybind)
                {
                    this.action_key_held = false;
                    this.hide_unpinned_popups(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DismissPopup, _, cx| {
                this.dismiss_popup(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleAutoHover, _, cx| {
                this.config.update(|c| c.auto_hover = !c.auto_hover);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenSearchWindow, _, cx| {
                this.open_search_window(cx);
            }))
            .on_action(cx.listener(|this, _: &TogglePause, _, cx| {
                this.toggle_pause(cx);
            }))
            .on_action(cx.listener(|this, _: &SubSeekPrev, _, cx| {
                this.sub_seek(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &SubSeekNext, _, cx| {
                this.sub_seek(1, cx);
            }))
            .on_action(cx.listener(|this, _: &SubSeekNextAppend, _, cx| {
                this.sub_seek_next_or_append(cx);
            }))
            .on_action(cx.listener(|this, _: &SeekBackShort, _, cx| {
                this.seek_relative(-5.0, cx);
            }))
            .on_action(cx.listener(|this, _: &SeekForwardShort, _, cx| {
                this.seek_relative(5.0, cx);
            }))
            .on_action(cx.listener(|this, _: &SeekBackLong, _, cx| {
                this.seek_relative(-60.0, cx);
            }))
            .on_action(cx.listener(|this, _: &SeekForwardLong, _, cx| {
                this.seek_relative(60.0, cx);
            }))
            .on_action(cx.listener(|this, _: &SubDelayEarlier, _, cx| {
                this.shift_sub_delay(-1.0, cx);
            }))
            .on_action(cx.listener(|this, _: &SubDelayLater, _, cx| {
                this.shift_sub_delay(1.0, cx);
            }))
            .on_action(cx.listener(|this, _: &SubDelayReset, _, cx| {
                this.reset_sub_delay(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleControls, _, cx| {
                this.toggle_controls(cx);
            }))
            .on_action(cx.listener(|this, _: &CopySelection, _, cx| {
                this.copy_selection(cx);
            }))
            .size_full()
            .justify_end()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .bg(transparent_black());

        let mut stack = v_flex().items_center().gap_1();
        if let Some(pill) = subtitle_pill {
            stack = stack.child(pill);
        }
        if let Some(controls) = controls_slot {
            stack = stack.child(controls);
        }
        root.child(stack)
    }
}

fn hovered_token_at(text: &str, start_byte: usize) -> &str {
    let Some(rest) = text.get(start_byte..) else {
        return "";
    };
    let mut end = 0usize;
    for (idx, ch) in rest.char_indices() {
        if idx == 0 {
            if ch.is_alphanumeric() {
                end = ch.len_utf8();
                // Single char slice for CJK/Kana if not Latin/alphabetic run
                if ch as u32 >= 0x3000 {
                    break;
                }
            } else {
                break;
            }
        } else if ch.is_alphanumeric() && (ch as u32) < 0x3000 {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    &rest[..end]
}

pub(super) fn finalize_recording_range(start: f64, end: f64) -> (f64, f64) {
    let a = start.max(0.0);
    let b = end.max(0.0);
    let (s, e) = if b < a { (b, a) } else { (a, b) };
    (s, e.max(s + 0.10))
}

fn apply_selected_entry_to_trim_request(req: &mut TrimPopupRequest, sel: SelectedEntrySnapshot) {
    req.entry_idx = Some(sel.entry_idx);
    if let Some(term) = sel
        .entry
        .headwords
        .first()
        .map(|hw| hw.term.trim())
        .filter(|t| !t.is_empty())
    {
        req.initial_term = term.to_string();
    }
    req.entry = Some(sel.entry);
}

fn normalize_ws_lower(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn selected_entry_matches_mpv(
    sel: &SelectedEntrySnapshot,
    sub_text: &str,
    last_hovered_term: &str,
    prefer_popup: bool,
) -> bool {
    let norm_sub = normalize_ws_lower(sub_text);
    let norm_hover = normalize_ws_lower(last_hovered_term);
    let norm_sel_sentence = sel
        .sentence
        .as_deref()
        .map(normalize_ws_lower)
        .unwrap_or_default();
    let norm_sel_match = normalize_ws_lower(&sel.matched_text);
    let norm_sel_query = normalize_ws_lower(&sel.query);

    let sentence_matches = !norm_sub.is_empty()
        && !norm_sel_sentence.is_empty()
        && (norm_sel_sentence == norm_sub
            || norm_sel_sentence.contains(&norm_sub)
            || norm_sub.contains(&norm_sel_sentence));
    let hover_matches = !norm_hover.is_empty()
        && ((!norm_sel_match.is_empty() && norm_sel_match == norm_hover)
            || (!norm_sel_query.is_empty() && norm_sel_query == norm_hover));

    match sel.source {
        SelectedEntrySource::Popup => {
            if sentence_matches || hover_matches {
                return true;
            }
            !norm_sub.is_empty()
                && ((!norm_sel_match.is_empty() && norm_sub.contains(&norm_sel_match))
                    || (!norm_sel_query.is_empty() && norm_sub.contains(&norm_sel_query)))
        }
        SelectedEntrySource::Search => !prefer_popup && (sentence_matches || hover_matches),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        apply_selected_entry_to_trim_request, finalize_recording_range, selected_entry_matches_mpv,
    };
    use crate::mpv_ipc::MpvState;
    use crate::trim_popup::TrimPopupRequest;
    use ycdrs_ipc::{SelectedEntrySnapshot, SelectedEntrySource, TermDictionaryEntry};

    fn dummy_entry() -> TermDictionaryEntry {
        dummy_entry_with_term(None)
    }

    fn dummy_entry_with_term(term: Option<&str>) -> TermDictionaryEntry {
        let headwords = match term {
            Some(t) => serde_json::json!([{
                "index": 0,
                "term": t,
                "reading": t,
                "sources": [],
                "tags": [],
                "word_classes": []
            }]),
            None => serde_json::json!([]),
        };
        serde_json::from_value(serde_json::json!({
            "entry_type": "term",
            "is_primary": true,
            "text_processor_rule_chain_candidates": [],
            "inflection_rule_chain_candidates": [],
            "score": 0,
            "frequency_order": 0,
            "dictionary_alias": "",
            "dictionary_index": 0,
            "source_term_exact_match_count": 0,
            "match_primary_reading": true,
            "max_original_text_length": 0,
            "headwords": headwords,
            "definitions": [],
            "pronunciations": [],
            "frequencies": []
        }))
        .expect("construct TermDictionaryEntry")
    }

    #[test]
    fn finalizes_recording_range_bounds_and_min_duration() {
        assert_eq!(finalize_recording_range(12.0, 15.5), (12.0, 15.5));
        assert_eq!(finalize_recording_range(15.5, 12.0), (12.0, 15.5));
        assert_eq!(finalize_recording_range(-2.0, 3.0), (0.0, 3.0));
        let (s, e) = finalize_recording_range(5.0, 5.02);
        assert_eq!(s, 5.0);
        assert!((e - 5.10).abs() < 1e-6);
    }

    #[test]
    fn guards_against_stale_search_selection_when_mining() {
        let popup_sel = SelectedEntrySnapshot {
            source: SelectedEntrySource::Popup,
            entry_idx: 1,
            entry: dummy_entry(),
            query: "suelta".to_string(),
            matched_text: "suelta".to_string(),
            sentence: Some("no me suelta".to_string()),
        };
        assert!(selected_entry_matches_mpv(&popup_sel, "no me suelta", "suelta", true));
        assert!(!selected_entry_matches_mpv(
            &popup_sel,
            "otra frase diferente",
            "otra",
            true
        ));

        let search_sel = SelectedEntrySnapshot {
            source: SelectedEntrySource::Search,
            entry_idx: 1,
            entry: dummy_entry(),
            query: "suelta".to_string(),
            matched_text: "suelta".to_string(),
            sentence: Some("no me suelta".to_string()),
        };
        // Ignored when prefer_popup is enabled
        assert!(!selected_entry_matches_mpv(&search_sel, "no me suelta", "suelta", true));
        // Accepted when Search mode is active and sentence/term matches
        assert!(selected_entry_matches_mpv(&search_sel, "no me suelta", "suelta", false));
        // Ignored when Search window holds a stale previous lookup
        assert!(!selected_entry_matches_mpv(
            &search_sel,
            "hola mundo",
            "hola",
            false
        ));
    }

    #[test]
    fn applies_selected_entry_to_recording_trim_request() {
        let mut req = TrimPopupRequest {
            entry_idx: None,
            entry: None,
            initial_term: "cabe".to_string(),
            initial_sentence: "No cabe duda.".to_string(),
            start_sec: 10.0,
            end_sec: 12.0,
            mpv_state: MpvState::default(),
        };
        let sel = SelectedEntrySnapshot {
            source: SelectedEntrySource::Popup,
            entry_idx: 1,
            entry: dummy_entry_with_term(Some("caber")),
            query: "cabe".to_string(),
            matched_text: "cabe".to_string(),
            sentence: Some("No cabe duda.".to_string()),
        };

        apply_selected_entry_to_trim_request(&mut req, sel);

        assert_eq!(req.entry_idx, Some(1));
        assert_eq!(req.initial_term, "caber");
        assert!(req.entry.is_some());
        assert_eq!(
            req.entry
                .as_ref()
                .and_then(|e| e.headwords.first())
                .map(|hw| hw.term.as_str()),
            Some("caber")
        );
    }

    #[test]
    fn matches_popup_selection_across_recorded_cues_and_later_subtitles() {
        let popup_sel = SelectedEntrySnapshot {
            source: SelectedEntrySource::Popup,
            entry_idx: 1,
            entry: dummy_entry_with_term(Some("caber")),
            query: "cabe".to_string(),
            matched_text: "cabe".to_string(),
            sentence: Some("No cabe duda.".to_string()),
        };

        // Recording spans multiple cues containing the original sentence.
        assert!(selected_entry_matches_mpv(
            &popup_sel,
            "No cabe duda.\nPero vamos a ver.",
            "cabe",
            true
        ));
        // Video played past the subtitle line before finishing recording.
        assert!(selected_entry_matches_mpv(
            &popup_sel,
            "Otra línea distinta",
            "cabe",
            true
        ));
    }
}
