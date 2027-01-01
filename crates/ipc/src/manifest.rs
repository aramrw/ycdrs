use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::paths::default_extensions_dir;

/// Errors returned when loading, serializing, or installing extension manifests.
#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("manifest I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse manifest TOML: {0}")]
    TomlDeserialize(#[from] toml::de::Error),
    #[error("failed to serialize manifest TOML: {0}")]
    TomlSerialize(#[from] toml::ser::Error),
    #[error("directory '{0}' does not contain extension.toml")]
    MissingBundleManifest(PathBuf),
    #[error("extension path does not exist: '{0}'")]
    PathNotFound(PathBuf),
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
/// OCR daemon, reader bridge) placed in [`default_extensions_dir`].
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
    /// Returns `true` if this extension should start automatically when `ycdrs` launches.
    pub fn should_auto_start(&self) -> bool {
        self.enabled && (self.mode == ExtensionMode::Background || self.auto_start)
    }
}

fn normalize_manifest_name(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

fn parse_semver_tuple(version: Option<&str>) -> (u64, u64, u64) {
    let Some(raw) = version else {
        return (0, 0, 0);
    };
    let clean = raw
        .trim()
        .trim_start_matches('v')
        .split(['-', '+'])
        .next()
        .unwrap_or("");
    let mut parts = clean.split('.');
    let major = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (major, minor, patch)
}

fn canonical_command_str(cmd: &str) -> Option<String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(trimmed);
    path.canonicalize()
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .or_else(|| Some(trimmed.to_string()))
}

fn manifest_rank(path: &Path, manifest: &ExternalExtensionManifest) -> ((u64, u64, u64), bool, bool, SystemTime) {
    let ver = parse_semver_tuple(manifest.version.as_deref());
    let cmd_exists = Path::new(&manifest.command).is_file();
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let prefers_ycdrs = stem.starts_with("ycdrs-");
    let mtime = fs::metadata(path)
        .and_then(|m| m.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH);
    (ver, cmd_exists, prefers_ycdrs, mtime)
}

/// Removes any *other* `*.toml` manifest in `extensions_dir` sharing the same normalized
/// `name` or canonical `command` path as `manifest`, preventing duplicate entries after
/// renames/upgrades (e.g. `yomichan-mpv.toml` -> `ycdrs-mpv.toml`).
fn dedup_existing_manifests_for_install(
    extensions_dir: &Path,
    dest: &Path,
    manifest: &ExternalExtensionManifest,
) {
    let Ok(entries) = fs::read_dir(extensions_dir) else {
        return;
    };
    let target_name = normalize_manifest_name(&manifest.name);
    let target_cmd = canonical_command_str(&manifest.command);

    for entry in entries.flatten() {
        let path = entry.path();
        if path == dest || path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(existing) = toml::from_str::<ExternalExtensionManifest>(&raw) else {
            continue;
        };
        let same_name = !target_name.is_empty() && normalize_manifest_name(&existing.name) == target_name;
        let same_cmd = target_cmd
            .as_deref()
            .is_some_and(|cmd| canonical_command_str(&existing.command).as_deref() == Some(cmd));
        if same_name || same_cmd {
            tracing::info!(
                "Replacing superseded extension manifest {} with {}",
                path.display(),
                dest.display()
            );
            let _ = fs::remove_file(&path);
        }
    }
}

/// Persists `manifest` as pretty-printed TOML at `path`.
pub fn save_external_manifest(
    path: &Path,
    manifest: &ExternalExtensionManifest,
) -> Result<(), ManifestError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let raw = toml::to_string_pretty(manifest)?;
    fs::write(path, raw)?;
    Ok(())
}

