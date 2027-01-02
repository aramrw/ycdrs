use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement,
    StatefulInteractiveElement as _, Styled,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        tag::Tag,
        v_flex,
    },
    div, px, rgba,
};

use crate::extensions_view::SharedExtensionsManager;
use crate::stats::{DifficultyBand, ExtensionStatsGroup, ExtensionSubjectStats, FullStatsSnapshot};

use super::StatsView;

pub(crate) fn format_watch_duration(secs: u64) -> String {
    if secs == 0 {
        return "0m".to_string();
    }
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        let hrs = secs as f64 / 3600.0;
        format!("{hrs:.1}h")
    }
}

fn is_extension_installed(ext_id: &str, cx: &App) -> bool {
    let Some(mgr) = cx.try_global::<SharedExtensionsManager>() else {
        return true;
    };
    let needle = ext_id.trim();
    if needle.is_empty() {
        return false;
    }
    let prefixed = format!("ycdrs-{needle}");
    let guard = mgr.lock();
    guard.manifests.iter().any(|(path, manifest)| {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        stem.eq_ignore_ascii_case(needle)
            || stem.eq_ignore_ascii_case(&prefixed)
            || manifest.name.eq_ignore_ascii_case(needle)
    })
}

fn difficulty_colors(band: DifficultyBand) -> (gpui_kit::Rgba, gpui_kit::Rgba) {
    match band {
        DifficultyBand::Cruising => (rgba(0x14532d66), rgba(0x86efacff)),
        DifficultyBand::SweetSpot => (rgba(0x1e3a5f66), rgba(0x93c5fdff)),
        DifficultyBand::Intensive => (rgba(0x7c2d1266), rgba(0xfdba74ff)),
        DifficultyBand::Unknown => (rgba(0x27272a66), rgba(0xa1a1aaff)),
    }
}

fn difficulty_bar_color(band: DifficultyBand) -> gpui_kit::Rgba {
    match band {
        DifficultyBand::Cruising => rgba(0x22c55ecc),
        DifficultyBand::SweetSpot => rgba(0x3b82f6cc),
        DifficultyBand::Intensive => rgba(0xf97316cc),
        DifficultyBand::Unknown => rgba(0x64748baa),
    }
}

fn render_sparkbar(
    id: (&'static str, usize),
    buckets: &[u16; 10],
    muted: gpui_kit::Hsla,
) -> AnyElement {
    let max_b = buckets.iter().copied().max().unwrap_or(1).max(1) as f32;
    let total: u16 = buckets.iter().copied().sum();
    let peak_idx = buckets
        .iter()
        .enumerate()
        .max_by_key(|(_, v)| *v)
        .map(|(i, _)| i * 10)
        .unwrap_or(0);
    let tip = format!(
        "Scene lookup density (0% → 100%): {total} positioned · peak around {peak_idx}–{}%",
        peak_idx + 10
    );

    let mut bars = h_flex()
        .id(id)
        .w(px(50.0))
        .h(px(14.0))
        .items_end()
        .gap(px(1.0))
        .flex_shrink_0()
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        });

    for &count in buckets {
        let h = if count == 0 {
            2.0
        } else {
            ((count as f32 / max_b) * 14.0).max(3.0)
        };
        let color = if count == 0 {
            rgba(0x2d333bff)
        } else {
            let ratio = count as f32 / max_b;
            if ratio > 0.66 {
                rgba(0xf97316dd)
            } else if ratio > 0.33 {
                rgba(0xf59e0bcc)
            } else {
                rgba(0x3b82f6aa)
            }
        };
        bars = bars.child(div().w(px(4.0)).h(px(h)).bg(color));
    }

    let _ = muted;
    bars.into_any_element()
}

