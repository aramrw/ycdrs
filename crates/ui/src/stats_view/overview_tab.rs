use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement,
    StatefulInteractiveElement as _, Styled,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        tag::Tag,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, rgba,
};

use crate::drafts::format_relative_time;
use crate::search_view::heatmap_color;
use crate::stats::{
    DayBucket, DayInspectorSnapshot, FullStatsSnapshot, HeatmapMetric, LookupSource,
};

use super::extensions_section::render_extensions_section;
use super::{StatsSubTab, StatsView, StatsViewEvent};

fn kpi_box(
    label: &'static str,
    value: String,
    subtitle: Option<String>,
    border_tint: gpui_kit::Rgba,
    bg_tint: gpui_kit::Rgba,
    value_color: gpui_kit::Rgba,
    muted: gpui_kit::Hsla,
) -> AnyElement {
    let mut card = v_flex()
        .flex_1()
        .min_w(px(0.0))
        .px_3p5()
        .py_3()
        .gap_0p5()
        .border_1()
        .border_color(border_tint)
        .bg(bg_tint)
        .child(div().text_xs().text_color(muted).child(label))
        .child(
            div()
                .text_xl()
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(value_color)
                .child(value),
        );
    if let Some(sub) = subtitle {
        card = card.child(div().text_size(px(10.0)).text_color(muted).child(sub));
    }
    card.into_any_element()
}

fn render_full_heatmap(
    snap: &FullStatsSnapshot,
    metric: HeatmapMetric,
    selected_day: Option<&str>,
    allow_click: bool,
    cx: &mut Context<StatsView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let accent = cx.theme().primary;

    let day_labels = ["Mon", "", "Wed", "", "Fri", "", ""];
    let mut label_col = v_flex().gap(px(3.0)).pr_2();
    for label in day_labels {
        label_col = label_col.child(
            div()
                .h(px(12.0))
                .flex()
                .items_center()
                .text_size(px(9.0))
                .text_color(muted)
                .child(label),
        );
    }

    let mut weeks_row = h_flex().gap(px(3.0)).items_start();
    for (w_idx, week) in snap.heatmap_weeks.iter().enumerate() {
        let mut col = v_flex().gap(px(3.0));
        for (d_idx, cell_opt) in week.iter().enumerate() {
            let Some(cell) = cell_opt else {
                col = col.child(div().w(px(12.0)).h(px(12.0)));
                continue;
            };
            let level = match metric {
                HeatmapMetric::Activity => cell.activity_level,
                HeatmapMetric::Mined => cell.mined_level,
            };
            let is_selected = selected_day == Some(cell.date_iso.as_str());
            let tip = format!(
                "{} · {} lookups · {} mined",
                cell.date_iso, cell.lookups, cell.mined
            );
            let mut sq = div()
                .id(("full-hm", w_idx * 7 + d_idx))
                .w(px(12.0))
                .h(px(12.0))
                .bg(heatmap_color(level, metric))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                });
            if is_selected {
                sq = sq.border_1().border_color(accent);
            }
            if allow_click {
                let date_iso = cell.date_iso.clone();
                sq = sq.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                    this.open_day(date_iso.clone(), cx);
                }));
            }
            col = col.child(sq);
        }
        weeks_row = weeks_row.child(col);
    }

    let act_btn = {
        let mut b = Button::new("full-hm-activity").xsmall().label("Activity");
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
        let mut b = Button::new("full-hm-mined").xsmall().label("Mined");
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

    let mut legend = h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .pt_1()
        .child(div().text_size(px(10.0)).text_color(muted).child(
            if allow_click {
                "Hover a square for counts · Click any day to inspect words."
            } else {
                "Hover a square for counts."
            },
        ));
    let mut swatches = h_flex()
        .items_center()
        .gap(px(3.0))
        .child(div().text_size(px(10.0)).text_color(muted).pr_1().child("Less"));
    for level in 0..=4u8 {
        swatches = swatches.child(div().w(px(10.0)).h(px(10.0)).bg(heatmap_color(level, metric)));
    }
    swatches = swatches.child(div().text_size(px(10.0)).text_color(muted).pl_1().child("More"));
    legend = legend.child(swatches);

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
                        .child(div().text_xs().text_color(muted).child("52 weeks")),
                )
                .child(h_flex().items_center().gap_1().child(act_btn).child(mined_btn)),
        )
        .child(
            div()
                .id("full-hm-scroll")
                .w_full()
                .overflow_x_scroll()
                .child(h_flex().items_start().child(label_col).child(weeks_row)),
        )
        .child(legend)
        .into_any_element()
}

