use gpui_kit::{
    AnyElement, ClickEvent, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement, Styled,
    assets::IconName,
    base::Disableable as _,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
    },
    div, px, rgba,
};
use ycdrs_ext_ui::{HoverText, resolve_icon_name};
use ycdrs_ipc::PopupAnchor;

use crate::config::MpvConfig;
use crate::media_mine::format_ts_10ms;

use super::MpvOverlayView;

pub(super) fn render_controls_slot(
    view: &MpvOverlayView,
    cfg: &MpvConfig,
    cx: &mut Context<MpvOverlayView>,
) -> Option<AnyElement> {
    if !view.mpv_state.connected {
        return None;
    }

    let theme = cx.theme();

    let status_dot_color = gpui_kit::rgb(0x22c55e);
    let status_label = view
        .mpv_state
        .media_title
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("mpv connected");

    let delay_label = if view.mpv_state.sub_delay.abs() < 0.005 {
        "0.0s".to_string()
    } else {
        format!("{:+.2}s", view.mpv_state.sub_delay)
    };

    let recording_elapsed = view.recording_start_sec.map(|start| {
        let now = view
            .mpv_client
            .time_pos()
            .or(view.mpv_state.time_pos)
            .unwrap_or(start);
        format_ts_10ms((now - start).abs())
    });

    if !cfg.controls_visible {
        let mut row = h_flex().h(px(28.0)).items_center().justify_center().gap_1p5();
        if let Some(elapsed) = recording_elapsed {
            row = row.child(
                Button::new("rec-pill-collapsed")
                    .danger()
                    .xsmall()
                    .label(format!("REC {elapsed}"))
                    .tooltip("Stop recording & open trim popup")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_custom_recording(cx);
                        window.focus(&this.focus_handle, cx);
                    })),
            );
        }
        row = row.child(
            h_flex()
                .id("show-controls-btn")
                .items_center()
                .gap_1()
                .px_2()
                .py_0p5()
                .rounded_full()
                .bg(rgba(0x0f111766))
                .hover(|s| s.bg(rgba(0x0f1117cc)))
                .cursor_pointer()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_controls(cx);
                    window.focus(&this.focus_handle, cx);
                }))
                .child(div().size(px(7.0)).rounded_full().bg(status_dot_color))
                .child(
                    Icon::new(IconName::ChevronUp)
                        .size(px(12.0))
                        .text_color(gpui_kit::rgb(0xa1a1aa)),
                ),
        );
        return Some(row.into_any_element());
    }

    let mut pill = h_flex()
        .items_center()
        .gap_1()
        .h_full()
        .px_2()
        .rounded_md()
        .bg(rgba(0x0f1117cc))
        .border_1()
        .border_color(theme.border)
        .child(div().size(px(8.0)).rounded_full().bg(status_dot_color))
        .child(
            div()
                .max_w(px(120.0))
                .truncate()
                .text_xs()
                .text_color(gpui_kit::rgb(0xd4d4d8))
                .child(SharedString::from(status_label.to_string())),
        )
        .child(
            Button::new("mpv-sub-prev")
                .xsmall()
                .ghost()
                .icon(Icon::new(IconName::SkipBack))
                .tooltip("Previous subtitle (← / Shift+←)")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.sub_seek(-1, cx);
                    window.focus(&this.focus_handle, cx);
                })),
        )
        .child(
            Button::new("mpv-seek-back")
                .xsmall()
                .ghost()
                .icon(Icon::new(IconName::Rewind))
                .tooltip("Seek -5s (Ctrl+←)")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.seek_relative(-5.0, cx);
                    window.focus(&this.focus_handle, cx);
                })),
        )
        .child(
            Button::new("mpv-toggle-pause")
                .xsmall()
                .ghost()
                .icon(Icon::new(if view.mpv_state.paused {
                    IconName::Play
                } else {
                    IconName::Pause
                }))
                .tooltip("Play / Pause (Space)")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_pause(cx);
                    window.focus(&this.focus_handle, cx);
                })),
        )
        .child(
            Button::new("mpv-seek-fwd")
                .xsmall()
                .ghost()
                .icon(Icon::new(IconName::FastForward))
                .tooltip("Seek +5s (Ctrl+→)")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.seek_relative(5.0, cx);
                    window.focus(&this.focus_handle, cx);
                })),
        )
        .child(
            Button::new("mpv-sub-next")
                .xsmall()
                .ghost()
                .icon(Icon::new(IconName::SkipForward))
                .tooltip("Next subtitle (→; Shift+→ appends when action popup is pinned)")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.sub_seek(1, cx);
                    window.focus(&this.focus_handle, cx);
                })),
        )
        .child(div().w(px(1.0)).h(px(14.0)).mx_0p5().bg(theme.border))
        .child(
            Button::new("mpv-sub-delay-minus")
                .xsmall()
                .ghost()
                .label("−")
                .tooltip("Shift all subtitles earlier (Z)")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.shift_sub_delay(-1.0, cx);
                    window.focus(&this.focus_handle, cx);
                })),
        )
        .child(
            Button::new("mpv-sub-delay-reset")
                .xsmall()
                .ghost()
                .label(delay_label)
                .tooltip("Global subtitle delay — click to reset 0.0s (Shift+Z)")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.reset_sub_delay(cx);
                    window.focus(&this.focus_handle, cx);
                })),
        )
        .child(
            Button::new("mpv-sub-delay-plus")
                .xsmall()
                .ghost()
                .label("+")
                .tooltip("Shift all subtitles later (X)")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.shift_sub_delay(1.0, cx);
                    window.focus(&this.focus_handle, cx);
                })),
        )
        .child(div().w(px(1.0)).h(px(14.0)).mx_0p5().bg(theme.border))
        .child(
            Button::new("toggle-hover-mode")
                .xsmall()
                .outline()
                .label(if cfg.auto_hover { "Auto" } else { "Shift" })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.config.update(|c| c.auto_hover = !c.auto_hover);
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                })),
        )
        .child(
            Button::new("toggle-auto-pause")
                .xsmall()
                .outline()
                .label(if cfg.auto_pause {
                    "Pause: On"
                } else {
                    "Pause: Off"
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.config.update(|c| c.auto_pause = !c.auto_pause);
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                })),
        )
        .child(
            Button::new("toggle-popup-mode")
                .xsmall()
                .outline()
                .label(if cfg.prefer_popup {
                    "Popup: On"
                } else {
                    "Popup: Auto"
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.config.update(|c| c.prefer_popup = !c.prefer_popup);
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                })),
        );

    let trim_tip = if cfg.trim_popup_keybind.is_empty() {
        "Trim & mine clip".to_string()
    } else {
        format!("Trim & mine clip ({})", cfg.trim_popup_keybind)
    };

    let rec_btn = if let Some(elapsed) = recording_elapsed {
        let stop_tip = if cfg.record_clip_keybind.is_empty() {
            "Stop recording & open trim popup · Esc to cancel".to_string()
        } else {
            format!(
                "Stop recording & open trim popup ({}) · Esc to cancel",
                cfg.record_clip_keybind
            )
        };
        Button::new("rec-toggle-btn")
            .xsmall()
            .danger()
            .label(format!("● REC {elapsed}"))
            .tooltip(stop_tip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_custom_recording(cx);
                window.focus(&this.focus_handle, cx);
            }))
    } else {
        let start_tip = if cfg.record_clip_keybind.is_empty() {
            "Start custom recording".to_string()
        } else {
            format!("Start custom recording ({})", cfg.record_clip_keybind)
        };
        Button::new("rec-toggle-btn")
            .xsmall()
            .outline()
            .label("● Rec")
            .tooltip(start_tip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_custom_recording(cx);
                window.focus(&this.focus_handle, cx);
            }))
    };

    pill = pill.child(rec_btn);

    for (idx, action) in view.ui_actions.iter().enumerate() {
        let icon = resolve_icon_name(action.icon.as_deref()).unwrap_or(IconName::Sparkles);
        let mut btn = Button::new(("mpv-slot-action", idx)).xsmall().outline();
        if action.icon.is_some() || action.label.is_none() {
            btn = btn.icon(Icon::new(icon));
        }
        if let Some(label) = action.label.as_deref().filter(|s| !s.is_empty()) {
            btn = btn.label(label.to_string());
        }
        let base_tip = action
            .tooltip
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(action.id.as_str());
        let tip = if idx == 0 && !cfg.action_popup_keybind.is_empty() {
            format!("{base_tip} ({})", cfg.action_popup_keybind)
        } else {
            base_tip.to_string()
        };
        let action_id = action.id.clone();
        pill = pill.child(btn.tooltip(tip).on_click(cx.listener(
            move |this, ev: &ClickEvent, window, cx| {
                let wb = window.window_bounds().get_bounds();
                let pos = ev.position();
                let anchor = PopupAnchor {
                    x: f32::from(wb.origin.x + pos.x),
                    top_y: f32::from(wb.origin.y),
                    bottom_y: f32::from(wb.origin.y + wb.size.height),
                };
                this.trigger_ui_action(action_id.clone(), Some(anchor), cx);
                window.focus(&this.focus_handle, cx);
            },
        )));
    }

    pill = pill
        .child(
            Button::new("open-trim-btn")
                .xsmall()
                .outline()
                .icon(Icon::new(IconName::Scissors))
                .tooltip(trim_tip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_trim_popup(None, cx);
                    window.focus(&this.focus_handle, cx);
                })),
        )
        .child(
            Button::new("open-config-btn")
                .xsmall()
                .ghost()
                .icon(Icon::new(IconName::Settings))
                .tooltip("Overlay settings")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_config_window(cx);
                    window.focus(&this.focus_handle, cx);
                })),
        )
        .child(
            Button::new("open-search-btn")
                .xsmall()
                .outline()
                .label("Search")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_search_window(cx);
                    window.focus(&this.focus_handle, cx);
                })),
        )
        .child(
            Button::new("hide-controls-btn")
                .xsmall()
                .ghost()
                .icon(Icon::new(IconName::EyeOff))
                .tooltip("Hide controls (C)")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_controls(cx);
                    window.focus(&this.focus_handle, cx);
                })),
        );

    Some(
        h_flex()
            .h(px(28.0))
            .items_center()
            .justify_center()
            .child(pill)
            .into_any_element(),
    )
}

