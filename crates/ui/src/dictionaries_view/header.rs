use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        menu::{DropdownMenu as _, PopupMenuItem},
        notification::Notification,
        v_flex,
    },
    div, px,
};
use yomichan_rs::translator::types::FindTermsSortOrder;

use crate::toast::push_toast;

use super::{DictionariesView, DictionariesViewEvent};

/// Renders the top header bar of [`DictionariesView`] with enabled counts and action buttons.
pub fn render_header(view: &DictionariesView, cx: &mut Context<DictionariesView>) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;

    let enabled_count = view
        .summaries
        .iter()
        .filter(|s| view.enabled_map.get(&s.title).copied().unwrap_or(false))
        .count();

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(Icon::new(IconName::BookOpen))
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(gpui_kit::FontWeight::BOLD)
                                .text_color(fg)
                                .child("Dictionaries"),
                        )
                        .child(div().text_xs().text_color(muted).child(SharedString::from(
                            if view.summaries.is_empty() {
                                format!(
                                    "{enabled_count} enabled / {} installed · Profile: {}",
                                    view.summaries.len(),
                                    view.active_profile
                                )
                            } else {
                                format!(
                                    "{enabled_count} enabled / {} installed · Profile: {} · Drag to reorder, hold over card to group",
                                    view.summaries.len(),
                                    view.active_profile
                                )
                            },
                        ))),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new("refresh-dicts")
                        .outline()
                        .small()
                        .label("Refresh")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.reload_from_db();
                            cx.emit(DictionariesViewEvent::Changed);
                            push_toast(
                                window,
                                cx,
                                Notification::info(format!(
                                    "Loaded {} dictionary(ies).",
                                    this.summaries.len()
                                )),
                            );
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("import-dict-zip")
                        .primary()
                        .small()
                        .icon(Icon::new(IconName::Upload))
                        .label(if view.importing {
                            "Importing…"
                        } else {
                            "Import .zip"
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.import_from_picker(window, cx);
                        })),
                ),
        )
        .into_any_element()
}

/// Renders the frequency sorting dictionary selector and rank/occurrence mode toggle card.
pub fn render_frequency_sorting_section(
    view: &DictionariesView,
    cx: &mut Context<DictionariesView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let primary = cx.theme().primary;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let bg = cx.theme().background;

    let selected = view.sort_frequency_dictionary.clone();
    let selected_label = selected.clone().unwrap_or_else(|| "None".to_string());
    let freq_dicts: Vec<String> = view
        .summaries
        .iter()
        .filter(|s| {
            s.counts.term_meta.meta.freq > 0
                && view.enabled_map.get(&s.title).copied().unwrap_or(false)
        })
        .map(|s| s.title.clone())
        .collect();
    let entity = cx.entity().clone();

    let dict_dropdown = Button::new("dict-sort-freq-select")
        .outline()
        .small()
        .icon(Icon::new(IconName::ChevronDown))
        .label(selected_label)
        .dropdown_menu(move |mut menu, _, _| {
            let none_entity = entity.clone();
            menu = menu.item(
                PopupMenuItem::new("None")
                    .checked(selected.is_none())
                    .on_click(move |_, _, cx| {
                        none_entity.update(cx, |this, cx| {
                            this.set_sort_frequency_dictionary(None, cx);
                        });
                    }),
            );
            for title in &freq_dicts {
                let item_entity = entity.clone();
                let title_click = title.clone();
                menu = menu.item(
                    PopupMenuItem::new(title.clone())
                        .checked(selected.as_deref() == Some(title.as_str()))
                        .on_click(move |_, _, cx| {
                            item_entity.update(cx, |this, cx| {
                                this.set_sort_frequency_dictionary(Some(title_click.clone()), cx);
                            });
                        }),
                );
            }
            menu
        });

    let is_rank = view.sort_frequency_dictionary_order == FindTermsSortOrder::Ascending;

    let rank_btn = {
        let mut b = Button::new("dict-sort-freq-rank").xsmall().label("Rank-based");
        b = if is_rank { b.primary() } else { b.outline() };
        b.on_click(cx.listener(|this, _, _, cx| {
            this.set_sort_frequency_dictionary_order(FindTermsSortOrder::Ascending, cx);
        }))
    };

    let occ_btn = {
        let mut b = Button::new("dict-sort-freq-occurrence")
            .xsmall()
            .label("Occurrence-based");
        b = if !is_rank { b.primary() } else { b.outline() };
        b.on_click(cx.listener(|this, _, _, cx| {
            this.set_sort_frequency_dictionary_order(FindTermsSortOrder::Descending, cx);
        }))
    };

    let section_header = h_flex()
        .w_full()
        .items_center()
        .gap_1p5()
        .px_1()
        .py_0p5()
        .child(
            Icon::new(IconName::SlidersHorizontal)
                .small()
                .text_color(primary),
        )
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(fg)
                .child("Frequency Sorting"),
        );

    let dict_row = h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_3()
        .px_3()
        .py_2()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            v_flex()
                .gap_0p5()
                .min_w(px(0.0))
                .flex_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child("Frequency sorting dictionary"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("Sort results using a frequency dictionary"),
                ),
        )
        .child(dict_dropdown);

    let mode_row = h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_3()
        .px_3()
        .py_2()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            v_flex()
                .gap_0p5()
                .min_w(px(0.0))
                .flex_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child("Frequency sorting mode"),
                )
                .child(
                    div().text_xs().text_color(muted).child(
                        "Rank-based: smaller values are more common · Occurrence-based: larger values are more common",
                    ),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .child(rank_btn)
                .child(occ_btn),
        );

    v_flex()
        .w_full()
        .gap_2()
        .p_2p5()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(bg)
        .child(section_header)
        .child(v_flex().w_full().gap_2().child(dict_row).child(mode_row))
        .into_any_element()
}