fn render_day_inspector(
    date_iso: &str,
    inspector: Option<&DayInspectorSnapshot>,
    cx: &mut Context<StatsView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let hover_bg = cx.theme().muted;

    let mut panel = v_flex()
        .w_full()
        .p_3p5()
        .gap_2p5()
        .border_1()
        .border_color(cx.theme().primary)
        .bg(secondary)
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(IconName::Calendar).small().text_color(muted))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(fg)
                                .child(format!("Day Inspector · {date_iso}")),
                        ),
                )
                .child(
                    Button::new("day-inspector-close")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Close))
                        .tooltip("Close inspector")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_day_inspector(cx);
                        })),
                ),
        );

    let Some(data) = inspector else {
        return panel
            .child(div().text_xs().text_color(muted).child("Loading day events…"))
            .into_any_element();
    };

    let mut lookups_col = v_flex().flex_1().min_w(px(0.0)).gap_1().child(
        div()
            .text_xs()
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(muted)
            .child(format!("Looked Up ({})", data.lookups.len())),
    );
    if data.lookups.is_empty() {
        lookups_col = lookups_col.child(div().text_xs().text_color(muted).child("None recorded."));
    } else {
        for (i, item) in data.lookups.iter().take(40).enumerate() {
            let term_click = item.term.clone();
            let reading = (!item.reading.is_empty() && item.reading != item.term)
                .then(|| format!(" · {}", item.reading));
            lookups_col = lookups_col.child(
                h_flex()
                    .id(("di-lookup", i))
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .border_1()
                    .border_color(border)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(StatsViewEvent::OpenSearch(term_click.clone()));
                    }))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(px(0.0))
                            .items_baseline()
                            .gap_1()
                            .child(div().text_xs().font_weight(gpui_kit::FontWeight::SEMIBOLD).text_color(fg).truncate().child(item.term.clone()))
                            .when_some(reading, |el, r| {
                                el.child(div().text_size(px(10.0)).text_color(muted).truncate().child(r))
                            }),
                    )
                    .child(div().text_size(px(10.0)).text_color(muted).flex_shrink_0().child(item.source.clone())),
            );
        }
    }

    let mut mined_col = v_flex().flex_1().min_w(px(0.0)).gap_1().child(
        div()
            .text_xs()
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(muted)
            .child(format!("Mined ({})", data.mined.len())),
    );
    if data.mined.is_empty() {
        mined_col = mined_col.child(div().text_xs().text_color(muted).child("None recorded."));
    } else {
        for (i, item) in data.mined.iter().take(40).enumerate() {
            let term_click = item.term.clone();
            let reading = (!item.reading.is_empty() && item.reading != item.term)
                .then(|| format!(" · {}", item.reading));
            mined_col = mined_col.child(
                h_flex()
                    .id(("di-mined", i))
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .border_1()
                    .border_color(rgba(0x78350faa))
                    .bg(rgba(0x78350f22))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(StatsViewEvent::OpenSearch(term_click.clone()));
                    }))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(px(0.0))
                            .items_baseline()
                            .gap_1()
                            .child(div().text_xs().font_weight(gpui_kit::FontWeight::SEMIBOLD).text_color(fg).truncate().child(item.term.clone()))
                            .when_some(reading, |el, r| {
                                el.child(div().text_size(px(10.0)).text_color(muted).truncate().child(r))
                            }),
                    )
                    .child(div().text_size(px(10.0)).text_color(muted).flex_shrink_0().child(item.source.clone())),
            );
        }
    }

    panel
        .child(h_flex().w_full().items_start().gap_3().child(lookups_col).child(mined_col))
        .into_any_element()
}

fn bucket_trend(days: &[DayBucket], max_bars: usize) -> Vec<DayBucket> {
    if days.len() <= max_bars || max_bars == 0 {
        return days.to_vec();
    }
    let chunk_size = days.len().div_ceil(max_bars);
    days.chunks(chunk_size)
        .map(|chunk| {
            let first = &chunk[0];
            let last = &chunk[chunk.len() - 1];
            DayBucket {
                date_iso: if chunk.len() == 1 {
                    first.date_iso.clone()
                } else {
                    format!("{} – {}", first.date_iso, last.date_iso)
                },
                short_label: first.short_label.clone(),
                lookups: chunk.iter().map(|d| d.lookups).sum(),
                unique_lookups: chunk.iter().map(|d| d.unique_lookups).sum(),
                mined: chunk.iter().map(|d| d.mined).sum(),
            }
        })
        .collect()
}