fn render_launcher_pill(
    view: &MpvOverlayView,
    cfg: &MpvConfig,
    cx: &mut Context<MpvOverlayView>,
) -> AnyElement {
    let border = cx.theme().border;
    let status_dot_color = if view.launch_error.is_some() {
        gpui_kit::rgb(0xef4444)
    } else {
        gpui_kit::rgb(0x71717a)
    };
    let status_widget = if let Some(err) = view.launch_error.as_deref() {
        div()
            .max_w(px(280.0))
            .truncate()
            .text_xs()
            .text_color(gpui_kit::rgb(0xfca5a5))
            .child(SharedString::from(err.to_string()))
    } else {
        div()
            .text_xs()
            .text_color(gpui_kit::rgb(0xd4d4d8))
            .child("mpv")
    };

    let play_last_btn = match cfg.last_video_path.clone() {
        Some(last_path) => Button::new("mpv-play-last-btn")
            .outline()
            .xsmall()
            .icon(Icon::new(IconName::Play))
            .label("Play Last Video")
            .tooltip(last_path)
            .on_click(cx.listener(|this, _, _, cx| {
                this.play_last_video(cx);
            })),
        None => Button::new("mpv-play-last-btn")
            .outline()
            .xsmall()
            .icon(Icon::new(IconName::Play))
            .label("Play Last Video")
            .disabled(true)
            .tooltip("No previous video saved yet"),
    };

    h_flex()
        .id("mpv-launcher-pill")
        .items_center()
        .gap_2()
        .px_3()
        .py_1p5()
        .rounded_lg()
        .bg(rgba(0x0f1117e0))
        .border_1()
        .border_color(border)
        .child(div().size(px(8.0)).rounded_full().bg(status_dot_color))
        .child(status_widget)
        .child(
            Button::new("mpv-open-video-btn")
                .primary()
                .xsmall()
                .icon(Icon::new(IconName::Play))
                .label("Open Video…")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.pick_video_files(window, cx);
                })),
        )
        .child(
            Button::new("mpv-open-folder-btn")
                .outline()
                .xsmall()
                .icon(Icon::new(IconName::FolderOpen))
                .label("Open Folder…")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.pick_video_folder(window, cx);
                })),
        )
        .child(play_last_btn)
        .child(
            Button::new("mpv-launcher-config-btn")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Settings))
                .tooltip("Overlay settings")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_config_window(cx);
                })),
        )
        .child(
            Button::new("mpv-launcher-close-btn")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Close))
                .tooltip("Close overlay")
                .on_click(|_, _, cx| {
                    cx.quit();
                }),
        )
        .into_any_element()
}

