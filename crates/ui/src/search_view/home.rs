use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement,
    StatefulInteractiveElement as _, Styled,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        v_flex,
    },
    div, px, rgba,
};

use crate::anki_cache::{SharedAnkiTermCache, active_anki_cache_scope};
use crate::drafts::{PendingNotesDb, format_relative_time};
use crate::history::{RecentLookupItem, SharedRecentLookups};
use crate::shell::chrome_divider;
use crate::stats::{HeatmapMetric, HomeStatsSummary, LookupSource, SharedStats};
use crate::ui_config::SharedUiSettings;

use super::{SearchView, SearchViewEvent};

fn truncate_display(raw: &str, max_chars: usize) -> String {
    let mut chars = raw.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}…", collected.trim_end())
    } else {
        collected
    }
}

fn render_clipboard_banner(view: &SearchView, cx: &mut Context<SearchView>) -> Option<AnyElement> {
    let (clip_text, detected_at) = view.clipboard_preview.clone()?;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;

    let display = truncate_display(&clip_text, 64);
    let char_count = clip_text.chars().count();
    let rel = format_relative_time(detected_at);
    let meta = format!("· {char_count} chars (detected {rel})");
    let text_for_click = clip_text;

    Some(
        h_flex()
            .w_full()
            .px_3p5()
            .py_2p5()
            .items_center()
            .justify_between()
            .gap_3()
            .border_1()
            .border_color(border)
            .bg(secondary)
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .items_center()
                    .gap_2()
                    .child(Icon::new(IconName::Copy).small().text_color(muted))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(fg)
                            .truncate()
                            .child(format!("Clipboard: \"{display}\"")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .flex_shrink_0()
                            .child(meta),
                    ),
            )
            .child(
                Button::new("home-clip-inspect")
                    .outline()
                    .xsmall()
                    .label("Inspect (Enter)")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pending_lookup_source = LookupSource::Clipboard;
                        this.search_immediately(text_for_click.clone(), window, cx);
                    })),
            )
            .into_any_element(),
    )
}

fn render_recent_card(
    idx: usize,
    item: &RecentLookupItem,
    in_anki: bool,
    in_drafts: bool,
    cx: &mut Context<SearchView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let hover_bg = cx.theme().muted;
    let success = cx.theme().success;
    let query = item.query.clone();

    let badge: Option<AnyElement> = if in_anki {
        Some(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .px_2()
                .py_0p5()
                .bg(rgba(0x143326ff))
                .border_1()
                .border_color(rgba(0x1f5c3dff))
                .child(div().size(px(6.0)).bg(success))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(rgba(0x86efacff))
                        .child("Anki"),
                )
                .into_any_element(),
        )
    } else if in_drafts {
        Some(
            div()
                .flex_shrink_0()
                .px_2()
                .py_0p5()
                .bg(hover_bg)
                .border_1()
                .border_color(border)
                .text_xs()
                .text_color(muted)
                .child("Draft")
                .into_any_element(),
        )
    } else {
        None
    };

    let mut top_left = h_flex()
        .flex_1()
        .items_baseline()
        .gap_1p5()
        .min_w(px(0.0))
        .child(
            div()
                .min_w(px(0.0))
                .text_sm()
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(fg)
                .truncate()
                .child(item.term.clone()),
        );
    let reading_trimmed = item.reading.trim();
    if !reading_trimmed.is_empty() && reading_trimmed != item.term.trim() {
        top_left = top_left.child(
            div()
                .text_xs()
                .text_color(muted)
                .flex_shrink_0()
                .child(format!("· {reading_trimmed}")),
        );
    }

    let mut top_row = h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .child(top_left);
    if let Some(b) = badge {
        top_row = top_row.child(b);
    }

    let mut card = v_flex()
        .id(("recent-lookup-card", idx))
        .w_full()
        .min_w(px(0.0))
        .overflow_hidden()
        .px_3()
        .py_2()
        .gap_1()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.search_immediately(query.clone(), window, cx);
        }))
        .child(top_row);

    if !item.gloss.is_empty() {
        card = card.child(
            div()
                .w_full()
                .min_w(px(0.0))
                .text_xs()
                .text_color(muted)
                .truncate()
                .child(item.gloss.clone()),
        );
    }

    card.into_any_element()
}

