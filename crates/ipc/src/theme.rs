use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Built-in UI color themes selectable in `ycdrs` and shared with extensions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppTheme {
    #[default]
    Dark,
    KanagawaDragon,
    GruvboxDarker,
    Light,
}

impl AppTheme {
    pub const ALL: &'static [AppTheme] = &[
        AppTheme::Dark,
        AppTheme::KanagawaDragon,
        AppTheme::GruvboxDarker,
        AppTheme::Light,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::KanagawaDragon => "Kanagawa Dragon",
            Self::GruvboxDarker => "Gruvbox Darker",
            Self::Light => "Light",
        }
    }

    pub fn is_dark(self) -> bool {
        matches!(
            self,
            Self::Dark | Self::KanagawaDragon | Self::GruvboxDarker
        )
    }

    pub fn next(self) -> Self {
        match self {
            Self::Dark => Self::KanagawaDragon,
            Self::KanagawaDragon => Self::GruvboxDarker,
            Self::GruvboxDarker => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    pub fn theme_name(self) -> &'static str {
        match self {
            Self::Dark => "Default Dark",
            Self::KanagawaDragon => "Kanagawa Dragon",
            Self::GruvboxDarker => "Gruvbox Darker",
            Self::Light => "Default Light",
        }
    }

    pub fn from_theme_name(name: &str) -> Option<Self> {
        match name {
            "Default Dark" => Some(Self::Dark),
            "Kanagawa Dragon" => Some(Self::KanagawaDragon),
            "Gruvbox Darker" => Some(Self::GruvboxDarker),
            "Default Light" => Some(Self::Light),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct ThemeOnlySettings {
    #[serde(default)]
    theme: AppTheme,
}

/// Reads the persisted [`AppTheme`] from `path`, defaulting to [`AppTheme::Dark`]
/// when the file is missing, unreadable, or lacks a valid `theme` key.
pub fn read_saved_app_theme_from(path: &Path) -> AppTheme {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| toml::from_str::<ThemeOnlySettings>(&raw).ok())
        .map(|s| s.theme)
        .unwrap_or_default()
}

/// Reads the persisted [`AppTheme`] from [`crate::default_ui_settings_path`].
pub fn read_saved_app_theme() -> AppTheme {
    read_saved_app_theme_from(&crate::default_ui_settings_path())
}

#[cfg(test)]
mod tests {
    use super::{AppTheme, read_saved_app_theme_from};

    #[test]
    fn cycles_and_maps_theme_names() {
        assert_eq!(AppTheme::Dark.next(), AppTheme::KanagawaDragon);
        assert_eq!(AppTheme::KanagawaDragon.next(), AppTheme::GruvboxDarker);
        assert_eq!(AppTheme::GruvboxDarker.next(), AppTheme::Light);
        assert_eq!(AppTheme::Light.next(), AppTheme::Dark);

        assert!(AppTheme::Dark.is_dark());
        assert!(AppTheme::KanagawaDragon.is_dark());
        assert!(AppTheme::GruvboxDarker.is_dark());
        assert!(!AppTheme::Light.is_dark());

        for theme in AppTheme::ALL {
            assert_eq!(AppTheme::from_theme_name(theme.theme_name()), Some(*theme));
        }
        assert_eq!(AppTheme::from_theme_name("Unknown Theme"), None);
    }

    #[test]
    fn serde_roundtrips_toml_and_json() {
        #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
        struct Wrapper {
            theme: AppTheme,
        }

        for theme in AppTheme::ALL {
            let w = Wrapper { theme: *theme };
            let toml_str = toml::to_string(&w).expect("serialize toml");
            let from_toml: Wrapper = toml::from_str(&toml_str).expect("deserialize toml");
            assert_eq!(from_toml, w);

            let json_str = serde_json::to_string(&w).expect("serialize json");
            let from_json: Wrapper = serde_json::from_str(&json_str).expect("deserialize json");
            assert_eq!(from_json, w);
        }

        let dragon: Wrapper =
            toml::from_str("theme = \"kanagawa_dragon\"\n").expect("parse snake_case");
        assert_eq!(dragon.theme, AppTheme::KanagawaDragon);

        let gruvbox: Wrapper =
            toml::from_str("theme = \"gruvbox_darker\"\n").expect("parse gruvbox snake_case");
        assert_eq!(gruvbox.theme, AppTheme::GruvboxDarker);
    }

    #[test]
    fn reads_saved_theme_from_disk_with_fallbacks() {
        let dir = std::env::temp_dir().join(format!(
            "ycdrs_ipc_theme_test_{}",
            std::process::id()
        ));
        let path = dir.join("ui_settings.toml");
        let _ = std::fs::remove_dir_all(&dir);

        // Missing file defaults to Dark.
        assert_eq!(read_saved_app_theme_from(&path), AppTheme::Dark);

        std::fs::create_dir_all(&dir).expect("create temp dir");

        // Legacy file without `theme` key defaults to Dark.
        std::fs::write(&path, "queue_notes_by_default = true\n").expect("write legacy");
        assert_eq!(read_saved_app_theme_from(&path), AppTheme::Dark);

        // Explicit Kanagawa Dragon value is returned.
        std::fs::write(&path, "theme = \"kanagawa_dragon\"\n").expect("write dragon");
        assert_eq!(read_saved_app_theme_from(&path), AppTheme::KanagawaDragon);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
