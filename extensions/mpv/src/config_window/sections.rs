use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    Window,
    assets::IconName,
    component::{
        Icon, Sizable, Theme,
        button::{Button, ButtonVariants as _},
        h_flex,
        switch::Switch,
        v_flex,
    },
    div, px,
};

use crate::config::{MediaImageFormat, MpvConfig, PostMineSeekMode, TrimPopupMode};
use crate::mpv_ipc::MpvCommand;

use super::{ConfigWindowView, KeybindTarget};

fn choice_btn(
    id: &'static str,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&mut ConfigWindowView, &mut Window, &mut Context<ConfigWindowView>) + 'static,
    cx: &mut Context<ConfigWindowView>,
) -> Button {
    let btn = Button::new(id).xsmall();
    let btn = if active { btn.primary() } else { btn.outline() };
    btn.label(label)
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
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

pub(super) fn render_header(theme: &Theme) -> AnyElement {
    h_flex()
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
                        .child("mpv Overlay Settings"),
                ),
        )
        .child(
            Button::new("cfg-close-btn")
                .xsmall()
                .ghost()
                .label("✕")
                .on_click(|_, window, _| {
                    window.remove_window();
                }),
        )
        .into_any_element()
}

pub(super) fn render_trim_section(
    view: &ConfigWindowView,
    cfg: &MpvConfig,
    theme: &Theme,
    cx: &mut Context<ConfigWindowView>,
) -> AnyElement {
    section_card("Trim & Preview Popup", theme)
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("When clicking Mine / Save on a word:"),
        )
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .child(choice_btn(
                    "cfg-trim-always",
                    "Always on Mine",
                    cfg.trim_popup_mode == TrimPopupMode::Always,
                    |this, _, cx| {
                        this.apply_update(cx, |c| c.trim_popup_mode = TrimPopupMode::Always)
                    },
                    cx,
                ))
                .child(choice_btn(
                    "cfg-trim-hotkey",
                    "Button / Keybind",
                    cfg.trim_popup_mode == TrimPopupMode::HotkeyOnly,
                    |this, _, cx| {
                        this.apply_update(cx, |c| c.trim_popup_mode = TrimPopupMode::HotkeyOnly)
                    },
                    cx,
                ))
                .child(choice_btn(
                    "cfg-trim-never",
                    "Off",
                    cfg.trim_popup_mode == TrimPopupMode::Never,
                    |this, _, cx| {
                        this.apply_update(cx, |c| c.trim_popup_mode = TrimPopupMode::Never)
                    },
                    cx,
                )),
        )
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_2()
                .pt_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Popup Shortcut Keybind"),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme.background)
                                .border_1()
                                .border_color(theme.border)
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(if view.recording_keybind == Some(KeybindTarget::TrimPopup) {
                                    SharedString::from("Press key…")
                                } else if cfg.trim_popup_keybind.is_empty() {
                                    SharedString::from("(none)")
                                } else {
                                    SharedString::from(cfg.trim_popup_keybind.clone())
                                }),
                        )
                        .child(
                            Button::new("cfg-record-key")
                                .xsmall()
                                .outline()
                                .label(if view.recording_keybind == Some(KeybindTarget::TrimPopup) {
                                    "Cancel"
                                } else {
                                    "Record Key"
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.recording_keybind =
                                        if this.recording_keybind == Some(KeybindTarget::TrimPopup) {
                                            None
                                        } else {
                                            Some(KeybindTarget::TrimPopup)
                                        };
                                    window.focus(&this.focus_handle, cx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("cfg-reset-key")
                                .xsmall()
                                .ghost()
                                .label("Reset (m)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.recording_keybind = None;
                                    this.apply_update(cx, |c| {
                                        c.trim_popup_keybind = "m".to_string()
                                    });
                                })),
                        ),
                ),
        )
        .child(
            v_flex()
                .gap_1()
                .pt_1()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Custom Recording Keybind"),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(theme.background)
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .child(
                                            if view.recording_keybind
                                                == Some(KeybindTarget::RecordClip)
                                            {
                                                SharedString::from("Press key…")
                                            } else if cfg.record_clip_keybind.is_empty() {
                                                SharedString::from("(none)")
                                            } else {
                                                SharedString::from(cfg.record_clip_keybind.clone())
                                            },
                                        ),
                                )
                                .child(
                                    Button::new("cfg-record-clip-key")
                                        .xsmall()
                                        .outline()
                                        .label(
                                            if view.recording_keybind
                                                == Some(KeybindTarget::RecordClip)
                                            {
                                                "Cancel"
                                            } else {
                                                "Record Key"
                                            },
                                        )
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.recording_keybind = if this.recording_keybind
                                                == Some(KeybindTarget::RecordClip)
                                            {
                                                None
                                            } else {
                                                Some(KeybindTarget::RecordClip)
                                            };
                                            window.focus(&this.focus_handle, cx);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("cfg-reset-clip-key")
                                        .xsmall()
                                        .ghost()
                                        .label("Reset (r)")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.recording_keybind = None;
                                            this.apply_update(cx, |c| {
                                                c.record_clip_keybind = "r".to_string()
                                            });
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Press once to start recording, press again to stop and open the trim popup."),
                ),
        )
        .child(
            v_flex()
                .gap_1()
                .pt_1()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("After Mining, Seek Video To"),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(choice_btn(
                                    "cfg-post-mine-end",
                                    "Clip End",
                                    cfg.post_mine_seek_mode == PostMineSeekMode::ClipEnd,
                                    |this, _, cx| {
                                        this.apply_update(cx, |c| {
                                            c.post_mine_seek_mode = PostMineSeekMode::ClipEnd
                                        })
                                    },
                                    cx,
                                ))
                                .child(choice_btn(
                                    "cfg-post-mine-start",
                                    "Rewind to Start",
                                    cfg.post_mine_seek_mode == PostMineSeekMode::RewindToStart,
                                    |this, _, cx| {
                                        this.apply_update(cx, |c| {
                                            c.post_mine_seek_mode = PostMineSeekMode::RewindToStart
                                        })
                                    },
                                    cx,
                                )),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Clip End continues after where the recording/clip ended; Rewind returns to the clip start."),
                ),
        )
        .into_any_element()
}