fn render_kpi_card(
    id: &'static str,
    label: &'static str,
    value: String,
    subtitle: Option<String>,
    border_tint: gpui_kit::Rgba,
    bg_tint: gpui_kit::Rgba,
    value_color: gpui_kit::Rgba,
    muted: gpui_kit::Hsla,
    clickable: bool,
    cx: &mut Context<SearchView>,
) -> AnyElement {
    let mut card = v_flex()
        .id(id)
        .flex_1()
        .min_w(px(0.0))
        .px_3()
        .py_2p5()
        .gap_0p5()
        .border_1()
        .border_color(border_tint)
        .bg(bg_tint)
        .child(div().text_xs().text_color(muted).truncate().child(label))
        .child(
            div()
                .text_xl()
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(value_color)
                .child(value),
        );
    if let Some(sub) = subtitle {
        card = card.child(div().text_size(px(10.0)).text_color(muted).truncate().child(sub));
    }
    if clickable {
        card = card.cursor_pointer().on_click(cx.listener(|_, _, _, cx| {
            cx.emit(SearchViewEvent::OpenStats);
        }));
    }
    card.into_any_element()
}

fn render_weekly_chart(
    summary: &HomeStatsSummary,
    border: gpui_kit::Hsla,
    secondary: gpui_kit::Hsla,
    fg: gpui_kit::Hsla,
    muted: gpui_kit::Hsla,
) -> AnyElement {
    let max_val = summary
        .weekly_days
        .iter()
        .map(|d| d.lookups.max(d.mined))
        .max()
        .unwrap_or(1)
        .max(1) as f32;
    const MAX_BAR_H: f32 = 88.0;

    let mut cols = h_flex()
        .w_full()
        .items_end()
        .justify_between()
        .gap_2p5()
        .pt_2();
    for (idx, day) in summary.weekly_days.iter().enumerate() {
        let lookup_h = if day.lookups == 0 {
            3.0
        } else {
            ((day.lookups as f32 / max_val) * MAX_BAR_H).max(6.0)
        };
        let mined_h = if day.mined == 0 {
            3.0
        } else {
            ((day.mined as f32 / max_val) * MAX_BAR_H).max(6.0)
        };
        let tip = format!(
            "{} · {} — {} lookups ({} unique) · {} mined",
            day.short_label, day.date_iso, day.lookups, day.unique_lookups, day.mined
        );
        cols = cols.child(
            v_flex()
                .id(("home-week-col", idx))
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1()
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(muted)
                        .child(day.lookups.to_string()),
                )
                .child(
                    h_flex()
                        .w_full()
                        .h(px(MAX_BAR_H))
                        .items_end()
                        .justify_center()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex_1()
                                .max_w(px(16.0))
                                .h(px(lookup_h))
                                .bg(rgba(0x1f3a4bff))
                                .border_1()
                                .border_color(rgba(0x3b82f6aa)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .max_w(px(12.0))
                                .h(px(mined_h))
                                .bg(rgba(0x78350fff))
                                .border_1()
                                .border_color(rgba(0xf59e0baa)),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(day.short_label.clone()),
                ),
        );
    }

    let legend = h_flex()
        .items_center()
        .gap_3()
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .child(div().size(px(7.0)).bg(rgba(0x3b82f6cc)))
                .child(div().text_size(px(10.0)).text_color(muted).child("Lookups")),
        )
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .child(div().size(px(7.0)).bg(rgba(0xf59e0bcc)))
                .child(div().text_size(px(10.0)).text_color(muted).child("Mined")),
        );

    v_flex()
        .w_full()
        .p_3p5()
        .gap_2()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child("Last 7 Days"),
                )
                .child(legend),
        )
        .child(cols)
        .into_any_element()
}

