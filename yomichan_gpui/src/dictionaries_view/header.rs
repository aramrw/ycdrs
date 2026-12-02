use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        notification::Notification,
        v_flex,
    },
    div,
};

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
