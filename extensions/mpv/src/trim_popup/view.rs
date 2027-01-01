use std::time::Duration;

use gpui_kit::{
    Anchor, AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled,
    assets::IconName,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable, Theme,
        button::{Button, ButtonVariants as _},
        h_flex,
        hover_card::HoverCard,
        input::Input,
        slider::Slider,
        v_flex,
    },
    div, px,
};

use crate::config::MediaImageFormat;
use crate::media_mine::format_ts_10ms;

use super::{TrimPopupView, TrimSubmitAction};

fn nudge_button(
    id: &'static str,
    label: &'static str,
    delta: f64,
    is_start: bool,
    cx: &mut Context<TrimPopupView>,
) -> Button {
    Button::new(id)
        .xsmall()
        .outline()
        .label(label)
        .on_click(cx.listener(move |this, _, window, cx| {
            if is_start {
                this.set_start(this.start_sec + delta, window, cx);
            } else {
                this.set_end(this.end_sec + delta, window, cx);
            }
        }))
}

pub(super) fn render_header(
    view: &TrimPopupView,
    duration: f64,
    theme: &Theme,
    cx: &mut Context<TrimPopupView>,
) -> AnyElement {
    let cap_ms = view.config.get().anim_max_duration_ms;
    let duration_label = if view.image_format != MediaImageFormat::StillJpeg && cap_ms > 0 {
        SharedString::from(format!(
            "{duration:.2}s (GIF cap {:.1}s)",
            f64::from(cap_ms) / 1000.0
        ))
    } else {
        SharedString::from(format!("{duration:.2}s"))
    };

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
                .child(Icon::new(IconName::Scissors).size(px(14.0)))
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("Trim & Mine Clip"),
                )
                .child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(theme.secondary)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(duration_label),
                ),
        )
        .child(
            Button::new("trim-close-btn")
                .xsmall()
                .ghost()
                .label("✕")
                .on_click(cx.listener(|this, _, window, _cx| {
                    this.stop_preview_and_close(window);
                })),
        )
        .into_any_element()
}

pub(super) fn render_term_section(view: &TrimPopupView, theme: &Theme) -> AnyElement {
    let label = if view.request.entry.is_some() {
        "Term"
    } else {
        "Word (optional — leave blank for sentence-only draft)"
    };
    v_flex()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(view.term_search.clone())
        .into_any_element()
}

pub(super) fn render_sentence_section(
    view: &TrimPopupView,
    theme: &Theme,
    cx: &mut Context<TrimPopupView>,
) -> AnyElement {
    let mut left_hdr = h_flex().items_center().gap_1p5().child(
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child("Sentence"),
    );
    if view.merged_cue_count > 1 {
        left_hdr = left_hdr.child(
            div()
                .px_1p5()
                .py_0p5()
                .rounded_sm()
                .bg(theme.secondary)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("{} lines", view.merged_cue_count)),
        );
    }

    let mut sent_header = h_flex().items_center().justify_between().child(left_hdr);
    if !view.cues.is_empty() && view.user_edited_sentence {
        sent_header = sent_header.child(
            Button::new("trim-resync-subs")
                .xsmall()
                .ghost()
                .label("Sync subs")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.user_edited_sentence = false;
                    this.sync_sentence_from_cues(window, cx);
                    cx.notify();
                })),
        );
    }

    v_flex()
        .gap_1()
        .child(sent_header)
        .child(Input::new(&view.sentence_input))
        .into_any_element()
}

pub(super) fn render_slider_section(
    view: &TrimPopupView,
    theme: &Theme,
    cx: &mut Context<TrimPopupView>,
) -> AnyElement {
    v_flex()
        .gap_1()
        .p_2()
        .rounded_md()
        .bg(theme.secondary)
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format_ts_10ms(view.window_origin)),
                )
                .child(
                    Button::new("trim-expand-range")
                        .xsmall()
                        .ghost()
                        .label("Expand ±4s")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.expand_window(window, cx);
                        })),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format_ts_10ms(view.window_origin + view.window_span)),
                ),
        )
        .child(Slider::new(&view.slider_state).horizontal())
        .into_any_element()
}