fn render_difficulty_curve(
    group_idx: usize,
    items: &[ExtensionSubjectStats],
    border: gpui_kit::Hsla,
    fg: gpui_kit::Hsla,
    muted: gpui_kit::Hsla,
) -> Option<AnyElement> {
    let rated: Vec<&ExtensionSubjectStats> = items
        .iter()
        .filter(|s| s.lookups_per_10min.is_some())
        .collect();
    if rated.len() < 2 {
        return None;
    }

    let max_rate = rated
        .iter()
        .filter_map(|s| s.lookups_per_10min)
        .fold(1.0f32, f32::max)
        .max(1.0);
    const MAX_H: f32 = 64.0;

    let mut cols = h_flex().w_full().items_end().gap(px(3.0)).pt_1p5();
    for (i, item) in rated.iter().enumerate() {
        let rate = item.lookups_per_10min.unwrap_or(0.0);
        let h = ((rate / max_rate) * MAX_H).max(4.0);
        let yield_pct = if item.lookups > 0 {
            (item.mined as f32 / item.lookups as f32) * 100.0
        } else {
            0.0
        };
        let tip = format!(
            "{}\n{:.1} lookups/10m ({}) · {} lookups · {} mined ({:.0}%) · {}",
            item.subject,
            rate,
            item.difficulty.label(),
            item.lookups,
            item.mined,
            yield_pct,
            format_watch_duration(item.duration_sec),
        );
        cols = cols.child(
            v_flex()
                .id(("ext-curve-bar", group_idx * 100 + i))
                .flex_1()
                .min_w(px(6.0))
                .items_center()
                .gap_1()
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .child(
                    div()
                        .w_full()
                        .h(px(MAX_H))
                        .flex()
                        .items_end()
                        .child(
                            div()
                                .w_full()
                                .h(px(h))
                                .bg(difficulty_bar_color(item.difficulty)),
                        ),
                ),
        );
    }

    let legend = h_flex()
        .items_center()
        .gap_2p5()
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .child(div().size(px(6.0)).bg(rgba(0x22c55ecc)))
                .child(div().text_size(px(10.0)).text_color(muted).child("Cruising (<3)")),
        )
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .child(div().size(px(6.0)).bg(rgba(0x3b82f6cc)))
                .child(div().text_size(px(10.0)).text_color(muted).child("Sweet spot (3–12)")),
        )
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .child(div().size(px(6.0)).bg(rgba(0xf97316cc)))
                .child(div().text_size(px(10.0)).text_color(muted).child("Intensive (>12)")),
        );

    Some(
        v_flex()
            .w_full()
            .p_2p5()
            .gap_1p5()
            .border_1()
            .border_color(border)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(fg)
                            .child("Recent Difficulty Curve (lookups / 10 min)"),
                    )
                    .child(legend),
            )
            .child(cols)
            .into_any_element(),
    )
}