pub(crate) fn heatmap_color(level: u8, metric: HeatmapMetric) -> gpui_kit::Rgba {
    match metric {
        HeatmapMetric::Activity => match level {
            0 => rgba(0x1b1f23ff),
            1 => rgba(0x0e4429ff),
            2 => rgba(0x006d32ff),
            3 => rgba(0x26a641ff),
            _ => rgba(0x39d353ff),
        },
        HeatmapMetric::Mined => match level {
            0 => rgba(0x1b1f23ff),
            1 => rgba(0x4a2c0aff),
            2 => rgba(0x78350fff),
            3 => rgba(0xd97706ff),
            _ => rgba(0xfbbf24ff),
        },
    }
}

fn render_heatmap_card(
    summary: &HomeStatsSummary,
    metric: HeatmapMetric,
    allow_day_click: bool,
    border: gpui_kit::Hsla,
    secondary: gpui_kit::Hsla,
    fg: gpui_kit::Hsla,
    muted: gpui_kit::Hsla,
    cx: &mut Context<SearchView>,
) -> AnyElement {
    let day_labels = ["Mon", "", "Wed", "", "Fri", "", ""];
    let mut label_col = v_flex().gap(px(3.0)).pr_1p5();
    for label in day_labels {
        label_col = label_col.child(
            div()
                .h(px(10.0))
                .flex()
                .items_center()
                .text_size(px(9.0))
                .text_color(muted)
                .child(label),
        );
    }

    let mut weeks_row = h_flex().gap(px(3.0)).items_start();
    for (w_idx, week) in summary.heatmap_weeks.iter().enumerate() {
        let mut col = v_flex().gap(px(3.0));
        for (d_idx, cell_opt) in week.iter().enumerate() {
            let Some(cell) = cell_opt else {
                col = col.child(div().w(px(10.0)).h(px(10.0)));
                continue;
            };
            let level = match metric {
                HeatmapMetric::Activity => cell.activity_level,
                HeatmapMetric::Mined => cell.mined_level,
            };
            let tip = format!(
                "{} · {} lookups · {} mined",
                cell.date_iso, cell.lookups, cell.mined
            );
            let mut sq = div()
                .id(("home-hm", w_idx * 7 + d_idx))
                .w(px(10.0))
                .h(px(10.0))
                .bg(heatmap_color(level, metric))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                });
            if allow_day_click {
                let date_iso = cell.date_iso.clone();
                sq = sq.cursor_pointer().on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(SearchViewEvent::OpenStatsDay(date_iso.clone()));
                }));
            }
            col = col.child(sq);
        }
        weeks_row = weeks_row.child(col);
    }

    let mut legend = h_flex()
        .w_full()
        .items_center()
        .justify_end()
        .gap(px(3.0))
        .pt_1()
        .child(
            div()
                .text_size(px(10.0))
                .text_color(muted)
                .pr_1()
                .child("Less"),
        );
    for level in 0..=4u8 {
        legend = legend.child(div().w(px(9.0)).h(px(9.0)).bg(heatmap_color(level, metric)));
    }
    legend = legend.child(
        div()
            .text_size(px(10.0))
            .text_color(muted)
            .pl_1()
            .child("More"),
    );

    let act_btn = {
        let mut b = Button::new("home-hm-activity").xsmall().label("Activity");
        b = if metric == HeatmapMetric::Activity {
            b.primary()
        } else {
            b.ghost()
        };
        b.on_click(cx.listener(|this, _, _, cx| {
            this.heatmap_metric = HeatmapMetric::Activity;
            cx.notify();
        }))
    };
    let mined_btn = {
        let mut b = Button::new("home-hm-mined").xsmall().label("Mined");
        b = if metric == HeatmapMetric::Mined {
            b.primary()
        } else {
            b.ghost()
        };
        b.on_click(cx.listener(|this, _, _, cx| {
            this.heatmap_metric = HeatmapMetric::Mined;
            cx.notify();
        }))
    };

    v_flex()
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
                .gap_2()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(fg)
                                .child("Activity Heatmap"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(format!("{} weeks", summary.heatmap_weeks.len())),
                        ),
                )
                .child(h_flex().items_center().gap_1().child(act_btn).child(mined_btn)),
        )
        .child(
            div()
                .id("heatmap-scroll")
                .w_full()
                .overflow_x_scroll()
                .child(h_flex().items_start().child(label_col).child(weeks_row)),
        )
        .child(legend)
        .into_any_element()
}

