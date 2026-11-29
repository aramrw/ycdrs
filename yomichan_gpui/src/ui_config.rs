use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::Global;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::drafts::default_data_dir;

fn default_true() -> bool {
    true
}

/// Persisted UI preferences stored outside the core `yomichan_rs` database.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiSettings {
    /// When `true` (default), saving a card puts it in `pending_notes.db` until pushed
    /// manually from the Anki tab. When `false`, pushes directly to AnkiConnect.
    #[serde(default = "default_true")]
    pub queue_notes_by_default: bool,
    /// When `true`, `yomichan-mpv` and external IPC hover lookups open a floating popup
    /// above the subtitles even while the main `yomichan-app` window is open.
    #[serde(default)]
    pub popup_mode: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            queue_notes_by_default: true,
            popup_mode: false,
        }
    }
}

/// Canonical path to `ui_settings.toml` inside [`default_data_dir`].
pub fn default_ui_settings_path() -> PathBuf {
    default_data_dir().join("ui_settings.toml")
}

/// Thread-safe global handle to persisted [`UiSettings`].
#[derive(Clone)]
pub struct SharedUiSettings {
    path: PathBuf,
    inner: Arc<RwLock<UiSettings>>,
}

impl Global for SharedUiSettings {}

impl SharedUiSettings {
    pub fn load_or_default(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let settings = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| toml::from_str::<UiSettings>(&raw).ok())
            .unwrap_or_default();
        Self {
            path,
            inner: Arc::new(RwLock::new(settings)),
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let body = toml::to_string_pretty(&*self.inner.read())?;
        fs::write(&self.path, body)?;
        Ok(())
    }

    pub fn queue_notes_by_default(&self) -> bool {
        self.inner.read().queue_notes_by_default
    }

    pub fn set_queue_notes_by_default(&self, val: bool) {
        self.inner.write().queue_notes_by_default = val;
        if let Err(err) = self.save() {
            tracing::warn!("Failed to persist ui_settings.toml: {err}");
        }
    }

    pub fn popup_mode(&self) -> bool {
        self.inner.read().popup_mode
    }

    pub fn set_popup_mode(&self, val: bool) {
        self.inner.write().popup_mode = val;
        if let Err(err) = self.save() {
            tracing::warn!("Failed to persist ui_settings.toml: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SharedUiSettings, UiSettings};

    #[test]
    fn defaults_to_queueing_notes_and_roundtrips_toml() {
        let defaults = UiSettings::default();
        assert!(defaults.queue_notes_by_default);
        assert!(!defaults.popup_mode);

        let dir = std::env::temp_dir().join(format!(
            "yomichan_ui_cfg_test_{}",
            std::process::id()
        ));
        let path = dir.join("ui_settings.toml");
        let _ = std::fs::remove_dir_all(&dir);

        let store = SharedUiSettings::load_or_default(&path);
        assert!(store.queue_notes_by_default());
        assert!(!store.popup_mode());
        store.set_queue_notes_by_default(false);
        store.set_popup_mode(true);

        let reloaded = SharedUiSettings::load_or_default(&path);
        assert!(!reloaded.queue_notes_by_default());
        assert!(reloaded.popup_mode());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
