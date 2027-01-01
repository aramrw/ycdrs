use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_swap::ArcSwap;
use gpui_kit::{Global, Modifiers};
use serde::{Deserialize, Serialize};

use crate::drafts::default_data_dir;

fn default_true() -> bool {
    true
}

fn default_hover_max_depth() -> u8 {
    4
}

/// Concrete surface used to display hover lookup popups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvedPopupSurface {
    InWindow,
    FloatingWindow,
}

/// How nested hover lookup popups are rendered across Search and floating popups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoverPopupMode {
    /// Hybrid on macOS/Windows (in-window in Search, floating in DictionaryPopupView),
    /// in-window everywhere on Linux.
    #[default]
    Auto,
    /// In-window overlay in Search, chained floating OS windows in DictionaryPopupView.
    Hybrid,
    /// Always render as in-window layered overlays.
    InWindow,
    /// Always render as floating OS popup windows.
    FloatingWindow,
}

impl HoverPopupMode {
    pub fn resolve_for_search(self) -> ResolvedPopupSurface {
        match self {
            Self::Auto | Self::Hybrid | Self::InWindow => ResolvedPopupSurface::InWindow,
            Self::FloatingWindow => ResolvedPopupSurface::FloatingWindow,
        }
    }

    pub fn resolve_for_popup(self) -> ResolvedPopupSurface {
        match self {
            Self::Auto => {
                if cfg!(target_os = "linux") {
                    ResolvedPopupSurface::InWindow
                } else {
                    ResolvedPopupSurface::FloatingWindow
                }
            }
            Self::Hybrid | Self::FloatingWindow => ResolvedPopupSurface::FloatingWindow,
            Self::InWindow => ResolvedPopupSurface::InWindow,
        }
    }
}

/// Modifier key required to trigger hover dictionary scanning.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoverScanTrigger {
    #[default]
    Shift,
    Ctrl,
    Alt,
    /// Trigger on plain mouse hover without holding a modifier key.
    Auto,
}

impl HoverScanTrigger {
    pub fn matches_modifiers(self, mods: Modifiers) -> bool {
        match self {
            Self::Shift => mods.shift && !mods.control && !mods.alt && !mods.platform,
            Self::Ctrl => mods.control && !mods.alt && !mods.platform,
            Self::Alt => mods.alt && !mods.control && !mods.platform,
            Self::Auto => !mods.control && !mods.alt && !mods.platform,
        }
    }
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
    /// Global visual dictionary groups shared across all profiles.
    #[serde(default)]
    pub global_dictionary_groups: Vec<DictGroup>,
    /// Per-profile fold state (`profile -> group_id -> collapsed`).
    #[serde(default)]
    pub group_folds: BTreeMap<String, BTreeMap<String, bool>>,
    /// Legacy per-profile dictionary groups (migrated into `global_dictionary_groups` on load).
    #[serde(default)]
    pub dictionary_groups: BTreeMap<String, Vec<DictGroup>>,
    /// Enables Yomitan-style hover lookup popups on Search and nested popups.
    #[serde(default = "default_true")]
    pub hover_popups_enabled: bool,
    /// Modifier required to trigger hover lookup scanning.
    #[serde(default)]
    pub hover_scan_trigger: HoverScanTrigger,
    /// Surface mode used for hover lookup popups.
    #[serde(default)]
    pub hover_popup_mode: HoverPopupMode,
    /// Maximum nesting depth for recursive hover popups (clamped `1..=8`).
    #[serde(default = "default_hover_max_depth")]
    pub hover_max_depth: u8,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            queue_notes_by_default: true,
            check_duplicates_on_open: true,
            global_dictionary_groups: Vec::new(),
            group_folds: BTreeMap::new(),
            dictionary_groups: BTreeMap::new(),
            hover_popups_enabled: true,
            hover_scan_trigger: HoverScanTrigger::Shift,
            hover_popup_mode: HoverPopupMode::Auto,
            hover_max_depth: default_hover_max_depth(),
        }
    }
}

