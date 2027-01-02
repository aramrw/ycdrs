use gpui_kit::{
    Anchor, AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        menu::{DropdownMenu as _, PopupMenuItem},
    },
    div, px,
};

use super::{ActivePage, AppShell, chrome_divider};

fn rail_icon_button(
    id: impl Into<SharedString>,
    icon: IconName,
    tooltip: String,
    is_active: bool,
    dot_color: Option<gpui_kit::Hsla>,
    on_click: impl Fn(&mut AppShell, &mut gpui_kit::Window, &mut Context<AppShell>) + 'static,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let surface = cx.theme().muted;
    let accent = cx.theme().primary;
    let border = chrome_divider(cx);
    let id = id.into();

    let mut btn = div()
        .id(id)
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .w(px(36.0))
        .h(px(36.0))
        .cursor_pointer()
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            on_click(this, window, cx);
        }));

    if is_active {
        btn = btn
            .bg(surface)
            .border_1()
            .border_color(border)
            .child(Icon::new(icon).text_color(fg))
            .child(
                div()
                    .absolute()
                    .left(px(-6.0))
                    .top(px(8.0))
                    .bottom(px(8.0))
                    .w(px(2.5))
                    .bg(accent),
            );
    } else {
        btn = btn
            .hover(|s| s.bg(surface).text_color(fg))
            .child(Icon::new(icon).text_color(muted));
    }

    if let Some(color) = dot_color {
        btn = btn.child(
            div()
                .absolute()
                .top(px(5.0))
                .right(px(5.0))
                .size(px(7.0))
                .bg(color)
                .border_1()
                .border_color(cx.theme().secondary),
        );
    }

    btn.into_any_element()
}

fn render_profile_rail_picker(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let profile_names = shell.cached_profile_names.clone();
    let active_profile = shell.cached_active_profile.clone();
    let is_default = active_profile.eq_ignore_ascii_case("default");
    let tip = format!(
        "Profile: {} · {} (click to switch)",
        active_profile,
        shell.cached_language.to_uppercase()
    );
    let shell_entity = cx.entity().clone();
    let border = chrome_divider(cx);
    let surface = cx.theme().muted;
    let fg = cx.theme().foreground;

    let mut btn = Button::new("rail-profile-picker")
        .ghost()
        .w(px(36.0))
        .h(px(36.0))
        .p_0()
        .tooltip(tip);

    if is_default {
        btn = btn.icon(Icon::new(IconName::User));
    } else {
        let initial = active_profile
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_string());
        btn = btn.child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .w(px(24.0))
                .h(px(24.0))
                .bg(surface)
                .border_1()
                .border_color(border)
                .text_xs()
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(fg)
                .child(initial),
        );
    }

    btn.dropdown_menu_with_anchor(Anchor::BottomLeft, move |mut menu, _, _| {
        for name in &profile_names {
            let is_current = *name == active_profile;
            let target_name = name.clone();
            let entity = shell_entity.clone();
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

/// Renders the slim icon-only activity rail on the left edge of [`AppShell`].
pub fn render_sidebar(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let border = chrome_divider(cx);
    let secondary = cx.theme().secondary;

    let anki_dot = shell.anki_connected.map(|connected| {
        if connected {
            cx.theme().success
        } else {
            cx.theme().danger
        }
    });
    let ext_dot = (shell.cached_ext_running_count > 0).then(|| cx.theme().success);

    let dicts_tip = format!(
        "Dictionaries ({}/{}) (⌘2)",
        shell.cached_enabled_dict_count, shell.cached_dict_count
    );
    let anki_tip = if shell.cached_draft_count > 0 {
        format!("Anki ({} drafts) (⌘3)", shell.cached_draft_count)
    } else {
        "Anki (⌘3)".to_string()
    };
    let ext_tip = if shell.cached_ext_running_count > 0 {
        format!("Extensions ({} active) (⌘5)", shell.cached_ext_running_count)
    } else {
        "Extensions (⌘5)".to_string()
    };

    let mut rail = gpui_kit::component::v_flex()
        .w(px(50.0))
        .flex_shrink_0()
        .h_full()
        .py_3()
        .items_center()
        .gap_2()
        .border_r_1()
        .border_color(border)
        .bg(secondary)
        .child(rail_icon_button(
            "rail-search",
            IconName::Search,
            "Search (⌘1)".to_string(),
            shell.active_page == ActivePage::Search,
            None,
            |this, _, cx| this.select_page(ActivePage::Search, cx),
            cx,
        ))
        .child(rail_icon_button(
            "rail-dicts",
            IconName::BookOpen,
            dicts_tip,
            shell.active_page == ActivePage::Dictionaries,
            None,
            |this, _, cx| this.select_page(ActivePage::Dictionaries, cx),
            cx,
        ))
        .child(rail_icon_button(
            "rail-anki",
            IconName::Inbox,
            anki_tip,
            shell.active_page == ActivePage::Anki,
            anki_dot,
            |this, _, cx| this.select_page(ActivePage::Anki, cx),
            cx,
        ))
        .child(rail_icon_button(
            "rail-stats",
            IconName::ChartPie,
            "Statistics (⌘4)".to_string(),
            shell.active_page == ActivePage::Stats,
            None,
            |this, _, cx| this.select_page(ActivePage::Stats, cx),
            cx,
        ))
        .child(rail_icon_button(
            "rail-extensions",
            IconName::Layers,
            ext_tip,
            shell.active_page == ActivePage::Extensions,
            ext_dot,
            |this, _, cx| this.select_page(ActivePage::Extensions, cx),
            cx,
        ));

    for ext in &shell.extensions {
        let target = ActivePage::Extension(ext.id.to_string());
        let is_active = shell.active_page == target;
        let tip = ext.title.to_string();
        let target_click = target.clone();
        rail = rail.child(rail_icon_button(
            format!("rail-ext-{}", ext.id),
            IconName::Code,
            tip,
            is_active,
            None,
            move |this, _, cx| this.select_page(target_click.clone(), cx),
            cx,
        ));
    }

    rail.child(div().flex_1())
        .child(render_profile_rail_picker(shell, cx))
        .child(rail_icon_button(
            "rail-settings",
            IconName::Settings,
            "Settings (⌘6)".to_string(),
            shell.active_page == ActivePage::Settings,
            None,
            |this, _, cx| this.select_page(ActivePage::Settings, cx),
            cx,
        ))
        .into_any_element()
}
