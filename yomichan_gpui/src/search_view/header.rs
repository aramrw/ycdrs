use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, Styled,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable, Theme, ThemeMode,
        button::{Button, ButtonVariants as _},
        h_flex,
        menu::{DropdownMenu as _, PopupMenuItem},
    },
    div,
};

use crate::lookup_view::badges::{count_tag, language_tag};

use super::SearchView;

fn render_profile_dropdown(view: &SearchView, cx: &mut Context<SearchView>) -> AnyElement {
    let profile_names = view.profile_names.clone();
    let active_profile = view.active_profile.clone();
    let profile_entity = cx.entity().clone();

    Button::new("search-profile-select")
        .outline()
        .xsmall()
        .icon(Icon::new(IconName::User))
        .label(active_profile.clone())
        .dropdown_menu(move |mut menu, _, _| {
            for name in &profile_names {
                let is_current = *name == active_profile;
                let target_name = name.clone();
                let entity = profile_entity.clone();
                menu = menu.item(
                    PopupMenuItem::new(name.clone())
                        .checked(is_current)
                        .on_click(move |_, window, cx| {
                            entity.update(cx, |this, cx| {
                                this.switch_profile(&target_name, window, cx);
                            });
                        }),
                );
            }
            menu
        })
        .into_any_element()
}

/// Renders the top header bar of [`SearchView`] with language/dict badges, profile switcher, and theme toggle.
pub fn render_header(view: &SearchView, cx: &mut Context<SearchView>) -> AnyElement {
    let fg = cx.theme().foreground;
    let is_dark = cx.theme().mode.is_dark();

    let dicts_label = if view.enabled_dict_count == view.total_dict_count {
        format!("{} dicts", view.total_dict_count)
    } else {
        format!("{}/{} dicts", view.enabled_dict_count, view.total_dict_count)
    };

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(Icon::new(IconName::Search))
                .child(
                    div()
                        .text_lg()
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .text_color(fg)
                        .child("Search"),
                )
                .child(language_tag(&view.lang_label))
                .child(count_tag(dicts_label))
                .child(render_profile_dropdown(view, cx)),
        )
        .child(
            Button::new("toggle-theme")
                .outline()
                .xsmall()
                .icon(Icon::new(if is_dark {
                    IconName::Sun
                } else {
                    IconName::Moon
                }))
                .label(if is_dark { "Light" } else { "Dark" })
                .on_click(move |_, window, cx| {
                    let next = if cx.theme().mode.is_dark() {
                        ThemeMode::Light
                    } else {
                        ThemeMode::Dark
                    };
                    Theme::change(next, Some(window), cx);
                }),
        )
        .into_any_element()
}
