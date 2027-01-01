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
    div, px, rgba,
};

use crate::anki_cache::{SharedAnkiTermCache, SharedSessionMinedTerms, active_anki_cache_scope};
use crate::drafts::{PendingNotesDb, format_relative_time};
use crate::history::{ProfileStatsSnapshot, RecentLookupItem, SharedRecentLookups};
use crate::shell::chrome_divider;

use super::SearchView;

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
            .rounded_md()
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
                .items_center()
                .gap_1()
                .px_2()
                .py_0p5()
                .rounded_sm()
                .bg(rgba(0x143326ff))
                .border_1()
                .border_color(rgba(0x1f5c3dff))
                .child(div().size(px(6.0)).rounded_full().bg(success))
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
                .px_2()
                .py_0p5()
                .rounded_sm()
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
        .items_baseline()
        .gap_1p5()
        .min_w(px(0.0))
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(fg)
                .truncate()
                .child(item.term.clone()),
        );
    // Only show reading when it differs from the headword (ignore legacy POS subtitles).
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
        .px_3p5()
        .py_2p5()
        .gap_1()
        .rounded_md()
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
                .text_xs()
                .text_color(muted)
                .truncate()
                .child(item.gloss.clone()),
        );
    }

    card.into_any_element()
}

fn render_kpi_card(
    label: &'static str,
    value: String,
    border_tint: gpui_kit::Rgba,
    bg_tint: gpui_kit::Rgba,
    value_color: gpui_kit::Rgba,
    muted: gpui_kit::Hsla,
) -> AnyElement {
    v_flex()
        .flex_1()
        .min_w(px(0.0))
        .px_3()
        .py_2p5()
        .gap_1()
        .rounded_md()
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
        )
        .into_any_element()
}

fn render_weekly_chart(
    stats: &ProfileStatsSnapshot,
    border: gpui_kit::Hsla,
    secondary: gpui_kit::Hsla,
    fg: gpui_kit::Hsla,
    muted: gpui_kit::Hsla,
) -> AnyElement {
    let max_val = stats
        .weekly_activity
        .iter()
        .map(|(_, v)| *v)
        .max()
        .unwrap_or(1)
        .max(1) as f32;
    const MAX_BAR_H: f32 = 96.0;

    let mut cols = h_flex().w_full().items_end().justify_between().gap_2p5().pt_2();
    for &(day, count) in &stats.weekly_activity {
        let bar_h = ((count as f32 / max_val) * MAX_BAR_H).max(8.0);
        cols = cols.child(
            v_flex()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1p5()
                .child(div().text_xs().text_color(muted).child(count.to_string()))
                .child(
                    div()
                        .w_full()
                        .h(px(bar_h))
                        .rounded_t_sm()
                        .bg(rgba(0x1f3a4bff))
                        .border_1()
                        .border_color(rgba(0x2f5a73ff)),
                )
                .child(div().text_xs().text_color(muted).child(day)),
        );
    }

    v_flex()
        .w_full()
        .p_3p5()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(fg)
                .child("Weekly Lookup Activity"),
        )
        .child(cols)
        .into_any_element()
}

fn github_heatmap_color(level: u8) -> gpui_kit::Rgba {
    match level {
        0 => rgba(0x1b1f23ff),
        1 => rgba(0x0e4429ff),
        2 => rgba(0x006d32ff),
        3 => rgba(0x26a641ff),
        _ => rgba(0x39d353ff),
    }
}

fn render_heatmap_card(
    stats: &ProfileStatsSnapshot,
    border: gpui_kit::Hsla,
    secondary: gpui_kit::Hsla,
    fg: gpui_kit::Hsla,
    muted: gpui_kit::Hsla,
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
    for week in &stats.heatmap_weeks {
        let mut col = v_flex().gap(px(3.0));
        for &level in week {
            col = col.child(
                div()
                    .w(px(10.0))
                    .h(px(10.0))
                    .rounded(px(2.0))
                    .bg(github_heatmap_color(level)),
            );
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
        legend = legend.child(
            div()
                .w(px(9.0))
                .h(px(9.0))
                .rounded(px(2.0))
                .bg(github_heatmap_color(level)),
        );
    }
    legend = legend.child(
        div()
            .text_size(px(10.0))
            .text_color(muted)
            .pl_1()
            .child("More"),
    );

    v_flex()
        .w_full()
        .p_3p5()
        .gap_2p5()
        .rounded_md()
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
                        .child("Activity Heatmap"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(format!("Last {} weeks", stats.heatmap_weeks.len())),
                ),
        )
        .child(
            div()
                .id("heatmap-scroll")
                .w_full()
                .overflow_x_scroll()
                .child(
                    h_flex()
                        .items_start()
                        .child(label_col)
                        .child(weeks_row),
                ),
        )
        .child(legend)
        .into_any_element()
}

