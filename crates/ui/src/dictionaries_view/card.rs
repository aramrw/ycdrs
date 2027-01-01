use gpui_kit::{
    AnyElement, App, AppContext as _, Context, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled,
    assets::IconName,
    component::{
        ActiveTheme, ColorName, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        switch::Switch,
        tag::Tag,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use yomichan_rs::database::DictionarySummary;

use crate::{DictGroup, FastHashMap};

use super::groups::{InsertSide, TopLevelDrag};
use super::{DictionariesView, DragPreviewCard, HoverTarget};

fn render_expanding_outline(
    progress: f32,
    badge_text: String,
    cx: &App,
) -> AnyElement {
    let primary = cx.theme().primary;
    let primary_fg = cx.theme().primary_foreground;
    let offset = px(-(2.0 + 4.0 * progress));

    div()
        .absolute()
        .top(offset)
        .bottom(offset)
        .left(offset)
        .right(offset)
        .border_2()
        .border_color(primary)
        .bg(primary.opacity(0.08 * progress))
        .child(
            div()
                .absolute()
                .top(px(-10.0))
                .right(px(8.0))
                .px_2()
                .py_0p5()
                .bg(primary)
                .text_xs()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(primary_fg)
                .child(SharedString::from(badge_text)),
        )
        .into_any_element()
}

fn render_vertical_insert_bar(side: InsertSide, cx: &App) -> AnyElement {
    let primary = cx.theme().primary;
    let bar = div()
        .absolute()
        .top(px(2.0))
        .bottom(px(2.0))
        .w(px(3.0))
        .bg(primary);

    match side {
        InsertSide::Before => bar.left(px(-6.0)).into_any_element(),
        InsertSide::After => bar.right(px(-6.0)).into_any_element(),
    }
}

/// Renders a single installed dictionary card with drag-and-drop reordering,
/// dwell-to-group outline feedback, enable toggle, and remove action.
pub fn render_dict_card(
    view: &DictionariesView,
    idx: usize,
    summary: &DictionarySummary,
    in_group_id: Option<&str>,
    priority_rank: usize,
    cx: &mut Context<DictionariesView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    let title = summary.title.clone();
    let enabled = view.enabled_map.get(&title).copied().unwrap_or(false);
    let title_for_toggle = title.clone();
    let title_for_remove = title.clone();
    let title_for_drag = title.clone();

    let term_count = summary.counts.terms.total;
    let meta_count = summary.counts.term_meta.total;

    let hover_match = view.hover_state.as_ref().filter(|h| match in_group_id {
        Some(gid) => matches!(
            &h.target,
            HoverTarget::UnfoldedMember { group_id, title: t } if group_id == gid && t == &title
        ),
        None => matches!(&h.target, HoverTarget::DictCard(t) if t == &title),
    });

    let mut card = h_flex()
        .id(("dict-card", idx))
        .relative()
        .w_full()
        .min_w(px(0.0))
        .items_center()
        .justify_between()
        .gap_3()
        .p_2p5()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .cursor_grab()
        .on_drag(
            TopLevelDrag::Dict {
                title: title_for_drag,
            },
            |drag, _, _, cx| cx.new(|_| DragPreviewCard::from_top(drag)),
        );

    if let Some(gid) = in_group_id {
        let gid_move = gid.to_string();
        let gid_drop = gid.to_string();
        let t_move = title.clone();
        let t_drop = title.clone();
        card = card
            .on_drag_move::<TopLevelDrag>(cx.listener(move |this, ev, _window, cx| {
                this.on_drag_move_unfolded_member(&gid_move, &t_move, ev, cx);
            }))
            .on_drop::<TopLevelDrag>(cx.listener(move |this, drag: &TopLevelDrag, _window, cx| {
                this.on_drop_unfolded_member(gid_drop.clone(), t_drop.clone(), drag, cx);
            }));
    } else {
        let t_move = title.clone();
        let t_drop = title.clone();
        card = card
            .on_drag_move::<TopLevelDrag>(cx.listener(move |this, ev, window, cx| {
                this.on_drag_move_dict_card(&t_move, ev, window, cx);
            }))
            .on_drop::<TopLevelDrag>(cx.listener(move |this, drag: &TopLevelDrag, window, cx| {
                this.on_drop_dict_card(t_drop.clone(), drag, window, cx);
            }));
    }

    card = card
        .child(
            h_flex()
                .flex_1()
                .items_center()
                .gap_2()
                .min_w(px(0.0))
                .child(Icon::new(IconName::GripVertical).small().flex_shrink_0().text_color(muted))
                .child(
                    v_flex()
                        .flex_1()
                        .gap_1()
                        .min_w(px(0.0))
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap_1p5()
                                .min_w(px(0.0))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(SharedString::from(format!("#{priority_rank}"))),
                                )
                                .child(
                                    div()
                                        .min_w(px(0.0))
                                        .text_sm()
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_color(fg)
                                        .truncate()
                                        .child(SharedString::from(title.clone())),
                                )
                                .child(
                                    Tag::secondary()
                                        .small()
                                        .flex_shrink_0()
                                        .child(SharedString::from(summary.revision.clone())),
                                ),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    Tag::color(ColorName::Blue)
                                        .small()
                                        .child(SharedString::from(format!("{term_count} terms"))),
                                )
                                .child(
                                    Tag::secondary()
                                        .small()
                                        .child(SharedString::from(format!("{meta_count} meta"))),
                                ),
                        ),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .child(
                    Switch::new(("dict-enable", idx))
                        .checked(enabled)
                        .small()
                        .accessibility_label(SharedString::from(format!("Enable {title}")))
                        .on_click(cx.listener(move |this, next: &bool, _, cx| {
                            this.toggle_enabled(title_for_toggle.clone(), *next, cx);
                        })),
                )
                .child(
                    Button::new(("dict-remove", idx))
                        .danger()
                        .outline()
                        .xsmall()
                        .icon(Icon::new(IconName::Trash))
                        .tooltip("Remove dictionary")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.remove_dictionary(title_for_remove.clone(), window, cx);
                        })),
                ),
        );

    if let Some(h) = hover_match {
        if h.group_intent {
            card = card.child(render_expanding_outline(
                h.outline_progress,
                "Create group".to_string(),
                cx,
            ));
        } else {
            card = card.child(render_vertical_insert_bar(h.insert_side, cx));
        }
    }

    card.into_any_element()
}