fn migrate_legacy_groups(settings: &mut UiSettings) -> bool {
    if !settings.global_dictionary_groups.is_empty() || settings.dictionary_groups.is_empty() {
        return false;
    }

    let mut seen_ids = std::collections::HashSet::new();
    let mut seen_members = std::collections::HashSet::new();

    for (profile, groups) in &settings.dictionary_groups {
        let profile_folds = settings.group_folds.entry(profile.clone()).or_default();
        for group in groups {
            profile_folds.insert(group.id.clone(), group.collapsed);
            if !seen_ids.insert(group.id.clone()) {
                continue;
            }
            let members: Vec<String> = group
                .members
                .iter()
                .filter(|m| seen_members.insert((*m).clone()))
                .cloned()
                .collect();
            if members.is_empty() {
                continue;
            }
            settings.global_dictionary_groups.push(DictGroup {
                id: group.id.clone(),
                name: group.name.clone(),
                members,
                collapsed: true,
            });
        }
    }

    settings.dictionary_groups.clear();
    true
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
        let mut settings = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| toml::from_str::<UiSettings>(&raw).ok())
            .unwrap_or_default();
        let migrated = migrate_legacy_groups(&mut settings);
        let store = Self {
            path,
            inner: Arc::new(ArcSwap::from_pointee(settings)),
        };
        if migrated {
            let _ = store.save();
        }
        store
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

    /// Returns a cloned snapshot of the current [`UiSettings`].
    pub fn snapshot(&self) -> UiSettings {
        (**self.inner.load()).clone()
    }

    /// Atomically replaces and persists all [`UiSettings`], rolling back in memory if saving fails.
    pub fn replace_all(&self, mut next: UiSettings) -> anyhow::Result<()> {
        migrate_legacy_groups(&mut next);
        let prev = self.inner.load_full();
        self.inner.store(Arc::new(next));
        if let Err(err) = self.save() {
            self.inner.store(prev);
            return Err(err);
        }
        Ok(())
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

    /// Returns the global visual dictionary groups shared across all profiles.
    pub fn global_dictionary_groups(&self) -> Vec<DictGroup> {
        self.inner.load().global_dictionary_groups.clone()
    }

    /// Replaces and persists the global visual dictionary groups.
    pub fn set_global_dictionary_groups(&self, groups: Vec<DictGroup>) {
        self.update(|s| {
            s.global_dictionary_groups = groups;
        });
    }

    /// Returns whether `group_id` is collapsed for `profile`, falling back to `default_collapsed`.
    pub fn is_group_collapsed(&self, profile: &str, group_id: &str, default_collapsed: bool) -> bool {
        self.inner
            .load()
            .group_folds
            .get(profile)
            .and_then(|m| m.get(group_id))
            .copied()
            .unwrap_or(default_collapsed)
    }

    /// Persists the fold state of `group_id` for `profile`.
    pub fn set_group_collapsed(&self, profile: &str, group_id: &str, collapsed: bool) {
        self.update(|s| {
            s.group_folds
                .entry(profile.to_string())
                .or_default()
                .insert(group_id.to_string(), collapsed);
        });
    }

    pub fn hover_popups_enabled(&self) -> bool {
        self.inner.load().hover_popups_enabled
    }

    pub fn set_hover_popups_enabled(&self, val: bool) {
        self.update(|s| s.hover_popups_enabled = val);
    }

    pub fn hover_scan_trigger(&self) -> HoverScanTrigger {
        self.inner.load().hover_scan_trigger
    }

    pub fn set_hover_scan_trigger(&self, val: HoverScanTrigger) {
        self.update(|s| s.hover_scan_trigger = val);
    }

    pub fn hover_popup_mode(&self) -> HoverPopupMode {
        self.inner.load().hover_popup_mode
    }

    pub fn set_hover_popup_mode(&self, val: HoverPopupMode) {
        self.update(|s| s.hover_popup_mode = val);
    }

    pub fn hover_max_depth(&self) -> u8 {
        self.inner.load().hover_max_depth.clamp(1, 8)
    }

    pub fn set_hover_max_depth(&self, val: u8) {
        self.update(|s| s.hover_max_depth = val.clamp(1, 8));
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::Modifiers;

    use super::{
        DictGroup, HoverPopupMode, HoverScanTrigger, ResolvedPopupSurface, SharedUiSettings,
        UiSettings,
    };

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
    fn dictionary_groups_roundtrip_and_fold_per_profile() {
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
                name: "Spanish".to_string(),
                members: vec!["wty-es-en".to_string()],
                collapsed: true,
            },
            DictGroup {
                id: "group-2".to_string(),
                name: "German".to_string(),
                members: vec!["wty-de-en".to_string()],
                collapsed: true,
            },
        ];
        store.set_global_dictionary_groups(groups.clone());
        store.set_group_collapsed("Spanish", "group-1", false);
        store.set_group_collapsed("German", "group-2", false);
        store.set_queue_notes_by_default(false);

        let reloaded = SharedUiSettings::load_or_default(&path);
        assert!(!reloaded.queue_notes_by_default());
        assert_eq!(reloaded.global_dictionary_groups(), groups);
        assert!(!reloaded.is_group_collapsed("Spanish", "group-1", true));
        assert!(reloaded.is_group_collapsed("Spanish", "group-2", true));
        assert!(reloaded.is_group_collapsed("German", "group-1", true));
        assert!(!reloaded.is_group_collapsed("German", "group-2", true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrates_legacy_per_profile_groups_into_global_and_folds() {
        let dir = std::env::temp_dir().join(format!(
            "yomichan_ui_cfg_migrate_groups_{}",
            std::process::id()
        ));
        let path = dir.join("ui_settings.toml");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        std::fs::write(
            &path,
            r#"
queue_notes_by_default = true

[[dictionary_groups.Spanish]]
id = "g-es"
name = "Spanish"
members = ["wty-es-en"]
collapsed = false

[[dictionary_groups.Spanish]]
id = "g-de"
name = "German"
members = ["wty-de-en"]
collapsed = true
"#,
        )
        .expect("write legacy toml");

        let store = SharedUiSettings::load_or_default(&path);
        let global = store.global_dictionary_groups();
        assert_eq!(global.len(), 2);
        assert!(!store.is_group_collapsed("Spanish", "g-es", true));
        assert!(store.is_group_collapsed("Spanish", "g-de", true));
        assert!(store.is_group_collapsed("German", "g-es", true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_toml_without_dictionary_groups_deserializes_cleanly() {
        let parsed: UiSettings =
            toml::from_str("queue_notes_by_default = false\n").expect("parse legacy toml");
        assert!(!parsed.queue_notes_by_default);
        assert!(parsed.check_duplicates_on_open);
        assert!(parsed.dictionary_groups.is_empty());
        assert!(parsed.hover_popups_enabled);
        assert_eq!(parsed.hover_scan_trigger, HoverScanTrigger::Shift);
        assert_eq!(parsed.hover_popup_mode, HoverPopupMode::Auto);
        assert_eq!(parsed.hover_max_depth, 4);
    }

    #[test]
    fn hover_settings_roundtrip_and_clamp_max_depth() {
        let dir = std::env::temp_dir().join(format!(
            "yomichan_ui_cfg_hover_test_{}",
            std::process::id()
        ));
        let path = dir.join("ui_settings.toml");
        let _ = std::fs::remove_dir_all(&dir);

        let store = SharedUiSettings::load_or_default(&path);
        assert!(store.hover_popups_enabled());
        assert_eq!(store.hover_scan_trigger(), HoverScanTrigger::Shift);
        assert_eq!(store.hover_popup_mode(), HoverPopupMode::Auto);
        assert_eq!(store.hover_max_depth(), 4);

        store.set_hover_popups_enabled(false);
        store.set_hover_scan_trigger(HoverScanTrigger::Alt);
        store.set_hover_popup_mode(HoverPopupMode::InWindow);
        store.set_hover_max_depth(99);
        assert_eq!(store.hover_max_depth(), 8);

        let reloaded = SharedUiSettings::load_or_default(&path);
        assert!(!reloaded.hover_popups_enabled());
        assert_eq!(reloaded.hover_scan_trigger(), HoverScanTrigger::Alt);
        assert_eq!(reloaded.hover_popup_mode(), HoverPopupMode::InWindow);
        assert_eq!(reloaded.hover_max_depth(), 8);

        reloaded.set_hover_max_depth(0);
        assert_eq!(reloaded.hover_max_depth(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hover_popup_mode_and_trigger_resolution() {
        assert_eq!(
            HoverPopupMode::Hybrid.resolve_for_search(),
            ResolvedPopupSurface::InWindow
        );
        assert_eq!(
            HoverPopupMode::Hybrid.resolve_for_popup(),
            ResolvedPopupSurface::FloatingWindow
        );
        assert_eq!(
            HoverPopupMode::InWindow.resolve_for_search(),
            ResolvedPopupSurface::InWindow
        );
        assert_eq!(
            HoverPopupMode::InWindow.resolve_for_popup(),
            ResolvedPopupSurface::InWindow
        );
        assert_eq!(
            HoverPopupMode::FloatingWindow.resolve_for_search(),
            ResolvedPopupSurface::FloatingWindow
        );
        assert_eq!(
            HoverPopupMode::FloatingWindow.resolve_for_popup(),
            ResolvedPopupSurface::FloatingWindow
        );
        assert_eq!(
            HoverPopupMode::Auto.resolve_for_search(),
            ResolvedPopupSurface::InWindow
        );
        if cfg!(target_os = "linux") {
            assert_eq!(
                HoverPopupMode::Auto.resolve_for_popup(),
                ResolvedPopupSurface::InWindow
            );
        } else {
            assert_eq!(
                HoverPopupMode::Auto.resolve_for_popup(),
                ResolvedPopupSurface::FloatingWindow
            );
        }

        let none = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        let shift_ctrl = Modifiers {
            shift: true,
            control: true,
            ..Default::default()
        };
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };

        assert!(!HoverScanTrigger::Shift.matches_modifiers(none));
        assert!(HoverScanTrigger::Shift.matches_modifiers(shift));
        assert!(!HoverScanTrigger::Shift.matches_modifiers(shift_ctrl));

        assert!(HoverScanTrigger::Ctrl.matches_modifiers(ctrl));
        assert!(HoverScanTrigger::Ctrl.matches_modifiers(shift_ctrl));
        assert!(!HoverScanTrigger::Ctrl.matches_modifiers(alt));

        assert!(HoverScanTrigger::Alt.matches_modifiers(alt));
        assert!(!HoverScanTrigger::Alt.matches_modifiers(shift));

        assert!(HoverScanTrigger::Auto.matches_modifiers(none));
        assert!(HoverScanTrigger::Auto.matches_modifiers(shift));
        assert!(!HoverScanTrigger::Auto.matches_modifiers(ctrl));
        assert!(!HoverScanTrigger::Auto.matches_modifiers(alt));
        assert!(!HoverScanTrigger::Auto.matches_modifiers(cmd));
    }
}
