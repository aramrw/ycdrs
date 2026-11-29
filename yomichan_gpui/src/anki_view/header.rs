use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        tag::Tag,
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
            this.reload_drafts();
            cx.notify();
        }))
    };

    let setup_btn = {
        let mut b = Button::new("tab-anki-setup")
            .small()
            .icon(Icon::new(IconName::Settings))
            .label("AnkiConnect Setup");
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
        header_actions = header_actions.child(
            Button::new("push-all-drafts")
                .success()
                .small()
                .icon(Icon::new(IconName::Check))
                .label(if view.busy { "Pushing…" } else { "Push All" })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.push_drafts(None, window, cx);
                })),
        );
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
