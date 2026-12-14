use std::time::Duration;

use gpui_kit::{
    AnyElement, Context, ElementId, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window,
    assets::IconName,
    component::{
        ActiveTheme, ColorName, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        hover_card::HoverCard,
        tag::Tag,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
};

use super::AnkiView;

/// Renders the primary action button + hover menu (`Push to Anki`, `Push Duplicate`,
/// `View in Anki` when present, `Remove Note`) shared by draft list cards and the mockup modal.
pub(super) fn render_draft_action_control(
    id: i64,
    term: String,
    exists_in_anki: bool,
    id_prefix: &'static str,
    cx: &mut Context<AnkiView>,
) -> AnyElement {
    let btn_id = ElementId::Name(format!("{id_prefix}-btn-{id}").into());
    let hover_id = ElementId::Name(format!("{id_prefix}-hover-{id}").into());
    let term_trigger = term.clone();
    let term_browse = term;

    let trigger = if exists_in_anki {
        Button::new(btn_id)
            .success()
            .xsmall()
            .icon(Icon::new(IconName::Check))
            .label("In Anki")
            .on_click(cx.listener(move |this, _, window, cx| {
                if !term_trigger.is_empty() {
                    this.open_in_anki(term_trigger.clone(), window, cx);
                }
            }))
    } else {
        Button::new(btn_id)
            .primary()
            .xsmall()
            .icon(Icon::new(IconName::Upload))
            .label("Push")
            .on_click(cx.listener(move |this, _, window, cx| {
                this.push_drafts(Some(id), false, window, cx);
            }))
    };

    let entity = cx.entity().clone();
    let control = HoverCard::new(hover_id)
        .anchor(gpui_kit::Anchor::TopRight)
        .open_delay(Duration::from_millis(90))
        .close_delay(Duration::from_millis(240))
        .p_1()
        .trigger(trigger)
        .content(move |_, _, cx| {
            let item_fg = cx.theme().foreground;
            let item_danger = cx.theme().danger;
            let item_hover = cx.theme().accent;
            let item_row = |suffix: &'static str, icon: IconName, label: &'static str, danger: bool| {
                h_flex()
                    .id(ElementId::Name(format!("{id_prefix}-{suffix}-{id}").into()))
                    .w_full()
                    .items_center()
                    .gap_1p5()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_xs()
                    .text_color(if danger { item_danger } else { item_fg })
                    .hover(move |s| s.bg(item_hover))
                    .child(Icon::new(icon).xsmall())
                    .child(label)
            };

            let e_push = entity.clone();
            let e_dup = entity.clone();
            let e_browse = entity.clone();
            let e_del = entity.clone();
            let browse_term = term_browse.clone();

            v_flex()
                .gap_0p5()
                .child(
                    item_row("push", IconName::Upload, "Push to Anki", false).on_click(
                        move |_, window, cx| {
                            e_push.update(cx, |this, cx| {
                                this.push_drafts(Some(id), false, window, cx);
                            });
                        },
                    ),
                )
                .child(
                    item_row("dup", IconName::CopyPlus, "Push Duplicate", false).on_click(
                        move |_, window, cx| {
                            e_dup.update(cx, |this, cx| {
                                this.push_drafts(Some(id), true, window, cx);
                            });
                        },
                    ),
                )
                .when(exists_in_anki && !browse_term.trim().is_empty(), |col| {
                    col.child(
                        item_row("view", IconName::BookOpen, "View in Anki", false).on_click(
                            move |_, window, cx| {
                                e_browse.update(cx, |this, cx| {
                                    this.open_in_anki(browse_term.clone(), window, cx);
                                });
                            },
                        ),
                    )
                })
                .child(
                    item_row("del", IconName::Trash, "Remove Note", true).on_click(
                        move |_, window, cx| {
                            e_del.update(cx, |this, cx| {
                                this.delete_draft(id, window, cx);
                            });
                        },
                    ),
                )
        });

    div()
        .flex_shrink_0()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(control)
        .into_any_element()
}

fn drafts_grid_columns(viewport_width: f32) -> u16 {
    if viewport_width >= 1560.0 {
        4
    } else if viewport_width >= 1200.0 {
        3
    } else if viewport_width >= 760.0 {
        2
    } else {
        1
    }
}

/// Renders the Drafts queue sub-tab inside [`AnkiView`] as a responsive grid of clickable cards.
pub fn render_drafts_tab(view: &AnkiView, window: &Window, cx: &mut Context<AnkiView>) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let primary = cx.theme().primary;

    if view.drafts.is_empty() {
        return v_flex()
            .w_full()
            .pr_3()
            .child(
                div()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(border)
                    .bg(secondary)
                    .text_sm()
                    .text_color(muted)
                    .child(SharedString::from(format!(
                        "No queued drafts for profile '{}'. Mined cards from Search or connected extensions appear here.",
                        view.active_profile
                    ))),
            )
            .into_any_element();
    }

    let cols = drafts_grid_columns(f32::from(window.viewport_size().width));
    let mut grid = div().grid().grid_cols(cols).w_full().gap_2p5().pr_3();

    for draft in &view.drafts {
        let id = draft.id;
        let exists_in_anki = view.draft_exists_in_anki(&draft.term);

        let has_badges = draft.has_audio() || draft.has_image() || !draft.tags.is_empty();
        let mut badges = h_flex().flex_wrap().items_center().gap_1().mt_auto().pt_1();
        if draft.has_audio() {
            badges = badges.child(Tag::color(ColorName::Blue).small().child("Audio"));
        }
        if draft.has_image() {
            badges = badges.child(Tag::color(ColorName::Amber).small().child("Image"));
        }
        for tag in &draft.tags {
            badges = badges.child(
                Tag::secondary()
                    .small()
                    .child(SharedString::from(tag.clone())),
            );
        }

        let sentence_opt = draft
            .sentence
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let mut header_left = h_flex()
            .flex_wrap()
            .items_baseline()
            .gap_x_2()
            .gap_y_0p5()
            .flex_1()
            .min_w(gpui_kit::px(0.0))
            .child(
                div()
                    .text_base()
                    .font_weight(gpui_kit::FontWeight::BOLD)
                    .text_color(fg)
                    .child(SharedString::from(draft.term.clone())),
            );
        if !draft.reading.is_empty() && draft.reading != draft.term {
            header_left = header_left.child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(SharedString::from(draft.reading.clone())),
            );
        }

        let action_control = render_draft_action_control(
            id,
            draft.term.clone(),
            exists_in_anki,
            "draft-card-act",
            cx,
        );

        grid = grid.child(
            v_flex()
                .id(("draft-card", id as usize))
                .w_full()
                .h_full()
                .min_w(gpui_kit::px(0.0))
                .gap_1p5()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(border)
                .bg(secondary)
                .cursor_pointer()
                .hover(move |s| s.border_color(primary))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_draft_modal(id, window, cx);
                }))
                .child(
                    h_flex()
                        .w_full()
                        .items_start()
                        .justify_between()
                        .gap_2()
                        .child(header_left)
                        .child(action_control),
                )
                .when_some(sentence_opt, |el, sent| {
                    el.child(
                        div()
                            .w_full()
                            .min_w(gpui_kit::px(0.0))
                            .text_xs()
                            .text_color(muted)
                            .text_ellipsis()
                            .line_clamp(2)
                            .child(SharedString::from(sent)),
                    )
                })
                .when(has_badges, |el| el.child(badges)),
        );
    }

    grid.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::drafts_grid_columns;

    #[test]
    fn grid_columns_scale_with_viewport_width() {
        assert_eq!(drafts_grid_columns(600.0), 1);
        assert_eq!(drafts_grid_columns(759.0), 1);
        assert_eq!(drafts_grid_columns(760.0), 2);
        assert_eq!(drafts_grid_columns(1100.0), 2);
        assert_eq!(drafts_grid_columns(1200.0), 3);
        assert_eq!(drafts_grid_columns(1559.0), 3);
        assert_eq!(drafts_grid_columns(1560.0), 4);
    }
}