/// Renders a folded dictionary group as a compact 1-column card in the grid.
/// Clicking opens the Group Modal; clicking the chevron unfolds inline.
pub fn render_folded_group_card(
    view: &DictionariesView,
    group_idx: usize,
    group: &DictGroup,
    rank_map: &FastHashMap<&str, usize>,
    cx: &mut Context<DictionariesView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let primary = cx.theme().primary;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    let gid = group.id.clone();
    let name = group.name.clone();
    let total = group.members.len();
    let enabled_count = group
        .members
        .iter()
        .filter(|m| view.enabled_map.get(*m).copied().unwrap_or(false))
        .count();

    let min_rank = group
        .members
        .iter()
        .filter_map(|m| rank_map.get(m.as_str()).copied())
        .min();
    let max_rank = group
        .members
        .iter()
        .filter_map(|m| rank_map.get(m.as_str()).copied())
        .max();
    let rank_label = match (min_rank, max_rank) {
        (Some(a), Some(b)) if a == b => format!("#{a}"),
        (Some(a), Some(b)) => format!("#{a}–{b}"),
        _ => String::new(),
    };

    let hover_match = view
        .hover_state
        .as_ref()
        .filter(|h| matches!(&h.target, HoverTarget::GroupCard(id) if id == &gid));

    let gid_move = gid.clone();
    let gid_drop = gid.clone();
    let gid_click = gid.clone();
    let gid_unfold = gid.clone();

    let mut chips = h_flex().items_center().gap_1().overflow_hidden();
    for member in group.members.iter().take(3) {
        chips = chips.child(
            div()
                .max_w(px(100.0))
                .px_1p5()
                .py_0p5()
                .bg(cx.theme().background)
                .border_1()
                .border_color(border)
                .text_xs()
                .text_color(muted)
                .truncate()
                .child(SharedString::from(member.clone())),
        );
    }
    if total > 3 {
        chips = chips.child(
            div()
                .text_xs()
                .text_color(muted)
                .child(SharedString::from(format!("+{}", total - 3))),
        );
    }

    let mut card = h_flex()
        .id(("dict-group-card", group_idx))
        .relative()
        .w_full()
        .min_w(px(0.0))
        .items_center()
        .justify_between()
        .gap_3()
        .p_2p5()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .cursor_pointer()
        .on_drag(
            TopLevelDrag::Group {
                id: gid.clone(),
                name: name.clone(),
                count: total,
            },
            |drag, _, _, cx| cx.new(|_| DragPreviewCard::from_top(drag)),
        )
        .on_drag_move::<TopLevelDrag>(cx.listener(move |this, ev, window, cx| {
            this.on_drag_move_group_card(&gid_move, ev, window, cx);
        }))
        .on_drop::<TopLevelDrag>(cx.listener(move |this, drag: &TopLevelDrag, window, cx| {
            this.on_drop_group_card(gid_drop.clone(), drag, window, cx);
        }))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_group_modal(gid_click.clone(), window, cx);
        }))
        .child(
            h_flex()
                .flex_1()
                .items_center()
                .gap_2()
                .min_w(px(0.0))
                .child(Icon::new(IconName::GripVertical).small().flex_shrink_0().text_color(muted))
                .child(Icon::new(IconName::Folder).small().flex_shrink_0().text_color(primary))
                .child(
                    v_flex()
                        .flex_1()
                        .gap_1()
                        .min_w(px(0.0))
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap_1p5()
                                .min_w(px(0.0))
                                .when(!rank_label.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(SharedString::from(rank_label.clone())),
                                    )
                                })
                                .child(
                                    div()
                                        .min_w(px(0.0))
                                        .text_sm()
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_color(fg)
                                        .truncate()
                                        .child(SharedString::from(name.clone())),
                                )
                                .child(
                                    Tag::color(ColorName::Blue)
                                        .small()
                                        .flex_shrink_0()
                                        .child(SharedString::from(format!(
                                            "{enabled_count}/{total}"
                                        ))),
                                ),
                        )
                        .child(chips),
                ),
        )
        .child(
            Button::new(("group-unfold", group_idx))
                .ghost()
                .xsmall()
                .flex_shrink_0()
                .icon(Icon::new(IconName::ChevronRight))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_group_collapsed(&gid_unfold, cx);
                })),
        );

    if let Some(h) = hover_match {
        if h.group_intent {
            card = card.child(render_expanding_outline(
                h.outline_progress,
                format!("Add to '{name}'"),
                cx,
            ));
        } else {
            card = card.child(render_vertical_insert_bar(h.insert_side, cx));
        }
    }

    card.into_any_element()
}

