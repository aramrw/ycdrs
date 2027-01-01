use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled,
    assets::IconName,
    component::{ActiveTheme, Icon, Sizable, Theme, ThemeMode, h_flex},
    div, px,
};

use crate::anki_cache::SharedSessionMinedTerms;

use super::{ActivePage, AppShell, chrome_divider};

fn status_divider(cx: &Context<AppShell>) -> AnyElement {
    div()
        .w(px(1.0))
        .h(px(12.0))
        .bg(chrome_divider(cx))
        .flex_shrink_0()
        .into_any_element()
}

fn status_dot(color: gpui_kit::Hsla) -> AnyElement {
    div()
        .size(px(6.0))
        .rounded_full()
        .bg(color)
        .flex_shrink_0()
        .into_any_element()
}

fn status_segment(
    id: &'static str,
    dot: Option<gpui_kit::Hsla>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&mut AppShell, &mut gpui_kit::Window, &mut Context<AppShell>) + 'static,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let fg = cx.theme().foreground;
    let hover_bg = cx.theme().muted;

    let mut row = h_flex()
        .id(id)
        .items_center()
        .gap_1p5()
        .px_1p5()
        .py_0p5()
        .rounded_sm()
        .cursor_pointer()
        .text_xs()
        .text_color(muted)
        .hover(move |s| s.bg(hover_bg).text_color(fg))
        .on_click(cx.listener(move |this, _, window, cx| {
            on_click(this, window, cx);
        }));

    if let Some(color) = dot {
        row = row.child(status_dot(color));
    }
    row.child(label.into()).into_any_element()
}

/// Renders the full-width Zed/Neovim-style bottom status bar across [`AppShell`].
pub fn render_status_bar(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let border = chrome_divider(cx);
    let secondary = cx.theme().secondary;
    let muted = cx.theme().muted_foreground;
    let fg = cx.theme().foreground;
    let hover_bg = cx.theme().muted;
    let is_dark = cx.theme().mode.is_dark();

    let port = shell
        .ipc_addr
        .rsplit(':')
        .next()
        .unwrap_or(&shell.ipc_addr);
    let ipc_label = format!("IPC :{port}");

    let anki_dot = match shell.anki_connected {
        Some(true) => cx.theme().success,
        Some(false) => cx.theme().danger,
        None => muted,
    };
    let anki_label = if shell.cached_draft_count > 0 {
        format!("Anki ({} drafts)", shell.cached_draft_count)
    } else {
        "Anki".to_string()
    };

    let ext_dot = if shell.cached_ext_running_count > 0 {
        cx.theme().success
    } else {
        muted
    };
    let ext_label = format!("Extensions ({})", shell.cached_ext_running_count);

    let dicts_label = format!(
        "{}/{} dicts",
        shell.cached_enabled_dict_count, shell.cached_dict_count
    );

    let profile_label = format!(
        "{} · {}",
        shell.cached_language.to_uppercase(),
        shell.cached_active_profile
    );

    let mined_today = cx
        .try_global::<SharedSessionMinedTerms>()
        .map(|s| s.total_mined_for_profile(&shell.cached_active_profile))
        .unwrap_or(0);
    let mined_label = format!("{mined_today} mined today");

    let right = h_flex()
        .items_center()
        .gap_1p5()
        .child(status_segment(
            "sb-ipc",
            Some(cx.theme().success),
            ipc_label,
            |this, _, cx| this.select_page(ActivePage::Extensions, cx),
            cx,
        ))
        .child(status_divider(cx))
        .child(status_segment(
            "sb-anki",
            Some(anki_dot),
            anki_label,
            |this, _, cx| this.select_page(ActivePage::Anki, cx),
            cx,
        ))
        .child(status_divider(cx))
        .child(status_segment(
            "sb-ext",
            Some(ext_dot),
            ext_label,
            |this, _, cx| this.select_page(ActivePage::Extensions, cx),
            cx,
        ))
        .child(status_divider(cx))
        .child(status_segment(
            "sb-dicts",
            None,
            dicts_label,
            |this, _, cx| this.select_page(ActivePage::Dictionaries, cx),
            cx,
        ))
        .child(status_divider(cx))
        .child(status_segment(
            "sb-profile",
            None,
            profile_label,
            |this, window, cx| this.cycle_profile(window, cx),
            cx,
        ))
        .child(status_divider(cx))
        .child(
            div()
                .px_1p5()
                .text_xs()
                .text_color(muted)
                .child(mined_label),
        )
        .child(status_divider(cx))
        .child(status_segment(
            "sb-sidebar-toggle",
            None,
            "⌘B Sidebar",
            |this, _, cx| this.toggle_sidebar(cx),
            cx,
        ))
        .child(status_divider(cx))
        .child(
            h_flex()
                .id("sb-theme-toggle")
                .items_center()
                .gap_1()
                .px_1p5()
                .py_0p5()
                .rounded_sm()
                .cursor_pointer()
                .text_xs()
                .text_color(muted)
                .hover(move |s| s.bg(hover_bg).text_color(fg))
                .child(
                    Icon::new(if is_dark {
                        IconName::Sun
                    } else {
                        IconName::Moon
                    })
                    .xsmall(),
                )
                .child(if is_dark { "Light" } else { "Dark" })
                .on_click(|_, window, cx| {
                    let next = if cx.theme().mode.is_dark() {
                        ThemeMode::Light
                    } else {
                        ThemeMode::Dark
                    };
                    Theme::change(next, Some(window), cx);
                }),
        );

    h_flex()
        .w_full()
        .h(px(28.0))
        .flex_shrink_0()
        .px_3()
        .items_center()
        .justify_between()
        .gap_2()
        .border_t_1()
        .border_color(border)
        .bg(secondary)
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .child(format!("ycdrs · Core Host · v{}", env!("CARGO_PKG_VERSION"))),
        )
        .child(right)
        .into_any_element()
}