pub(super) fn render_nudge_row(
    view: &TrimPopupView,
    is_start: bool,
    theme: &Theme,
    cx: &mut Context<TrimPopupView>,
) -> AnyElement {
    let (label, sec, prefix, now_id, now_tip) = if is_start {
        (
            "Start",
            view.start_sec,
            "trim-s",
            "trim-s-now",
            "Set Start to current mpv playback position",
        )
    } else {
        (
            "End",
            view.end_sec,
            "trim-e",
            "trim-e-now",
            "Set End to current mpv playback position",
        )
    };

    let (m500, m100, m10, p10, p100, p500) = if is_start {
        (
            "trim-s-m500",
            "trim-s-m100",
            "trim-s-m10",
            "trim-s-p10",
            "trim-s-p100",
            "trim-s-p500",
        )
    } else {
        (
            "trim-e-m500",
            "trim-e-m100",
            "trim-e-m10",
            "trim-e-p10",
            "trim-e-p100",
            "trim-e-p500",
        )
    };
    let _ = prefix;

    h_flex()
        .items_center()
        .justify_between()
        .gap_1()
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .w(px(120.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format_ts_10ms(sec)),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .child(nudge_button(m500, "-0.5s", -0.50, is_start, cx))
                .child(nudge_button(m100, "-0.1s", -0.10, is_start, cx))
                .child(nudge_button(m10, "-10ms", -0.01, is_start, cx))
                .child(nudge_button(p10, "+10ms", 0.01, is_start, cx))
                .child(nudge_button(p100, "+0.1s", 0.10, is_start, cx))
                .child(nudge_button(p500, "+0.5s", 0.50, is_start, cx))
                .child(
                    Button::new(now_id)
                        .xsmall()
                        .outline()
                        .label("Now")
                        .tooltip(now_tip)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let pos = this
                                .mpv_client
                                .time_pos()
                                .or_else(|| this.shared_mpv_state.borrow().time_pos);
                            if let Some(pos) = pos {
                                if is_start {
                                    this.set_start(pos, window, cx);
                                } else {
                                    this.set_end(pos, window, cx);
                                }
                            }
                        })),
                ),
        )
        .into_any_element()
}

pub(super) fn render_media_row(
    view: &TrimPopupView,
    theme: &Theme,
    cx: &mut Context<TrimPopupView>,
) -> AnyElement {
    let fmt_btn = |id: &'static str, fmt: MediaImageFormat, cx: &mut Context<TrimPopupView>| {
        let active = view.image_format == fmt;
        let btn = Button::new(id).xsmall();
        let btn = if active { btn.primary() } else { btn.outline() };
        btn.label(fmt.short_label())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.image_format = fmt;
                cx.notify();
            }))
    };

    h_flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            Button::new("trim-preview-btn")
                .small()
                .outline()
                .icon(Icon::new(if view.is_previewing {
                    IconName::Square
                } else {
                    IconName::Play
                }))
                .label(if view.is_previewing {
                    "Stop Preview"
                } else {
                    "Preview Clip"
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_preview(cx);
                })),
        )
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .child(fmt_btn("trim-fmt-still", MediaImageFormat::StillJpeg, cx))
                .child(fmt_btn("trim-fmt-webp", MediaImageFormat::AnimatedWebp, cx))
                .child(fmt_btn("trim-fmt-gif", MediaImageFormat::Gif, cx))
                .child(div().w(px(1.0)).h(px(14.0)).mx_0p5().bg(theme.border))
                .child({
                    let btn = Button::new("trim-tog-audio").xsmall();
                    let btn = if view.record_audio {
                        btn.primary()
                    } else {
                        btn.outline()
                    };
                    btn.label("Audio").on_click(cx.listener(|this, _, _, cx| {
                        this.record_audio = !this.record_audio;
                        cx.notify();
                    }))
                })
                .child({
                    let btn = Button::new("trim-tog-image").xsmall();
                    let btn = if view.record_image {
                        btn.primary()
                    } else {
                        btn.outline()
                    };
                    btn.label("Image").on_click(cx.listener(|this, _, _, cx| {
                        this.record_image = !this.record_image;
                        cx.notify();
                    }))
                }),
        )
        .into_any_element()
}