fn render_trend_chart(snap: &FullStatsSnapshot, cx: &Context<StatsView>) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    let bars = bucket_trend(&snap.daily_trend, 45);
    let max_val = bars
        .iter()
        .map(|b| b.lookups.max(b.mined))
        .max()
        .unwrap_or(1)
        .max(1) as f32;
    const MAX_H: f32 = 96.0;
    let label_step = (bars.len() / 8).max(1);

    let mut cols = h_flex().w_full().items_end().gap(px(3.0)).pt_2();
    for (idx, b) in bars.iter().enumerate() {
        let l_h = if b.lookups == 0 {
            2.0
        } else {
            ((b.lookups as f32 / max_val) * MAX_H).max(5.0)
        };
        let m_h = if b.mined == 0 {
            2.0
        } else {
            ((b.mined as f32 / max_val) * MAX_H).max(5.0)
        };
        let tip = format!("{} — {} lookups · {} mined", b.date_iso, b.lookups, b.mined);
        let show_lbl = idx % label_step == 0 || idx + 1 == bars.len();
        cols = cols.child(
            v_flex()
                .id(("trend-bar", idx))
                .flex_1()
                .min_w(px(4.0))
                .items_center()
                .gap_1()
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .child(
                    h_flex()
                        .w_full()
                        .h(px(MAX_H))
                        .items_end()
                        .justify_center()
                        .gap(px(1.0))
                        .child(div().flex_1().h(px(l_h)).bg(rgba(0x2563ebaa)))
                        .child(div().flex_1().h(px(m_h)).bg(rgba(0xf59e0baa))),
                )
                .child(
                    div()
                        .h(px(14.0))
                        .text_size(px(9.0))
                        .text_color(muted)
                        .child(if show_lbl { b.short_label.clone() } else { String::new() }),
                ),
        );
    }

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
                        .child(format!("Daily Trend ({})", snap.range.label())),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_3()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(div().size(px(7.0)).bg(rgba(0x2563ebcc)))
                                .child(div().text_size(px(10.0)).text_color(muted).child("Lookups")),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(div().size(px(7.0)).bg(rgba(0xf59e0bcc)))
                                .child(div().text_size(px(10.0)).text_color(muted).child("Mined")),
                        ),
                ),
        )
        .child(cols)
        .into_any_element()
}

fn render_unmined_repeats_card(
    snap: &FullStatsSnapshot,
    cx: &mut Context<StatsView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let hover_bg = cx.theme().muted;

    let mut list = v_flex().gap_1p5();
    if snap.unmined_repeats.is_empty() {
        list = list.child(
            div()
                .py_3()
                .text_xs()
                .text_color(muted)
                .child("No words looked up 3+ times without mining in this range."),
        );
    } else {
        for (idx, item) in snap.unmined_repeats.iter().take(25).enumerate() {
            let term_open = item.term.clone();
            let term_ignore = item.term.clone();
            let reading = (!item.reading.is_empty() && item.reading != item.term)
                .then(|| item.reading.clone());
            let rel = format_relative_time(item.last_seen_ts);

            list = list.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .border_1()
                    .border_color(border)
                    .child(
                        h_flex()
                            .id(("repeat-row", idx))
                            .flex_1()
                            .min_w(px(0.0))
                            .px_2p5()
                            .py_1p5()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(StatsViewEvent::OpenSearch(term_open.clone()));
                            }))
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .items_baseline()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_color(fg)
                                            .truncate()
                                            .child(item.term.clone()),
                                    )
                                    .when_some(reading, |el, r| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(muted)
                                                .truncate()
                                                .child(r),
                                        )
                                    }),
                            )
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap_1p5()
                                    .when_some(item.best_freq_rank, |el, r| {
                                        el.child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(muted)
                                                .child(format!("#{r}")),
                                        )
                                    })
                                    .child(div().text_size(px(10.0)).text_color(muted).child(rel))
                                    .child(
                                        Tag::secondary()
                                            .small()
                                            .child(format!("×{}", item.lookup_count)),
                                    ),
                            ),
                    )
                    .child(
                        Button::new(("repeat-ignore", idx))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Close))
                            .tooltip("Ignore this word")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ignore_repeat_term(term_ignore.clone(), cx);
                            })),
                    ),
            );
        }
    }

    v_flex()
        .flex_1()
        .min_w(px(0.0))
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
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child("Keep Looking Up (Unmined, 3+×)"),
                )
                .child(
                    Tag::secondary()
                        .small()
                        .child(snap.unmined_repeats.len().to_string()),
                ),
        )
        .child(list)
        .into_any_element()
}

