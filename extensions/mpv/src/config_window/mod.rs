mod sections;

use std::rc::Rc;

use gpui_kit::{
    App, Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    Render, Styled, Window,
    component::{ActiveTheme, scroll::ScrollableElement, v_flex},
};

use crate::config::{SharedMpvConfig, format_keybind};
use crate::mpv_ipc::MpvClient;

use sections::{
    render_action_popup_section, render_behavior_section, render_header, render_media_section,
    render_playback_section, render_trim_section,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KeybindTarget {
    TrimPopup,
    RecordClip,
    ActionPopup,
}

/// Overlay settings window (`mpv_config.json`) opened from the subtitle bar's gear button.
pub struct ConfigWindowView {
    config: SharedMpvConfig,
    mpv_client: MpvClient,
    pub(super) recording_keybind: Option<KeybindTarget>,
    focus_handle: FocusHandle,
    on_changed: Rc<dyn Fn(&mut App)>,
}

impl ConfigWindowView {
    pub fn new(
        config: SharedMpvConfig,
        mpv_client: MpvClient,
        on_changed: Rc<dyn Fn(&mut App)>,
        on_window_deactivated: Option<Rc<dyn Fn(&mut App)>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        cx.observe_window_activation(window, move |this, window, cx| {
            if window.is_window_active() {
                if window.focused(cx).is_none() {
                    window.focus(&this.focus_handle, cx);
                }
            } else if let Some(cb) = &on_window_deactivated {
                cb(cx);
            }
        })
        .detach();
        Self {
            config,
            mpv_client,
            recording_keybind: None,
            focus_handle,
            on_changed,
        }
    }

    fn apply_update(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut crate::config::MpvConfig)) {
        self.config.update(f);
        (self.on_changed)(cx);
        cx.notify();
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if ev.keystroke.key.eq_ignore_ascii_case("escape")
            && !ev.keystroke.modifiers.platform
            && !ev.keystroke.modifiers.control
            && !ev.keystroke.modifiers.alt
        {
            cx.stop_propagation();
            if self.recording_keybind.is_some() {
                self.recording_keybind = None;
                cx.notify();
            } else {
                window.remove_window();
            }
            return;
        }
        let Some(target) = self.recording_keybind else {
            return;
        };
        if let Some(spec) = format_keybind(ev) {
            self.recording_keybind = None;
            self.apply_update(cx, |cfg| match target {
                KeybindTarget::TrimPopup => cfg.trim_popup_keybind = spec,
                KeybindTarget::RecordClip => cfg.record_clip_keybind = spec,
                KeybindTarget::ActionPopup => cfg.action_popup_keybind = spec,
            });
        }
    }
}

impl Render for ConfigWindowView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let cfg = self.config.get();

        v_flex()
            .id("mpv-config-window-root")
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.handle_key_down(ev, window, cx);
            }))
            .size_full()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .p_3()
            .gap_2()
            .child(render_header(&theme))
            .child(
                v_flex()
                    .id("mpv-config-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .gap_2()
                    .child(render_trim_section(self, &cfg, &theme, cx))
                    .child(render_action_popup_section(self, &cfg, &theme, cx))
                    .child(render_media_section(&cfg, &theme, cx))
                    .child(render_playback_section(&cfg, &theme, cx))
                    .child(render_behavior_section(&cfg, &theme, cx)),
            )
    }
}
