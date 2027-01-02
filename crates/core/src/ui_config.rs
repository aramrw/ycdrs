use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_swap::ArcSwap;
#[cfg(feature = "gpui")]
use gpui_kit::{Global, Modifiers};
use serde::{Deserialize, Serialize};
pub use ycdrs_ipc::{AppTheme, default_ui_settings_path};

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
    /// GPUI-free modifier check usable by headless/mobile callers.
    pub fn matches_flags(self, shift: bool, control: bool, alt: bool, platform: bool) -> bool {
        match self {
            Self::Shift => shift && !control && !alt && !platform,
            Self::Ctrl => control && !alt && !platform,
            Self::Alt => alt && !control && !platform,
            Self::Auto => !control && !alt && !platform,
        }
    }

    #[cfg(feature = "gpui")]
    pub fn matches_modifiers(self, mods: Modifiers) -> bool {
        self.matches_flags(mods.shift, mods.control, mods.alt, mods.platform)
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

/// Granular feature toggles for statistics collection and display.
///
/// Every toggle defaults to `true` for backward compatibility and can be switched off
/// individually or all at once via [`Self::disable_all`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsSettings {
    /// Master switch for statistics collection and dashboard rendering.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Record intentional lookup events into `stats.db`.
    #[serde(default = "default_true")]
    pub track_lookups: bool,
    /// Record card mining/drafting events into `stats.db`.
    #[serde(default = "default_true")]
    pub track_mining: bool,
    /// Sync Anki card knowledge states (`New`/`Learning`/`Review`/`Mature`) into local cache
    /// on startup and manual Refresh only (never on lookup hot paths).
    #[serde(default = "default_true")]
    pub sync_anki_knowledge: bool,
    /// Accept `RecordStatEvent` IPC events from extensions (e.g. `mpv`, `ycdrs-statplus`).
    #[serde(default = "default_true")]
    pub track_custom_events: bool,
    /// Show the compact stats panel on the Search Home dashboard.
    #[serde(default = "default_true")]
    pub show_home_stats: bool,
    /// Show activity heatmaps on Home and Statistics pages.
    #[serde(default = "default_true")]
    pub show_heatmap: bool,
    /// Allow clicking heatmap days to inspect words looked up and mined that day.
    #[serde(default = "default_true")]
    pub show_day_inspector: bool,
    /// Show daily lookup/mining bar charts on Home and Statistics pages.
    #[serde(default = "default_true")]
    pub show_trend_chart: bool,
    /// Show the "Keep Looking Up (3+×)" unmined repeats section and Home KPI.
    #[serde(default = "default_true")]
    pub show_unmined_repeats: bool,
    /// Show the "Mature Card Lookups" section (requires cached Anki knowledge).
    #[serde(default = "default_true")]
    pub show_mature_lookups: bool,
    /// Show the frequency bands distribution section on the Statistics page.
    #[serde(default = "default_true")]
    pub show_frequency_bands: bool,
    /// Show the lookup source breakdown section on the Statistics page.
    #[serde(default = "default_true")]
    pub show_source_breakdown: bool,
    /// Show collapsible extension-specific statistics groups (e.g. `mpv` episodes).
    #[serde(default = "default_true")]
    pub show_extension_stats: bool,
    /// Persisted fold state per extension ID inside `StatsView` (`extension_id -> collapsed`).
    #[serde(default)]
    pub collapsed_stat_extensions: BTreeMap<String, bool>,
}

impl Default for StatsSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            track_lookups: true,
            track_mining: true,
            sync_anki_knowledge: true,
            track_custom_events: true,
            show_home_stats: true,
            show_heatmap: true,
            show_day_inspector: true,
            show_trend_chart: true,
            show_unmined_repeats: true,
            show_mature_lookups: true,
            show_frequency_bands: true,
            show_source_breakdown: true,
            show_extension_stats: true,
            collapsed_stat_extensions: BTreeMap::new(),
        }
    }
}

impl StatsSettings {
    /// Turns off the master switch and every individual collection/display toggle
    /// (preserving user fold preferences).
    pub fn disable_all(&mut self) {
        self.enabled = false;
        self.track_lookups = false;
        self.track_mining = false;
        self.sync_anki_knowledge = false;
        self.track_custom_events = false;
        self.show_home_stats = false;
        self.show_heatmap = false;
        self.show_day_inspector = false;
        self.show_trend_chart = false;
        self.show_unmined_repeats = false;
        self.show_mature_lookups = false;
        self.show_frequency_bands = false;
        self.show_source_breakdown = false;
        self.show_extension_stats = false;
    }

    /// Turns on the master switch and every individual collection/display toggle
    /// (preserving user fold preferences).
    pub fn enable_all(&mut self) {
        let collapsed = std::mem::take(&mut self.collapsed_stat_extensions);
        *self = Self::default();
        self.collapsed_stat_extensions = collapsed;
    }

    /// Returns `true` when the master switch and every sub-toggle are turned off.
    pub fn is_all_disabled(&self) -> bool {
        !self.enabled
            && !self.track_lookups
            && !self.track_mining
            && !self.sync_anki_knowledge
            && !self.track_custom_events
            && !self.show_home_stats
            && !self.show_heatmap
            && !self.show_day_inspector
            && !self.show_trend_chart
            && !self.show_unmined_repeats
            && !self.show_mature_lookups
            && !self.show_frequency_bands
            && !self.show_source_breakdown
            && !self.show_extension_stats
    }