/// Renders an unfolded dictionary group as a full-width panel containing its
/// member dictionary cards in a 2-column grid.
pub fn render_unfolded_group_section(
    view: &DictionariesView,
    group_idx: usize,
    group: &DictGroup,
    summary_map: &FastHashMap<&str, (usize, &DictionarySummary)>,
    rank_map: &FastHashMap<&str, usize>,
    cx: &mut Context<DictionariesView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let primary = cx.theme().primary;
    let border = cx.theme().border;
    let bg = cx.theme().background;

    let gid = group.id.clone();
    let name = group.name.clone();
    let total = group.members.len();
    let enabled_count = group
        .members
        .iter()
        .filter(|m| view.enabled_map.get(*m).copied().unwrap_or(false))
        .count();

    let hover_match = view
        .hover_state
        .as_ref()
        .filter(|h| matches!(&h.target, HoverTarget::GroupCard(id) if id == &gid));

    let gid_move = gid.clone();
    let gid_drop = gid.clone();
    let gid_fold = gid.clone();
    let gid_arrange = gid.clone();
    let gid_ungroup = gid.clone();
    let gid_title_modal = gid.clone();

    let mut header = h_flex()
        .id(("group-section-hdr", group_idx))
        .relative()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .px_1()
        .py_0p5()
        .cursor_grab()
        .on_drag(
            TopLevelDrag::Group {
                id: gid.clone(),
                name: name.clone(),
                count: total,
            },
            |drag, _, _, cx| cx.new(|_| DragPreviewCard::from_top(drag)),
        )
        .on_drag_move::<TopLevelDrag>(cx.listener(move |this, ev, window, cx| {
            this.on_drag_move_group_card(&gid_move, ev, window, cx);
        }))
        .on_drop::<TopLevelDrag>(cx.listener(move |this, drag: &TopLevelDrag, window, cx| {
            this.on_drop_group_card(gid_drop.clone(), drag, window, cx);
        }))
        .child(
            h_flex()
                .flex_1()
                .items_center()
                .gap_1p5()
                .min_w(px(0.0))
                .child(Icon::new(IconName::GripVertical).small().text_color(muted))
                .child(
                    Button::new(("group-fold", group_idx))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::ChevronDown))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_group_collapsed(&gid_fold, cx);
                        })),
                )
                .child(Icon::new(IconName::FolderOpen).small().text_color(primary))
                .child(
                    div()
                        .id(("group-title-open", group_idx))
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .truncate()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_group_modal(gid_title_modal.clone(), window, cx);
                        }))
                        .child(SharedString::from(name.clone())),
                )
                .child(
                    Tag::color(ColorName::Blue)
                        .small()
                        .child(SharedString::from(format!("{enabled_count}/{total} enabled"))),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .gap_1p5()
                .child(
                    Button::new(("group-arrange", group_idx))
                        .outline()
                        .xsmall()
                        .icon(Icon::new(IconName::SlidersHorizontal))
                        .label("Arrange")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_group_modal(gid_arrange.clone(), window, cx);
                        })),
                )
                .child(
                    Button::new(("group-ungroup", group_idx))
                        .outline()
                        .xsmall()
                        .icon(Icon::new(IconName::Ungroup))
                        .label("Ungroup")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.ungroup_by_id(&gid_ungroup, cx);
                        })),
                ),
        );

    if let Some(h) = hover_match {
        if h.group_intent {
            header = header.child(render_expanding_outline(
                h.outline_progress,
                format!("Add to '{name}'"),
                cx,
            ));
        } else {
            header = header.child(render_vertical_insert_bar(h.insert_side, cx));
        }
    }

    let member_entries: Vec<(usize, &DictionarySummary, usize)> = group
        .members
        .iter()
        .filter_map(|m| {
            let &(orig_idx, summary) = summary_map.get(m.as_str())?;
            let rank = rank_map.get(m.as_str()).copied().unwrap_or(orig_idx + 1);
            Some((orig_idx, summary, rank))
        })
        .collect();

    let mut body = div().grid().grid_cols(2).w_full().gap_x_3().gap_y_2();
    for &(orig_idx, summary, rank) in &member_entries {
        body = body.child(render_dict_card(
            view,
            orig_idx,
            summary,
            Some(&gid),
            rank,
            cx,
        ));
    }

    v_flex()
        .w_full()
        .gap_2()
        .p_2p5()
        .border_1()
        .border_color(border)
        .bg(bg)
        .child(header)
        .child(body)
        .into_any_element()
}
