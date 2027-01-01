use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext as _, AsyncApp, ClipboardItem, Context, Entity,
    FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement,
    Render, SharedString, StatefulInteractiveElement as _, Styled, Subscription, Window,
    WindowBackgroundAppearance, WindowBounds, WindowId, WindowKind, WindowOptions,
    assets::IconName,
    base::Disableable as _,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{InputEvent, Textarea, TextareaState},
        menu::{DropdownMenu as _, PopupMenuItem},
        tag::Tag,
        v_flex,
    },
    div, px,
};
use tokio::sync::mpsc as async_mpsc;
use ycdrs_ext_ui::{popup_bounds_for_anchor, popup_bounds_for_anchor_below};
use ycdrs_ipc::{PopupAnchor, SLOT_SEARCH_HEADER, UiActionContext};

use crate::config::{
    OllamaConfig, OllamaProfile, PromptPreset, PromptVars, SharedOllamaConfig,
    render_followup_system_prompt, render_prompt,
};
use crate::ollama::{ChatMessage, OllamaClient};

pub const DEFAULT_POPUP_WIDTH: f32 = 460.0;
pub const DEFAULT_POPUP_HEIGHT: f32 = 400.0;
const APPEND_DEBOUNCE_MS: u64 = 300;

#[derive(Clone, Debug, PartialEq, Eq)]
struct FollowUpTurn {
    user: String,
    assistant: String,
}

fn count_context_lines(context: &str) -> usize {
    context
        .lines()
        .filter(|line| line.trim_start().starts_with("- "))
        .count()
}

fn format_conversation_output(initial_output: &str, followups: &[FollowUpTurn]) -> String {
    if followups.is_empty() {
        return initial_output.to_string();
    }
    let mut out = String::from(initial_output);
    for turn in followups {
        out.push_str("\n\n─── You ───\n");
        out.push_str(turn.user.trim());
        out.push_str("\n\n");
        if turn.assistant.is_empty() {
            out.push('…');
        } else {
            out.push_str(&turn.assistant);
        }
    }
    out
}

fn is_cjk_char(ch: char) -> bool {
    ch as u32 >= 0x3000
}

fn push_with_cjk_spacing(out: &mut String, addition: &str) {
    let prev_cjk = out.chars().last().is_some_and(is_cjk_char);
    let next_cjk = addition.chars().next().is_some_and(is_cjk_char);
    if !(prev_cjk && next_cjk) {
        out.push(' ');
    }
    out.push_str(addition);
}

fn append_subtitle_text(current: &str, addition: &str) -> Option<String> {
    let mut normalized_addition = String::new();
    for line in addition.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if normalized_addition.is_empty() {
            normalized_addition.push_str(trimmed);
        } else {
            push_with_cjk_spacing(&mut normalized_addition, trimmed);
        }
    }
    if normalized_addition.is_empty() {
        return None;
    }

    let base = current.trim_end();
    if base.is_empty() {
        return Some(normalized_addition);
    }

    let mut merged = String::with_capacity(base.len() + normalized_addition.len() + 1);
    merged.push_str(base);
    push_with_cjk_spacing(&mut merged, &normalized_addition);
    Some(merged)
}

enum StreamEvent {
    Delta(String),
    Done,
    Error(String),
}

