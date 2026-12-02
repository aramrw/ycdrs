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

fn default_true() -> bool {
    true
}

/// Execution model declared by an external IPC extension manifest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionMode {
    /// Launched and stopped explicitly by the user (or via `auto_start = true`).
    #[default]
    OnDemand,
    /// Runs automatically in the background whenever `enabled = true`.
    Background,
}

/// Declarative custom button rendered on an extension's card in the Extensions page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionAction {
    pub label: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub open_path: Option<String>,
}

/// Manifest (`*.toml`) describing an out-of-process IPC extension (e.g. media overlay,
/// OCR daemon, reader bridge) placed in `default_extensions_dir()`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalExtensionManifest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub mode: ExtensionMode,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default)]
    pub launch_label: Option<String>,
    #[serde(default)]
    pub actions: Vec<ExtensionAction>,
}

impl ExternalExtensionManifest {
    /// Returns `true` if this extension should start automatically when `yomichan-app` launches.
    pub fn should_auto_start(&self) -> bool {
        self.enabled && (self.mode == ExtensionMode::Background || self.auto_start)
    }
}

/// Persists `manifest` as pretty-printed TOML at `path`.
pub fn save_external_manifest(
    path: &Path,
    manifest: &ExternalExtensionManifest,
) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let raw = toml::to_string_pretty(manifest)?;
    fs::write(path, raw)?;
    Ok(())
}

fn sanitize_slug(raw: &str) -> String {
    let mut slug = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            slug.push(ch.to_ascii_lowercase());
        } else if ch.is_whitespace() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let trimmed = slug.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "extension".to_string()
    } else {
        trimmed
    }
}

fn resolve_relative_command(manifest: &mut ExternalExtensionManifest, base_dir: &Path) {
    let cmd_path = Path::new(&manifest.command);
    if cmd_path.is_relative() {
        let candidate = base_dir.join(cmd_path);
        if candidate.exists() {
            let resolved = candidate.canonicalize().unwrap_or(candidate);
            manifest.command = resolved.to_string_lossy().into_owned();
        }
    }
}

