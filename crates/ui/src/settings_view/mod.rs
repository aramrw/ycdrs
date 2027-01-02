mod sections;

use std::path::PathBuf;

use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement,
    PathPromptOptions, Render, Styled, Window,
    component::{
        ActiveTheme, h_flex,
        input::InputState,
        notification::Notification,
        scroll::ScrollableElement,
        v_flex,
    },
    div, px,
};
use yomichan_rs::settings::core::SearchResolution;

use crate::drafts::default_data_dir;
use crate::service::SharedYomichan;
use crate::settings_backup::{
    DEFAULT_EXPORT_FILENAME, export_settings_to_path, import_settings_from_path,
};
use crate::toast::push_toast;
use crate::ui_config::SharedUiSettings;

use sections::{
    render_backup_section, render_header, render_hover_popups_section, render_language_section,
    render_profiles_section, render_storage_section, render_toggle_card,
};

fn default_export_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        if !profile.is_empty() {
            return PathBuf::from(profile);
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home);
        }
    }
    default_data_dir()
}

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

/// Settings page: profiles, language, search resolution, Anki queueing default,
/// theme, and storage diagnostics.
pub struct SettingsView {
    ycd: SharedYomichan,
    ui_settings: SharedUiSettings,
    ipc_addr: String,
    profile_names: Vec<String>,
    active_profile: String,
    active_language: String,
    search_resolution: SearchResolution,
    new_profile_input: Entity<InputState>,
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

        let mut view = Self {
            ycd,
            ui_settings,
            ipc_addr,
            profile_names: Vec::new(),
            active_profile: "Default".to_string(),
            active_language: "ja".to_string(),
            search_resolution: SearchResolution::Letter,
            new_profile_input,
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

    pub(super) fn export_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_new_path(&default_export_dir(), Some(DEFAULT_EXPORT_FILENAME));
        let ycd = self.ycd.clone();
        let ui_settings = self.ui_settings.clone();

        cx.spawn_in(window, async move |this, cx| {
            let selected: Option<PathBuf> = rx.await.ok().and_then(|r| r.ok()).flatten();
            let Some(path) = selected else {
                return;
            };

            let result = export_settings_to_path(&ycd, &ui_settings, &path);
            let _ = this.update_in(cx, |_, window, cx| match result {
                Ok(backup) => {
                    let filename = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(DEFAULT_EXPORT_FILENAME);
                    push_toast(
                        window,
                        cx,
                        Notification::success(format!(
                            "Exported settings ({} profile(s)) to {filename}.",
                            backup.yomichan_options.profiles.len()
                        )),
                    );
                }
                Err(err) => {
                    push_toast(
                        window,
                        cx,
                        Notification::error(format!("Failed to export settings: {err}")),
                    );
                }
            });
        })
        .detach();
    }

    pub(super) fn import_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select Settings Backup (.json)".into()),
        });
        let ycd = self.ycd.clone();
        let ui_settings = self.ui_settings.clone();

        cx.spawn_in(window, async move |this, cx| {
            let selected: Option<PathBuf> = rx
                .await
                .ok()
                .and_then(|r| r.ok())
                .flatten()
                .and_then(|mut p| p.drain(..1).next());
            let Some(path) = selected else {
                return;
            };

            let result = import_settings_from_path(&ycd, &ui_settings, &path);
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(backup) => {
                    this.sync_from_options();
                    crate::apply_app_theme(this.ui_settings.theme(), cx);
                    push_toast(
                        window,
                        cx,
                        Notification::success(format!(
                            "Imported settings ({} profile(s)).",
                            backup.yomichan_options.profiles.len()
                        )),
                    );
                    cx.emit(SettingsViewEvent::Changed);
                    cx.notify();
                }
                Err(err) => {
                    push_toast(
                        window,
                        cx,
                        Notification::error(format!("Failed to import settings: {err}")),
                    );
                }
            });
        })
        .detach();
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().background;
        let queue_default = self.ui_settings.queue_notes_by_default();

        let content = v_flex()
            .w_full()
            .gap_3()
            .pr_3()
            .pb_4()
            .child(
                h_flex()
                    .w_full()
                    .gap_3()
                    .items_stretch()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(render_profiles_section(self, cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(render_language_section(self, cx)),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_3()
                    .items_stretch()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(render_hover_popups_section(self, cx)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap_3()
                            .child(render_toggle_card(
                                "toggle-queue-default",
                                "Save notes to Drafts by default",
                                "Keep added cards inside ycdrs until you push them from the Anki tab.",
                                "Save notes to Drafts by default",
                                queue_default,
                                |this, next| this.ui_settings.set_queue_notes_by_default(next),
                                cx,
                            ))
                            .child(render_backup_section(cx)),
                    ),
            )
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
