use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_swap::ArcSwap;
use gpui_kit::Global;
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
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            queue_notes_by_default: true,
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
    inner: Arc<ArcSwap<UiSettings>>,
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
            inner: Arc::new(ArcSwap::from_pointee(settings)),
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let body = toml::to_string_pretty(&**self.inner.load())?;
        fs::write(&self.path, body)?;
        Ok(())
    }

    pub fn queue_notes_by_default(&self) -> bool {
        self.inner.load().queue_notes_by_default
    }

    pub fn set_queue_notes_by_default(&self, val: bool) {
        self.inner
            .store(Arc::new(UiSettings { queue_notes_by_default: val }));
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

        let dir = std::env::temp_dir().join(format!(
            "yomichan_ui_cfg_test_{}",
            std::process::id()
        ));
        let path = dir.join("ui_settings.toml");
        let _ = std::fs::remove_dir_all(&dir);

        let store = SharedUiSettings::load_or_default(&path);
        assert!(store.queue_notes_by_default());
        store.set_queue_notes_by_default(false);

        let reloaded = SharedUiSettings::load_or_default(&path);
        assert!(!reloaded.queue_notes_by_default());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