#[cfg(target_os = "macos")]
fn hide_popup_native_windows(hidden_ids: &mut Vec<isize>) {
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    for win in app.windows().iter() {
        if win.isVisible() {
            let num = win.windowNumber();
            win.orderOut(None);
            if !hidden_ids.contains(&num) {
                hidden_ids.push(num);
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn hide_popup_native_windows(_hidden_ids: &mut Vec<isize>) {}

#[cfg(target_os = "macos")]
fn restore_popup_native_windows(hidden_ids: &mut Vec<isize>) {
    if hidden_ids.is_empty() {
        return;
    }
    let ids: Vec<isize> = hidden_ids.drain(..).collect();
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    for win in app.windows().iter() {
        if ids.contains(&win.windowNumber()) {
            win.orderFrontRegardless();
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn restore_popup_native_windows(_hidden_ids: &mut Vec<isize>) {}

/// Floating GPUI popup window owned by `yomichan-ollama`.
///
/// Mirrors [`ycdrs_ui::DictionaryPopupView`]'s hover-to-pin and dismiss semantics,
/// with an editable top sentence input, preset switcher, target-language selector, and
/// live streaming selectable/wrapping output.
pub struct OllamaPopupView {
    config: SharedOllamaConfig,
    ollama: OllamaClient,
    focus_handle: FocusHandle,
    input_state: Entity<TextareaState>,
    output_state: Entity<TextareaState>,
    followup_input_state: Entity<TextareaState>,
    output_dirty: bool,
    scroll_output_to_end: bool,
    available_target: Option<String>,
    target_focused: bool,
    surrounding_context: Option<String>,
    context_enabled: bool,
    source_lang: Option<String>,
    yomichan_profile: Option<String>,
    profile_override: Option<String>,
    think_override: Option<bool>,
    effective_think: bool,
    definition_hint: Option<String>,
    target_lang: String,
    active_preset_id: String,
    active_model_label: String,
    initial_user_prompt: String,
    output: String,
    followups: Vec<FollowUpTurn>,
    streaming_followup_idx: Option<usize>,
    error: Option<String>,
    loading: bool,
    pinned: bool,
    copied_flash: bool,
    copied_gen: u64,
    request_gen: u64,
    append_debounce_gen: u64,
    active_cancel: Option<Arc<AtomicBool>>,
    active_flag: Option<Arc<AtomicBool>>,
    pinned_flag: Option<Arc<AtomicBool>>,
    _subs: Vec<Subscription>,
}

impl Drop for OllamaPopupView {
    fn drop(&mut self) {
        if let Some(cancel) = self.active_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl OllamaPopupView {
    pub fn new(
        config: SharedOllamaConfig,
        ollama: OllamaClient,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let cfg = config.get();
        let input_state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .soft_wrap(true)
                .auto_grow(1, 5)
                .submit_on_enter(true)
                .placeholder("Enter sentence or phrase, then press Enter…")
        });
        let output_state = cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true));
        let followup_input_state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .soft_wrap(true)
                .auto_grow(1, 3)
                .submit_on_enter(true)
                .placeholder("Ask a follow-up…")
        });

        let input_sub = cx.subscribe_in(&input_state, window, |this, _, ev, _window, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = ev {
                this.set_pinned(true);
                this.run_generation(cx);
            }
        });
        let followup_sub =
            cx.subscribe_in(&followup_input_state, window, |this, _, ev, window, cx| match ev {
                InputEvent::Focus | InputEvent::Change => {
                    if !this.pinned {
                        this.set_pinned(true);
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { shift: false, .. } => {
                    this.send_followup(window, cx);
                }
                _ => {}
            });

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            if let Some(flag) = &this.active_flag {
                flag.store(active, Ordering::Relaxed);
            }
            if active && window.focused(cx).is_none() {
                window.focus(&this.focus_handle, cx);
            }
        })
        .detach();

        Self {
            config,
            ollama,
            focus_handle,
            input_state,
            output_state,
            followup_input_state,
            output_dirty: false,
            scroll_output_to_end: false,
            available_target: None,
            target_focused: false,
            surrounding_context: None,
            context_enabled: false,
            source_lang: None,
            yomichan_profile: None,
            profile_override: None,
            think_override: None,
            effective_think: false,
            definition_hint: None,
            target_lang: cfg.default_target_lang,
            active_preset_id: cfg.default_preset_id,
            active_model_label: String::new(),
            initial_user_prompt: String::new(),
            output: String::new(),
            followups: Vec::new(),
            streaming_followup_idx: None,
            error: None,
            loading: false,
            pinned: cfg.auto_pin_popup,
            copied_flash: false,
            copied_gen: 0,
            request_gen: 0,
            append_debounce_gen: 0,
            active_cancel: None,
            active_flag: None,
            pinned_flag: None,
            _subs: vec![input_sub, followup_sub],
        }
    }

    pub fn is_pinned(&self) -> bool {
        self.pinned
    }

    fn set_pinned(&mut self, pinned: bool) {
        self.pinned = pinned;
        if let Some(flag) = &self.pinned_flag {
            flag.store(pinned, Ordering::Relaxed);
        }
    }

    pub fn set_active_flag(&mut self, flag: Arc<AtomicBool>) {
        self.active_flag = Some(flag);
    }

    pub fn set_pinned_flag(&mut self, flag: Arc<AtomicBool>) {
        flag.store(self.pinned, Ordering::Relaxed);
        self.pinned_flag = Some(flag);
    }

    pub fn append_text(
        &mut self,
        addition: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let current = self.input_state.read(cx).value().to_string();
        let Some(merged) = append_subtitle_text(&current, addition) else {
            return false;
        };
        self.input_state
            .update(cx, |state, cx| state.set_value(merged, window, cx));
        self.set_pinned(true);
        self.copied_flash = false;
        self.cancel_active_stream();
        let debounce_gen = self.append_debounce_gen;
        self.error = None;
        self.loading = true;
        cx.notify();

        cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                cx.background_executor()
                    .timer(Duration::from_millis(APPEND_DEBOUNCE_MS))
                    .await;
                let _ = this.update(&mut cx, |this, cx| {
                    if this.append_debounce_gen == debounce_gen {
                        this.run_generation(cx);
                    }
                });
            }
        })
        .detach();
        true
    }

    pub fn apply_context(
        &mut self,
        ctx: UiActionContext,
        initial_preset_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.config.reload_if_changed();
        let cfg = self.config.get();

        self.input_state
            .update(cx, |state, cx| state.set_value(ctx.text.clone(), window, cx));
        self.followup_input_state
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        self.available_target = ctx.target.filter(|s| !s.trim().is_empty());
        self.target_focused = cfg.focus_target_word && self.available_target.is_some();
        self.surrounding_context = ctx.surrounding_context.filter(|s| !s.trim().is_empty());
        self.context_enabled =
            cfg.include_surrounding_context && self.surrounding_context.is_some();
        self.source_lang = ctx.source_lang.filter(|s| !s.trim().is_empty());
        self.yomichan_profile = ctx.profile.filter(|s| !s.trim().is_empty());
        self.profile_override = None;
        self.think_override = None;
        self.definition_hint = ctx.definition_hint.filter(|s| !s.trim().is_empty());
        self.followups.clear();
        self.streaming_followup_idx = None;
        self.scroll_output_to_end = false;

        if let Some(pid) = initial_preset_id {
            if cfg.preset_by_id(&pid).is_some() {
                self.active_preset_id = pid;
            }
        } else if cfg.preset_by_id(&self.active_preset_id).is_none() {
            self.active_preset_id = cfg.default_preset_id.clone();
        }
        if self.target_lang.trim().is_empty() {
            self.target_lang = cfg.default_target_lang.clone();
        }

        self.set_pinned(cfg.auto_pin_popup || ctx.auto_pin);
        self.copied_flash = false;
        self.run_generation(cx);
    }

    fn cancel_active_stream(&mut self) {
        self.append_debounce_gen = self.append_debounce_gen.wrapping_add(1);
        if let Some(prev) = self.active_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
    }

    fn resolve_effective_profile(
        &self,
        cfg: &OllamaConfig,
        preset: &PromptPreset,
    ) -> OllamaProfile {
        let mut profile = self
            .profile_override
            .as_deref()
            .and_then(|name| cfg.profiles.iter().find(|p| p.name == name).cloned())
            .unwrap_or_else(|| {
                cfg.resolve_profile(
                    self.yomichan_profile.as_deref(),
                    preset.ollama_profile.as_deref(),
                )
            });
        if let Some(think) = self.think_override {
            profile.think = think;
        }
        profile
    }

    fn run_generation(&mut self, cx: &mut Context<Self>) {
        self.cancel_active_stream();
        self.config.reload_if_changed();
        let cfg = self.config.get();

        let text = self.input_state.read(cx).value().to_string();
        if text.trim().is_empty() {
            self.loading = false;
            self.output.clear();
            self.followups.clear();
            self.streaming_followup_idx = None;
            self.output_dirty = true;
            self.scroll_output_to_end = false;
            self.error = Some("Enter text above to run Ollama.".to_string());
            cx.notify();
            return;
        }

        let preset = cfg
            .preset_by_id(&self.active_preset_id)
            .cloned()
            .unwrap_or_else(|| cfg.default_preset());
        self.active_preset_id = preset.id.clone();

        let profile = self.resolve_effective_profile(&cfg, &preset);
        self.effective_think = profile.think;
        self.active_model_label = format!("{} · {}", profile.name, profile.model);

        let focused_target = if self.target_focused {
            self.available_target.as_deref()
        } else {
            None
        };
        let focused_hint = if self.target_focused {
            self.definition_hint.as_deref()
        } else {
            None
        };
        let active_context = self
            .context_enabled
            .then_some(self.surrounding_context.as_deref())
            .flatten();

        let (system_prompt, user_prompt) = render_prompt(
            &preset,
            &PromptVars {
                text: text.trim(),
                target: focused_target,
                source_lang: self.source_lang.as_deref(),
                target_lang: &self.target_lang,
                definition: focused_hint,
                context: active_context,
                subtitle_typo_aware: cfg.subtitle_typo_aware,
            },
        );
        self.initial_user_prompt = user_prompt.clone();

        self.request_gen = self.request_gen.wrapping_add(1);
        let gen = self.request_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancel = Some(cancel.clone());
        self.output.clear();
        self.followups.clear();
        self.streaming_followup_idx = None;
        self.output_dirty = true;
        self.scroll_output_to_end = false;
        self.error = None;
        self.loading = true;
        cx.notify();

        let (tx, mut rx) = async_mpsc::unbounded_channel::<StreamEvent>();
        let ollama = self.ollama.clone();
        let unload_prev = cfg.unload_previous_on_switch;
        let messages = vec![
            ChatMessage::system(system_prompt),
            ChatMessage::user(user_prompt),
        ];

        std::thread::spawn(move || {
            let tx_delta = tx.clone();
            let res = ollama.chat_messages_stream(
                &profile,
                messages,
                unload_prev,
                cancel,
                move |delta| {
                    let _ = tx_delta.send(StreamEvent::Delta(delta));
                },
            );
            match res {
                Ok(()) => {
                    let _ = tx.send(StreamEvent::Done);
                }
                Err(err) => {
                    let _ = tx.send(StreamEvent::Error(err.to_string()));
                }
            }
        });

        cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                while let Some(ev) = rx.recv().await {
                    let keep_going = this
                        .update(&mut cx, |this, cx| {
                            if this.request_gen != gen {
                                return false;
                            }
                            match ev {
                                StreamEvent::Delta(chunk) => {
                                    this.output.push_str(&chunk);
                                    this.output_dirty = true;
                                    cx.notify();
                                    true
                                }
                                StreamEvent::Done => {
                                    this.loading = false;
                                    this.active_cancel = None;
                                    cx.notify();
                                    false
                                }
                                StreamEvent::Error(msg) => {
                                    this.loading = false;
                                    this.active_cancel = None;
                                    this.error = Some(msg);
                                    cx.notify();
                                    false
                                }
                            }
                        })
                        .unwrap_or(false);
                    if !keep_going {
                        break;
                    }
                }
            }
        })
        .detach();
    }

    fn send_followup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading || self.output.trim().is_empty() {
            return;
        }
        let question = self.followup_input_state.read(cx).value().trim().to_string();
        if question.is_empty() {
            return;
        }

        self.followup_input_state
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.set_pinned(true);
        self.cancel_active_stream();
        self.config.reload_if_changed();
        let cfg = self.config.get();
        let preset = cfg
            .preset_by_id(&self.active_preset_id)
            .cloned()
            .unwrap_or_else(|| cfg.default_preset());
        let profile = self.resolve_effective_profile(&cfg, &preset);
        self.effective_think = profile.think;
        self.active_model_label = format!("{} · {}", profile.name, profile.model);

        let system_prompt = render_followup_system_prompt(
            self.source_lang.as_deref(),
            &self.target_lang,
            cfg.subtitle_typo_aware,
        );
        let mut messages = vec![
            ChatMessage::system(system_prompt),
            ChatMessage::user(self.initial_user_prompt.clone()),
            ChatMessage::assistant(self.output.clone()),
        ];
        for turn in &self.followups {
            if !turn.assistant.trim().is_empty() {
                messages.push(ChatMessage::user(turn.user.clone()));
                messages.push(ChatMessage::assistant(turn.assistant.clone()));
            }
        }
        messages.push(ChatMessage::user(question.clone()));

        let turn_idx = self.followups.len();
        self.followups.push(FollowUpTurn {
            user: question,
            assistant: String::new(),
        });
        self.streaming_followup_idx = Some(turn_idx);

        self.request_gen = self.request_gen.wrapping_add(1);
        let gen = self.request_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancel = Some(cancel.clone());
        self.error = None;
        self.loading = true;
        self.output_dirty = true;
        self.scroll_output_to_end = true;
        cx.notify();

        let (tx, mut rx) = async_mpsc::unbounded_channel::<StreamEvent>();
        let ollama = self.ollama.clone();
        let unload_prev = cfg.unload_previous_on_switch;

        std::thread::spawn(move || {
            let tx_delta = tx.clone();
            let res = ollama.chat_messages_stream(
                &profile,
                messages,
                unload_prev,
                cancel,
                move |delta| {
                    let _ = tx_delta.send(StreamEvent::Delta(delta));
                },
            );
            match res {
                Ok(()) => {
                    let _ = tx.send(StreamEvent::Done);
                }
                Err(err) => {
                    let _ = tx.send(StreamEvent::Error(err.to_string()));
                }
            }
        });

        cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                while let Some(ev) = rx.recv().await {
                    let keep_going = this
                        .update(&mut cx, |this, cx| {
                            if this.request_gen != gen {
                                return false;
                            }
                            match ev {
                                StreamEvent::Delta(chunk) => {
                                    if let Some(turn) = this.followups.get_mut(turn_idx) {
                                        turn.assistant.push_str(&chunk);
                                    }
                                    this.output_dirty = true;
                                    this.scroll_output_to_end = true;
                                    cx.notify();
                                    true
                                }
                                StreamEvent::Done => {
                                    this.loading = false;
                                    this.active_cancel = None;
                                    this.streaming_followup_idx = None;
                                    cx.notify();
                                    false
                                }
                                StreamEvent::Error(msg) => {
                                    if this
                                        .followups
                                        .get(turn_idx)
                                        .is_some_and(|t| t.assistant.is_empty())
                                        && turn_idx + 1 == this.followups.len()
                                    {
                                        this.followups.pop();
                                    }
                                    this.loading = false;
                                    this.active_cancel = None;
                                    this.streaming_followup_idx = None;
                                    this.output_dirty = true;
                                    this.error = Some(msg);
                                    cx.notify();
                                    false
                                }
                            }
                        })
                        .unwrap_or(false);
                    if !keep_going {
                        break;
                    }
                }
            }
        })
        .detach();
    }

    fn copy_output(&mut self, cx: &mut Context<Self>) {
        let content = self
            .followups
            .iter()
            .rev()
            .find_map(|t| {
                let s = t.assistant.trim();
                (!s.is_empty()).then_some(s)
            })
            .unwrap_or_else(|| self.output.trim());
        if content.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(content.to_string()));
        self.copied_flash = true;
        self.copied_gen = self.copied_gen.wrapping_add(1);
        let gen = self.copied_gen;
        cx.notify();

        cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                cx.background_executor()
                    .timer(Duration::from_millis(1200))
                    .await;
                let _ = this.update(&mut cx, |this, cx| {
                    if this.copied_gen == gen && this.copied_flash {
                        this.copied_flash = false;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn open_config_window() {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).arg("--config").spawn();
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let cfg = self.config.get();

        let source_label = self
            .source_lang
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("auto")
            .to_string();

        let target_languages = cfg.target_languages.clone();
        let current_target_lang = self.target_lang.clone();
        let entity = cx.entity().clone();

        let lang_menu = Button::new("ollama-target-lang")
            .outline()
            .xsmall()
            .label(current_target_lang.clone())
            .dropdown_menu(move |mut menu, _, _| {
                for lang in &target_languages {
                    let is_current = *lang == current_target_lang;
                    let next_lang = lang.clone();
                    let view = entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new(lang.clone())
                            .checked(is_current)
                            .on_click(move |_, _, cx| {
                                view.update(cx, |this, cx| {
                                    this.set_pinned(true);
                                    this.target_lang = next_lang.clone();
                                    this.run_generation(cx);
                                });
                            }),
                    );
                }
                menu
            });

        let mut left = h_flex()
            .items_center()
            .gap_1p5()
            .child(Icon::new(IconName::Languages).size(px(14.0)).text_color(fg))
            .child(Tag::secondary().small().child(SharedString::from(source_label)))
            .child(div().text_xs().text_color(muted).child("→"))
            .child(lang_menu);

        if self.pinned {
            left = left.child(Tag::secondary().small().child("Pinned"));
        }

        let actions = h_flex()
            .items_center()
            .gap_0p5()
            .child(
                Button::new("ollama-popup-pin")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(if self.pinned {
                        IconName::Pin
                    } else {
                        IconName::PinOff
                    }))
                    .tooltip(if self.pinned {
                        "Unpin popup"
                    } else {
                        "Pin popup"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_pinned(!this.pinned);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("ollama-popup-regen")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::RefreshCw))
                    .tooltip("Regenerate")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_pinned(true);
                        this.run_generation(cx);
                    })),
            )
            .child(
                Button::new("ollama-popup-copy")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(if self.copied_flash {
                        IconName::Check
                    } else {
                        IconName::Copy
                    }))
                    .tooltip("Copy output")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.copy_output(cx);
                    })),
            )
            .child(
                Button::new("ollama-popup-settings")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::Settings))
                    .tooltip("Configure Ollama & prompts")
                    .on_click(|_, _, _| {
                        Self::open_config_window();
                    }),
            )
            .child(
                Button::new("ollama-popup-close")
                    .xsmall()
                    .ghost()
                    .label("✕")
                    .on_click(cx.listener(|this, _, window, _| {
                        this.cancel_active_stream();
                        window.remove_window();
                    })),
            );

        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .child(left)
            .child(actions)
            .into_any_element()
    }

    fn render_presets_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let cfg = self.config.get();
        let mut row = h_flex().w_full().flex_wrap().items_center().gap_1();

        for (idx, preset) in cfg.presets.iter().enumerate() {
            let is_active = preset.id == self.active_preset_id;
            let pid = preset.id.clone();
            let btn = Button::new(("ollama-preset-pill", idx))
                .xsmall()
                .label(preset.name.clone());
            let btn = if is_active {
                btn.primary()
            } else {
                btn.outline()
            };
            row = row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                this.set_pinned(true);
                this.active_preset_id = pid.clone();
                this.run_generation(cx);
            })));
        }

        row.into_any_element()
    }
}

