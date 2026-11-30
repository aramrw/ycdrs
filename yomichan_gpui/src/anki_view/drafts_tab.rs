use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled,
    assets::IconName,
    component::{
        ActiveTheme, ColorName, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        tag::Tag,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
};

use super::AnkiView;

/// Renders the Drafts queue sub-tab inside [`AnkiView`].
pub fn render_drafts_tab(view: &AnkiView, cx: &mut Context<AnkiView>) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    let mut col = v_flex().w_full().gap_2().pr_3();
    if view.drafts.is_empty() {
        col = col.child(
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
        );
        return col.into_any_element();
    }

    for draft in &view.drafts {
        let id = draft.id;
        let mut badges = h_flex().items_center().gap_1();
        if draft.audio_path.is_some() {
            badges = badges.child(Tag::color(ColorName::Blue).small().child("Audio"));
        }
        if draft.image_path.is_some() {
            badges = badges.child(Tag::color(ColorName::Amber).small().child("Image"));
        }
        for tag in &draft.tags {
            badges = badges.child(
                Tag::secondary()
                    .small()
                    .child(SharedString::from(tag.clone())),
            );
        }

        col = col.child(
            v_flex()
                .w_full()
                .gap_1()
                .p_2p5()
                .rounded_lg()
                .border_1()
                .border_color(border)
                .bg(secondary)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            h_flex()
                                .items_baseline()
                                .gap_2()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_base()
                                        .font_weight(gpui_kit::FontWeight::BOLD)
                                        .text_color(fg)
                                        .child(SharedString::from(draft.term.clone())),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(muted)
                                        .child(SharedString::from(draft.reading.clone())),
                                )
                                .child(badges),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    Button::new(("push-draft", id as usize))
                                        .primary()
                                        .xsmall()
                                        .icon(Icon::new(IconName::Upload))
                                        .label("Push")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.push_drafts(Some(id), window, cx);
                                        })),
                                )
                                .child(
                                    Button::new(("del-draft", id as usize))
                                        .danger()
                                        .outline()
                                        .xsmall()
                                        .icon(Icon::new(IconName::Trash))
                                        .label("Delete")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.delete_draft(id, window, cx);
                                        })),
                                ),
                        ),
                )
                .when_some(draft.sentence.clone(), |el, sent| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(SharedString::from(sent)),
                    )
                })
                .child(
                    div()
                        .text_sm()
                        .text_color(fg)
                        .child(SharedString::from(draft.definition.clone())),
                ),
        );
    }

    col.into_any_element()
}