    pub fn is_lookup_tracking_active(&self) -> bool {
        self.enabled && self.track_lookups
    }

    pub fn is_mining_tracking_active(&self) -> bool {
        self.enabled && self.track_mining
    }

    pub fn is_anki_knowledge_active(&self) -> bool {
        self.enabled && self.sync_anki_knowledge
    }

    pub fn is_custom_events_active(&self) -> bool {
        self.enabled && self.track_custom_events
    }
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
    /// Active UI color theme shared across host and extensions.
    #[serde(default)]
    pub theme: AppTheme,
    /// Granular statistics collection and display toggles.
    #[serde(default)]
    pub stats: StatsSettings,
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
            theme: AppTheme::default(),
            stats: StatsSettings::default(),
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

/// Thread-safe global handle to persisted [`UiSettings`].
#[derive(Clone)]
pub struct SharedUiSettings {
    path: PathBuf,
    inner: Arc<ArcSwap<UiSettings>>,
}

#[cfg(feature = "gpui")]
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

    pub fn theme(&self) -> AppTheme {
        self.inner.load().theme
    }

    pub fn set_theme(&self, val: AppTheme) {
        self.update(|s| s.theme = val);
    }

    /// Returns a cloned snapshot of the current [`StatsSettings`].
    pub fn stats(&self) -> StatsSettings {
        self.inner.load().stats.clone()
    }

    /// Mutates and persists [`StatsSettings`].
    pub fn update_stats(&self, f: impl FnOnce(&mut StatsSettings)) {
        self.update(|s| f(&mut s.stats));
    }

    /// Returns whether an extension's statistics group is folded (defaults to `false`).
    pub fn is_stat_extension_collapsed(&self, extension_id: &str) -> bool {
        self.inner
            .load()
            .stats
            .collapsed_stat_extensions
            .get(extension_id)
            .copied()
            .unwrap_or(false)
    }

    /// Persists the fold state of an extension's statistics group.
    pub fn set_stat_extension_collapsed(&self, extension_id: &str, collapsed: bool) {
        self.update(|s| {
            s.stats
                .collapsed_stat_extensions
                .insert(extension_id.to_string(), collapsed);
        });
    }
}

#[cfg(test)]
mod tests {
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

        assert!(!HoverScanTrigger::Shift.matches_flags(false, false, false, false));
        assert!(HoverScanTrigger::Shift.matches_flags(true, false, false, false));
        assert!(!HoverScanTrigger::Shift.matches_flags(true, true, false, false));

        assert!(HoverScanTrigger::Ctrl.matches_flags(false, true, false, false));
        assert!(HoverScanTrigger::Ctrl.matches_flags(true, true, false, false));
        assert!(!HoverScanTrigger::Ctrl.matches_flags(false, false, true, false));

        assert!(HoverScanTrigger::Alt.matches_flags(false, false, true, false));
        assert!(!HoverScanTrigger::Alt.matches_flags(true, false, false, false));

        assert!(HoverScanTrigger::Auto.matches_flags(false, false, false, false));
        assert!(HoverScanTrigger::Auto.matches_flags(true, false, false, false));
        assert!(!HoverScanTrigger::Auto.matches_flags(false, true, false, false));
        assert!(!HoverScanTrigger::Auto.matches_flags(false, false, true, false));
        assert!(!HoverScanTrigger::Auto.matches_flags(false, false, false, true));
    }

    #[test]
    fn theme_defaults_on_legacy_toml_and_roundtrips() {
        let defaults = UiSettings::default();
        assert_eq!(defaults.theme, super::AppTheme::Dark);

        let parsed: UiSettings =
            toml::from_str("queue_notes_by_default = true\n").expect("parse legacy toml");
        assert_eq!(parsed.theme, super::AppTheme::Dark);

        let dir = std::env::temp_dir().join(format!(
            "yomichan_ui_cfg_theme_test_{}",
            std::process::id()
        ));
        let path = dir.join("ui_settings.toml");
        let _ = std::fs::remove_dir_all(&dir);

        let store = SharedUiSettings::load_or_default(&path);
        assert_eq!(store.theme(), super::AppTheme::Dark);
        store.set_theme(super::AppTheme::KanagawaDragon);

        let reloaded = SharedUiSettings::load_or_default(&path);
        assert_eq!(reloaded.theme(), super::AppTheme::KanagawaDragon);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stats_settings_default_on_legacy_toml_and_toggle_all() {
        let parsed: UiSettings =
            toml::from_str("queue_notes_by_default = true\n").expect("parse legacy toml");
        assert_eq!(parsed.stats, super::StatsSettings::default());
        assert!(parsed.stats.is_lookup_tracking_active());
        assert!(parsed.stats.is_mining_tracking_active());
        assert!(parsed.stats.is_anki_knowledge_active());
        assert!(parsed.stats.is_custom_events_active());

        let dir = std::env::temp_dir().join(format!(
            "yomichan_ui_cfg_stats_test_{}",
            std::process::id()
        ));
        let path = dir.join("ui_settings.toml");
        let _ = std::fs::remove_dir_all(&dir);

        let store = SharedUiSettings::load_or_default(&path);
        store.update_stats(|s| s.disable_all());
        assert!(store.stats().is_all_disabled());
        assert!(!store.stats().is_lookup_tracking_active());

        let reloaded = SharedUiSettings::load_or_default(&path);
        assert!(reloaded.stats().is_all_disabled());

        reloaded.update_stats(|s| s.enable_all());
        assert_eq!(reloaded.stats(), super::StatsSettings::default());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
