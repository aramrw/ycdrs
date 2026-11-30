use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::{AnyView, App, Window};
use serde::{Deserialize, Serialize};
use yomichan_ipc::PopupAnchor;

use crate::drafts::PendingNotesDb;
use crate::popup_view::{PopupCallbacks, PopupController};
use crate::service::{LookupOutcome, SharedYomichan};
use crate::ui_config::SharedUiSettings;

/// Host services passed into in-process UI page extensions.
#[derive(Clone)]
pub struct HostContext {
    pub ycd: SharedYomichan,
    pub drafts: PendingNotesDb,
    pub ui_settings: SharedUiSettings,
    pub ipc_addr: String,
    pub open_search: Arc<dyn Fn(String, &mut Window, &mut App) + Send + Sync>,
    pub popup: PopupController,
    pub popup_callbacks: PopupCallbacks,
}

impl HostContext {
    /// Opens or updates the host's reusable floating dictionary popup.
    pub fn show_popup(
        &self,
        outcome: LookupOutcome,
        sentence: Option<String>,
        anchor: Option<PopupAnchor>,
        cx: &mut App,
    ) {
        self.popup.show_or_update(
            &self.ycd,
            &self.drafts,
            &self.ui_settings,
            &self.popup_callbacks,
            outcome,
            sentence,
            anchor,
            cx,
        );
    }

    /// Hides the host's floating dictionary popup (`force = false` respects user pinning).
    pub fn hide_popup(&self, force: bool, cx: &mut App) {
        self.popup.hide(force, cx);
    }
}

/// Trait implemented by native Rust GPUI page extensions (e.g. `subs2s_gui`, an EPUB reader,
/// or custom study dashboards) to add a sidebar page inside `yomichan-app`'s [`AppShell`].
pub trait YomichanPageExtension: Send + Sync + 'static {
    /// Unique identifier for this extension tab.
    fn id(&self) -> &'static str;
    /// Display title shown in the sidebar navigation.
    fn title(&self) -> &'static str;
    /// Builds the root GPUI view for this extension page.
    fn build(&self, host: HostContext, window: &mut Window, cx: &mut App) -> AnyView;
}

/// Manifest (`*.toml`) describing an out-of-process IPC extension (e.g. media overlay,
/// OCR daemon, reader bridge) placed in `default_extensions_dir()`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalExtensionManifest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub auto_start: bool,
}

/// Loads all valid `*.toml` external extension manifests from `dir`.
pub fn load_external_manifests(dir: &Path) -> Vec<(PathBuf, ExternalExtensionManifest)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut manifests = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        match fs::read_to_string(&path)
            .ok()
            .and_then(|raw| toml::from_str::<ExternalExtensionManifest>(&raw).ok())
        {
            Some(manifest) => manifests.push((path, manifest)),
            None => tracing::warn!("Skipping invalid extension manifest: {}", path.display()),
        }
    }

    manifests.sort_by(|a, b| a.1.name.cmp(&b.1.name));
    manifests
}

#[cfg(test)]
mod tests {
    use super::ExternalExtensionManifest;

    #[test]
    fn parses_extension_manifest_toml() {
        let raw = r#"
name = "Example Overlay"
description = "Interactive lookup extension"
command = "example-yomichan-ext"
args = ["--auto-hover"]
auto_start = false
"#;
        let parsed: ExternalExtensionManifest = toml::from_str(raw).expect("parse toml");
        assert_eq!(parsed.name, "Example Overlay");
        assert_eq!(parsed.command, "example-yomichan-ext");
        assert_eq!(parsed.args, vec!["--auto-hover"]);
        assert!(!parsed.auto_start);
    }
}
