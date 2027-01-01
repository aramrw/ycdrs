use gpui_kit::{
    AnyElement, ClickEvent, Context, IntoElement, ParentElement, Styled,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable, Theme, ThemeMode,
        button::{Button, ButtonVariants as _},
        h_flex,
        menu::{DropdownMenu as _, PopupMenuItem},
    },
    div,
};
use yomichan_ipc::{PopupAnchor, SLOT_SEARCH_HEADER, UiActionContext};

use crate::lookup_view::badges::{count_tag, language_tag};
use crate::ui_actions::{SharedUiActionRegistry, resolve_icon_name};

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

    let slot_actions = cx
        .try_global::<SharedUiActionRegistry>()
        .map(|reg| (reg.clone(), reg.list(Some(SLOT_SEARCH_HEADER))))
        .unwrap_or_default();

    let mut left = h_flex()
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
        .child(render_profile_dropdown(view, cx));

    let current_text = view.current_query_text(cx);
    let current_target = view.active_segment_text();
    let current_hint = view.active_definition_hint(cx);
    let source_lang = view.lang_label.clone();
    let active_profile = view.active_profile.clone();

    for (idx, action) in slot_actions.1.into_iter().enumerate() {
        let icon = resolve_icon_name(action.icon.as_deref()).unwrap_or(IconName::Sparkles);
        let mut btn = Button::new(("search-header-action", idx))
            .outline()
            .xsmall();
        if action.icon.is_some() || action.label.is_none() {
            btn = btn.icon(Icon::new(icon));
        }
        if let Some(label) = action.label.as_deref().filter(|s| !s.is_empty()) {
            btn = btn.label(label.to_string());
        }
        if let Some(tip) = action.tooltip.as_deref().filter(|s| !s.is_empty()) {
            btn = btn.tooltip(tip.to_string());
        }

        let reg = slot_actions.0.clone();
        let action_id = action.id.clone();
        let text = current_text.clone();
        let target = current_target.clone();
        let hint = current_hint.clone();
        let lang = source_lang.clone();
        let profile = active_profile.clone();

        left = left.child(btn.on_click(move |ev: &ClickEvent, window, cx| {
            let wb = window.window_bounds().get_bounds();
            let pos = ev.position();
            let screen_x = f32::from(wb.origin.x + pos.x);
            let screen_y = f32::from(wb.origin.y + pos.y);
            let anchor = PopupAnchor {
                x: screen_x,
                top_y: screen_y - 14.0,
                bottom_y: screen_y + 14.0,
            };
            let ctx = UiActionContext {
                action_id: action_id.clone(),
                slot: SLOT_SEARCH_HEADER.to_string(),
                text: text.clone(),
                target: target.clone(),
                source_lang: Some(lang.clone()),
                profile: Some(profile.clone()),
                definition_hint: hint.clone(),
                anchor: Some(anchor),
                auto_pin: false,
                surrounding_context: None,
            };
            let reg_bg = reg.clone();
            cx.background_executor()
                .spawn(async move {
                    let _ = reg_bg.invoke(ctx);
                })
                .detach();
        }));
    }

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .child(left)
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
