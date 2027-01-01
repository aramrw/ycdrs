pub mod manager;

use std::path::PathBuf;

use gpui_kit::{
    AnyElement, Context, EventEmitter, InteractiveElement, IntoElement, ParentElement,
    PathPromptOptions, Render, SharedString, Styled, Window,
    assets::IconName,
    base::Disableable as _,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        notification::Notification,
        scroll::ScrollableElement,
        switch::Switch,
        tag::Tag,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use crate::drafts::default_extensions_dir;
use crate::extension::{
    ExtensionAction, ExtensionMode, ExternalExtensionManifest, install_extension_from_path,
};
use crate::toast::push_toast;

use manager::{open_with_os, should_show_restart_button};
pub use manager::{ExternalExtensionsManager, SharedExtensionsManager};

/// Events emitted by [`ExtensionsView`] when extension installation or runtime state changes.
#[derive(Clone, Debug)]
pub enum ExtensionsViewEvent {
    Changed,
}

/// Dedicated Extensions management page inside [`AppShell`].
pub struct ExtensionsView {
    ext_mgr: SharedExtensionsManager,
    ipc_addr: String,
}

impl EventEmitter<ExtensionsViewEvent> for ExtensionsView {}

impl ExtensionsView {
    pub fn new(ext_mgr: SharedExtensionsManager, ipc_addr: String, _cx: &mut Context<Self>) -> Self {
        Self { ext_mgr, ipc_addr }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let mut guard = self.ext_mgr.lock();
        guard.reload();
        guard.prune_exited();
        drop(guard);
        cx.emit(ExtensionsViewEvent::Changed);
        cx.notify();
    }

    fn install_from_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Select extension (.toml, folder, or binary)".into()),
        });

        let ext_mgr = self.ext_mgr.clone();
        let ipc_addr = self.ipc_addr.clone();

        cx.spawn_in(window, async move |this, cx| {
            let selected: Option<Vec<PathBuf>> = rx.await.ok().and_then(|r| r.ok()).flatten();
            let Some(paths) = selected.filter(|p| !p.is_empty()) else {
                return;
            };

            let ext_dir = default_extensions_dir();
            let mut installed_names = Vec::new();
            let mut errors = Vec::new();
            let mut auto_start_targets = Vec::new();

            for src in paths {
                match install_extension_from_path(&src, &ext_dir) {
                    Ok((dest, manifest)) => {
                        installed_names.push(manifest.name.clone());
                        if manifest.should_auto_start() {
                            auto_start_targets.push((dest, manifest));
                        }
                    }
                    Err(err) => errors.push(err.to_string()),
                }
            }

            {
                let mut guard = ext_mgr.lock();
                guard.reload();
                for (dest, manifest) in auto_start_targets {
                    if let Err(err) = guard.start(&dest, &manifest, &ipc_addr) {
                        errors.push(err);
                    }
                }
            }

            let _ = this.update_in(cx, |_, window, cx| {
                if !installed_names.is_empty() {
                    push_toast(
                        window,
                        cx,
                        Notification::success(format!(
                            "Installed: {}",
                            installed_names.join(", ")
                        )),
                    );
                }
                for err in errors {
                    push_toast(window, cx, Notification::error(err));
                }
                cx.emit(ExtensionsViewEvent::Changed);
                cx.notify();
            });
        })
        .detach();
    }

    fn open_extensions_folder(&self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = default_extensions_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Err(err) = open_with_os(&dir) {
            push_toast(
                window,
                cx,
                Notification::error(format!("Failed to open extensions folder: {err}")),
            );
        }
    }

    fn toggle_extension(
        &mut self,
        path: &PathBuf,
        manifest: &ExternalExtensionManifest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let res = self.ext_mgr.lock().toggle(path, manifest, &self.ipc_addr);
        match res {
            Ok(msg) => push_toast(window, cx, Notification::info(msg)),
            Err(err) => push_toast(window, cx, Notification::error(err)),
        }
        cx.emit(ExtensionsViewEvent::Changed);
        cx.notify();
    }

    fn restart_background_extension(
        &mut self,
        path: &PathBuf,
        manifest: &ExternalExtensionManifest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let res = self.ext_mgr.lock().start(path, manifest, &self.ipc_addr);
        match res {
            Ok(msg) => push_toast(window, cx, Notification::info(msg)),
            Err(err) => push_toast(window, cx, Notification::error(err)),
        }
        cx.emit(ExtensionsViewEvent::Changed);
        cx.notify();
    }

    fn toggle_enabled(
        &mut self,
        path: &PathBuf,
        next: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let res = self.ext_mgr.lock().set_enabled(path, next, &self.ipc_addr);
        match res {
            Ok(msg) => push_toast(window, cx, Notification::info(msg)),
            Err(err) => push_toast(window, cx, Notification::error(err)),
        }
        cx.emit(ExtensionsViewEvent::Changed);
        cx.notify();
    }

    fn toggle_auto_start(
        &mut self,
        path: &PathBuf,
        next: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = self.ext_mgr.lock().set_auto_start(path, next) {
            push_toast(window, cx, Notification::error(err));
        }
        cx.notify();
    }

    fn run_custom_action(
        &self,
        manifest: &ExternalExtensionManifest,
        action: &ExtensionAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let res = self
            .ext_mgr
            .lock()
            .run_action(manifest, action, &self.ipc_addr);
        match res {
            Ok(msg) => push_toast(window, cx, Notification::info(msg)),
            Err(err) => push_toast(window, cx, Notification::error(err)),
        }
    }

    fn open_manifest_file(&self, path: &PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(err) = open_with_os(path) {
            push_toast(
                window,
                cx,
                Notification::error(format!("Failed to open manifest: {err}")),
            );
        }
    }

    fn uninstall_extension(&mut self, path: &PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let res = self.ext_mgr.lock().uninstall(path);
        match res {
            Ok(msg) => push_toast(window, cx, Notification::info(msg)),
            Err(err) => push_toast(window, cx, Notification::error(err)),
        }
        cx.emit(ExtensionsViewEvent::Changed);
        cx.notify();
    }
}