pub(super) fn render_media_section(
    cfg: &MpvConfig,
    theme: &Theme,
    cx: &mut Context<ConfigWindowView>,
) -> AnyElement {
    section_card("Anki Media Capture", theme)
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Picture Format"),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(choice_btn(
                            "cfg-fmt-still",
                            "Still (.jpg)",
                            cfg.image_format == MediaImageFormat::StillJpeg,
                            |this, _, cx| {
                                this.apply_update(cx, |c| {
                                    c.image_format = MediaImageFormat::StillJpeg
                                })
                            },
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-fmt-webp",
                            "Animated WebP",
                            cfg.image_format == MediaImageFormat::AnimatedWebp,
                            |this, _, cx| {
                                this.apply_update(cx, |c| {
                                    c.image_format = MediaImageFormat::AnimatedWebp
                                })
                            },
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-fmt-gif",
                            "GIF",
                            cfg.image_format == MediaImageFormat::Gif,
                            |this, _, cx| {
                                this.apply_update(cx, |c| c.image_format = MediaImageFormat::Gif)
                            },
                            cx,
                        )),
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
                        .child("Animation FPS"),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(choice_btn(
                            "cfg-fps-8",
                            "8",
                            cfg.anim_fps == 8,
                            |this, _, cx| this.apply_update(cx, |c| c.anim_fps = 8),
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-fps-10",
                            "10",
                            cfg.anim_fps == 10,
                            |this, _, cx| this.apply_update(cx, |c| c.anim_fps = 10),
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-fps-12",
                            "12",
                            cfg.anim_fps == 12,
                            |this, _, cx| this.apply_update(cx, |c| c.anim_fps = 12),
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-fps-15",
                            "15",
                            cfg.anim_fps == 15,
                            |this, _, cx| this.apply_update(cx, |c| c.anim_fps = 15),
                            cx,
                        )),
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
                        .child("Max Picture Width"),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(choice_btn(
                            "cfg-w-480",
                            "480px",
                            cfg.media_width == 480,
                            |this, _, cx| this.apply_update(cx, |c| c.media_width = 480),
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-w-640",
                            "640px",
                            cfg.media_width == 640,
                            |this, _, cx| this.apply_update(cx, |c| c.media_width = 640),
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-w-800",
                            "800px",
                            cfg.media_width == 800,
                            |this, _, cx| this.apply_update(cx, |c| c.media_width = 800),
                            cx,
                        )),
                ),
        )
        .child(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("GIF / WebP Max Duration"),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(choice_btn(
                                    "cfg-dur-full",
                                    "Full",
                                    cfg.anim_max_duration_ms == 0,
                                    |this, _, cx| {
                                        this.apply_update(cx, |c| c.anim_max_duration_ms = 0)
                                    },
                                    cx,
                                ))
                                .child(choice_btn(
                                    "cfg-dur-1500",
                                    "1.5s",
                                    cfg.anim_max_duration_ms == 1500,
                                    |this, _, cx| {
                                        this.apply_update(cx, |c| c.anim_max_duration_ms = 1500)
                                    },
                                    cx,
                                ))
                                .child(choice_btn(
                                    "cfg-dur-2500",
                                    "2.5s",
                                    cfg.anim_max_duration_ms == 2500,
                                    |this, _, cx| {
                                        this.apply_update(cx, |c| c.anim_max_duration_ms = 2500)
                                    },
                                    cx,
                                ))
                                .child(choice_btn(
                                    "cfg-dur-3500",
                                    "3.5s",
                                    cfg.anim_max_duration_ms == 3500,
                                    |this, _, cx| {
                                        this.apply_update(cx, |c| c.anim_max_duration_ms = 3500)
                                    },
                                    cx,
                                ))
                                .child(choice_btn(
                                    "cfg-dur-5000",
                                    "5.0s",
                                    cfg.anim_max_duration_ms == 5000,
                                    |this, _, cx| {
                                        this.apply_update(cx, |c| c.anim_max_duration_ms = 5000)
                                    },
                                    cx,
                                ))
                                .child(
                                    Button::new("cfg-dur-minus")
                                        .xsmall()
                                        .ghost()
                                        .label("−0.5s")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.apply_update(cx, |c| {
                                                c.anim_max_duration_ms =
                                                    c.anim_max_duration_ms.saturating_sub(500);
                                            });
                                        })),
                                )
                                .child(
                                    Button::new("cfg-dur-plus")
                                        .xsmall()
                                        .ghost()
                                        .label("+0.5s")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.apply_update(cx, |c| {
                                                c.anim_max_duration_ms =
                                                    (c.anim_max_duration_ms + 500).min(15_000);
                                            });
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if cfg.anim_max_duration_ms == 0 {
                            SharedString::from(
                                "Caps GIF/WebP length from clip start (current: full line; audio keeps full line).",
                            )
                        } else {
                            SharedString::from(format!(
                                "Caps GIF/WebP length from clip start (current: {:.1}s; audio keeps full line).",
                                f64::from(cfg.anim_max_duration_ms) / 1000.0
                            ))
                        }),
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
                        .child("Direct-Mine Padding"),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(choice_btn(
                            "cfg-pad-0",
                            "0ms",
                            cfg.audio_padding_ms == 0,
                            |this, _, cx| this.apply_update(cx, |c| c.audio_padding_ms = 0),
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-pad-100",
                            "100ms",
                            cfg.audio_padding_ms == 100,
                            |this, _, cx| this.apply_update(cx, |c| c.audio_padding_ms = 100),
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-pad-150",
                            "150ms",
                            cfg.audio_padding_ms == 150,
                            |this, _, cx| this.apply_update(cx, |c| c.audio_padding_ms = 150),
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-pad-250",
                            "250ms",
                            cfg.audio_padding_ms == 250,
                            |this, _, cx| this.apply_update(cx, |c| c.audio_padding_ms = 250),
                            cx,
                        )),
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
                        .child("Record Sentence Audio (.mp3)"),
                )
                .child(
                    Switch::new("cfg-record-audio")
                        .checked(cfg.record_audio)
                        .small()
                        .on_click(cx.listener(|this, next: &bool, _, cx| {
                            this.apply_update(cx, |c| c.record_audio = *next);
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
                        .child("Record Picture / Animation"),
                )
                .child(
                    Switch::new("cfg-record-image")
                        .checked(cfg.record_image)
                        .small()
                        .on_click(cx.listener(|this, next: &bool, _, cx| {
                            this.apply_update(cx, |c| c.record_image = *next);
                        })),
                ),
        )
        .into_any_element()
}

pub(super) fn render_playback_section(
    cfg: &MpvConfig,
    theme: &Theme,
    cx: &mut Context<ConfigWindowView>,
) -> AnyElement {
    section_card("Subtitles & Playback", theme)
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Auto-hover lookup (without holding Shift)"),
                )
                .child(
                    Switch::new("cfg-auto-hover")
                        .checked(cfg.auto_hover)
                        .small()
                        .on_click(cx.listener(|this, next: &bool, _, cx| {
                            this.apply_update(cx, |c| c.auto_hover = *next);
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
                        .child("Auto-pause mpv on subtitle hover"),
                )
                .child(
                    Switch::new("cfg-auto-pause")
                        .checked(cfg.auto_pause)
                        .small()
                        .on_click(cx.listener(|this, next: &bool, _, cx| {
                            this.apply_update(cx, |c| c.auto_pause = *next);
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
                        .child("Subtitle Timing Shift Step (Z / X)"),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(choice_btn(
                            "cfg-step-50",
                            "50ms",
                            cfg.sub_delay_step_ms == 50,
                            |this, _, cx| this.apply_update(cx, |c| c.sub_delay_step_ms = 50),
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-step-100",
                            "100ms",
                            cfg.sub_delay_step_ms == 100,
                            |this, _, cx| this.apply_update(cx, |c| c.sub_delay_step_ms = 100),
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-step-250",
                            "250ms",
                            cfg.sub_delay_step_ms == 250,
                            |this, _, cx| this.apply_update(cx, |c| c.sub_delay_step_ms = 250),
                            cx,
                        ))
                        .child(
                            Button::new("cfg-reset-delay")
                                .xsmall()
                                .ghost()
                                .label("Reset 0.0s")
                                .on_click(cx.listener(|this, _, _, _cx| {
                                    this.mpv_client.send(MpvCommand::SetSubDelay(0.0));
                                })),
                        ),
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
                        .child("Subtitle Font Size"),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(
                            Button::new("cfg-font-minus")
                                .xsmall()
                                .outline()
                                .label("−")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_update(cx, |c| {
                                        c.subtitle_font_size =
                                            c.subtitle_font_size.saturating_sub(2).max(14);
                                    });
                                })),
                        )
                        .child(
                            div()
                                .px_2()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(format!("{}px", cfg.subtitle_font_size)),
                        )
                        .child(
                            Button::new("cfg-font-plus")
                                .xsmall()
                                .outline()
                                .label("+")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_update(cx, |c| {
                                        c.subtitle_font_size = (c.subtitle_font_size + 2).min(48);
                                    });
                                })),
                        )
                        .child(div().w(px(1.0)).h(px(14.0)).mx_0p5().bg(theme.border))
                        .child(choice_btn(
                            "cfg-font-18",
                            "18",
                            cfg.subtitle_font_size == 18,
                            |this, _, cx| this.apply_update(cx, |c| c.subtitle_font_size = 18),
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-font-22",
                            "22",
                            cfg.subtitle_font_size == 22,
                            |this, _, cx| this.apply_update(cx, |c| c.subtitle_font_size = 22),
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-font-26",
                            "26",
                            cfg.subtitle_font_size == 26,
                            |this, _, cx| this.apply_update(cx, |c| c.subtitle_font_size = 26),
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-font-32",
                            "32",
                            cfg.subtitle_font_size == 32,
                            |this, _, cx| this.apply_update(cx, |c| c.subtitle_font_size = 32),
                            cx,
                        )),
                ),
        )
        .into_any_element()
}