impl Render for OllamaPopupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.output_dirty {
            self.output_dirty = false;
            let scroll_end = self.scroll_output_to_end && !self.followups.is_empty();
            self.scroll_output_to_end = false;
            let synced = format_conversation_output(&self.output, &self.followups);
            self.output_state.update(cx, |s, cx| {
                s.set_value(synced, window, cx);
                if scroll_end {
                    s.set_scroll_y_f64(-1e9, cx);
                }
            });
        }

        let theme = cx.theme().clone();
        let header = self.render_header(cx);
        let presets_row = self.render_presets_row(cx);

        let input_row = h_flex()
            .w_full()
            .items_start()
            .gap_1p5()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(Textarea::new(&self.input_state)),
            )
            .child(
                Button::new("ollama-run-input")
                    .xsmall()
                    .outline()
                    .mt_0p5()
                    .icon(Icon::new(IconName::Play))
                    .tooltip("Run on current input (Enter)")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_pinned(true);
                        this.run_generation(cx);
                    })),
            );

        let mut root = v_flex()
            .id("ollama-popup-root")
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key.eq_ignore_ascii_case("escape")
                    && !ev.keystroke.modifiers.platform
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.alt
                {
                    cx.stop_propagation();
                    this.cancel_active_stream();
                    window.remove_window();
                }
            }))
            .size_full()
            .min_h(px(0.0))
            .p_3()
            .gap_2()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if *hovered && !this.pinned {
                    this.set_pinned(true);
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if !this.pinned {
                        this.set_pinned(true);
                        cx.notify();
                    }
                }),
            )
            .child(header)
            .child(presets_row)
            .child(input_row);

        if self.available_target.is_some() || self.surrounding_context.is_some() {
            let mut meta_bar = h_flex().w_full().flex_wrap().items_center().gap_1();

            if let Some(ref target) = self.available_target {
                if self.target_focused {
                    meta_bar = meta_bar
                        .child(div().text_xs().text_color(theme.muted_foreground).child("Target:"))
                        .child(Tag::secondary().small().child(SharedString::from(target.clone())))
                        .child(
                            Button::new("ollama-clear-target")
                                .xsmall()
                                .ghost()
                                .label("✕")
                                .tooltip("Run on full sentence without target word focus")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_pinned(true);
                                    this.target_focused = false;
                                    this.run_generation(cx);
                                })),
                        );
                    if let Some(ref hint) = self.definition_hint {
                        meta_bar = meta_bar.child(
                            div()
                                .flex_1()
                                .min_w(px(60.0))
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(SharedString::from(hint.clone())),
                        );
                    }
                } else {
                    meta_bar = meta_bar.child(
                        Button::new("ollama-focus-target")
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(IconName::Plus))
                            .label(format!("Focus \"{target}\""))
                            .tooltip("Focus prompt on this word instead of the full sentence")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_pinned(true);
                                this.target_focused = true;
                                this.run_generation(cx);
                            })),
                    );
                }
            }

            if let Some(ref ctx_text) = self.surrounding_context {
                let n_lines = count_context_lines(ctx_text).max(1);
                let tooltip_text = ctx_text.clone();
                if self.context_enabled {
                    meta_bar = meta_bar
                        .child(
                            Tag::secondary()
                                .small()
                                .child(SharedString::from(format!("Context ({n_lines})"))),
                        )
                        .child(
                            Button::new("ollama-clear-context")
                                .xsmall()
                                .ghost()
                                .label("✕")
                                .tooltip(format!("Disable surrounding context:\n{tooltip_text}"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_pinned(true);
                                    this.context_enabled = false;
                                    this.run_generation(cx);
                                })),
                        );
                } else {
                    meta_bar = meta_bar.child(
                        Button::new("ollama-enable-context")
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(IconName::Plus))
                            .label(format!("Context ({n_lines})"))
                            .tooltip(format!("Include surrounding subtitle lines:\n{tooltip_text}"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_pinned(true);
                                this.context_enabled = true;
                                this.run_generation(cx);
                            })),
                    );
                }
            }

            root = root.child(meta_bar);
        }

        let output_box = if self.output.is_empty() && self.error.is_some() {
            let err = self.error.as_deref().unwrap_or_default();
            v_flex()
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .p_2p5()
                .bg(theme.secondary)
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .w_full()
                        .text_xs()
                        .text_color(gpui_kit::rgb(0xfca5a5))
                        .child(SharedString::from(err.to_string())),
                )
        } else if self.output.is_empty() && self.loading {
            v_flex()
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .p_2p5()
                .bg(theme.secondary)
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Waiting for Ollama…"),
                )
        } else if self.output.is_empty() {
            v_flex()
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .p_2p5()
                .bg(theme.secondary)
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("No output yet."),
                )
        } else {
            let mut box_el = v_flex()
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .p_1p5()
                .gap_1()
                .bg(theme.secondary)
                .border_1()
                .border_color(theme.border)
                .overflow_hidden()
                .child(
                    Textarea::new(&self.output_state)
                        .readonly(true)
                        .appearance(false)
                        .bordered(false)
                        .w_full()
                        .flex_1()
                        .min_h(px(0.0)),
                );
            if let Some(ref err) = self.error {
                box_el = box_el.child(
                    div()
                        .w_full()
                        .px_1p5()
                        .py_1()
                        .bg(theme.background)
                        .border_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(gpui_kit::rgb(0xfca5a5))
                        .child(SharedString::from(err.clone())),
                );
            }
            box_el
        };

        let mut followup_row = h_flex()
            .w_full()
            .items_start()
            .gap_1p5()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(Textarea::new(&self.followup_input_state)),
            )
            .child(
                Button::new("ollama-followup-send")
                    .xsmall()
                    .outline()
                    .mt_0p5()
                    .icon(Icon::new(IconName::Play))
                    .disabled(self.loading || self.output.trim().is_empty())
                    .tooltip("Send follow-up (Enter)")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.send_followup(window, cx);
                    })),
            );
        if !self.followups.is_empty() {
            followup_row = followup_row.child(
                Button::new("ollama-followup-clear")
                    .xsmall()
                    .ghost()
                    .mt_0p5()
                    .label("Clear")
                    .tooltip("Clear follow-up chat")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.streaming_followup_idx.is_some() {
                            this.cancel_active_stream();
                            this.loading = false;
                            this.active_cancel = None;
                            this.streaming_followup_idx = None;
                        }
                        this.followups.clear();
                        this.error = None;
                        this.output_dirty = true;
                        this.scroll_output_to_end = false;
                        cx.notify();
                    })),
            );
        }

        let cfg = self.config.get();
        let profile_choices: Vec<(String, String)> = cfg
            .profiles
            .iter()
            .map(|p| (p.name.clone(), format!("{} · {}", p.name, p.model)))
            .collect();
        let current_override = self.profile_override.clone();
        let entity = cx.entity().clone();
        let profile_picker = Button::new("ollama-popup-profile-picker")
            .xsmall()
            .ghost()
            .label(if self.active_model_label.is_empty() {
                "Select profile".to_string()
            } else {
                self.active_model_label.clone()
            })
            .dropdown_menu(move |mut menu, _, _| {
                let view_auto = entity.clone();
                menu = menu.item(
                    PopupMenuItem::new("Auto (default/bound)")
                        .checked(current_override.is_none())
                        .on_click(move |_, _, cx| {
                            view_auto.update(cx, |this, cx| {
                                this.set_pinned(true);
                                this.profile_override = None;
                                this.think_override = None;
                                if this.followups.is_empty() {
                                    this.run_generation(cx);
                                } else {
                                    let cfg = this.config.get();
                                    let preset = cfg
                                        .preset_by_id(&this.active_preset_id)
                                        .cloned()
                                        .unwrap_or_else(|| cfg.default_preset());
                                    let profile = this.resolve_effective_profile(&cfg, &preset);
                                    this.effective_think = profile.think;
                                    this.active_model_label =
                                        format!("{} · {}", profile.name, profile.model);
                                    cx.notify();
                                }
                            });
                        }),
                );
                for (name, label) in &profile_choices {
                    let is_cur = current_override.as_deref() == Some(name.as_str());
                    let chosen = name.clone();
                    let view = entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(is_cur)
                            .on_click(move |_, _, cx| {
                                view.update(cx, |this, cx| {
                                    this.set_pinned(true);
                                    this.profile_override = Some(chosen.clone());
                                    if this.followups.is_empty() {
                                        this.run_generation(cx);
                                    } else {
                                        let cfg = this.config.get();
                                        let preset = cfg
                                            .preset_by_id(&this.active_preset_id)
                                            .cloned()
                                            .unwrap_or_else(|| cfg.default_preset());
                                        let profile =
                                            this.resolve_effective_profile(&cfg, &preset);
                                        this.effective_think = profile.think;
                                        this.active_model_label =
                                            format!("{} · {}", profile.name, profile.model);
                                        cx.notify();
                                    }
                                });
                            }),
                    );
                }
                menu
            });

        let think_btn = Button::new("ollama-popup-think-toggle")
            .xsmall()
            .label("Think")
            .tooltip("Toggle thinking mode for this popup");
        let think_btn = if self.effective_think {
            think_btn.primary()
        } else {
            think_btn.ghost()
        };
        let think_btn = think_btn.on_click(cx.listener(|this, _, _, cx| {
            this.set_pinned(true);
            let next = !this.effective_think;
            this.think_override = Some(next);
            this.effective_think = next;
            if this.followups.is_empty() {
                this.run_generation(cx);
            } else {
                cx.notify();
            }
        }));

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .min_w(px(0.0))
                    .child(profile_picker)
                    .child(think_btn),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if self.loading { "Streaming…" } else { "Ready" }),
            );

        root.child(output_box).child(followup_row).child(footer)
    }
}

