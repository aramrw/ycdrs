use std::time::Duration;

use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        hover_card::HoverCard,
        tag::Tag,
        v_flex,
    },
    div, px,
};

use super::{AnkiConnectionState, AnkiSubTab, AnkiView};

pub(crate) fn connection_indicator(
    state: AnkiConnectionState,
    cx: &gpui_kit::App,
) -> impl IntoElement {
    let (dot_color, label) = match state {
        AnkiConnectionState::Checking => (cx.theme().warning, "Checking…"),
        AnkiConnectionState::Connected => (cx.theme().success, "Connected"),
        AnkiConnectionState::Disconnected => (cx.theme().danger, "Disconnected"),
    };

    h_flex()
        .items_center()
        .gap_1p5()
        .px_2()
        .py_0p5()
        .rounded_full()
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().secondary)
        .child(div().size(px(8.0)).rounded_full().bg(dot_color))
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
}

/// Renders the top header bar of [`AnkiView`] with connection status, sub-tab switcher, and Push All button.
pub fn render_header(view: &AnkiView, cx: &mut Context<AnkiView>) -> AnyElement {
    let fg = cx.theme().foreground;

    let drafts_btn = {
        let mut b = Button::new("tab-anki-drafts")
            .small()
            .icon(Icon::new(IconName::Inbox))
            .label(format!("Drafts ({})", view.drafts.len()));
        b = if view.tab == AnkiSubTab::Drafts {
            b.primary()
        } else {
            b.outline()
        };
        b.on_click(cx.listener(|this, _, _, cx| {
            this.tab = AnkiSubTab::Drafts;
            this.on_page_opened(cx);
        }))
    };

    let setup_btn = {
        let mut b = Button::new("tab-anki-setup")
            .small()
            .icon(Icon::new(IconName::Settings))
            .label("Anki Setup");
        b = if view.tab == AnkiSubTab::Setup {
            b.primary()
        } else {
            b.outline()
        };
        b.on_click(cx.listener(|this, _, _, cx| {
            this.tab = AnkiSubTab::Setup;
            cx.notify();
        }))
    };

    let mut header_actions = h_flex().items_center().gap_2().child(drafts_btn).child(setup_btn);
    if view.tab == AnkiSubTab::Drafts && !view.drafts.is_empty() {
        let entity = cx.entity().clone();
        let trigger = Button::new("push-all-drafts")
            .success()
            .small()
            .icon(Icon::new(IconName::Check))
            .label(if view.busy { "Pushing…" } else { "Push All" })
            .on_click(cx.listener(|this, _, window, cx| {
                this.push_drafts(None, false, window, cx);
            }));

        let push_all_control = HoverCard::new("push-all-hover")
            .anchor(gpui_kit::Anchor::TopRight)
            .open_delay(Duration::from_millis(90))
            .close_delay(Duration::from_millis(240))
            .p_1()
            .trigger(trigger)
            .content(move |_, _, cx| {
                let item_fg = cx.theme().foreground;
                let item_hover = cx.theme().accent;
                let item_row = |id: &'static str, icon: IconName, label: &'static str| {
                    h_flex()
                        .id(id)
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
                        .child(Icon::new(icon).xsmall())
                        .child(label)
                };

                let e_safe = entity.clone();
                let e_dup = entity.clone();
                v_flex()
                    .gap_0p5()
                    .child(
                        item_row("hover-push-all-safe", IconName::Check, "Push All Safely")
                            .on_click(move |_, window, cx| {
                                e_safe.update(cx, |this, cx| {
                                    this.push_drafts(None, false, window, cx);
                                });
                            }),
                    )
                    .child(
                        item_row(
                            "hover-push-all-dups",
                            IconName::CopyPlus,
                            "Push All (Include Duplicates)",
                        )
                        .on_click(move |_, window, cx| {
                            e_dup.update(cx, |this, cx| {
                                this.push_drafts(None, true, window, cx);
                            });
                        }),
                    )
            });

        header_actions = header_actions.child(push_all_control);
    }

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(Icon::new(IconName::Inbox))
                .child(
                    div()
                        .text_lg()
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .text_color(fg)
                        .child("Anki"),
                )
                .child(connection_indicator(view.connection_state, cx))
                .child(
                    Tag::secondary()
                        .small()
                        .child(SharedString::from(view.active_profile.clone())),
                ),
        )
        .child(header_actions)
        .into_any_element()
}
