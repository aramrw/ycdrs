use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable, Theme, ThemeMode,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::Input,
        switch::Switch,
        v_flex,
    },
    div, px,
};
use yomichan_rs::settings::core::SearchResolution;

use crate::drafts::default_drafts_path;
use crate::ui_config::{HoverPopupMode, HoverScanTrigger};

use super::{LANGUAGES, SettingsView, SettingsViewEvent};

/// Renders the page title header for [`SettingsView`].
pub fn render_header(cx: &mut Context<SettingsView>) -> AnyElement {
    let fg = cx.theme().foreground;

    h_flex()
        .items_center()
        .gap_2()
        .child(Icon::new(IconName::Settings))
        .child(
            div()
                .text_lg()
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(fg)
                .child("Settings"),
        )
        .into_any_element()
}

/// Renders the Profiles switcher and Add Profile card.
pub fn render_profiles_section(
    view: &SettingsView,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    let mut profiles_row = h_flex().w_full().flex_wrap().gap_1();
    for (idx, name) in view.profile_names.iter().enumerate() {
        let p_name = name.clone();
        let mut btn = Button::new(("profile", idx)).xsmall().label(name.clone());
        btn = if &view.active_profile == name {
            btn.primary()
        } else {
            btn.outline()
        };
        profiles_row = profiles_row.child(btn.on_click(cx.listener(move |this, _, window, cx| {
            this.switch_profile(&p_name, window, cx);
        })));
    }

    v_flex()
        .gap_2()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(fg)
                .child("Profiles"),
        )
        .child(profiles_row)
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(div().w(px(220.0)).child(Input::new(&view.new_profile_input)))
                .child(
                    Button::new("add-profile")
                        .primary()
                        .small()
                        .icon(Icon::new(IconName::Plus))
                        .label("Add Profile")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.add_profile(window, cx);
                        })),
                ),
        )
        .into_any_element()
}

/// Renders the Language & Scanning resolution card.
pub fn render_language_section(
    view: &SettingsView,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    let mut lang_row = h_flex().w_full().flex_wrap().gap_1();
    for (idx, (iso, label)) in LANGUAGES.iter().enumerate() {
        let mut btn = Button::new(("lang", idx))
            .xsmall()
            .label(format!("{label} ({iso})"));
        btn = if view.active_language == *iso {
            btn.primary()
        } else {
            btn.outline()
        };
        lang_row = lang_row.child(btn.on_click(cx.listener(move |this, _, window, cx| {
            this.set_language(iso, window, cx);
        })));
    }

    let res_row = h_flex()
        .items_center()
        .gap_1()
        .child({
            let mut b = Button::new("res-letter").xsmall().label("Letter (CJK)");
            b = if view.search_resolution == SearchResolution::Letter {
                b.primary()
            } else {
                b.outline()
            };
            b.on_click(cx.listener(|this, _, _, cx| {
                this.set_resolution(SearchResolution::Letter, cx);
            }))
        })
        .child({
            let mut b = Button::new("res-word").xsmall().label("Word (Spaced)");
            b = if view.search_resolution == SearchResolution::Word {
                b.primary()
            } else {
                b.outline()
            };
            b.on_click(cx.listener(|this, _, _, cx| {
                this.set_resolution(SearchResolution::Word, cx);
            }))
        });

    v_flex()
        .gap_2()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(fg)
                .child("Language & Scanning"),
        )
        .child(lang_row)
        .child(res_row)
        .into_any_element()
}

/// Renders a toggle switch row card for a boolean UI preference.
pub fn render_toggle_card(
    id: &'static str,
    title: &'static str,
    description: &'static str,
    accessibility_label: &'static str,
    checked: bool,
    on_toggle: impl Fn(&mut SettingsView, bool) + 'static,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_3()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            v_flex()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child(title),
                )
                .child(div().text_xs().text_color(muted).child(description)),
        )
        .child(
            Switch::new(id)
                .checked(checked)
                .small()
                .accessibility_label(accessibility_label)
                .on_click(cx.listener(move |this, next: &bool, _, cx| {
                    on_toggle(this, *next);
                    cx.emit(SettingsViewEvent::Changed);
                    cx.notify();
                })),
        )
        .into_any_element()
}