/// Installs an external extension from a `.toml` manifest, a directory containing `extension.toml`,
/// or a standalone executable file, writing the normalized manifest into `extensions_dir`.
pub fn install_extension_from_path(
    src: &Path,
    extensions_dir: &Path,
) -> anyhow::Result<(PathBuf, ExternalExtensionManifest)> {
    fs::create_dir_all(extensions_dir)?;

    if src.is_dir() {
        let manifest_src = src.join("extension.toml");
        if !manifest_src.is_file() {
            anyhow::bail!(
                "Directory '{}' does not contain extension.toml",
                src.display()
            );
        }
        let raw = fs::read_to_string(&manifest_src)?;
        let mut manifest: ExternalExtensionManifest = toml::from_str(&raw)?;
        resolve_relative_command(&mut manifest, src);
        let dir_slug = src
            .file_name()
            .and_then(|s| s.to_str())
            .map(sanitize_slug)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| sanitize_slug(&manifest.name));
        let dest = extensions_dir.join(format!("{dir_slug}.toml"));
        save_external_manifest(&dest, &manifest)?;
        return Ok((dest, manifest));
    }

    if src.extension().and_then(|e| e.to_str()) == Some("toml") {
        let raw = fs::read_to_string(src)?;
        let mut manifest: ExternalExtensionManifest = toml::from_str(&raw)?;
        if let Some(parent) = src.parent() {
            resolve_relative_command(&mut manifest, parent);
        }
        let file_name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("{}.toml", sanitize_slug(&manifest.name)));
        let dest = extensions_dir.join(file_name);
        save_external_manifest(&dest, &manifest)?;
        return Ok((dest, manifest));
    }

    if !src.is_file() {
        anyhow::bail!("Extension path does not exist: {}", src.display());
    }

    let resolved = src.canonicalize().unwrap_or_else(|_| src.to_path_buf());
    let stem = resolved
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("extension");
    let slug = sanitize_slug(stem);
    let manifest = ExternalExtensionManifest {
        name: stem.to_string(),
        description: None,
        version: None,
        command: resolved.to_string_lossy().into_owned(),
        args: Vec::new(),
        mode: ExtensionMode::OnDemand,
        enabled: true,
        auto_start: false,
        launch_label: None,
        actions: Vec::new(),
    };
    let dest = extensions_dir.join(format!("{slug}.toml"));
    save_external_manifest(&dest, &manifest)?;
    Ok((dest, manifest))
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
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{
        ExtensionAction, ExtensionMode, ExternalExtensionManifest, install_extension_from_path,
        load_external_manifests, save_external_manifest,
    };

    fn unique_temp_dir(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "yomichan_ext_test_{label}_{}_{}",
            std::process::id(),
            nanos
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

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
        assert_eq!(parsed.mode, ExtensionMode::OnDemand);
        assert!(parsed.enabled);
        assert!(!parsed.auto_start);
        assert!(parsed.actions.is_empty());
        assert!(!parsed.should_auto_start());
    }

    #[test]
    fn parses_background_mode_and_should_auto_start() {
        let raw = r#"
name = "Clipboard Watcher"
command = "/usr/local/bin/yomichan-clip"
mode = "background"
enabled = true
"#;
        let mut parsed: ExternalExtensionManifest = toml::from_str(raw).expect("parse toml");
        assert_eq!(parsed.mode, ExtensionMode::Background);
        assert!(parsed.enabled);
        assert!(parsed.should_auto_start());

        parsed.enabled = false;
        assert!(!parsed.should_auto_start());
    }

    #[test]
    fn saves_and_reloads_manifest_with_actions() {
        let dir = unique_temp_dir("roundtrip");
        let path = dir.join("mpv.toml");
        let manifest = ExternalExtensionManifest {
            name: "mpv Subtitle Overlay".to_string(),
            description: Some("Subtitle lookup".to_string()),
            version: Some("0.1.0".to_string()),
            command: "/usr/local/bin/yomichan-mpv".to_string(),
            args: Vec::new(),
            mode: ExtensionMode::OnDemand,
            enabled: true,
            auto_start: false,
            launch_label: Some("Open".to_string()),
            actions: vec![ExtensionAction {
                label: "Config".to_string(),
                icon: Some("settings".to_string()),
                args: vec!["--config".to_string()],
                open_path: None,
            }],
        };

        save_external_manifest(&path, &manifest).expect("save manifest");
        let loaded = load_external_manifests(&dir);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].0, path);
        assert_eq!(loaded[0].1, manifest);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn installs_from_toml_directory_and_binary() {
        let root = unique_temp_dir("install");
        let src_dir = root.join("src");
        let ext_dir = root.join("exts");
        fs::create_dir_all(&src_dir).expect("create src");

        // 1. From .toml with relative command
        let bin_in_src = src_dir.join("my-ext-bin");
        fs::write(&bin_in_src, "#!/bin/sh\n").expect("write bin");
        let toml_src = src_dir.join("custom.toml");
        fs::write(
            &toml_src,
            "name = \"Custom\"\ncommand = \"my-ext-bin\"\n",
        )
        .expect("write toml");
        let (dest_toml, m_toml) =
            install_extension_from_path(&toml_src, &ext_dir).expect("install toml");
        assert_eq!(dest_toml, ext_dir.join("custom.toml"));
        assert_eq!(
            m_toml.command,
            bin_in_src
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .as_ref()
        );

        // 2. From bundle directory containing extension.toml
        let bundle = src_dir.join("My Bundle");
        fs::create_dir_all(&bundle).expect("create bundle");
        let bundle_bin = bundle.join("runner");
        fs::write(&bundle_bin, "#!/bin/sh\n").expect("write bundle bin");
        fs::write(
            bundle.join("extension.toml"),
            "name = \"Bundle Ext\"\ncommand = \"runner\"\nmode = \"background\"\n",
        )
        .expect("write bundle manifest");
        let (dest_bundle, m_bundle) =
            install_extension_from_path(&bundle, &ext_dir).expect("install bundle");
        assert_eq!(dest_bundle, ext_dir.join("my-bundle.toml"));
        assert_eq!(m_bundle.mode, ExtensionMode::Background);
        assert_eq!(
            m_bundle.command,
            bundle_bin
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .as_ref()
        );

        // 3. From raw binary file
        let raw_bin = src_dir.join("Raw Tool");
        fs::write(&raw_bin, "#!/bin/sh\n").expect("write raw bin");
        let (dest_bin, m_bin) =
            install_extension_from_path(&raw_bin, &ext_dir).expect("install binary");
        assert_eq!(dest_bin, ext_dir.join("raw-tool.toml"));
        assert_eq!(m_bin.name, "Raw Tool");
        assert_eq!(m_bin.mode, ExtensionMode::OnDemand);
        assert!(m_bin.enabled);

        let _ = fs::remove_dir_all(&root);
    }
}