fn render_mature_lookups_card(
    snap: &FullStatsSnapshot,
    sync_enabled: bool,
    cx: &mut Context<StatsView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let hover_bg = cx.theme().muted;

    let mut body = v_flex().gap_1p5();
    if !sync_enabled {
        body = body.child(
            div()
                .py_3()
                .text_xs()
                .text_color(muted)
                .child("Anki Knowledge Sync is disabled in Statistics → Settings."),
        );
    } else if snap.mature_lookups.is_empty() {
        body = body.child(
            div()
                .py_3()
                .text_xs()
                .text_color(muted)
                .child("No Mature Anki cards looked up in this range."),
        );
    } else {
        for (idx, item) in snap.mature_lookups.iter().take(25).enumerate() {
            let term_open = item.term.clone();
            let term_anki = item.term.clone();
            let reading = (!item.reading.is_empty() && item.reading != item.term)
                .then(|| item.reading.clone());

            body = body.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .border_1()
                    .border_color(border)
                    .child(
                        h_flex()
                            .id(("mature-row", idx))
                            .flex_1()
                            .min_w(px(0.0))
                            .px_2p5()
                            .py_1p5()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(StatsViewEvent::OpenSearch(term_open.clone()));
                            }))
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .items_baseline()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_color(fg)
                                            .truncate()
                                            .child(item.term.clone()),
                                    )
                                    .when_some(reading, |el, r| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(muted)
                                                .truncate()
                                                .child(r),
                                        )
                                    }),
                            )
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(rgba(0x86efacff))
                                            .child(format!("{}d", item.interval_days)),
                                    )
                                    .child(
                                        Tag::secondary()
                                            .small()
                                            .child(format!("×{}", item.lookup_count)),
                                    ),
                            ),
                    )
                    .child(
                        Button::new(("mature-anki", idx))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::ExternalLink))
                            .tooltip("Open in Anki Browser")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_in_anki_browser(term_anki.clone(), window, cx);
                            })),
                    ),
            );
        }
    }

    v_flex()
        .flex_1()
        .min_w(px(0.0))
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
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child("Mature Card Lookups"),
                )
                .child(
                    Tag::secondary()
                        .small()
                        .child(snap.mature_lookups.len().to_string()),
                ),
        )
        .child(body)
        .into_any_element()
}

fn render_frequency_bands_card(snap: &FullStatsSnapshot, cx: &Context<StatsView>) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let max_l = snap
        .freq_bands
        .iter()
        .map(|b| b.lookups)
        .max()
        .unwrap_or(1)
        .max(1) as f32;

    let mut rows = v_flex().gap_2();
    for band in &snap.freq_bands {
        let pct = (band.lookups as f32 / max_l * 100.0).clamp(0.0, 100.0);
        rows = rows.child(
            h_flex()
                .w_full()
                .items_center()
                .gap_2p5()
                .child(div().w(px(64.0)).text_xs().text_color(muted).child(band.label))
                .child(
                    div()
                        .flex_1()
                        .h(px(10.0))
                        .bg(rgba(0x1b1f23ff))
                        .child(
                            div()
                                .h_full()
                                .w(gpui_kit::relative(pct / 100.0))
                                .bg(rgba(0x3b82f6cc)),
                        ),
                )
                .child(
                    div()
                        .w(px(88.0))
                        .text_xs()
                        .text_color(fg)
                        .child(format!("{} · {} mined", band.lookups, band.mined)),
                ),
        );
    }

    v_flex()
        .flex_1()
        .min_w(px(0.0))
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
                .child("Frequency Bands"),
        )
        .child(rows)
        .into_any_element()
}

fn render_sources_card(snap: &FullStatsSnapshot, cx: &Context<StatsView>) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let total = snap.total_lookups.max(1) as f32;

    let mut rows = v_flex().gap_2();
    for entry in &snap.sources {
        let pct = (entry.lookups as f32 / total).clamp(0.0, 1.0);
        let color = match entry.source {
            LookupSource::Search => rgba(0x3b82f6cc),
            LookupSource::Hover => rgba(0x22c55ecc),
            LookupSource::Popup => rgba(0xf59e0bcc),
            LookupSource::Clipboard => rgba(0xa855f7cc),
            LookupSource::Extension => rgba(0x06b6d4cc),
        };
        rows = rows.child(
            h_flex()
                .w_full()
                .items_center()
                .gap_2p5()
                .child(
                    div()
                        .w(px(74.0))
                        .text_xs()
                        .text_color(muted)
                        .child(entry.source.label()),
                )
                .child(
                    div()
                        .flex_1()
                        .h(px(10.0))
                        .bg(rgba(0x1b1f23ff))
                        .child(div().h_full().w(gpui_kit::relative(pct)).bg(color)),
                )
                .child(
                    div()
                        .w(px(64.0))
                        .text_xs()
                        .text_color(fg)
                        .child(format!("{} ({:.0}%)", entry.lookups, pct * 100.0)),
                ),
        );
    }

    v_flex()
        .flex_1()
        .min_w(px(0.0))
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
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child("Lookup Sources"),
                )
                .when(snap.custom_event_count > 0, |el| {
                    el.child(
                        Tag::secondary()
                            .small()
                            .child(format!("{} ext events", snap.custom_event_count)),
                    )
                }),
        )
        .child(rows)
        .into_any_element()
}

