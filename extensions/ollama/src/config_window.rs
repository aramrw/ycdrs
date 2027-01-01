use gpui_kit::{
    AnyElement, AppContext as _, AsyncApp, Context, Entity, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, SharedString, Styled, Subscription, Window,
    assets::IconName,
    base::Disableable as _,
    component::{
        ActiveTheme, Icon, Sizable, Theme,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
        menu::{DropdownMenu as _, PopupMenuItem},
        scroll::ScrollableElement,
        switch::Switch,
        tag::Tag,
        v_flex,
    },
    div, px,
};

use crate::config::{
    OllamaConfig, OllamaProfile, PromptPreset, SharedOllamaConfig, default_presets,
};
use crate::ollama::OllamaClient;

const PRESET_ICONS: &[&str] = &["languages", "sparkles", "message-square", "bot", "globe"];
const IDLE_TIMEOUT_PRESETS: &[u32] = &[5, 10, 15, 30, 60];

/// Standalone GPUI settings window (`yomichan-ollama --config`) for managing Ollama profiles,
/// `yomichan-app` profile bindings, memory behavior, and prompt presets.
pub struct ConfigWindowView {
    config: SharedOllamaConfig,
    ollama: OllamaClient,
    focus_handle: FocusHandle,
    selected_profile: String,
    selected_preset: String,
    available_models: Vec<String>,
    models_status: String,
    syncing_inputs: bool,
    idle_minutes_input: Entity<InputState>,
    host_input: Entity<InputState>,
    model_input: Entity<InputState>,
    binding_yc_input: Entity<InputState>,
    binding_ollama_target: String,
    preset_name_input: Entity<InputState>,
    preset_system_input: Entity<TextareaState>,
    preset_user_input: Entity<TextareaState>,
    _subs: Vec<Subscription>,
}

impl ConfigWindowView {
    pub fn new(
        config: SharedOllamaConfig,
        ollama: OllamaClient,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let cfg = config.get();
        let selected_profile = cfg.default_ollama_profile.clone();
        let selected_preset = cfg.default_preset_id.clone();
        let binding_ollama_target = cfg.default_ollama_profile.clone();

        let idle_minutes_input = cx.new(|cx| InputState::new(window, cx).placeholder("15"));
        let host_input = cx.new(|cx| InputState::new(window, cx).placeholder("http://127.0.0.1:11434"));
        let model_input = cx.new(|cx| InputState::new(window, cx).placeholder("qwen3.5:4b"));
        let binding_yc_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("yomichan profile (e.g. Spanish)"));
        let preset_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Preset display name"));
        let preset_system_input = cx.new(|cx| TextareaState::new(window, cx).rows(5));
        let preset_user_input = cx.new(|cx| TextareaState::new(window, cx).rows(3));