pub(super) fn render_subtitle_pill(
    view: &MpvOverlayView,
    cfg: &MpvConfig,
    cx: &mut Context<MpvOverlayView>,
) -> Option<AnyElement> {
    let subtitle_is_live = !view.mpv_state.sub_text.trim().is_empty();
    if !subtitle_is_live {
        if view.mpv_state.connected {
            return None;
        }
        return Some(render_launcher_pill(view, cfg, cx));
    }

    let subtitle_text = view.mpv_state.sub_text.as_str();
    let font_px = cfg.subtitle_font_size.clamp(14, 48) as f32;
    let line_h = (font_px * 1.32).round();
    let entity = cx.entity().clone();
    let subtitle_widget = HoverText::new("mpv-sub-text", SharedString::from(subtitle_text.to_string()))
        .highlight_range(view.highlight_range.clone())
        .selection_range(view.selection_range.clone())
        .on_hover(move |byte_ix, ev, window, cx| {
            entity.update(cx, |this, cx| {
                this.on_subtitle_hover(byte_ix, ev, window, cx);
            });
        })
        .into_any_element();

    Some(
        div()
            .id("mpv-sub-pill")
            .max_w(px(940.0))
            .px_4()
            .py(px(6.0))
            .rounded_lg()
            .bg(rgba(0x0f1117e0))
            .border_1()
            .border_color(rgba(0xffffff22))
            .text_color(gpui_kit::rgb(0xfafafa))
            .text_size(px(font_px))
            .line_height(px(line_h))
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus_handle, cx);
                    this.is_selecting = true;
                    this.selection_anchor = this.last_hover_byte;
                    this.selection_range = None;
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _cx| {
                    this.is_selecting = false;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _cx| {
                    this.is_selecting = false;
                }),
            )
            .child(subtitle_widget)
            .into_any_element(),
    )
}
