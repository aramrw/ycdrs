use gpui_kit::{
    AnyElement, AppContext as _, Context, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    assets::IconName,
    component::{
        ActiveTheme, ColorName, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::Input,
        scroll::ScrollableElement,
        switch::Switch,
        tag::Tag,
        v_flex,
    },
    div, px,
};
use rapidhash::HashMapExt as _;
use yomichan_rs::database::DictionarySummary;

use crate::FastHashMap;

use super::groups::{InsertSide, ModalDictDrag};
use super::{DictionariesView, DragPreviewCard};

/// Renders the Group Modal overlay for renaming, folding/unfolding, toggling,
/// popping out, and vertically reordering dictionaries inside a group.
pub fn render_group_modal(
    view: &DictionariesView,
    cx: &mut Context<DictionariesView>,
) -> AnyElement {
    let Some(gid) = view.modal_group_id.as_ref() else {
        return div().into_any_element();
    };
    let Some(group) = view.groups.iter().find(|g| &g.id == gid) else {
        return div().into_any_element();
    };

    let bg = cx.theme().background;
    let secondary = cx.theme().secondary;
    let border = cx.theme().border;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let primary = cx.theme().primary;

    let mut summary_map: FastHashMap<&str, (usize, &DictionarySummary)> =
        FastHashMap::with_capacity(view.summaries.len());
    let mut rank_map: FastHashMap<&str, usize> = FastHashMap::with_capacity(view.summaries.len());
    for (idx, summary) in view.summaries.iter().enumerate() {
        summary_map.insert(summary.title.as_str(), (idx, summary));
        rank_map.insert(summary.title.as_str(), idx + 1);
    }

    let total = group.members.len();
    let enabled_count = group
        .members
        .iter()
        .filter(|m| view.enabled_map.get(*m).copied().unwrap_or(false))
        .count();
    let all_enabled = enabled_count == total && total > 0;

    let gid_toggle_all = gid.clone();
    let gid_fold = gid.clone();
    let gid_ungroup = gid.clone();
    let collapsed = group.collapsed;

    let mut rows = v_flex().w_full().gap_1p5().p_1();
    for (row_idx, member_title) in group.members.iter().enumerate() {
        let Some(&(orig_idx, summary)) = summary_map.get(member_title.as_str()) else {
            continue;
        };
        let rank = rank_map
            .get(member_title.as_str())
            .copied()
            .unwrap_or(orig_idx + 1);
        let enabled = view
            .enabled_map
            .get(member_title.as_str())
            .copied()
            .unwrap_or(false);

        let title = summary.title.clone();
        let gid_drag = gid.clone();
        let gid_pop = gid.clone();
        let t_move = title.clone();
        let t_drop = title.clone();
        let t_toggle = title.clone();
        let t_pop = title.clone();
        let t_remove = title.clone();

        let hover_side = view
            .modal_hover
            .as_ref()
            .filter(|(t, _)| t == &title)
            .map(|(_, s)| *s);

        let mut row = h_flex()
            .id(("modal-dict-row", row_idx))
            .relative()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .p_2p5()
            .border_1()
            .border_color(border)
            .bg(secondary)
            .cursor_grab()
            .on_drag(
                ModalDictDrag {
                    group_id: gid_drag,
                    title: title.clone(),
                },
                |drag, _, _, cx| cx.new(|_| DragPreviewCard::from_modal(drag)),
            )
            .on_drag_move::<ModalDictDrag>(cx.listener(move |this, ev, _window, cx| {
                this.on_modal_drag_move(&t_move, ev, cx);
            }))
            .on_drop::<ModalDictDrag>(cx.listener(move |this, drag: &ModalDictDrag, _window, cx| {
                this.on_modal_drop(t_drop.clone(), drag, cx);
            }))
            .child(
                h_flex()
                    .flex_1()
                    .items_center()
                    .gap_2()
                    .min_w(px(0.0))
                    .child(Icon::new(IconName::GripVertical).small().flex_shrink_0().text_color(muted))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(muted)
                            .child(SharedString::from(format!("#{rank}"))),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_0p5()
                            .min_w(px(0.0))
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .gap_1p5()
                                    .min_w(px(0.0))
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
                                h_flex().items_center().gap_1().child(
                                    Tag::color(ColorName::Blue).small().child(SharedString::from(
                                        format!("{} terms", summary.counts.terms.total),
                                    )),
                                ),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1p5()
                    .child(
                        Switch::new(("modal-dict-enable", row_idx))
                            .checked(enabled)
                            .small()
                            .accessibility_label(SharedString::from(format!("Enable {title}")))
                            .on_click(cx.listener(move |this, next: &bool, _, cx| {
                                this.toggle_enabled(t_toggle.clone(), *next, cx);
                            })),
                    )
                    .child(
                        Button::new(("modal-dict-pop", row_idx))
                            .outline()
                            .xsmall()
                            .icon(Icon::new(IconName::ArrowUpRight))
                            .label("Pop out")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pop_dict_out_of_group(&gid_pop, &t_pop, cx);
                            })),
                    )
                    .child(
                        Button::new(("modal-dict-remove", row_idx))
                            .danger()
                            .outline()
                            .xsmall()
                            .icon(Icon::new(IconName::Trash))
                            .tooltip("Remove dictionary")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_dictionary(t_remove.clone(), window, cx);
                            })),
                    ),
            );

        if let Some(side) = hover_side {
            let bar = div()
                .absolute()
                .left(px(4.0))
                .right(px(4.0))
                .h(px(3.0))
                .bg(primary);
            row = row.child(match side {
                InsertSide::Before => bar.top(px(-4.0)).into_any_element(),
                InsertSide::After => bar.bottom(px(-4.0)).into_any_element(),
            });
        }

        rows = rows.child(row);
    }

    let name_control: AnyElement = if let Some(input) = &view.modal_name_input {
        div().flex_1().child(Input::new(input)).into_any_element()
    } else {
        div()
            .flex_1()
            .text_base()
            .font_weight(gpui_kit::FontWeight::BOLD)
            .text_color(fg)
            .child(SharedString::from(group.name.clone()))
            .into_any_element()
    };

    let dialog = v_flex()
        .id("group-modal-card")
        .w(px(580.0))
        .max_h(px(580.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .shadow_lg()
        .p_4()
        .gap_3()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .child(Icon::new(IconName::FolderOpen).text_color(primary))
                .child(name_control)
                .child(
                    Button::new("group-modal-close")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::Close))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_group_modal(cx);
                        })),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(SharedString::from(format!(
                            "{enabled_count}/{total} enabled"
                        ))),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            Button::new("group-modal-toggle-all")
                                .outline()
                                .xsmall()
                                .label(if all_enabled {
                                    "Disable all"
                                } else {
                                    "Enable all"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_group_all_enabled(&gid_toggle_all, !all_enabled, cx);
                                })),
                        )
                        .child(
                            Button::new("group-modal-fold")
                                .outline()
                                .xsmall()
                                .icon(Icon::new(if collapsed {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronUp
                                }))
                                .label(if collapsed { "Unfold" } else { "Fold" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_group_collapsed(&gid_fold, cx);
                                })),
                        )
                        .child(
                            Button::new("group-modal-ungroup")
                                .danger()
                                .outline()
                                .xsmall()
                                .icon(Icon::new(IconName::Ungroup))
                                .label("Ungroup")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.ungroup_by_id(&gid_ungroup, cx);
                                })),
                        ),
                ),
        )
        .child(
            div()
                .id("group-modal-scroll")
                .w_full()
                .flex_1()
                .min_h(px(140.0))
                .max_h(px(360.0))
                .overflow_y_scrollbar()
                .child(rows),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .pt_1()
                .border_t_1()
                .border_color(border)
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("Drag rows to reorder display priority · Esc to close"),
                )
                .child(
                    Button::new("group-modal-done")
                        .primary()
                        .small()
                        .label("Done")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_group_modal(cx);
                        })),
                ),
        );

    div()
        .id("group-modal-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui_kit::black().opacity(0.45))
        .track_focus(&view.modal_focus_handle)
        .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
            if ev.keystroke.key.eq_ignore_ascii_case("escape")
                && !ev.keystroke.modifiers.platform
                && !ev.keystroke.modifiers.control
                && !ev.keystroke.modifiers.alt
            {
                cx.stop_propagation();
                this.close_group_modal(cx);
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.close_group_modal(cx);
            }),
        )
        .on_mouse_down(MouseButton::Right, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(dialog)
        .into_any_element()
}
