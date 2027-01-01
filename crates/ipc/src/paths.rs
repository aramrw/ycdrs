use std::path::PathBuf;

/// Cross-platform canonical data directory shared by `ycdrs`, extensions, and CLI tools.
///
/// Intentionally keeps the directory name `"yomichan_rs"` so existing databases, drafts,
/// UI settings, and installed extension manifests remain intact across upgrades.
pub fn default_data_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Library/Application Support/yomichan_rs");
    }

    #[cfg(target_os = "windows")]
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return PathBuf::from(appdata).join("yomichan_rs");
    }

    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("yomichan_rs");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".local/share/yomichan_rs");
    }
    PathBuf::from(".")
}

/// Canonical `.ycd` database path inside [`default_data_dir`].
pub fn default_db_path() -> PathBuf {
    default_data_dir().join("db.ycd")
}

/// Canonical `pending_notes.db` path inside [`default_data_dir`].
pub fn default_drafts_path() -> PathBuf {
    default_data_dir().join("pending_notes.db")
}

/// Canonical directory containing `*.toml` external extension manifests.
pub fn default_extensions_dir() -> PathBuf {
    default_data_dir().join("extensions")
}

/// Canonical path to `ui_settings.toml` inside [`default_data_dir`].
pub fn default_ui_settings_path() -> PathBuf {
    default_data_dir().join("ui_settings.toml")
}

/// Canonical per-extension config TOML path inside [`default_data_dir`].
///
/// Maps e.g. `"ollama"` to `<data_dir>/ollama.toml` (or `"ycdrs-ollama"` to
/// `<data_dir>/ycdrs-ollama.toml`).
pub fn default_extension_config_path(id: &str) -> PathBuf {
    let file_name = if id.ends_with(".toml") {
        id.to_string()
    } else {
        format!("{id}.toml")
    };
    default_data_dir().join(file_name)
}