        let idle_minutes_sub =
            cx.subscribe_in(&idle_minutes_input, window, |this, _, ev, window, cx| match ev {
                InputEvent::Change => {
                    if !this.syncing_inputs {
                        let val = this.idle_minutes_input.read(cx).value().to_string();
                        if let Ok(mins) = val.trim().parse::<u32>() {
                            if mins > 0 {
                                this.apply_update(cx, |c| c.idle_unload_minutes = mins);
                            }
                        }
                    }
                }
                InputEvent::Blur => {
                    if !this.syncing_inputs {
                        let saved = this.config.get().idle_unload_minutes.to_string();
                        this.syncing_inputs = true;
                        this.idle_minutes_input
                            .update(cx, |s, cx| s.set_value(saved, window, cx));
                        this.syncing_inputs = false;
                    }
                }
                _ => {}
            });
        let host_sub = cx.subscribe_in(&host_input, window, |this, _, ev, _, cx| {
            if let InputEvent::Change = ev {
                if !this.syncing_inputs {
                    let val = this.host_input.read(cx).value().to_string();
                    this.update_selected_profile(cx, |p| p.host = val.trim().to_string());
                }
            }
        });
        let model_sub = cx.subscribe_in(&model_input, window, |this, _, ev, _, cx| {
            if let InputEvent::Change = ev {
                if !this.syncing_inputs {
                    let val = this.model_input.read(cx).value().to_string();
                    this.update_selected_profile(cx, |p| p.model = val.trim().to_string());
                }
            }
        });
        let preset_name_sub =
            cx.subscribe_in(&preset_name_input, window, |this, _, ev, _, cx| {
                if let InputEvent::Change = ev {
                    if !this.syncing_inputs {
                        let val = this.preset_name_input.read(cx).value().to_string();
                        this.update_selected_preset(cx, |p| p.name = val);
                    }
                }
            });
        let preset_sys_sub =
            cx.subscribe_in(&preset_system_input, window, |this, _, ev, _, cx| {
                if let InputEvent::Change = ev {
                    if !this.syncing_inputs {
                        let val = this.preset_system_input.read(cx).value().to_string();
                        this.update_selected_preset(cx, |p| p.system_prompt = val);
                    }
                }
            });
        let preset_usr_sub =
            cx.subscribe_in(&preset_user_input, window, |this, _, ev, _, cx| {
                if let InputEvent::Change = ev {
                    if !this.syncing_inputs {
                        let val = this.preset_user_input.read(cx).value().to_string();
                        this.update_selected_preset(cx, |p| p.user_template = val);
                    }
                }
            });

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() && window.focused(cx).is_none() {
                window.focus(&this.focus_handle, cx);
            }
        })
        .detach();

        let mut view = Self {
            config,
            ollama,
            focus_handle,
            selected_profile,
            selected_preset,
            available_models: Vec::new(),
            models_status: "Checking Ollama…".to_string(),
            syncing_inputs: false,
            idle_minutes_input,
            host_input,
            model_input,
            binding_yc_input,
            binding_ollama_target,
            preset_name_input,
            preset_system_input,
            preset_user_input,
            _subs: vec![
                idle_minutes_sub,
                host_sub,
                model_sub,
                preset_name_sub,
                preset_sys_sub,
                preset_usr_sub,
            ],
        };
        view.sync_inputs_from_selection(window, cx);
        view.refresh_models(cx);
        view
    }

    fn sync_inputs_from_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cfg = self.config.get();
        if !cfg.profiles.iter().any(|p| p.name == self.selected_profile) {
            self.selected_profile = cfg.default_ollama_profile.clone();
        }
        if !cfg.presets.iter().any(|p| p.id == self.selected_preset) {
            self.selected_preset = cfg.default_preset_id.clone();
        }
        if !cfg
            .profiles
            .iter()
            .any(|p| p.name == self.binding_ollama_target)
        {
            self.binding_ollama_target = cfg.default_ollama_profile.clone();
        }

        let profile = cfg
            .profiles
            .iter()
            .find(|p| p.name == self.selected_profile)
            .cloned()
            .unwrap_or_default();
        let preset = cfg
            .presets
            .iter()
            .find(|p| p.id == self.selected_preset)
            .cloned()
            .unwrap_or_else(|| cfg.default_preset());

        self.syncing_inputs = true;
        self.idle_minutes_input.update(cx, |s, cx| {
            s.set_value(cfg.idle_unload_minutes.to_string(), window, cx)
        });
        self.host_input
            .update(cx, |s, cx| s.set_value(profile.host, window, cx));
        self.model_input
            .update(cx, |s, cx| s.set_value(profile.model, window, cx));
        self.preset_name_input
            .update(cx, |s, cx| s.set_value(preset.name, window, cx));
        self.preset_system_input
            .update(cx, |s, cx| s.set_value(preset.system_prompt, window, cx));
        self.preset_user_input
            .update(cx, |s, cx| s.set_value(preset.user_template, window, cx));
        self.syncing_inputs = false;
    }

    fn apply_update(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut OllamaConfig)) {
        self.config.update(f);
        cx.notify();
    }

    fn update_selected_profile(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut OllamaProfile),
    ) {
        let target = self.selected_profile.clone();
        self.apply_update(cx, |cfg| {
            if let Some(p) = cfg.profiles.iter_mut().find(|p| p.name == target) {
                f(p);
            }
        });
    }

    fn update_selected_preset(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut PromptPreset),
    ) {
        let target = self.selected_preset.clone();
        self.apply_update(cx, |cfg| {
            if let Some(p) = cfg.presets.iter_mut().find(|p| p.id == target) {
                f(p);
            }
        });
    }

    fn refresh_models(&mut self, cx: &mut Context<Self>) {
        let cfg = self.config.get();
        let host = cfg
            .profiles
            .iter()
            .find(|p| p.name == self.selected_profile)
            .map(|p| p.host.clone())
            .unwrap_or_else(|| "http://127.0.0.1:11434".to_string());
        let ollama = self.ollama.clone();
        self.models_status = "Checking Ollama…".to_string();
        cx.notify();

        cx.spawn(move |this: gpui_kit::WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut cx = cx.clone();
            async move {
                let res = cx
                    .background_executor()
                    .spawn(async move { ollama.list_models(&host) })
                    .await;
                let _ = this.update(&mut cx, |this, cx| {
                    match res {
                        Ok(models) => {
                            this.models_status =
                                format!("Connected ({} installed)", models.len());
                            this.available_models = models;
                        }
                        Err(err) => {
                            this.available_models.clear();
                            this.models_status = format!("Offline: {err}");
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn section_card(title: &'static str, theme: &Theme) -> gpui_kit::Div {
        v_flex()
            .w_full()
            .p_3()
            .gap_2()
            .rounded_lg()
            .bg(theme.secondary)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(title),
            )
    }

    fn render_general_section(&self, cfg: &OllamaConfig, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut target_lang_row = h_flex().flex_wrap().items_center().gap_1();
        for (idx, lang) in cfg.target_languages.iter().enumerate() {
            let active = *lang == cfg.default_target_lang;
            let next_lang = lang.clone();
            let btn = Button::new(("ollama-cfg-tlang", idx))
                .xsmall()
                .label(lang.clone());
            let btn = if active { btn.primary() } else { btn.outline() };
            target_lang_row = target_lang_row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                this.apply_update(cx, |c| c.default_target_lang = next_lang.clone());
            })));
        }

        let mut card = Self::section_card("General & Memory", theme)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(SharedString::from(self.models_status.clone())),
                    )
                    .child(
                        Button::new("ollama-cfg-refresh-models")
                            .xsmall()
                            .outline()
                            .icon(Icon::new(IconName::RefreshCw))
                            .label("Refresh Models")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_models(cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Preload active model on startup"),
                    )
                    .child(
                        Switch::new("ollama-cfg-preload")
                            .checked(cfg.preload_on_start)
                            .small()
                            .on_click(cx.listener(|this, next: &bool, _, cx| {
                                this.apply_update(cx, |c| c.preload_on_start = *next);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Unload previous model when switching profiles"),
                    )
                    .child(
                        Switch::new("ollama-cfg-unload-switch")
                            .checked(cfg.unload_previous_on_switch)
                            .small()
                            .on_click(cx.listener(|this, next: &bool, _, cx| {
                                this.apply_update(cx, |c| c.unload_previous_on_switch = *next);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Unload loaded model on exit"),
                    )
                    .child(
                        Switch::new("ollama-cfg-unload-exit")
                            .checked(cfg.unload_on_exit)
                            .small()
                            .on_click(cx.listener(|this, next: &bool, _, cx| {
                                this.apply_update(cx, |c| c.unload_on_exit = *next);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Unload model after inactivity"),
                    )
                    .child(
                        Switch::new("ollama-cfg-idle-unload")
                            .checked(cfg.auto_unload_on_idle)
                            .small()
                            .on_click(cx.listener(|this, next: &bool, _, cx| {
                                this.apply_update(cx, |c| c.auto_unload_on_idle = *next);
                            })),
                    ),
            );

        if cfg.auto_unload_on_idle {
            let mut idle_row = h_flex().flex_wrap().items_center().gap_1();
            for (idx, &mins) in IDLE_TIMEOUT_PRESETS.iter().enumerate() {
                let active = cfg.idle_unload_minutes == mins;
                let btn = Button::new(("ollama-cfg-idle-preset", idx))
                    .xsmall()
                    .label(format!("{mins}m"));
                let btn = if active { btn.primary() } else { btn.outline() };
                idle_row = idle_row.child(btn.on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.apply_update(cx, |c| c.idle_unload_minutes = mins);
                        this.syncing_inputs = true;
                        this.idle_minutes_input
                            .update(cx, |s, cx| s.set_value(mins.to_string(), window, cx));
                        this.syncing_inputs = false;
                    },
                )));
            }
            idle_row = idle_row
                .child(div().w(px(64.0)).child(Input::new(&self.idle_minutes_input)))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("min"),
                );

            card = card.child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Idle timeout"),
                    )
                    .child(idle_row),
            );
        }

        card.child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Auto-pin popup on open (off = pin on hover)"),
                )
                .child(
                    Switch::new("ollama-cfg-autopin")
                        .checked(cfg.auto_pin_popup)
                        .small()
                        .on_click(cx.listener(|this, next: &bool, _, cx| {
                            this.apply_update(cx, |c| c.auto_pin_popup = *next);
                        })),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Focus hovered/selected target word (off = full sentence)"),
                )
                .child(
                    Switch::new("ollama-cfg-focus-target")
                        .checked(cfg.focus_target_word)
                        .small()
                        .on_click(cx.listener(|this, next: &bool, _, cx| {
                            this.apply_update(cx, |c| c.focus_target_word = *next);
                        })),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Include surrounding subtitle context from mpv"),
                )
                .child(
                    Switch::new("ollama-cfg-surrounding-context")
                        .checked(cfg.include_surrounding_context)
                        .small()
                        .on_click(cx.listener(|this, next: &bool, _, cx| {
                            this.apply_update(cx, |c| c.include_surrounding_context = *next);
                        })),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Flag likely subtitle / ASR typos instead of guessing"),
                )
                .child(
                    Switch::new("ollama-cfg-typo-aware")
                        .checked(cfg.subtitle_typo_aware)
                        .small()
                        .on_click(cx.listener(|this, next: &bool, _, cx| {
                            this.apply_update(cx, |c| c.subtitle_typo_aware = *next);
                        })),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Default Target Language"),
                )
                .child(target_lang_row),
        )
        .into_any_element()
    }

    fn render_profiles_section(&self, cfg: &OllamaConfig, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let profile = cfg
            .profiles
            .iter()
            .find(|p| p.name == self.selected_profile)
            .cloned()
            .unwrap_or_default();

        let mut profile_tabs = h_flex().flex_wrap().items_center().gap_1();
        for (idx, p) in cfg.profiles.iter().enumerate() {
            let active = p.name == self.selected_profile;
            let name = p.name.clone();
            let label = if p.name == cfg.default_ollama_profile {
                format!("{} ★", p.name)
            } else {
                p.name.clone()
            };
            let btn = Button::new(("ollama-prof-tab", idx)).xsmall().label(label);
            let btn = if active { btn.primary() } else { btn.outline() };
            profile_tabs = profile_tabs.child(btn.on_click(cx.listener(move |this, _, window, cx| {
                this.selected_profile = name.clone();
                this.sync_inputs_from_selection(window, cx);
                this.refresh_models(cx);
                cx.notify();
            })));
        }

        profile_tabs = profile_tabs.child(
            Button::new("ollama-prof-add")
                .xsmall()
                .outline()
                .icon(Icon::new(IconName::Plus))
                .label("New")
                .on_click(cx.listener(|this, _, window, cx| {
                    let mut next_name = String::new();
                    this.apply_update(cx, |c| {
                        let mut n = c.profiles.len() + 1;
                        loop {
                            let candidate = format!("profile-{n}");
                            if !c.profiles.iter().any(|p| p.name == candidate) {
                                next_name = candidate.clone();
                                c.profiles.push(OllamaProfile {
                                    name: candidate,
                                    ..Default::default()
                                });
                                break;
                            }
                            n += 1;
                        }
                    });
                    if !next_name.is_empty() {
                        this.selected_profile = next_name;
                        this.sync_inputs_from_selection(window, cx);
                    }
                })),
        );

        let is_default = profile.name == cfg.default_ollama_profile;
        let can_delete = cfg.profiles.len() > 1;
        let available_models = self.available_models.clone();
        let current_model = profile.model.clone();
        let entity = cx.entity().clone();

        let model_picker = Button::new("ollama-cfg-model-picker")
            .outline()
            .xsmall()
            .label(if available_models.is_empty() {
                "No local models".to_string()
            } else {
                "Pick installed".to_string()
            })
            .disabled(available_models.is_empty())
            .dropdown_menu(move |mut menu, _, _| {
                for m in &available_models {
                    let is_cur = *m == current_model;
                    let chosen = m.clone();
                    let view = entity.clone();
                    menu = menu.item(PopupMenuItem::new(m.clone()).checked(is_cur).on_click(
                        move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                this.update_selected_profile(cx, |p| p.model = chosen.clone());
                                this.sync_inputs_from_selection(window, cx);
                            });
                        },
                    ));
                }
                menu
            });

        let mut keep_alive_row = h_flex().items_center().gap_1();
        for (idx, ka) in ["-1", "15m", "5m", "0"].iter().enumerate() {
            let active = profile.keep_alive == *ka;
            let val = (*ka).to_string();
            let btn = Button::new(("ollama-ka", idx)).xsmall().label(*ka);
            let btn = if active { btn.primary() } else { btn.outline() };
            keep_alive_row = keep_alive_row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                this.update_selected_profile(cx, |p| p.keep_alive = val.clone());
            })));
        }

        let mut ctx_row = h_flex().items_center().gap_1();
        for (idx, nctx) in [2048u32, 4096, 8192].iter().enumerate() {
            let active = profile.num_ctx == *nctx;
            let val = *nctx;
            let btn = Button::new(("ollama-ctx", idx))
                .xsmall()
                .label(val.to_string());
            let btn = if active { btn.primary() } else { btn.outline() };
            ctx_row = ctx_row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                this.update_selected_profile(cx, |p| p.num_ctx = val);
            })));
        }

        let mut temp_row = h_flex().items_center().gap_1();
        for (idx, t) in [0.0f32, 0.15, 0.3, 0.7].iter().enumerate() {
            let active = (profile.temperature - *t).abs() < 0.01;
            let val = *t;
            let btn = Button::new(("ollama-temp", idx))
                .xsmall()
                .label(format!("{val:.2}"));
            let btn = if active { btn.primary() } else { btn.outline() };
            temp_row = temp_row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                this.update_selected_profile(cx, |p| p.temperature = val);
            })));
        }

        Self::section_card("Ollama Profiles", theme)
            .child(profile_tabs)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new("ollama-prof-set-default")
                                    .xsmall()
                                    .outline()
                                    .disabled(is_default)
                                    .label(if is_default {
                                        "Default Profile"
                                    } else {
                                        "Set Default"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let name = this.selected_profile.clone();
                                        this.apply_update(cx, |c| c.default_ollama_profile = name);
                                    })),
                            )
                            .child(
                                Button::new("ollama-prof-del")
                                    .xsmall()
                                    .danger()
                                    .disabled(!can_delete)
                                    .icon(Icon::new(IconName::Trash))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let target = this.selected_profile.clone();
                                        this.apply_update(cx, |c| {
                                            if c.profiles.len() > 1 {
                                                c.profiles.retain(|p| p.name != target);
                                                c.yomichan_profile_bindings
                                                    .retain(|_, v| v != &target);
                                            }
                                        });
                                        this.sync_inputs_from_selection(window, cx);
                                    })),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(72.0))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Host"),
                    )
                    .child(div().flex_1().child(Input::new(&self.host_input))),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(72.0))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Model"),
                    )
                    .child(div().flex_1().child(Input::new(&self.model_input)))
                    .child(model_picker),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("keep_alive"),
                    )
                    .child(keep_alive_row),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("num_ctx"),
                    )
                    .child(ctx_row),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Temperature"),
                    )
                    .child(temp_row),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Thinking mode (off = fast popup)"),
                    )
                    .child(
                        Switch::new("ollama-cfg-think")
                            .checked(profile.think)
                            .small()
                            .on_click(cx.listener(|this, next: &bool, _, cx| {
                                this.update_selected_profile(cx, |p| p.think = *next);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_bindings_section(&self, cfg: &OllamaConfig, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut card = Self::section_card("yomichan-app Profile Bindings", theme).child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Optionally map yomichan-app profiles (e.g. Spanish, German) to specific Ollama profiles."),
        );

        for (idx, (yc_name, ollama_name)) in cfg.yomichan_profile_bindings.iter().enumerate() {
            let key = yc_name.clone();
            card = card.child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(Tag::secondary().small().child(SharedString::from(yc_name.clone())))
                            .child(div().text_xs().text_color(theme.muted_foreground).child("→"))
                            .child(div().text_xs().text_color(theme.foreground).child(SharedString::from(ollama_name.clone()))),
                    )
                    .child(
                        Button::new(("ollama-bind-del", idx))
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(IconName::Trash))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.apply_update(cx, |c| {
                                    c.yomichan_profile_bindings.remove(&key);
                                });
                            })),
                    ),
            );
        }

        let profile_names: Vec<String> = cfg.profiles.iter().map(|p| p.name.clone()).collect();
        let current_target = self.binding_ollama_target.clone();
        let entity = cx.entity().clone();
        let target_picker = Button::new("ollama-bind-target")
            .xsmall()
            .outline()
            .label(current_target.clone())
            .dropdown_menu(move |mut menu, _, _| {
                for pname in &profile_names {
                    let is_cur = *pname == current_target;
                    let chosen = pname.clone();
                    let view = entity.clone();
                    menu = menu.item(PopupMenuItem::new(pname.clone()).checked(is_cur).on_click(
                        move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                this.binding_ollama_target = chosen.clone();
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            });

        card.child(
            h_flex()
                .items_center()
                .gap_1p5()
                .child(div().flex_1().child(Input::new(&self.binding_yc_input)))
                .child(target_picker)
                .child(
                    Button::new("ollama-bind-add")
                        .xsmall()
                        .primary()
                        .label("Bind")
                        .on_click(cx.listener(|this, _, window, cx| {
                            let yc_name = this.binding_yc_input.read(cx).value().trim().to_string();
                            if yc_name.is_empty() {
                                return;
                            }
                            let target = this.binding_ollama_target.clone();
                            this.apply_update(cx, |c| {
                                c.yomichan_profile_bindings.insert(yc_name, target);
                            });
                            this.binding_yc_input
                                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
                        })),
                ),
        )
        .into_any_element()
    }

    fn render_presets_section(&self, cfg: &OllamaConfig, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let preset = cfg
            .presets
            .iter()
            .find(|p| p.id == self.selected_preset)
            .cloned()
            .unwrap_or_else(|| cfg.default_preset());

        let mut tabs = h_flex().flex_wrap().items_center().gap_1();
        for (idx, p) in cfg.presets.iter().enumerate() {
            let active = p.id == self.selected_preset;
            let pid = p.id.clone();
            let label = if p.id == cfg.default_preset_id {
                format!("{} ★", p.name)
            } else {
                p.name.clone()
            };
            let btn = Button::new(("ollama-preset-tab", idx)).xsmall().label(label);
            let btn = if active { btn.primary() } else { btn.outline() };
            tabs = tabs.child(btn.on_click(cx.listener(move |this, _, window, cx| {
                this.selected_preset = pid.clone();
                this.sync_inputs_from_selection(window, cx);
                cx.notify();
            })));
        }

        tabs = tabs.child(
            Button::new("ollama-preset-add")
                .xsmall()
                .outline()
                .icon(Icon::new(IconName::Plus))
                .label("Add")
                .on_click(cx.listener(|this, _, window, cx| {
                    let mut next_id = String::new();
                    this.apply_update(cx, |c| {
                        let mut n = c.presets.len() + 1;
                        loop {
                            let candidate = format!("custom-{n}");
                            if !c.presets.iter().any(|p| p.id == candidate) {
                                next_id = candidate.clone();
                                c.presets.push(PromptPreset {
                                    id: candidate,
                                    name: format!("Custom {n}"),
                                    ..Default::default()
                                });
                                break;
                            }
                            n += 1;
                        }
                    });
                    if !next_id.is_empty() {
                        this.selected_preset = next_id;
                        this.sync_inputs_from_selection(window, cx);
                    }
                })),
        );

        let is_default = preset.id == cfg.default_preset_id;
        let can_delete = cfg.presets.len() > 1;
        let profile_names: Vec<String> = cfg.profiles.iter().map(|p| p.name.clone()).collect();
        let current_override = preset.ollama_profile.clone();
        let entity = cx.entity().clone();

        let override_picker = Button::new("ollama-preset-prof-override")
            .xsmall()
            .outline()
            .label(
                current_override
                    .clone()
                    .unwrap_or_else(|| "Inherit profile".to_string()),
            )
            .dropdown_menu(move |mut menu, _, _| {
                let view_inherit = entity.clone();
                menu = menu.item(
                    PopupMenuItem::new("Inherit profile")
                        .checked(current_override.is_none())
                        .on_click(move |_, _, cx| {
                            view_inherit.update(cx, |this, cx| {
                                this.update_selected_preset(cx, |p| p.ollama_profile = None);
                            });
                        }),
                );
                for pname in &profile_names {
                    let is_cur = current_override.as_deref() == Some(pname.as_str());
                    let chosen = pname.clone();
                    let view = entity.clone();
                    menu = menu.item(PopupMenuItem::new(pname.clone()).checked(is_cur).on_click(
                        move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                this.update_selected_preset(cx, |p| {
                                    p.ollama_profile = Some(chosen.clone());
                                });
                            });
                        },
                    ));
                }
                menu
            });

        let mut icon_row = h_flex().items_center().gap_1();
        for (idx, icon_key) in PRESET_ICONS.iter().enumerate() {
            let active = preset.button_icon.as_deref() == Some(*icon_key);
            let chosen = (*icon_key).to_string();
            let resolved = ycdrs_ext_ui::resolve_icon_name(Some(icon_key)).unwrap_or(IconName::Sparkles);
            let btn = Button::new(("ollama-preset-icon", idx))
                .xsmall()
                .icon(Icon::new(resolved))
                .tooltip(*icon_key);
            let btn = if active { btn.primary() } else { btn.outline() };
            icon_row = icon_row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                this.update_selected_preset(cx, |p| p.button_icon = Some(chosen.clone()));
            })));
        }

        Self::section_card("Prompt Presets", theme)
            .child(tabs)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new("ollama-preset-default")
                                    .xsmall()
                                    .outline()
                                    .disabled(is_default)
                                    .label(if is_default {
                                        "Default Preset"
                                    } else {
                                        "Set Default"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let id = this.selected_preset.clone();
                                        this.apply_update(cx, |c| c.default_preset_id = id);
                                    })),
                            )
                            .child(
                                Button::new("ollama-preset-reset-defaults")
                                    .xsmall()
                                    .ghost()
                                    .label("Reset Defaults")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.apply_update(cx, |c| {
                                            c.presets = default_presets();
                                            c.default_preset_id = "literal".to_string();
                                        });
                                        this.selected_preset = "literal".to_string();
                                        this.sync_inputs_from_selection(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        Button::new("ollama-preset-del")
                            .xsmall()
                            .danger()
                            .disabled(!can_delete)
                            .icon(Icon::new(IconName::Trash))
                            .on_click(cx.listener(|this, _, window, cx| {
                                let target = this.selected_preset.clone();
                                this.apply_update(cx, |c| {
                                    if c.presets.len() > 1 {
                                        c.presets.retain(|p| p.id != target);
                                    }
                                });
                                this.sync_inputs_from_selection(window, cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(72.0))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Name"),
                    )
                    .child(div().flex_1().child(Input::new(&self.preset_name_input)))
                    .child(override_picker),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("System Prompt (placeholders: {text} {target} {source_lang} {target_lang} {definition} {context})"),
            )
            .child(Textarea::new(&self.preset_system_input))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("User Template (also supports {context_line}, {target_line}, and {hint_line})"),
            )
            .child(Textarea::new(&self.preset_user_input))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Register dedicated toolbar button"),
                    )
                    .child(
                        Switch::new("ollama-preset-reg-btn")
                            .checked(preset.register_button)
                            .small()
                            .on_click(cx.listener(|this, next: &bool, _, cx| {
                                this.update_selected_preset(cx, |p| p.register_button = *next);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Button Icon"),
                    )
                    .child(icon_row),
            )
            .into_any_element()
    }
}

impl Render for ConfigWindowView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let cfg = self.config.get();

        let header = h_flex()
            .items_center()
            .justify_between()
            .pb_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(Icon::new(IconName::Settings).size(px(14.0)))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("yomichan-ollama Settings"),
                    ),
            )
            .child(
                Button::new("ollama-cfg-close")
                    .xsmall()
                    .ghost()
                    .label("✕")
                    .on_click(|_, window, _| window.remove_window()),
            );

        v_flex()
            .id("ollama-config-window-root")
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(|_, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key.eq_ignore_ascii_case("escape")
                    && !ev.keystroke.modifiers.platform
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.alt
                {
                    cx.stop_propagation();
                    window.remove_window();
                }
            }))
            .size_full()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .p_3()
            .gap_2()
            .child(header)
            .child(
                v_flex()
                    .id("ollama-config-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .gap_2()
                    .child(self.render_general_section(&cfg, &theme, cx))
                    .child(self.render_profiles_section(&cfg, &theme, cx))
                    .child(self.render_bindings_section(&cfg, &theme, cx))
                    .child(self.render_presets_section(&cfg, &theme, cx)),
            )
    }
}
