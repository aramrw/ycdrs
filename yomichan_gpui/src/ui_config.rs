use std::collections::BTreeMap;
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

/// A purely visual dictionary group persisted in `ui_settings.toml`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DictGroup {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub members: Vec<String>,
    #[serde(default = "default_true")]
    pub collapsed: bool,
}

/// Persisted UI preferences stored outside the core `yomichan_rs` database.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiSettings {
    /// When `true` (default), saving a card puts it in `pending_notes.db` until pushed
    /// manually from the Anki tab. When `false`, pushes directly to AnkiConnect.
    #[serde(default = "default_true")]
    pub queue_notes_by_default: bool,
    /// When `true` (default), opening the Anki Drafts tab runs a batched duplicate check
    /// against AnkiConnect.
    #[serde(default = "default_true")]
    pub check_duplicates_on_open: bool,
    /// Visual dictionary groups keyed by profile name.
    #[serde(default)]
    pub dictionary_groups: BTreeMap<String, Vec<DictGroup>>,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            queue_notes_by_default: true,
            check_duplicates_on_open: true,
            dictionary_groups: BTreeMap::new(),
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

    fn update(&self, f: impl FnOnce(&mut UiSettings)) {
        let mut next = (**self.inner.load()).clone();
        f(&mut next);
        self.inner.store(Arc::new(next));
        if let Err(err) = self.save() {
            tracing::warn!("Failed to persist ui_settings.toml: {err}");
        }
    }

    pub fn queue_notes_by_default(&self) -> bool {
        self.inner.load().queue_notes_by_default
    }

    pub fn set_queue_notes_by_default(&self, val: bool) {
        self.update(|s| s.queue_notes_by_default = val);
    }

    pub fn check_duplicates_on_open(&self) -> bool {
        self.inner.load().check_duplicates_on_open
    }

    pub fn set_check_duplicates_on_open(&self, val: bool) {
        self.update(|s| s.check_duplicates_on_open = val);
    }

    /// Returns the visual dictionary groups configured for `profile`.
    pub fn dictionary_groups(&self, profile: &str) -> Vec<DictGroup> {
        self.inner
            .load()
            .dictionary_groups
            .get(profile)
            .cloned()
            .unwrap_or_default()
    }

    /// Replaces and persists the visual dictionary groups for `profile`.
    pub fn set_dictionary_groups(&self, profile: &str, groups: Vec<DictGroup>) {
        self.update(|s| {
            if groups.is_empty() {
                s.dictionary_groups.remove(profile);
            } else {
                s.dictionary_groups.insert(profile.to_string(), groups);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{DictGroup, SharedUiSettings, UiSettings};

    #[test]
    fn defaults_to_queueing_notes_and_roundtrips_toml() {
        let defaults = UiSettings::default();
        assert!(defaults.queue_notes_by_default);
        assert!(defaults.check_duplicates_on_open);
        assert!(defaults.dictionary_groups.is_empty());

        let dir = std::env::temp_dir().join(format!(
            "yomichan_ui_cfg_test_{}",
            std::process::id()
        ));
        let path = dir.join("ui_settings.toml");
        let _ = std::fs::remove_dir_all(&dir);

        let store = SharedUiSettings::load_or_default(&path);
        assert!(store.queue_notes_by_default());
        assert!(store.check_duplicates_on_open());
        store.set_queue_notes_by_default(false);
        store.set_check_duplicates_on_open(false);

        let reloaded = SharedUiSettings::load_or_default(&path);
        assert!(!reloaded.queue_notes_by_default());
        assert!(!reloaded.check_duplicates_on_open());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dictionary_groups_roundtrip_and_survive_queue_toggle() {
        let dir = std::env::temp_dir().join(format!(
            "yomichan_ui_cfg_groups_test_{}",
            std::process::id()
        ));
        let path = dir.join("ui_settings.toml");
        let _ = std::fs::remove_dir_all(&dir);

        let store = SharedUiSettings::load_or_default(&path);
        let groups = vec![
            DictGroup {
                id: "group-1".to_string(),
                name: "Bilingual".to_string(),
                members: vec!["JMdict".to_string(), "Jitendex".to_string()],
                collapsed: true,
            },
            DictGroup {
                id: "group-2".to_string(),
                name: "Monolingual".to_string(),
                members: vec!["大辞林".to_string()],
                collapsed: false,
            },
        ];
        store.set_dictionary_groups("Default", groups.clone());
        store.set_queue_notes_by_default(false);

        let reloaded = SharedUiSettings::load_or_default(&path);
        assert!(!reloaded.queue_notes_by_default());
        assert_eq!(reloaded.dictionary_groups("Default"), groups);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_toml_without_dictionary_groups_deserializes_cleanly() {
        let parsed: UiSettings =
            toml::from_str("queue_notes_by_default = false\n").expect("parse legacy toml");
        assert!(!parsed.queue_notes_by_default);
        assert!(parsed.check_duplicates_on_open);
        assert!(parsed.dictionary_groups.is_empty());
    }
}