fn icon_for_name(name: Option<&str>) -> Option<IconName> {
    crate::ui_actions::resolve_icon_name(name)
}

fn render_extension_card(
    idx: usize,
    path: PathBuf,
    manifest: ExternalExtensionManifest,
    running: bool,
    cx: &mut Context<ExtensionsView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let dot_color = if running {
        cx.theme().success
    } else {
        muted
    };

    let path_enable = path.clone();
    let path_toggle = path.clone();
    let path_auto = path.clone();
    let path_edit = path.clone();
    let path_uninstall = path.clone();
    let manifest_toggle = manifest.clone();

    let mut title_row = h_flex()
        .items_center()
        .gap_2()
        .child(div().size(px(8.0)).rounded_full().bg(dot_color))
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(SharedString::from(manifest.name.clone())),
        );

    if let Some(version) = manifest.version.as_deref().filter(|v| !v.is_empty()) {
        title_row = title_row.child(
            Tag::secondary()
                .small()
                .child(SharedString::from(format!("v{version}"))),
        );
    }

    if manifest.mode == ExtensionMode::Background {
        title_row = title_row.child(Tag::secondary().small().child("Background"));
    }

    let header_row = h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .child(title_row)
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(if manifest.enabled { "Enabled" } else { "Disabled" }),
                )
                .child(
                    Switch::new(("ext-enabled", idx))
                        .checked(manifest.enabled)
                        .small()
                        .accessibility_label(format!("Enable {}", manifest.name))
                        .on_click(cx.listener(move |this, next: &bool, window, cx| {
                            this.toggle_enabled(&path_enable, *next, window, cx);
                        })),
                ),
        );

    let mut action_bar = h_flex().w_full().flex_wrap().items_center().gap_2().pt_1();

    match manifest.mode {
        ExtensionMode::OnDemand => {
            let launch_label = if running {
                "Stop".to_string()
            } else {
                manifest
                    .launch_label
                    .clone()
                    .unwrap_or_else(|| "Open".to_string())
            };
            let mut toggle_btn = Button::new(("ext-launch", idx))
                .xsmall()
                .icon(Icon::new(if running {
                    IconName::Square
                } else {
                    IconName::Play
                }))
                .label(launch_label);
            toggle_btn = if running {
                toggle_btn.danger()
            } else {
                toggle_btn.primary()
            };
            if !manifest.enabled && !running {
                toggle_btn = toggle_btn.disabled(true);
            }
            action_bar = action_bar
                .child(toggle_btn.on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_extension(&path_toggle, &manifest_toggle, window, cx);
                })))
                .child(
                    Button::new(("ext-auto-start", idx))
                        .outline()
                        .xsmall()
                        .label(if manifest.auto_start {
                            "Auto-start: On"
                        } else {
                            "Auto-start: Off"
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.toggle_auto_start(&path_auto, !manifest.auto_start, window, cx);
                        })),
                );
        }
        ExtensionMode::Background => {
            let bg_status = if !manifest.enabled {
                "Disabled"
            } else if running {
                "Running in background"
            } else {
                "Stopped"
            };
            action_bar = action_bar.child(div().text_xs().text_color(muted).child(bg_status));
            if should_show_restart_button(&manifest, running) {
                action_bar = action_bar.child(
                    Button::new(("ext-restart-bg", idx))
                        .outline()
                        .xsmall()
                        .icon(Icon::new(IconName::Play))
                        .label("Restart")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.restart_background_extension(
                                &path_toggle,
                                &manifest_toggle,
                                window,
                                cx,
                            );
                        })),
                );
            }
        }
    }

    for (a_idx, action) in manifest.actions.iter().enumerate() {
        let action_clone = action.clone();
        let manifest_clone = manifest.clone();
        let mut btn = Button::new(SharedString::from(format!("ext-act-{idx}-{a_idx}")))
            .outline()
            .xsmall()
            .label(action.label.clone());
        if let Some(icon) = icon_for_name(action.icon.as_deref()) {
            btn = btn.icon(Icon::new(icon));
        }
        action_bar = action_bar.child(btn.on_click(cx.listener(move |this, _, window, cx| {
            this.run_custom_action(&manifest_clone, &action_clone, window, cx);
        })));
    }

    action_bar = action_bar
        .child(div().flex_1())
        .child(
            Button::new(("ext-edit-manifest", idx))
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::ExternalLink))
                .tooltip("Open manifest (.toml)")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_manifest_file(&path_edit, window, cx);
                })),
        )
        .child(
            Button::new(("ext-uninstall", idx))
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Trash))
                .tooltip("Remove extension")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.uninstall_extension(&path_uninstall, window, cx);
                })),
        );

    v_flex()
        .w_full()
        .h_full()
        .min_w(px(0.0))
        .gap_1p5()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(secondary)
        .child(header_row)
        .when_some(manifest.description.clone(), |el, desc| {
            el.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(SharedString::from(desc)),
            )
        })
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .truncate()
                .child(SharedString::from(manifest.command.clone())),
        )
        .child(div().flex_1())
        .child(action_bar)
        .into_any_element()
}