fn render_group_card(
    group_idx: usize,
    group: &ExtensionStatsGroup,
    collapsed: bool,
    installed: bool,
    confirming_delete: bool,
    cx: &mut Context<StatsView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let hover_bg = cx.theme().muted;

    let ext_id_toggle = group.extension_id.clone();
    let ext_id_delete = group.extension_id.clone();

    let mut summary_parts = vec![format!("{} items", group.subjects_by_lookups.len())];
    if group.total_duration_sec > 0 {
        summary_parts.push(format_watch_duration(group.total_duration_sec));
    }
    if group.total_lookups > 0 {
        summary_parts.push(format!("{} lookups", group.total_lookups));
    }
    if group.total_mined > 0 {
        summary_parts.push(format!("{} mined", group.total_mined));
    }
    if group.total_lookups == 0 && group.total_mined == 0 && group.total_duration_sec == 0 {
        summary_parts.push(format!("{} events", group.total_events));
    }
    let summary_text = summary_parts.join(" · ");

    let mut header_left = h_flex()
        .id(("ext-stat-toggle", group_idx))
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_2()
        .py_1()
        .px_1()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.ui_settings
                .set_stat_extension_collapsed(&ext_id_toggle, !collapsed);
            cx.notify();
        }))
        .child(
            Icon::new(if collapsed {
                IconName::ChevronRight
            } else {
                IconName::ChevronDown
            })
            .small()
            .text_color(muted),
        )
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(group.extension_id.clone()),
        );
    if !installed {
        header_left = header_left.child(Tag::secondary().small().child("Not installed"));
    }
    header_left = header_left.child(
        div()
            .text_xs()
            .text_color(muted)
            .truncate()
            .child(summary_text),
    );

    let delete_btn = {
        let mut b = Button::new(("ext-stat-delete", group_idx))
            .xsmall()
            .icon(Icon::new(IconName::Trash));
        b = if confirming_delete {
            b.danger().label("Confirm Delete")
        } else {
            b.ghost()
                .tooltip("Delete this extension's stats for the active profile")
        };
        b.on_click(cx.listener(move |this, _, window, cx| {
            this.delete_extension_stats(ext_id_delete.clone(), window, cx);
        }))
    };

    let mut card = v_flex()
        .w_full()
        .p_3()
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
                .child(header_left)
                .child(delete_btn),
        );

    if collapsed {
        return card.into_any_element();
    }

    if let Some(curve) =
        render_difficulty_curve(group_idx, &group.subjects_chronological, border, fg, muted)
    {
        card = card.child(curve);
    }

    let max_score = group
        .subjects_by_lookups
        .iter()
        .map(|s| if s.lookups > 0 { s.lookups } else { s.other_events })
        .max()
        .unwrap_or(1)
        .max(1) as f32;

    let mut rows = v_flex().w_full().gap_1p5();
    for (row_idx, item) in group.subjects_by_lookups.iter().enumerate() {
        let score = if item.lookups > 0 {
            item.lookups
        } else {
            item.other_events
        };
        let pct = (score as f32 / max_score).clamp(0.0, 1.0);
        let mut metric_parts = Vec::new();
        if item.lookups > 0 {
            metric_parts.push(format!("{} lookups", item.lookups));
        }
        if item.mined > 0 {
            if item.lookups > 0 {
                let y = (item.mined as f32 / item.lookups as f32) * 100.0;
                metric_parts.push(format!("{} mined ({y:.0}%)", item.mined));
            } else {
                metric_parts.push(format!("{} mined", item.mined));
            }
        }
        if item.duration_sec > 0 {
            metric_parts.push(format_watch_duration(item.duration_sec));
        }
        if let Some(rate) = item.lookups_per_10min {
            metric_parts.push(format!("{rate:.1}/10m"));
        }
        if item.lookups == 0 && item.mined == 0 && item.other_events > 0 {
            metric_parts.push(format!("{} events", item.other_events));
        }

        let mut row = h_flex()
            .w_full()
            .items_center()
            .gap_2p5()
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .text_color(fg)
                            .truncate()
                            .child(item.subject.clone()),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(6.0))
                            .bg(rgba(0x1b1f23ff))
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui_kit::relative(pct))
                                    .bg(difficulty_bar_color(item.difficulty)),
                            ),
                    ),
            );

        if item.has_spark {
            row = row.child(render_sparkbar(
                ("ext-spark", group_idx * 100 + row_idx),
                &item.spark_buckets,
                muted,
            ));
        }

        if item.difficulty != DifficultyBand::Unknown {
            let (bg_tint, fg_tint) = difficulty_colors(item.difficulty);
            row = row.child(
                div()
                    .flex_shrink_0()
                    .px_1p5()
                    .py_0p5()
                    .bg(bg_tint)
                    .text_size(px(10.0))
                    .text_color(fg_tint)
                    .child(item.difficulty.label()),
            );
        }

        row = row.child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(muted)
                .child(metric_parts.join(" · ")),
        );

        rows = rows.child(row);
    }

    card.child(rows).into_any_element()
}

pub fn render_extensions_section(
    view: &StatsView,
    snap: &FullStatsSnapshot,
    cx: &mut Context<StatsView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;

    let mut container = v_flex().w_full().gap_2p5().child(
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .child("Extension Statistics"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(format!("{} extension(s)", snap.extension_groups.len())),
            ),
    );

    for (idx, group) in snap.extension_groups.iter().enumerate() {
        let collapsed = view
            .ui_settings
            .is_stat_extension_collapsed(&group.extension_id);
        let installed = is_extension_installed(&group.extension_id, cx);
        let confirming = view.confirm_delete_extension.as_deref() == Some(group.extension_id.as_str());
        container = container.child(render_group_card(
            idx,
            group,
            collapsed,
            installed,
            confirming,
            cx,
        ));
    }

    container.into_any_element()
}
