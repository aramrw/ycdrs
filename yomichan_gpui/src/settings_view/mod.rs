mod extensions_section;
mod sections;

use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement,
    Render, Styled, Window,
    component::{
        ActiveTheme,
        input::InputState,
        notification::Notification,
        scroll::ScrollableElement,
        v_flex,
    },
    div, px,
};
use yomichan_rs::settings::core::SearchResolution;

use crate::extension::ExternalExtensionManifest;
use crate::service::SharedYomichan;
use crate::toast::push_toast;
use crate::ui_config::SharedUiSettings;

use extensions_section::{ExternalExtensionsManager, render_extensions_section};
use sections::{
    render_header, render_language_section, render_profiles_section, render_storage_section,
    render_toggle_card,
};

const LANGUAGES: [(&str, &str); 6] = [
    ("ja", "Japanese"),
    ("en", "English"),
    ("de", "German"),
    ("es", "Spanish"),
    ("zh", "Chinese"),
    ("ko", "Korean"),
];

/// Events emitted by [`SettingsView`] when profiles, language, or UI settings change.
#[derive(Clone, Debug)]
pub enum SettingsViewEvent {
    Changed,
}

/// Settings & Extensions page: profiles, language, search resolution, Anki queueing default,
/// theme, storage info, and external IPC extension launcher.
pub struct SettingsView {
    ycd: SharedYomichan,
    ui_settings: SharedUiSettings,
    ipc_addr: String,
    profile_names: Vec<String>,
    active_profile: String,
    active_language: String,
    search_resolution: SearchResolution,
    new_profile_input: Entity<InputState>,
    ext_mgr: ExternalExtensionsManager,
}

impl EventEmitter<SettingsViewEvent> for SettingsView {}

impl SettingsView {
    pub fn new(
        ycd: SharedYomichan,
        ui_settings: SharedUiSettings,
        ipc_addr: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let new_profile_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("New profile name…"));
        let mut ext_mgr = ExternalExtensionsManager::default();
        ext_mgr.reload();

        let mut view = Self {
            ycd,
            ui_settings,
            ipc_addr,
            profile_names: Vec::new(),
            active_profile: "Default".to_string(),
            active_language: "ja".to_string(),
            search_resolution: SearchResolution::Letter,
            new_profile_input,
            ext_mgr,
        };
        view.sync_from_options();
        view
    }

    pub fn sync_from_options(&mut self) {
        let guard = self.ycd.0.read();
        let opts_ptr = guard.options();
        let opts = opts_ptr.read();
        self.profile_names = opts.profiles.keys().cloned().collect();
        self.active_profile = opts
            .profiles
            .get_index(opts.current_profile)
            .map(|(k, _)| k.clone())
            .unwrap_or_else(|| "Default".to_string());
        drop(opts);

        self.active_language = guard.language().unwrap_or_else(|_| "ja".to_string());
        self.search_resolution = guard
            .with_profile(|p| p.options().translation.search_resolution)
            .unwrap_or(SearchResolution::Letter);
    }

    pub fn reload_manifests(&mut self) {
        self.ext_mgr.reload();
    }

    pub(crate) fn toggle_extension(
        &mut self,
        manifest: &ExternalExtensionManifest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let msg = self.ext_mgr.toggle(manifest, &self.ipc_addr);
        if msg.starts_with("Failed") {
            push_toast(window, cx, Notification::error(msg));
        } else {
            push_toast(window, cx, Notification::info(msg));
        }
        cx.notify();
    }

    fn switch_profile(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let guard = self.ycd.0.read();
        {
            let opts_ptr = guard.options();
            let mut opts = opts_ptr.write();
            if let Some(idx) = opts.profiles.get_index_of(name) {
                opts.current_profile = idx;
            }
        }
        let _ = guard.save_settings();
        drop(guard);
        self.sync_from_options();
        push_toast(
            window,
            cx,
            Notification::success(format!("Switched to profile '{name}'.")),
        );
        cx.emit(SettingsViewEvent::Changed);
        cx.notify();
    }

    fn add_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.new_profile_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        let guard = self.ycd.0.read();
        {
            let opts_ptr = guard.options();
            let mut opts = opts_ptr.write();
            if !opts.profiles.contains_key(&name) {
                let _ = opts.create_new_profile(&name);
            }
            if let Some(idx) = opts.profiles.get_index_of(&name) {
                opts.current_profile = idx;
            }
        }
        let _ = guard.save_settings();
        drop(guard);
        self.new_profile_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.sync_from_options();
        push_toast(
            window,
            cx,
            Notification::success(format!("Created profile '{name}'.")),
        );
        cx.emit(SettingsViewEvent::Changed);
        cx.notify();
    }

    fn set_language(&mut self, iso: &str, window: &mut Window, cx: &mut Context<Self>) {
        let guard = self.ycd.0.read();
        let _ = guard.set_language(iso);
        let _ = guard.save_settings();
        drop(guard);
        self.sync_from_options();
        push_toast(
            window,
            cx,
            Notification::success(format!("Active language set to '{iso}'.")),
        );
        cx.emit(SettingsViewEvent::Changed);
        cx.notify();
    }

    fn set_resolution(&mut self, resolution: SearchResolution, cx: &mut Context<Self>) {
        let guard = self.ycd.0.read();
        let _ = guard.set_search_resolution(resolution);
        let _ = guard.save_settings();
        drop(guard);
        self.sync_from_options();
        cx.emit(SettingsViewEvent::Changed);
        cx.notify();
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().background;
        let queue_default = self.ui_settings.queue_notes_by_default();
        let popup_mode = self.ui_settings.popup_mode();

        self.ext_mgr.prune_exited();
        let ext_section = render_extensions_section(&self.ext_mgr, cx);

        let content = v_flex()
            .w_full()
            .gap_3()
            .pr_3()
            .child(render_profiles_section(self, cx))
            .child(render_language_section(self, cx))
            .child(render_toggle_card(
                "toggle-queue-default",
                "Save notes to Drafts by default",
                "Keep added cards inside yomichan_rs until you push them from the Anki tab.",
                "Save notes to Drafts by default",
                queue_default,
                |this, next| this.ui_settings.set_queue_notes_by_default(next),
                cx,
            ))
            .child(render_toggle_card(
                "toggle-popup-mode",
                "Floating Popup Mode (mpv / extensions)",
                "Show a floating dictionary popup above mpv subtitles instead of updating Search. Also activates automatically when the main window is closed.",
                "Floating Popup Mode",
                popup_mode,
                |this, next| this.ui_settings.set_popup_mode(next),
                cx,
            ))
            .child(ext_section)
            .child(render_storage_section(self, cx));

        v_flex()
            .size_full()
            .min_h(px(0.0))
            .p_4()
            .gap_3()
            .bg(bg)
            .child(render_header(cx))
            .child(
                div()
                    .id("settings-scroll")
                    .w_full()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scrollbar()
                    .child(content),
            )
    }
}