impl Render for ExtensionsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().background;
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let secondary = cx.theme().secondary;
        let ext_dir = default_extensions_dir().display().to_string();

        let snapshot: Vec<(PathBuf, ExternalExtensionManifest, bool)> = {
            let mut guard = self.ext_mgr.lock();
            guard.prune_exited();
            guard
                .manifests
                .iter()
                .map(|(p, m)| (p.clone(), m.clone(), guard.is_running(p)))
                .collect()
        };

        let header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                v_flex()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::new(IconName::Layers))
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(gpui_kit::FontWeight::BOLD)
                                    .text_color(fg)
                                    .child("Extensions"),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(SharedString::from(format!("Manifests folder: {ext_dir}"))),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("ext-install-btn")
                            .primary()
                            .small()
                            .icon(Icon::new(IconName::Plus))
                            .label("Install Extension…")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.install_from_picker(window, cx);
                            })),
                    )
                    .child(
                        Button::new("ext-open-folder-btn")
                            .outline()
                            .small()
                            .icon(Icon::new(IconName::FolderOpen))
                            .label("Open Folder")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_extensions_folder(window, cx);
                            })),
                    )
                    .child(
                        Button::new("ext-reload-btn")
                            .outline()
                            .small()
                            .label("Reload")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.reload(cx);
                            })),
                    ),
            );

        let mut list = v_flex().w_full().gap_3().pr_3().pb_4();
        if snapshot.is_empty() {
            list = list.child(
                v_flex()
                    .w_full()
                    .gap_1p5()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(border)
                    .bg(secondary)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(fg)
                            .child("No extensions installed"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("Click Install Extension… to add a .toml manifest, extension folder, or binary — or run `<extension> --install-extension`."),
                    ),
            );
        } else {
            let mut iter = snapshot.into_iter().enumerate();
            while let Some((idx_a, (path_a, manifest_a, running_a))) = iter.next() {
                let mut row = h_flex().w_full().gap_3().items_stretch().child(
                    div().flex_1().min_w(px(0.0)).child(render_extension_card(
                        idx_a, path_a, manifest_a, running_a, cx,
                    )),
                );
                if let Some((idx_b, (path_b, manifest_b, running_b))) = iter.next() {
                    row = row.child(
                        div().flex_1().min_w(px(0.0)).child(render_extension_card(
                            idx_b, path_b, manifest_b, running_b, cx,
                        )),
                    );
                } else {
                    row = row.child(div().flex_1().min_w(px(0.0)));
                }
                list = list.child(row);
            }
        }

        v_flex()
            .size_full()
            .min_h(px(0.0))
            .p_4()
            .gap_3()
            .bg(bg)
            .child(header)
            .child(
                div()
                    .id("extensions-scroll")
                    .w_full()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scrollbar()
                    .child(list),
            )
    }
}
