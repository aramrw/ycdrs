use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, Styled,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        tag::Tag,
    },
    div, px,
};
use ycdrs_ipc::{SLOT_STATS_HEADER, UiActionContext};

use crate::shell::chrome_divider;
use crate::stats::StatsRange;
use crate::ui_actions::{SharedUiActionRegistry, resolve_icon_name};

use super::{StatsSubTab, StatsView};

/// Renders the top header bar of [`StatsView`] with range selector, extension slot, and
/// `Overview` / `Settings` sub-tabs (mirroring `AnkiView`).
pub fn render_header(view: &StatsView, cx: &mut Context<StatsView>) -> AnyElement {
    let fg = cx.theme().foreground;

    let overview_btn = {
        let mut b = Button::new("tab-stats-overview")
            .small()
            .icon(Icon::new(IconName::ChartPie))
            .label("Overview");
        b = if view.tab == StatsSubTab::Overview {
            b.primary()
        } else {
            b.outline()
        };
        b.on_click(cx.listener(|this, _, _, cx| {
            this.tab = StatsSubTab::Overview;
            this.confirm_reset = false;
            this.reload(cx);
        }))
    };

    let settings_btn = {
        let mut b = Button::new("tab-stats-settings")
            .small()
            .icon(Icon::new(IconName::Settings))
            .label("Settings");
        b = if view.tab == StatsSubTab::Settings {
            b.primary()
        } else {
            b.outline()
        };
        b.on_click(cx.listener(|this, _, _, cx| {
            this.tab = StatsSubTab::Settings;
            cx.notify();
        }))
    };

    let mut actions = h_flex().items_center().gap_2();

    if view.tab == StatsSubTab::Overview {
        let mut range_row = h_flex().items_center().gap_1();
        for (idx, r) in StatsRange::ALL.into_iter().enumerate() {
            let mut b = Button::new(("stats-range", idx)).xsmall().label(r.label());
            b = if view.range == r {
                b.primary()
            } else {
                b.outline()
            };
            range_row = range_row.child(b.on_click(cx.listener(move |this, _, _, cx| {
                this.select_range(r, cx);
            })));
        }
        actions = actions.child(range_row);

        let slot_actions = cx
            .try_global::<SharedUiActionRegistry>()
            .map(|reg| (reg.clone(), reg.list(Some(SLOT_STATS_HEADER))))
            .unwrap_or_default();
        if !slot_actions.1.is_empty() {
            let profile = view.active_profile.clone();
            let lang = view.ycd.0.read().language().ok();
            let mut ext_row = h_flex().items_center().gap_1();
            for (idx, action) in slot_actions.1.into_iter().enumerate() {
                let icon =
                    resolve_icon_name(action.icon.as_deref()).unwrap_or(IconName::Sparkles);
                let mut btn = Button::new(("stats-ext-action", idx)).outline().xsmall();
                if action.icon.is_some() || action.label.is_none() {
                    btn = btn.icon(Icon::new(icon));
                }
                if let Some(label) = action.label.as_deref().filter(|s| !s.is_empty()) {
                    btn = btn.label(label.to_string());
                }
                if let Some(tip) = action.tooltip.as_deref().filter(|s| !s.is_empty()) {
                    btn = btn.tooltip(tip.to_string());
                }
                let reg = slot_actions.0.clone();
                let action_id = action.id.clone();
                let profile_c = profile.clone();
                let lang_c = lang.clone();
                ext_row = ext_row.child(btn.on_click(move |_, _, _| {
                    let reg = reg.clone();
                    let ctx = UiActionContext {
                        action_id: action_id.clone(),
                        slot: SLOT_STATS_HEADER.to_string(),
                        text: String::new(),
                        target: None,
                        source_lang: lang_c.clone(),
                        profile: Some(profile_c.clone()),
                        definition_hint: None,
                        anchor: None,
                        auto_pin: false,
                        surrounding_context: None,
                    };
                    std::thread::spawn(move || {
                        let _ = reg.invoke(ctx);
                    });
                }));
            }
            actions = actions
                .child(
                    div()
                        .w(px(1.0))
                        .h(px(16.0))
                        .bg(chrome_divider(cx))
                        .flex_shrink_0(),
                )
                .child(ext_row);
        }

        actions = actions.child(
            Button::new("stats-page-refresh")
                .outline()
                .xsmall()
                .icon(Icon::new(IconName::RefreshCw))
                .tooltip("Refresh stats")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.reload(cx);
                })),
        );
    }

    actions = actions.child(overview_btn).child(settings_btn);

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .pb_2()
        .border_b_1()
        .border_color(chrome_divider(cx))
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(Icon::new(IconName::ChartPie))
                .child(
                    div()
                        .text_lg()
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .text_color(fg)
                        .child("Statistics"),
                )
                .child(Tag::secondary().small().child(view.active_profile.clone())),
        )
        .child(actions)
        .into_any_element()
}
