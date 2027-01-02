use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement,
    StatefulInteractiveElement as _, Styled,
    assets::IconName,
    base::Disableable as _,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        switch::Switch,
        v_flex,
    },
    div, px,
};

use crate::stats::SharedStats;
use crate::ui_config::StatsSettings;

use super::{StatsView, StatsViewEvent};

fn toggle_row(
    id: &'static str,
    title: &'static str,
    description: &'static str,
    checked: bool,
    on_toggle: impl Fn(&mut StatsSettings, bool) + 'static,
    cx: &mut Context<StatsView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_3()
        .py_2()
        .border_b_1()
        .border_color(border)
        .child(
            v_flex()
                .flex_1()
                .min_w(px(0.0))
                .gap_0p5()
                .child(div().text_sm().text_color(fg).child(title))
                .child(div().text_xs().text_color(muted).child(description)),
        )
        .child(
            Switch::new(id)
                .checked(checked)
                .small()
                .accessibility_label(title)
                .on_click(cx.listener(move |this, next: &bool, _, cx| {
                    this.ui_settings.update_stats(|s| on_toggle(s, *next));
                    cx.emit(StatsViewEvent::SettingsChanged);
                    cx.notify();
                })),
        )
        .into_any_element()
}

pub fn render_settings_tab(view: &StatsView, cx: &mut Context<StatsView>) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let cfg = view.ui_settings.stats();

    let stats_path = cx
        .try_global::<SharedStats>()
        .and_then(|s| s.path().map(|p| p.display().to_string()))
        .unwrap_or_else(|| "(in-memory)".to_string());

    let master_card = v_flex()
        .w_full()
        .p_3p5()
        .gap_2p5()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(fg)
                                .child("Master Control"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child("Turn statistics on/off globally or flip every toggle at once."),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new("stats-disable-all")
                                .danger()
                                .small()
                                .icon(Icon::new(IconName::EyeOff))
                                .label("Turn Everything Off")
                                .disabled(cfg.is_all_disabled())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.ui_settings.update_stats(|s| s.disable_all());
                                    cx.emit(StatsViewEvent::SettingsChanged);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("stats-enable-all")
                                .outline()
                                .small()
                                .icon(Icon::new(IconName::Eye))
                                .label("Enable All")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.ui_settings.update_stats(|s| s.enable_all());
                                    cx.emit(StatsViewEvent::SettingsChanged);
                                    cx.notify();
                                })),
                        ),
                ),
        )
        .child(toggle_row(
            "stats-toggle-master",
            "Enable Statistics",
            "Master switch for all collection, background flushing, and dashboard panels.",
            cfg.enabled,
            |s, v| s.enabled = v,
            cx,
        ));

    let collection_card = v_flex()
        .w_full()
        .p_3p5()
        .gap_1()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            div()
                .pb_1()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(fg)
                .child("Data Collection"),
        )
        .child(toggle_row(
            "stats-toggle-lookups",
            "Track Lookups",
            "Record single-word settled searches, clicked sentence chips, and 400ms hover/popup dwells.",
            cfg.track_lookups,
            |s, v| s.track_lookups = v,
            cx,
        ))
        .child(toggle_row(
            "stats-toggle-mining",
            "Track Mining Events",
            "Persist direct Anki adds, saved drafts, pushes, overwrites, and deletes across restarts.",
            cfg.track_mining,
            |s, v| s.track_mining = v,
            cx,
        ))
        .child(toggle_row(
            "stats-toggle-anki-knowledge",
            "Sync Anki Knowledge Map",
            "Fetch card maturity states only on startup and manual Refresh (zero lookup-time AnkiConnect calls).",
            cfg.sync_anki_knowledge,
            |s, v| s.sync_anki_knowledge = v,
            cx,
        ))
        .child(toggle_row(
            "stats-toggle-custom",
            "Accept Extension Stat Events",
            "Allow extensions (e.g. mpv, ycdrs-statplus) to log events into custom_events over IPC.",
            cfg.track_custom_events,
            |s, v| s.track_custom_events = v,
            cx,
        ));

    let display_card = v_flex()
        .w_full()
        .p_3p5()
        .gap_1()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            div()
                .pb_1()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(fg)
                .child("Dashboard & Page Sections"),
        )
        .child(toggle_row(
            "stats-toggle-home",
            "Home Dashboard Stats Panel",
            "Show the compact right-hand stats summary column on the Search Home screen.",
            cfg.show_home_stats,
            |s, v| s.show_home_stats = v,
            cx,
        ))
        .child(toggle_row(
            "stats-toggle-heatmap",
            "Activity Heatmap",
            "Show the 26-week Home heatmap and 52-week Statistics heatmap.",
            cfg.show_heatmap,
            |s, v| s.show_heatmap = v,
            cx,
        ))
        .child(toggle_row(
            "stats-toggle-day-inspector",
            "Day Inspector (Heatmap Click)",
            "Allow clicking any heatmap day to inspect the words looked up and mined that day.",
            cfg.show_day_inspector,
            |s, v| s.show_day_inspector = v,
            cx,
        ))
        .child(toggle_row(
            "stats-toggle-trend",
            "Daily Trend Chart",
            "Show daily lookup and mining bar charts on Home and Statistics pages.",
            cfg.show_trend_chart,
            |s, v| s.show_trend_chart = v,
            cx,
        ))
        .child(toggle_row(
            "stats-toggle-repeats",
            "Unmined Repeats (3+×)",
            "Show words looked up 3+ times that aren't in Anki or drafts yet.",
            cfg.show_unmined_repeats,
            |s, v| s.show_unmined_repeats = v,
            cx,
        ))
        .child(toggle_row(
            "stats-toggle-mature",
            "Mature Card Lookups",
            "Show words cached as Mature in Anki that you still looked up.",
            cfg.show_mature_lookups,
            |s, v| s.show_mature_lookups = v,
            cx,
        ))
        .child(toggle_row(
            "stats-toggle-freq",
            "Frequency Bands",
            "Show lookup and mining counts grouped by dictionary frequency rank.",
            cfg.show_frequency_bands,
            |s, v| s.show_frequency_bands = v,
            cx,
        ))
        .child(toggle_row(
            "stats-toggle-sources",
            "Lookup Sources",
            "Show the breakdown across Search, Hover, Popup, Clipboard, and Extensions.",
            cfg.show_source_breakdown,
            |s, v| s.show_source_breakdown = v,
            cx,
        ))
        .child(toggle_row(
            "stats-toggle-extensions",
            "Extension Statistics",
            "Show foldable per-extension statistics groups (e.g. mpv episodes, difficulty curve, sparkbar).",
            cfg.show_extension_stats,
            |s, v| s.show_extension_stats = v,
            cx,
        ));

    let reset_label = if view.confirm_reset {
        format!("Confirm Reset '{}'", view.active_profile)
    } else {
        format!("Reset Stats for '{}'", view.active_profile)
    };
    let data_card = v_flex()
        .w_full()
        .p_3p5()
        .gap_2p5()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(fg)
                .child("Data Management"),
        )
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .child(format!("Database (WAL read-only compatible for extensions): {stats_path}")),
        )
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new("stats-sync-anki-now")
                        .outline()
                        .small()
                        .icon(Icon::new(IconName::RefreshCw))
                        .label(if view.syncing_anki {
                            "Syncing…"
                        } else {
                            "Sync Anki Knowledge Now"
                        })
                        .disabled(view.syncing_anki || !cfg.is_anki_knowledge_active())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.sync_anki_knowledge(window, cx);
                        })),
                )
                .child(
                    Button::new("stats-reset-profile")
                        .danger()
                        .small()
                        .icon(Icon::new(IconName::Trash))
                        .label(reset_label)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.reset_active_profile(window, cx);
                        })),
                ),
        );

    v_flex()
        .id("stats-settings-scroll")
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .gap_3()
        .pb_4()
        .child(master_card)
        .child(collection_card)
        .child(display_card)
        .child(data_card)
        .into_any_element()
}