/// Manages the single floating [`OllamaPopupView`] window lifecycle, suspend/restore,
/// and anchor positioning.
#[derive(Clone, Default)]
pub struct OllamaPopupController {
    slot: Rc<RefCell<Option<(AnyWindowHandle, Entity<OllamaPopupView>)>>>,
    origin_slot: Rc<RefCell<Option<String>>>,
    active_flag: Arc<AtomicBool>,
    open_flag: Arc<AtomicBool>,
    pinned_flag: Arc<AtomicBool>,
    suspended: Rc<Cell<bool>>,
    hidden_window_numbers: Rc<RefCell<Vec<isize>>>,
}

impl OllamaPopupController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn active_flag(&self) -> Arc<AtomicBool> {
        self.active_flag.clone()
    }

    pub fn open_flag(&self) -> Arc<AtomicBool> {
        self.open_flag.clone()
    }

    pub fn pinned_flag(&self) -> Arc<AtomicBool> {
        self.pinned_flag.clone()
    }

    pub fn on_window_closed(&self, closed_id: WindowId) {
        if let Ok(mut guard) = self.slot.try_borrow_mut() {
            if guard.as_ref().is_some_and(|(h, _)| h.window_id() == closed_id) {
                *guard = None;
                *self.origin_slot.borrow_mut() = None;
                self.suspended.set(false);
                self.hidden_window_numbers.borrow_mut().clear();
                self.active_flag.store(false, Ordering::Relaxed);
                self.open_flag.store(false, Ordering::Relaxed);
                self.pinned_flag.store(false, Ordering::Relaxed);
            }
        }
    }

    pub fn hide(&self, force: bool, cx: &mut App) {
        if !force {
            let is_pinned = self
                .slot
                .borrow()
                .as_ref()
                .is_some_and(|(_, view)| view.read(cx).is_pinned());
            if is_pinned {
                return;
            }
        }
        self.suspended.set(false);
        restore_popup_native_windows(&mut self.hidden_window_numbers.borrow_mut());
        self.active_flag.store(false, Ordering::Relaxed);
        self.open_flag.store(false, Ordering::Relaxed);
        self.pinned_flag.store(false, Ordering::Relaxed);
        *self.origin_slot.borrow_mut() = None;
        if let Some((handle, view)) = self.slot.borrow_mut().take() {
            let _ = handle.update(cx, |_, window, cx| {
                view.update(cx, |v, _| v.cancel_active_stream());
                window.remove_window();
            });
        }
    }

    /// Temporarily hides a pinned overlay-triggered popup when the external host (e.g. `mpv`)
    /// loses focus, or closes an unpinned popup cleanly.
    pub fn suspend(&self, cx: &mut App) {
        if self.active_flag.load(Ordering::Relaxed) {
            return;
        }
        if self.origin_slot.borrow().as_deref() == Some(SLOT_SEARCH_HEADER) {
            return;
        }
        let Some((_, view)) = self.slot.borrow().clone() else {
            return;
        };
        if !view.read(cx).is_pinned() {
            self.hide(true, cx);
            return;
        }
        #[cfg(target_os = "macos")]
        {
            hide_popup_native_windows(&mut self.hidden_window_numbers.borrow_mut());
            self.suspended.set(true);
            self.open_flag.store(false, Ordering::Relaxed);
            self.pinned_flag.store(false, Ordering::Relaxed);
            let _ = cx;
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.hide(true, cx);
        }
    }

    /// Restores a previously suspended pinned popup window without re-querying Ollama.
    pub fn restore(&self, cx: &mut App) {
        if self.suspended.replace(false) {
            restore_popup_native_windows(&mut self.hidden_window_numbers.borrow_mut());
            let (is_open, is_pinned) = match self.slot.borrow().as_ref() {
                Some((_, view)) => (true, view.read(cx).is_pinned()),
                None => (false, false),
            };
            self.open_flag.store(is_open, Ordering::Relaxed);
            self.pinned_flag.store(is_pinned, Ordering::Relaxed);
        }
    }

    pub fn append_text(&self, text: String, cx: &mut App) -> bool {
        if self.suspended.get() {
            return false;
        }
        let Some((handle, view)) = self.slot.borrow().clone() else {
            return false;
        };
        let mut updated = false;
        let ok = handle.update(cx, |_, window, cx| {
            let did_update = view.update(cx, |v, cx| {
                if !v.is_pinned() {
                    return false;
                }
                v.append_text(&text, window, cx)
            });
            if did_update {
                window.refresh();
                updated = true;
            }
        });
        ok.is_ok() && updated
    }

    pub fn show_or_update(
        &self,
        config: &SharedOllamaConfig,
        ollama: &OllamaClient,
        ctx: UiActionContext,
        initial_preset_id: Option<String>,
        cx: &mut App,
    ) {
        if self.suspended.replace(false) {
            restore_popup_native_windows(&mut self.hidden_window_numbers.borrow_mut());
        }

        let anchor = ctx.anchor;
        let prefer_below = ctx.slot == SLOT_SEARCH_HEADER;
        *self.origin_slot.borrow_mut() = Some(ctx.slot.clone());
        let bounds = if prefer_below {
            popup_bounds_for_anchor_below(anchor, DEFAULT_POPUP_WIDTH, DEFAULT_POPUP_HEIGHT, cx)
        } else {
            popup_bounds_for_anchor(anchor, DEFAULT_POPUP_WIDTH, DEFAULT_POPUP_HEIGHT, cx)
        };

        let existing = self.slot.borrow().clone();
        if let Some((handle, view)) = existing {
            let mut needs_reposition = false;
            let ctx_clone = ctx.clone();
            let preset_clone = initial_preset_id.clone();
            let updated = handle.update(cx, |_, window, cx| {
                if anchor.is_some() {
                    let cur = window.window_bounds().get_bounds().origin;
                    let dx = (f32::from(cur.x) - f32::from(bounds.origin.x)).abs();
                    let dy = (f32::from(cur.y) - f32::from(bounds.origin.y)).abs();
                    if dx > 48.0 || dy > 48.0 {
                        needs_reposition = true;
                    }
                }
                if !needs_reposition {
                    view.update(cx, |v, cx| {
                        v.apply_context(ctx_clone, preset_clone, window, cx)
                    });
                    window.refresh();
                }
            });
            if updated.is_ok() && !needs_reposition {
                self.open_flag.store(true, Ordering::Relaxed);
                return;
            }
            if let Some((prev_handle, _)) = self.slot.borrow_mut().take() {
                let _ = prev_handle.update(cx, |_, window, _| window.remove_window());
            }
        }

        let opts = WindowOptions {
            kind: WindowKind::PopUp,
            focus: false,
            show: true,
            window_background: WindowBackgroundAppearance::Opaque,
            titlebar: None,
            is_movable: true,
            is_resizable: true,
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };

        let cfg_p = config.clone();
        let ollama_p = ollama.clone();
        let flag = self.active_flag.clone();
        let pinned_flag = self.pinned_flag.clone();
        if let Ok((handle, view)) = gpui_kit::open_window(opts, cx, move |window, cx| {
            cx.new(|cx| {
                let mut v = OllamaPopupView::new(cfg_p, ollama_p, window, cx);
                v.set_active_flag(flag);
                v.set_pinned_flag(pinned_flag);
                v.apply_context(ctx, initial_preset_id, window, cx);
                v
            })
        }) {
            self.open_flag.store(true, Ordering::Relaxed);
            *self.slot.borrow_mut() = Some((handle, view));
        } else {
            self.open_flag.store(false, Ordering::Relaxed);
            self.pinned_flag.store(false, Ordering::Relaxed);
            self.active_flag.store(false, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FollowUpTurn, append_subtitle_text, count_context_lines, format_conversation_output,
    };

    #[test]
    fn appends_latin_and_multiline_subtitles_with_spaces() {
        assert_eq!(
            append_subtitle_text("Ich weiß nicht,", "ob er\nmorgen kommt."),
            Some("Ich weiß nicht, ob er morgen kommt.".to_string())
        );
        assert_eq!(
            append_subtitle_text("   ", "  Hallo Welt  "),
            Some("Hallo Welt".to_string())
        );
        assert_eq!(append_subtitle_text("Hallo", "  \n  "), None);
    }

    #[test]
    fn appends_cjk_subtitles_without_extra_space() {
        assert_eq!(
            append_subtitle_text("今日は", "雨が\n降りそうです。"),
            Some("今日は雨が降りそうです。".to_string())
        );
    }

    #[test]
    fn formats_conversation_output_and_counts_context_lines() {
        assert_eq!(format_conversation_output("Initial gloss", &[]), "Initial gloss");

        let turns = vec![
            FollowUpTurn {
                user: "Is vacinante a real word?".to_string(),
                assistant: "No, likely a typo for fascinante.".to_string(),
            },
            FollowUpTurn {
                user: "Give an example.".to_string(),
                assistant: String::new(),
            },
        ];
        let rendered = format_conversation_output("Initial gloss", &turns);
        assert!(rendered.starts_with("Initial gloss\n\n─── You ───\nIs vacinante a real word?"));
        assert!(rendered.contains("No, likely a typo for fascinante."));
        assert!(rendered.ends_with("Give an example.\n\n…"));

        let ctx = "Previous lines:\n- Line A\n- Line B\nNext line:\n- Line C";
        assert_eq!(count_context_lines(ctx), 3);
    }
}