pub fn render_overview_tab(view: &StatsView, cx: &mut Context<StatsView>) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let cfg = view.ui_settings.stats();

    if !cfg.enabled {
        return v_flex()
            .w_full()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_3()
            .child(Icon::new(IconName::EyeOff).text_color(muted))
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .child("Statistics are currently turned off"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("Enable collection or individual dashboard sections in Statistics Settings."),
            )
            .child(
                Button::new("stats-open-settings-disabled")
                    .primary()
                    .small()
                    .icon(Icon::new(IconName::Settings))
                    .label("Open Statistics Settings")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tab = StatsSubTab::Settings;
                        cx.notify();
                    })),
            )
            .into_any_element();
    }

    let Some(snap) = view.snapshot.as_ref() else {
        return v_flex()
            .w_full()
            .p_4()
            .border_1()
            .border_color(border)
            .bg(secondary)
            .text_xs()
            .text_color(muted)
            .child(if view.loading {
                "Loading statistics…"
            } else {
                "No statistics available yet."
            })
            .into_any_element();
    };

    let mut content = v_flex()
        .id("stats-overview-scroll")
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .gap_3()
        .pb_4()
        .child(
            h_flex()
                .w_full()
                .gap_2p5()
                .child(kpi_box(
                    "Total Lookups",
                    snap.total_lookups.to_string(),
                    Some(format!("Range: {}", snap.range.label())),
                    rgba(0x3b82f688),
                    rgba(0x1e3a5f33),
                    rgba(0x93c5fdff),
                    muted,
                ))
                .child(kpi_box(
                    "Unique Words",
                    snap.unique_words.to_string(),
                    Some("distinct terms".to_string()),
                    rgba(0x22c55e88),
                    rgba(0x14532d33),
                    rgba(0x86efacff),
                    muted,
                ))
                .child(kpi_box(
                    "Total Mined",
                    snap.total_mined.to_string(),
                    Some("drafts + direct adds".to_string()),
                    rgba(0xf59e0b88),
                    rgba(0x78350f33),
                    rgba(0xfcd34dff),
                    muted,
                ))
                .child(kpi_box(
                    "Current Streak",
                    format!("{} days", snap.current_streak),
                    Some(format!("Best: {} days", snap.best_streak)),
                    rgba(0xef444488),
                    rgba(0x7f1d1d33),
                    rgba(0xfca5a5ff),
                    muted,
                )),
        );

    if cfg.show_heatmap {
        content = content.child(render_full_heatmap(
            snap,
            view.heatmap_metric,
            view.selected_day.as_deref(),
            cfg.show_day_inspector,
            cx,
        ));
    }

    if cfg.show_day_inspector {
        if let Some(day) = view.selected_day.as_deref() {
            content = content.child(render_day_inspector(day, view.day_inspector.as_ref(), cx));
        }
    }

    if cfg.show_trend_chart && !snap.daily_trend.is_empty() {
        content = content.child(render_trend_chart(snap, cx));
    }

    if cfg.show_unmined_repeats || cfg.show_mature_lookups {
        let mut row = h_flex().w_full().items_stretch().gap_3();
        if cfg.show_unmined_repeats {
            row = row.child(render_unmined_repeats_card(snap, cx));
        }
        if cfg.show_mature_lookups {
            row = row.child(render_mature_lookups_card(
                snap,
                cfg.sync_anki_knowledge,
                cx,
            ));
        }
        content = content.child(row);
    }

    if cfg.show_frequency_bands || cfg.show_source_breakdown {
        let mut row = h_flex().w_full().items_stretch().gap_3();
        if cfg.show_frequency_bands {
            row = row.child(render_frequency_bands_card(snap, cx));
        }
        if cfg.show_source_breakdown {
            row = row.child(render_sources_card(snap, cx));
        }
        content = content.child(row);
    }

    if cfg.show_extension_stats && !snap.extension_groups.is_empty() {
        content = content.child(render_extensions_section(view, snap, cx));
    }

    content.into_any_element()
}