/// Renders the empty Search home dashboard: Recent Lookups on the left, and (when enabled in
/// Statistics Settings) real `stats.db` summary KPIs, 7-day bar chart, and interactive heatmap.
pub fn render_home_dashboard(view: &SearchView, cx: &mut Context<SearchView>) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let divider = chrome_divider(cx);
    let secondary = cx.theme().secondary;
    let active_profile = view.active_profile.clone();

    let stats_cfg = view
        .ui_settings
        .as_ref()
        .or_else(|| cx.try_global::<SharedUiSettings>())
        .map(SharedUiSettings::stats)
        .unwrap_or_default();
    let show_stats_col = stats_cfg.enabled && stats_cfg.show_home_stats;

    let recent_items = cx
        .try_global::<SharedRecentLookups>()
        .map(|h| h.list_for_profile(&active_profile))
        .unwrap_or_default();
    let anki_terms = cx.try_global::<SharedAnkiTermCache>().and_then(|cache| {
        let scope = active_anki_cache_scope(&view.ycd)?;
        Some(cache.terms_for_scope(&scope))
    });
    let drafted_terms = view
        .drafts_db
        .as_ref()
        .or_else(|| cx.try_global::<PendingNotesDb>())
        .map(|db| db.drafted_terms_for_profile(&active_profile));

    // Left column: Recent Lookups (profile-scoped)
    let clear_profile = active_profile.clone();
    let mut left_header = h_flex()
        .w_full()
        .pb_2p5()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(fg)
                .child("Recent Lookups"),
        );

    if !recent_items.is_empty() {
        left_header = left_header.child(
            h_flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(format!("{} items ·", recent_items.len())),
                )
                .child(
                    Button::new("recent-clear-btn")
                        .ghost()
                        .xsmall()
                        .label("Clear (⌘H)")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if let Some(h) = cx.try_global::<SharedRecentLookups>() {
                                h.clear_profile(&clear_profile);
                            }
                            cx.notify();
                        })),
                ),
        );
    }

    let mut recent_list = v_flex()
        .id("recent-lookups-scroll")
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .gap_2()
        .pr_1()
        .pb_4();

    if recent_items.is_empty() {
        recent_list = recent_list.child(
            div()
                .w_full()
                .p_4()
                .border_1()
                .border_color(border)
                .bg(secondary)
                .text_xs()
                .text_color(muted)
                .child(format!(
                    "No recent lookups in {active_profile} yet. Search a word or click words in a sentence above."
                )),
        );
    } else {
        let mut grid = div().grid().grid_cols(2).w_full().gap_2();
        for (idx, item) in recent_items.iter().enumerate() {
            let key = item.term.trim().to_lowercase();
            let in_anki = anki_terms.as_ref().is_some_and(|set| set.contains(&key));
            let in_drafts = drafted_terms.as_ref().is_some_and(|set| set.contains(&key));
            grid = grid.child(render_recent_card(idx, item, in_anki, in_drafts, cx));
        }
        recent_list = recent_list.child(grid);
    }

    let mut left_col = v_flex()
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .pt_3()
        .child(left_header)
        .child(recent_list);
    if show_stats_col {
        left_col = left_col.pr_4().border_r_1().border_color(divider);
    }

    let mut container = v_flex().w_full().flex_1().min_h(px(0.0));
    if let Some(clip) = render_clipboard_banner(view, cx) {
        container = container.child(div().pb_2p5().child(clip));
    }
    container = container.child(
        div()
            .w_full()
            .pb_2p5()
            .border_b_1()
            .border_color(divider)
            .text_xs()
            .text_color(muted)
            .child("Type a word to search, paste a sentence and click any chip, or hover to inspect definitions."),
    );

    if !show_stats_col {
        return container
            .child(left_col)
            .into_any_element();
    }

    // Read lock-free Home summary snapshot (refreshed via `SearchView::ensure_home_stats_fresh`).
    let cached_summary = cx
        .try_global::<SharedStats>()
        .and_then(|s| s.cached_home_summary(&active_profile));

    let summary = cached_summary.as_deref().cloned().unwrap_or_else(|| HomeStatsSummary {
        profile: active_profile.clone(),
        lookups_today: 0,
        unique_lookups_today: 0,
        mined_today: 0,
        streak_days: 0,
        unmined_repeat_count: 0,
        weekly_days: Vec::new(),
        heatmap_weeks: Vec::new(),
    });

    let fourth_kpi = if stats_cfg.show_unmined_repeats {
        render_kpi_card(
            "home-kpi-repeats",
            "Unmined Repeats",
            summary.unmined_repeat_count.to_string(),
            Some("3+× · click to view".to_string()),
            rgba(0x22c55e88),
            rgba(0x14532d33),
            rgba(0x86efacff),
            muted,
            true,
            cx,
        )
    } else {
        render_kpi_card(
            "home-kpi-unique",
            "Unique Today",
            summary.unique_lookups_today.to_string(),
            Some("distinct terms".to_string()),
            rgba(0x22c55e88),
            rgba(0x14532d33),
            rgba(0x86efacff),
            muted,
            true,
            cx,
        )
    };

    let mut right_col = v_flex()
        .id("stats-analytics-scroll")
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .pl_4()
        .pt_3()
        .pb_4()
        .gap_3()
        .overflow_y_scroll()
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child("Stats & Activity"),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(
                            Button::new("stats-refresh-btn")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::RefreshCw))
                                .tooltip("Refresh stats")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sync_drafts_and_recheck(cx);
                                    this.trigger_home_stats_refresh(cx);
                                })),
                        )
                        .child(
                            Button::new("stats-open-full")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::ArrowRight))
                                .label("Full Stats")
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(SearchViewEvent::OpenStats);
                                })),
                        ),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .gap_2p5()
                .child(render_kpi_card(
                    "home-kpi-lookups",
                    "Lookups Today",
                    summary.lookups_today.to_string(),
                    Some(format!("{} unique", summary.unique_lookups_today)),
                    rgba(0x3b82f688),
                    rgba(0x1e3a5f33),
                    rgba(0x93c5fdff),
                    muted,
                    false,
                    cx,
                ))
                .child(render_kpi_card(
                    "home-kpi-mined",
                    "Mined Today",
                    summary.mined_today.to_string(),
                    Some("persisted".to_string()),
                    rgba(0xf59e0b88),
                    rgba(0x78350f33),
                    rgba(0xfcd34dff),
                    muted,
                    false,
                    cx,
                ))
                .child(render_kpi_card(
                    "home-kpi-streak",
                    "Streak",
                    format!("{} days", summary.streak_days),
                    Some(active_profile.clone()),
                    rgba(0xef444488),
                    rgba(0x7f1d1d33),
                    rgba(0xfca5a5ff),
                    muted,
                    false,
                    cx,
                ))
                .child(fourth_kpi),
        );

    if stats_cfg.show_trend_chart && !summary.weekly_days.is_empty() {
        right_col = right_col.child(render_weekly_chart(&summary, border, secondary, fg, muted));
    }
    if stats_cfg.show_heatmap && !summary.heatmap_weeks.is_empty() {
        right_col = right_col.child(render_heatmap_card(
            &summary,
            view.heatmap_metric,
            stats_cfg.show_day_inspector,
            border,
            secondary,
            fg,
            muted,
            cx,
        ));
    }

    container
        .child(
            h_flex()
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .items_stretch()
                .child(left_col)
                .child(right_col),
        )
        .into_any_element()
}