pub(super) fn render_footer(
    view: &TrimPopupView,
    theme: &Theme,
    cx: &mut Context<TrimPopupView>,
) -> AnyElement {
    let updating_last = view.is_mining
        && matches!(
            view.active_action,
            Some(TrimSubmitAction::UpdateLastSavedNote | TrimSubmitAction::UpdateLastAnkiNote)
        );
    let mining_new = view.is_mining && view.active_action == Some(TrimSubmitAction::MineNew);
    let overwriting =
        view.is_mining && view.active_action == Some(TrimSubmitAction::OverwriteAnkiNote);

    let update_last_trigger = Button::new("trim-update-last-btn")
        .small()
        .outline()
        .disabled(view.is_mining)
        .label(if updating_last {
            "Updating…"
        } else {
            "Update Last Saved Note"
        })
        .on_click(cx.listener(|this, _, window, cx| {
            this.submit_now(TrimSubmitAction::UpdateLastSavedNote, window, cx);
        }));

    let update_last_control: AnyElement = if view.is_mining {
        update_last_trigger.into_any_element()
    } else {
        let popup_for_anki = cx.entity().clone();
        HoverCard::new("trim-update-last-hover")
            .anchor(Anchor::BottomCenter)
            .open_delay(Duration::from_millis(120))
            .close_delay(Duration::from_millis(240))
            .p_1()
            .trigger(update_last_trigger)
            .content(move |_, _, cx| {
                let item_fg = cx.theme().foreground;
                let item_hover = cx.theme().accent;
                let popup = popup_for_anki.clone();

                h_flex()
                    .id("trim-update-last-anki-btn")
                    .w_full()
                    .items_center()
                    .gap_1p5()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_xs()
                    .text_color(item_fg)
                    .hover(move |s| s.bg(item_hover))
                    .child(Icon::new(IconName::BookOpen).xsmall())
                    .child("Update Last Note in Anki")
                    .on_click(move |_, window, cx| {
                        popup.update(cx, |this, cx| {
                            this.submit_now(TrimSubmitAction::UpdateLastAnkiNote, window, cx);
                        });
                    })
            })
            .into_any_element()
    };

    let primary_control: AnyElement = if let Some(target) = view.overwrite_target.as_ref() {
        let overwrite_btn = Button::new("trim-overwrite-btn")
            .small()
            .primary()
            .disabled(view.is_mining)
            .label(if overwriting {
                "Overwriting…".to_string()
            } else {
                format!("Overwrite {} in Anki", target.term)
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.submit_now(TrimSubmitAction::OverwriteAnkiNote, window, cx);
            }));

        if view.is_mining {
            overwrite_btn.into_any_element()
        } else {
            let popup_for_mine = cx.entity().clone();
            HoverCard::new("trim-overwrite-hover")
                .anchor(Anchor::BottomCenter)
                .open_delay(Duration::from_millis(120))
                .close_delay(Duration::from_millis(240))
                .p_1()
                .trigger(overwrite_btn)
                .content(move |_, _, cx| {
                    let item_fg = cx.theme().foreground;
                    let item_hover = cx.theme().accent;
                    let popup = popup_for_mine.clone();

                    h_flex()
                        .id("trim-overwrite-mine-fallback-btn")
                        .w_full()
                        .items_center()
                        .gap_1p5()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .whitespace_nowrap()
                        .text_xs()
                        .text_color(item_fg)
                        .hover(move |s| s.bg(item_hover))
                        .child(Icon::new(IconName::Bookmark).xsmall())
                        .child("Mine Card")
                        .on_click(move |_, window, cx| {
                            popup.update(cx, |this, cx| {
                                this.submit_now(TrimSubmitAction::MineNew, window, cx);
                            });
                        })
                })
                .into_any_element()
        }
    } else {
        Button::new("trim-mine-btn")
            .small()
            .primary()
            .disabled(view.is_mining)
            .label(if mining_new {
                "Mining…"
            } else {
                "Mine Card"
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.submit_now(TrimSubmitAction::MineNew, window, cx);
            }))
            .into_any_element()
    };

    h_flex()
        .items_center()
        .justify_between()
        .gap_2()
        .pt_1()
        .border_t_1()
        .border_color(theme.border)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(SharedString::from(
                    view.status_msg.clone().unwrap_or_default(),
                )),
        )
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new("trim-cancel-btn")
                        .small()
                        .outline()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, window, _cx| {
                            this.stop_preview_and_close(window);
                        })),
                )
                .child(update_last_control)
                .child(primary_control),
        )
        .into_any_element()
}
