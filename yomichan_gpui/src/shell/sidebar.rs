use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        tag::Tag,
        v_flex,
    },
    div, px,
};

use super::{ActivePage, AppShell};

fn nav_button(
    id: &'static str,
    icon: IconName,
    label: String,
    target: ActivePage,
    active: &ActivePage,
    cx: &mut Context<AppShell>,
) -> impl IntoElement {
    let is_active = *active == target;
    let mut btn = Button::new(id)
        .w_full()
        .justify_start()
        .small()
        .icon(Icon::new(icon))
        .label(label);
    btn = if is_active { btn.primary() } else { btn.ghost() };
    btn.on_click(cx.listener(move |this, _, _, cx| {
        this.select_page(target.clone(), cx);
    }))
}

/// Renders the left navigation sidebar of [`AppShell`], including core pages and registered extensions.
pub fn render_sidebar(shell: &AppShell, cx: &mut Context<AppShell>) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    let draft_count = shell.cached_draft_count;
    let dict_count = shell.cached_dict_count;

    let mut anki_row = h_flex().w_full().items_center().gap_1p5().child(
        div().flex_1().child(nav_button(
            "nav-anki",
            IconName::Inbox,
            if draft_count > 0 {
                format!("Anki ({draft_count})")
            } else {
                "Anki".to_string()
            },
            ActivePage::Anki,
            &shell.active_page,
            cx,
        )),
    );
    if let Some(connected) = shell.anki_connected {
        let dot_color = if connected {
            cx.theme().success
        } else {
            cx.theme().danger
        };
        anki_row = anki_row.child(div().size(px(7.0)).rounded_full().bg(dot_color));
    }

    let mut ext_row = h_flex().w_full().items_center().gap_1p5().child(
        div().flex_1().child(nav_button(
            "nav-extensions",
            IconName::Layers,
            "Extensions".to_string(),
            ActivePage::Extensions,
            &shell.active_page,
            cx,
        )),
    );
    if shell.cached_ext_running_count > 0 {
        ext_row = ext_row.child(div().size(px(7.0)).rounded_full().bg(cx.theme().success));
    }

    let mut sidebar = v_flex()
        .w(px(210.0))
        .h_full()
        .p_3()
        .gap_1p5()
        .border_r_1()
        .border_color(border)
        .bg(secondary)
        .child(
            v_flex()
                .pb_2()
                .gap_0p5()
                .border_b_1()
                .border_color(border)
                .child(
                    div()
                        .text_base()
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .text_color(fg)
                        .child("yomichan_rs"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(SharedString::from(format!("IPC {}", shell.ipc_addr))),
                ),
        )
        .child(nav_button(
            "nav-search",
            IconName::Search,
            "Search".to_string(),
            ActivePage::Search,
            &shell.active_page,
            cx,
        ))
        .child(nav_button(
            "nav-dicts",
            IconName::BookOpen,
            format!("Dictionaries ({dict_count})"),
            ActivePage::Dictionaries,
            &shell.active_page,
            cx,
        ))
        .child(anki_row)
        .child(ext_row)
        .child(nav_button(
            "nav-settings",
            IconName::Settings,
            "Settings".to_string(),
            ActivePage::Settings,
            &shell.active_page,
            cx,
        ));

    if !shell.extensions.is_empty() {
        sidebar = sidebar.child(
            div()
                .pt_2()
                .text_xs()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(muted)
                .child("EXTENSIONS"),
        );
        for ext in &shell.extensions {
            let target = ActivePage::Extension(ext.id.to_string());
            let is_active = shell.active_page == target;
            let mut btn = Button::new(SharedString::from(format!("nav-ext-{}", ext.id)))
                .w_full()
                .justify_start()
                .small()
                .icon(Icon::new(IconName::Layers))
                .label(ext.title);
            btn = if is_active { btn.primary() } else { btn.ghost() };
            sidebar = sidebar.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                this.select_page(target.clone(), cx);
            })));
        }
    }

    sidebar
        .child(div().flex_1())
        .child(Tag::secondary().small().child("Core Host"))
        .into_any_element()
}