/// Convenience helper for extension binaries implementing `--install-extension`.
///
/// If `manifest.command` is empty, it is populated with the canonical path to
/// `std::env::current_exe()`. Any older manifest in [`default_extensions_dir`] with the
/// same name or binary path is replaced so duplicates cannot accumulate.
pub fn install_current_exe_manifest(
    slug: &str,
    mut manifest: ExternalExtensionManifest,
) -> Result<PathBuf, ManifestError> {
    if manifest.command.is_empty() {
        let exe = std::env::current_exe()?;
        let resolved = exe.canonicalize().unwrap_or(exe);
        manifest.command = resolved.to_string_lossy().into_owned();
    }
    let file_name = if slug.ends_with(".toml") {
        slug.to_string()
    } else {
        format!("{slug}.toml")
    };
    let dir = default_extensions_dir();
    fs::create_dir_all(&dir)?;
    let dest = dir.join(file_name);
    dedup_existing_manifests_for_install(&dir, &dest, &manifest);
    save_external_manifest(&dest, &manifest)?;
    Ok(dest)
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
/// or a standalone executable file, writing the normalized manifest into `extensions_dir` and
/// replacing any existing manifest with the same extension name or binary path.
pub fn install_extension_from_path(
    src: &Path,
    extensions_dir: &Path,
) -> Result<(PathBuf, ExternalExtensionManifest), ManifestError> {
    fs::create_dir_all(extensions_dir)?;

    if src.is_dir() {
        let manifest_src = src.join("extension.toml");
        if !manifest_src.is_file() {
            return Err(ManifestError::MissingBundleManifest(src.to_path_buf()));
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
        dedup_existing_manifests_for_install(extensions_dir, &dest, &manifest);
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
        dedup_existing_manifests_for_install(extensions_dir, &dest, &manifest);
        save_external_manifest(&dest, &manifest)?;
        return Ok((dest, manifest));
    }

    if !src.is_file() {
        return Err(ManifestError::PathNotFound(src.to_path_buf()));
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
    dedup_existing_manifests_for_install(extensions_dir, &dest, &manifest);
    save_external_manifest(&dest, &manifest)?;
    Ok((dest, manifest))
}

/// Loads all valid `*.toml` external extension manifests from `dir`, deduplicating any
/// manifests that share the same normalized `name` by preferring:
/// 1. Higher semver `version`
/// 2. Existing binary on disk
/// 3. `ycdrs-*` filename stem over legacy filenames
/// 4. Newer file modification time
pub fn load_external_manifests(dir: &Path) -> Vec<(PathBuf, ExternalExtensionManifest)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut winners: HashMap<String, (PathBuf, ExternalExtensionManifest)> = HashMap::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let Some(manifest) = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| toml::from_str::<ExternalExtensionManifest>(&raw).ok())
        else {
            tracing::warn!("Skipping invalid extension manifest: {}", path.display());
            continue;
        };
        let key = normalize_manifest_name(&manifest.name);
        if let Some((existing_path, existing_manifest)) = winners.get(&key) {
            let new_rank = manifest_rank(&path, &manifest);
            let old_rank = manifest_rank(existing_path, existing_manifest);
            if new_rank > old_rank {
                tracing::warn!(
                    "Ignoring duplicate extension manifest {} in favor of {}",
                    existing_path.display(),
                    path.display()
                );
                winners.insert(key, (path, manifest));
            } else {
                tracing::warn!(
                    "Ignoring duplicate extension manifest {} in favor of {}",
                    path.display(),
                    existing_path.display()
                );
            }
        } else {
            winners.insert(key, (path, manifest));
        }
    }

    let mut manifests: Vec<_> = winners.into_values().collect();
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
            "ycdrs_ext_test_{label}_{}_{}",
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
command = "example-ycdrs-ext"
args = ["--auto-hover"]
auto_start = false
"#;
        let parsed: ExternalExtensionManifest = toml::from_str(raw).expect("parse toml");
        assert_eq!(parsed.name, "Example Overlay");
        assert_eq!(parsed.command, "example-ycdrs-ext");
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
command = "/usr/local/bin/ycdrs-clip"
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
            command: "/usr/local/bin/ycdrs-mpv".to_string(),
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

        let bin_in_src = src_dir.join("my-ext-bin");
        fs::write(&bin_in_src, "#!/bin/sh\n").expect("write bin");
        let toml_src = src_dir.join("custom.toml");
        fs::write(&toml_src, "name = \"Custom\"\ncommand = \"my-ext-bin\"\n").expect("write toml");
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

    #[test]
    fn install_replaces_existing_manifest_with_same_name() {
        let root = unique_temp_dir("dedup_install");
        let ext_dir = root.join("exts");
        fs::create_dir_all(&ext_dir).expect("create ext_dir");

        let legacy = ext_dir.join("yomichan-mpv.toml");
        save_external_manifest(
            &legacy,
            &ExternalExtensionManifest {
                name: "mpv Subtitle Overlay".to_string(),
                description: None,
                version: Some("0.1.0".to_string()),
                command: "/old/yomichan-mpv".to_string(),
                args: Vec::new(),
                mode: ExtensionMode::OnDemand,
                enabled: true,
                auto_start: false,
                launch_label: None,
                actions: Vec::new(),
            },
        )
        .expect("save legacy");

        let new_src = root.join("ycdrs-mpv.toml");
        fs::write(
            &new_src,
            "name = \"mpv Subtitle Overlay\"\nversion = \"0.2.0\"\ncommand = \"/new/ycdrs-mpv\"\n",
        )
        .expect("write new toml");

        let (dest, _) = install_extension_from_path(&new_src, &ext_dir).expect("install new");
        assert_eq!(dest, ext_dir.join("ycdrs-mpv.toml"));
        assert!(!legacy.exists(), "legacy duplicate should have been removed");
        let loaded = load_external_manifests(&ext_dir);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].1.command, "/new/ycdrs-mpv");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn load_deduplicates_by_version_then_ycdrs_prefix() {
        let dir = unique_temp_dir("dedup_load");

        // Equal versions -> prefer ycdrs-* over yomichan-*
        let old_mpv = dir.join("yomichan-mpv.toml");
        let new_mpv = dir.join("ycdrs-mpv.toml");
        save_external_manifest(
            &old_mpv,
            &ExternalExtensionManifest {
                name: "mpv Subtitle Overlay".to_string(),
                description: None,
                version: Some("0.1.0".to_string()),
                command: "/missing/yomichan-mpv".to_string(),
                args: Vec::new(),
                mode: ExtensionMode::OnDemand,
                enabled: true,
                auto_start: false,
                launch_label: None,
                actions: Vec::new(),
            },
        )
        .unwrap();
        save_external_manifest(
            &new_mpv,
            &ExternalExtensionManifest {
                name: "mpv Subtitle Overlay".to_string(),
                description: None,
                version: Some("0.1.0".to_string()),
                command: "/missing/ycdrs-mpv".to_string(),
                args: Vec::new(),
                mode: ExtensionMode::OnDemand,
                enabled: true,
                auto_start: false,
                launch_label: None,
                actions: Vec::new(),
            },
        )
        .unwrap();

        // Higher version wins regardless of filename
        let older_ollama = dir.join("ycdrs-ollama.toml");
        let newer_ollama = dir.join("custom-ollama.toml");
        save_external_manifest(
            &older_ollama,
            &ExternalExtensionManifest {
                name: "Ollama Gloss & Translate".to_string(),
                description: None,
                version: Some("0.1.0".to_string()),
                command: "/missing/old".to_string(),
                args: Vec::new(),
                mode: ExtensionMode::Background,
                enabled: true,
                auto_start: true,
                launch_label: None,
                actions: Vec::new(),
            },
        )
        .unwrap();
        save_external_manifest(
            &newer_ollama,
            &ExternalExtensionManifest {
                name: "Ollama Gloss & Translate".to_string(),
                description: None,
                version: Some("0.2.0".to_string()),
                command: "/missing/new".to_string(),
                args: Vec::new(),
                mode: ExtensionMode::Background,
                enabled: true,
                auto_start: true,
                launch_label: None,
                actions: Vec::new(),
            },
        )
        .unwrap();

        let loaded = load_external_manifests(&dir);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].0, newer_ollama);
        assert_eq!(loaded[1].0, new_mpv);

        let _ = fs::remove_dir_all(&dir);
    }
}
