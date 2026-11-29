use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Child, Command};

use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants as _},
        h_flex,
        tag::Tag,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
};

use crate::drafts::default_extensions_dir;
use crate::extension::{ExternalExtensionManifest, load_external_manifests};

use super::SettingsView;

/// Manages discovery and lifecycle of out-of-process TCP IPC extension processes.
#[derive(Default)]
pub struct ExternalExtensionsManager {
    pub manifests: Vec<(PathBuf, ExternalExtensionManifest)>,
    pub running_procs: HashMap<String, Child>,
}

impl Drop for ExternalExtensionsManager {
    fn drop(&mut self) {
        for (_, mut child) in self.running_procs.drain() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl ExternalExtensionsManager {
    pub fn reload(&mut self) {
        let dir = default_extensions_dir();
        self.manifests = load_external_manifests(&dir);
    }

    pub fn prune_exited(&mut self) {
        let names: Vec<String> = self.running_procs.keys().cloned().collect();
        for name in names {
            if let Some(child) = self.running_procs.get_mut(&name) {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    self.running_procs.remove(&name);
                }
            }
        }
    }

    pub fn toggle(&mut self, manifest: &ExternalExtensionManifest, ipc_addr: &str) -> String {
        if let Some(mut child) = self.running_procs.remove(&manifest.name) {
            let _ = child.kill();
            let _ = child.wait();
            return format!("Stopped extension '{}'.", manifest.name);
        }

        match Command::new(&manifest.command)
            .args(&manifest.args)
            .env("YOMICHAN_IPC_ADDR", ipc_addr)
            .spawn()
        {
            Ok(child) => {
                self.running_procs.insert(manifest.name.clone(), child);
                format!("Started extension '{}'.", manifest.name)
            }
            Err(err) => format!("Failed to launch '{}': {err}", manifest.command),
        }
    }
}

/// Renders the External IPC Extensions card inside [`SettingsView`].
pub fn render_extensions_section(
    ext_mgr: &ExternalExtensionsManager,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let secondary = cx.theme().secondary;
    let ext_dir = default_extensions_dir().display().to_string();

    let mut ext_col = v_flex().w_full().gap_2();
    if ext_mgr.manifests.is_empty() {
        ext_col = ext_col.child(
            div()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(border)
                .bg(secondary)
                .text_xs()
                .text_color(muted)
                .child(SharedString::from(format!(
                    "No extension manifests found. Place *.toml files in: {ext_dir}"
                ))),
        );
    } else {
        for (idx, (_, manifest)) in ext_mgr.manifests.iter().enumerate() {
            let running = ext_mgr.running_procs.contains_key(&manifest.name);
            let m_clone = manifest.clone();
            let mut btn = Button::new(("ext-toggle", idx))
                .xsmall()
                .icon(Icon::new(if running {
                    IconName::Square
                } else {
                    IconName::Play
                }))
                .label(if running { "Stop" } else { "Launch" });
            btn = if running { btn.danger() } else { btn.primary() };

            ext_col = ext_col.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .p_2p5()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .bg(secondary)
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .text_color(fg)
                                            .child(SharedString::from(manifest.name.clone())),
                                    )
                                    .child(
                                        Tag::secondary()
                                            .small()
                                            .child(SharedString::from(manifest.command.clone())),
                                    ),
                            )
                            .when_some(manifest.description.clone(), |el, desc| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(SharedString::from(desc)),
                                )
                            }),
                    )
                    .child(btn.on_click(cx.listener(move |this, _, window, cx| {
                        this.toggle_extension(&m_clone, window, cx);
                    }))),
            );
        }
    }

    v_flex()
        .gap_2()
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
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child("External IPC Extensions"),
                )
                .child(
                    Button::new("reload-exts")
                        .outline()
                        .xsmall()
                        .label("Reload")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.reload_manifests();
                            cx.notify();
                        })),
                ),
        )
        .child(ext_col)
        .into_any_element()
}
