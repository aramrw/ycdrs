use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled,
    assets::IconName,
    component::{
        ActiveTheme, ColorName, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        switch::Switch,
        tag::Tag,
        v_flex,
    },
    div, px,
};
use yomichan_rs::database::DictionarySummary;

use super::DictionariesView;

/// Renders a single installed dictionary card with enable toggle and remove action.
pub fn render_dict_card(
    view: &DictionariesView,
    idx: usize,
    summary: &DictionarySummary,
    cx: &mut Context<DictionariesView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    let title = summary.title.clone();
    let enabled = view.enabled_map.get(&title).copied().unwrap_or(false);
    let title_for_toggle = title.clone();
    let title_for_remove = title.clone();

    let term_count = summary.counts.terms.total;
    let meta_count = summary.counts.term_meta.total;

    h_flex()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .justify_between()
        .gap_3()
        .p_2p5()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            v_flex()
                .flex_1()
                .gap_1()
                .min_w(px(0.0))
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .min_w(px(0.0))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(fg)
                                .truncate()
                                .child(SharedString::from(title.clone())),
                        )
                        .child(
                            Tag::secondary()
                                .small()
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
        )
        .child(
            h_flex()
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
                        .label("Remove")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.remove_dictionary(title_for_remove.clone(), window, cx);
                        })),
                ),
        )
        .into_any_element()
}