/// Renders the 2-column empty Search home dashboard (Clipboard banner, profile-scoped
/// Recent Lookups on the left, and Stats & Analytics preview charts on the right).
pub fn render_home_dashboard(view: &SearchView, cx: &mut Context<SearchView>) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let divider = chrome_divider(cx);
    let secondary = cx.theme().secondary;
    let active_profile = view.active_profile.clone();

    let recent_items = cx
        .try_global::<SharedRecentLookups>()
        .map(|h| h.list_for_profile(&active_profile))
        .unwrap_or_default();
    let real_lookups_today = cx
        .try_global::<SharedRecentLookups>()
        .map(|h| h.lookups_today_for_profile(&active_profile))
        .unwrap_or(0);
    let real_anki_today = cx
        .try_global::<SharedSessionMinedTerms>()
        .map(|s| s.total_mined_for_profile(&active_profile))
        .unwrap_or(0);

    let anki_terms = cx.try_global::<SharedAnkiTermCache>().and_then(|cache| {
        let scope = active_anki_cache_scope(&view.ycd)?;
        Some(cache.terms_for_scope(&scope))
    });
    let drafted_terms = view
        .drafts_db
        .as_ref()
        .or_else(|| cx.try_global::<PendingNotesDb>())
        .map(|db| db.drafted_terms_for_profile(&active_profile));

    let stats = ProfileStatsSnapshot::preview_for_profile(
        &active_profile,
        real_lookups_today,
        real_anki_today,
    );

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
                .rounded_md()
                .border_1()
                .border_color(border)
                .bg(secondary)
                .text_xs()
                .text_color(muted)
                .child(format!(
                    "No recent lookups in {active_profile} yet. Search a word or paste a sentence above."
                )),
        );
    } else {
        for (idx, item) in recent_items.iter().enumerate() {
            let key = item.term.trim().to_lowercase();
            let in_anki = anki_terms
                .as_ref()
                .is_some_and(|set| set.contains(&key));
            let in_drafts = drafted_terms
                .as_ref()
                .is_some_and(|set| set.contains(&key));
            recent_list =
                recent_list.child(render_recent_card(idx, item, in_anki, in_drafts, cx));
        }
    }

    let left_col = v_flex()
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .pr_4()
        .pt_3()
        .border_r_1()
        .border_color(divider)
        .child(left_header)
        .child(recent_list);

    // Right column: Stats & Analytics dashboard (Anki Deep Dive inspired KPI cards + GitHub heatmap)
    let mut stats_header_left = h_flex().items_center().gap_2().child(
        div()
            .text_sm()
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(fg)
            .child("Stats & Analytics"),
    );
    if stats.is_preview {
        stats_header_left = stats_header_left.child(Tag::secondary().small().child("Preview"));
    }

    let right_col = v_flex()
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
                .child(stats_header_left)
                .child(
                    Button::new("stats-refresh-btn")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::RefreshCw))
                        .label("Refresh")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sync_drafts_and_recheck(cx);
                            cx.notify();
                        })),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .gap_2p5()
                .child(render_kpi_card(
                    "Lookups Today",
                    stats.lookups_today.to_string(),
                    rgba(0x3b82f688),
                    rgba(0x1e3a5f33),
                    rgba(0x93c5fdff),
                    muted,
                ))
                .child(render_kpi_card(
                    "Anki Cards",
                    stats.anki_cards_today.to_string(),
                    rgba(0xf59e0b88),
                    rgba(0x78350f33),
                    rgba(0xfcd34dff),
                    muted,
                ))
                .child(render_kpi_card(
                    "Streak",
                    format!("{} days", stats.streak_days),
                    rgba(0xef444488),
                    rgba(0x7f1d1d33),
                    rgba(0xfca5a5ff),
                    muted,
                ))
                .child(render_kpi_card(
                    "Retention",
                    format!("{}%", stats.retention_pct),
                    rgba(0x22c55e88),
                    rgba(0x14532d33),
                    rgba(0x86efacff),
                    muted,
                )),
        )
        .child(render_weekly_chart(&stats, border, secondary, fg, muted))
        .child(render_heatmap_card(&stats, border, secondary, fg, muted));

    let mut container = v_flex().w_full().flex_1().min_h(px(0.0));
    if let Some(clip) = render_clipboard_banner(view, cx) {
        container = container.child(div().pb_2p5().child(clip));
    }
    container = container
        .child(
            div()
                .w_full()
                .pb_2p5()
                .border_b_1()
                .border_color(divider)
                .text_xs()
                .text_color(muted)
                .child("Type to search, paste a sentence, or hover a word to inspect definitions."),
        )
        .child(
            h_flex()
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .items_stretch()
                .child(left_col)
                .child(right_col),
        );

    container.into_any_element()
}