pub(super) fn render_behavior_section(
    cfg: &MpvConfig,
    theme: &Theme,
    cx: &mut Context<ConfigWindowView>,
) -> AnyElement {
    section_card("Behavior", theme)
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Close when mpv closes"),
                )
                .child(
                    Switch::new("cfg-close-on-mpv-close")
                        .checked(cfg.close_when_mpv_closes)
                        .small()
                        .on_click(cx.listener(|this, next: &bool, _, cx| {
                            this.apply_update(cx, |c| c.close_when_mpv_closes = *next);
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
                        .child("Minimize when mpv minimizes"),
                )
                .child(
                    Switch::new("cfg-minimize-on-mpv-min")
                        .checked(cfg.minimize_when_mpv_minimizes)
                        .small()
                        .on_click(cx.listener(|this, next: &bool, _, cx| {
                            this.apply_update(cx, |c| c.minimize_when_mpv_minimizes = *next);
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
                        .child("Hide overlay when mpv loses focus"),
                )
                .child(
                    Switch::new("cfg-follow-mpv-focus")
                        .checked(cfg.follow_mpv_focus)
                        .small()
                        .on_click(cx.listener(|this, next: &bool, _, cx| {
                            this.apply_update(cx, |c| c.follow_mpv_focus = *next);
                        })),
                ),
        )
        .into_any_element()
}

pub(super) fn render_action_popup_section(
    view: &ConfigWindowView,
    cfg: &MpvConfig,
    theme: &Theme,
    cx: &mut Context<ConfigWindowView>,
) -> AnyElement {
    section_card("Extension Action Popups", theme)
        .child(
            v_flex()
                .gap_0p5()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Primary Action Hotkey"),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(theme.background)
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .child(
                                            if view.recording_keybind == Some(KeybindTarget::ActionPopup) {
                                                SharedString::from("Press key…")
                                            } else if cfg.action_popup_keybind.is_empty() {
                                                SharedString::from("(none)")
                                            } else {
                                                SharedString::from(cfg.action_popup_keybind.clone())
                                            },
                                        ),
                                )
                                .child(
                                    Button::new("cfg-record-action-key")
                                        .xsmall()
                                        .outline()
                                        .label(
                                            if view.recording_keybind == Some(KeybindTarget::ActionPopup) {
                                                "Cancel"
                                            } else {
                                                "Record Key"
                                            },
                                        )
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.recording_keybind = if this.recording_keybind
                                                == Some(KeybindTarget::ActionPopup)
                                            {
                                                None
                                            } else {
                                                Some(KeybindTarget::ActionPopup)
                                            };
                                            window.focus(&this.focus_handle, cx);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("cfg-reset-action-key")
                                        .xsmall()
                                        .ghost()
                                        .label("Reset (t)")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.recording_keybind = None;
                                            this.apply_update(cx, |c| {
                                                c.action_popup_keybind = "t".to_string()
                                            });
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Hold key to show popup; move cursor onto popup to pin it. While pinned, Shift+→ appends the next subtitle line and retries."),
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
                        .child("Pause video when opening action popup"),
                )
                .child(
                    Switch::new("cfg-pause-on-action-popup")
                        .checked(cfg.pause_on_action_popup)
                        .small()
                        .on_click(cx.listener(|this, next: &bool, _, cx| {
                            this.apply_update(cx, |c| c.pause_on_action_popup = *next);
                        })),
                ),
        )
        .child(
            v_flex()
                .gap_0p5()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Auto-pin action popups on open"),
                        )
                        .child(
                            Switch::new("cfg-auto-pin-action-popup")
                                .checked(cfg.auto_pin_action_popup)
                                .small()
                                .on_click(cx.listener(|this, next: &bool, _, cx| {
                                    this.apply_update(cx, |c| c.auto_pin_action_popup = *next);
                                })),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("When off, action popups pin on hover just like the dictionary popup."),
                ),
        )
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Surrounding subtitle context"),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .items_center()
                        .gap_1()
                        .child(choice_btn(
                            "cfg-ctx-off",
                            "Off",
                            cfg.surrounding_context_before == 0 && cfg.surrounding_context_after == 0,
                            |this, _, cx| {
                                this.apply_update(cx, |c| {
                                    c.surrounding_context_before = 0;
                                    c.surrounding_context_after = 0;
                                })
                            },
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-ctx-2-0",
                            "2 prev",
                            cfg.surrounding_context_before == 2 && cfg.surrounding_context_after == 0,
                            |this, _, cx| {
                                this.apply_update(cx, |c| {
                                    c.surrounding_context_before = 2;
                                    c.surrounding_context_after = 0;
                                })
                            },
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-ctx-3-1",
                            "3 prev + 1 next",
                            cfg.surrounding_context_before == 3 && cfg.surrounding_context_after == 1,
                            |this, _, cx| {
                                this.apply_update(cx, |c| {
                                    c.surrounding_context_before = 3;
                                    c.surrounding_context_after = 1;
                                })
                            },
                            cx,
                        ))
                        .child(choice_btn(
                            "cfg-ctx-5-1",
                            "5 prev + 1 next",
                            cfg.surrounding_context_before == 5 && cfg.surrounding_context_after == 1,
                            |this, _, cx| {
                                this.apply_update(cx, |c| {
                                    c.surrounding_context_before = 5;
                                    c.surrounding_context_after = 1;
                                })
                            },
                            cx,
                        )),
                ),
        )
        .into_any_element()
}