/// Renders the Hover Popups configuration card.
pub fn render_hover_popups_section(
    view: &SettingsView,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    let enabled = view.ui_settings.hover_popups_enabled();
    let trigger = view.ui_settings.hover_scan_trigger();
    let mode = view.ui_settings.hover_popup_mode();
    let max_depth = view.ui_settings.hover_max_depth();

    let triggers = [
        (HoverScanTrigger::Shift, "Shift"),
        (HoverScanTrigger::Ctrl, "Ctrl"),
        (HoverScanTrigger::Alt, "Alt"),
        (HoverScanTrigger::Auto, "Auto (No key)"),
    ];
    let mut trigger_row = h_flex().w_full().flex_wrap().items_center().gap_1();
    for (idx, (val, label)) in triggers.into_iter().enumerate() {
        let mut btn = Button::new(("hover-trigger", idx)).xsmall().label(label);
        btn = if trigger == val {
            btn.primary()
        } else {
            btn.outline()
        };
        trigger_row = trigger_row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
            this.ui_settings.set_hover_scan_trigger(val);
            cx.emit(SettingsViewEvent::Changed);
            cx.notify();
        })));
    }

    let modes = [
        (HoverPopupMode::Auto, "Auto"),
        (HoverPopupMode::Hybrid, "Hybrid"),
        (HoverPopupMode::InWindow, "In-Window"),
        (HoverPopupMode::FloatingWindow, "Floating"),
    ];
    let mut mode_row = h_flex().w_full().flex_wrap().items_center().gap_1();
    for (idx, (val, label)) in modes.into_iter().enumerate() {
        let mut btn = Button::new(("hover-mode", idx)).xsmall().label(label);
        btn = if mode == val {
            btn.primary()
        } else {
            btn.outline()
        };
        mode_row = mode_row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
            this.ui_settings.set_hover_popup_mode(val);
            cx.emit(SettingsViewEvent::Changed);
            cx.notify();
        })));
    }

    let depths = [1u8, 2, 4, 6];
    let mut depth_row = h_flex().w_full().flex_wrap().items_center().gap_1();
    for (idx, depth) in depths.into_iter().enumerate() {
        let mut btn = Button::new(("hover-depth", idx))
            .xsmall()
            .label(format!("{depth}"));
        btn = if max_depth == depth {
            btn.primary()
        } else {
            btn.outline()
        };
        depth_row = depth_row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
            this.ui_settings.set_hover_max_depth(depth);
            cx.emit(SettingsViewEvent::Changed);
            cx.notify();
        })));
    }

    v_flex()
        .w_full()
        .gap_2p5()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(fg)
                                .child("Hover Popups"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child("Enable hover lookup popups in Search and nested popups."),
                        ),
                )
                .child(
                    Switch::new("toggle-hover-popups")
                        .checked(enabled)
                        .small()
                        .accessibility_label("Enable hover lookup popups")
                        .on_click(cx.listener(|this, next: &bool, _, cx| {
                            this.ui_settings.set_hover_popups_enabled(*next);
                            cx.emit(SettingsViewEvent::Changed);
                            cx.notify();
                        })),
                ),
        )
        .child(
            v_flex()
                .gap_1()
                .child(div().text_xs().text_color(muted).child("Scan Trigger"))
                .child(trigger_row),
        )
        .child(
            v_flex()
                .gap_1()
                .child(div().text_xs().text_color(muted).child("Popup Display"))
                .child(mode_row)
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("Auto uses Hybrid on macOS/Windows and In-Window on Linux."),
                ),
        )
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("Max Nesting Depth"),
                )
                .child(depth_row),
        )
        .into_any_element()
}

/// Renders the Backup & Restore card with JSON Export and Import buttons.
pub fn render_backup_section(cx: &mut Context<SettingsView>) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;

    v_flex()
        .gap_2()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(fg)
                .child("Backup & Restore"),
        )
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .child("Export or import all profiles, dictionary settings, groups, and Anki configuration as a single JSON file (dictionaries are excluded)."),
        )
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new("settings-export")
                        .outline()
                        .small()
                        .icon(Icon::new(IconName::Download))
                        .label("Export Settings…")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.export_settings(window, cx);
                        })),
                )
                .child(
                    Button::new("settings-import")
                        .outline()
                        .small()
                        .icon(Icon::new(IconName::Upload))
                        .label("Import Settings…")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.import_settings(window, cx);
                        })),
                ),
        )
        .into_any_element()
}

/// Renders the Appearance & Storage diagnostics card.
pub fn render_storage_section(
    view: &SettingsView,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let is_dark = cx.theme().mode.is_dark();

    let db_path = view.ycd.0.read().db_path().display().to_string();
    let drafts_path = default_drafts_path().display().to_string();

    v_flex()
        .gap_1()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(IconName::Database))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(fg)
                                .child("Appearance & Storage"),
                        ),
                )
                .child(
                    Button::new("settings-theme-toggle")
                        .outline()
                        .xsmall()
                        .icon(Icon::new(if is_dark {
                            IconName::Sun
                        } else {
                            IconName::Moon
                        }))
                        .label(if is_dark {
                            "Switch to Light"
                        } else {
                            "Switch to Dark"
                        })
                        .on_click(|_, window, cx| {
                            let next = if cx.theme().mode.is_dark() {
                                ThemeMode::Light
                            } else {
                                ThemeMode::Dark
                            };
                            Theme::change(next, Some(window), cx);
                        }),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .child(SharedString::from(format!("Database: {db_path}"))),
        )
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .child(SharedString::from(format!("Drafts DB: {drafts_path}"))),
        )
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .child(SharedString::from(format!("TCP IPC: {}", view.ipc_addr))),
        )
        .into_any_element()
}
