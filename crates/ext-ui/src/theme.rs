use std::cell::OnceCell;
use std::rc::Rc;

use gpui_kit::component::{Theme, ThemeConfig, ThemeMode, ThemeRegistry};
pub use ycdrs_ipc::AppTheme;

const KANAGAWA_DRAGON_JSON: &str = include_str!("themes/kanagawa_dragon.json");
const GRUVBOX_DARKER_JSON: &str = include_str!("themes/gruvbox_darker.json");

thread_local! {
    static KANAGAWA_DRAGON_CONFIG: OnceCell<Rc<ThemeConfig>> = const { OnceCell::new() };
    static GRUVBOX_DARKER_CONFIG: OnceCell<Rc<ThemeConfig>> = const { OnceCell::new() };
}

fn load_cached_config(cell: &'static std::thread::LocalKey<OnceCell<Rc<ThemeConfig>>>, raw: &str, label: &str) -> Rc<ThemeConfig> {
    cell.with(|c| {
        c.get_or_init(|| {
            let config: ThemeConfig = serde_json::from_str(raw)
                .unwrap_or_else(|e| panic!("embedded {label} must be a valid ThemeConfig: {e}"));
            Rc::new(config)
        })
        .clone()
    })
}

fn kanagawa_dragon_config() -> Rc<ThemeConfig> {
    load_cached_config(&KANAGAWA_DRAGON_CONFIG, KANAGAWA_DRAGON_JSON, "kanagawa_dragon.json")
}

fn gruvbox_darker_config() -> Rc<ThemeConfig> {
    load_cached_config(&GRUVBOX_DARKER_CONFIG, GRUVBOX_DARKER_JSON, "gruvbox_darker.json")
}

/// Applies `app_theme` and enforces sharp 0px corners across all GPUI Component
/// surfaces, buttons, inputs, tags, and switch tracks/thumbs.
pub fn apply_app_theme(app_theme: AppTheme, cx: &mut gpui_kit::App) {
    if !cx.has_global::<Theme>() {
        Theme::change(ThemeMode::Dark, None, cx);
    }

    let config: Rc<ThemeConfig> = match app_theme {
        AppTheme::Dark => ThemeRegistry::global(cx).default_dark_theme().clone(),
        AppTheme::Light => ThemeRegistry::global(cx).default_light_theme().clone(),
        AppTheme::KanagawaDragon => kanagawa_dragon_config(),
        AppTheme::GruvboxDarker => gruvbox_darker_config(),
    };

    Theme::update(cx, |theme| {
        theme.apply_config(&config);
        theme.radius = gpui_kit::px(0.0);
        theme.radius_lg = gpui_kit::px(0.0);
        theme.window_radius = gpui_kit::px(0.0);
    });
}

/// Reads the persisted theme from `ui_settings.toml` and applies it.
pub fn apply_saved_app_theme(cx: &mut gpui_kit::App) {
    apply_app_theme(ycdrs_ipc::read_saved_app_theme(), cx);
}

/// Returns the currently active [`AppTheme`], inferred from the GPUI global theme name
/// with a light/dark fallback for unrecognized custom themes.
pub fn active_app_theme(cx: &gpui_kit::App) -> AppTheme {
    let theme = Theme::global(cx);
    AppTheme::from_theme_name(theme.theme_name().as_ref()).unwrap_or(if theme.mode.is_dark() {
        AppTheme::Dark
    } else {
        AppTheme::Light
    })
}

/// Applies `mode` (`Dark` or `Light`) and enforces sharp 0px corners across all GPUI
/// Component surfaces, buttons, inputs, tags, and switch tracks/thumbs.
pub fn apply_sharp_theme(mode: ThemeMode, cx: &mut gpui_kit::App) {
    let app_theme = if mode.is_dark() {
        AppTheme::Dark
    } else {
        AppTheme::Light
    };
    apply_app_theme(app_theme, cx);
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::{Theme, ThemeMode};
    use gpui_kit::{Hsla, px, rgb};

    use super::{gruvbox_darker_config, kanagawa_dragon_config};

    fn hex(val: u32) -> Hsla {
        rgb(val).into()
    }

    #[test]
    fn kanagawa_dragon_parses_and_applies_expected_tokens() {
        let cfg = kanagawa_dragon_config();
        assert_eq!(cfg.name.as_ref(), "Kanagawa Dragon");
        assert_eq!(cfg.mode, ThemeMode::Dark);
        assert!(cfg.highlight.is_some());

        let mut theme = Theme::default();
        theme.apply_config(&cfg);

        assert_eq!(theme.theme_name().as_ref(), "Kanagawa Dragon");
        assert_eq!(theme.mode, ThemeMode::Dark);
        assert_eq!(theme.background, hex(0x181616));
        assert_eq!(theme.foreground, hex(0xc5c9c5));
        assert_eq!(theme.primary, hex(0x8ba4b0));
        assert_eq!(theme.secondary, hex(0x211f1e));
        assert_eq!(theme.border, hex(0x393836));
        assert_eq!(theme.link, hex(0x8ba4b0));
        assert_eq!(theme.radius, px(0.0));
        assert_eq!(theme.radius_lg, px(0.0));
        assert_eq!(theme.window_radius, px(0.0));
    }

    #[test]
    fn gruvbox_darker_parses_and_applies_expected_tokens() {
        let cfg = gruvbox_darker_config();
        assert_eq!(cfg.name.as_ref(), "Gruvbox Darker");
        assert_eq!(cfg.mode, ThemeMode::Dark);
        assert!(cfg.highlight.is_some());

        let mut theme = Theme::default();
        theme.apply_config(&cfg);

        assert_eq!(theme.theme_name().as_ref(), "Gruvbox Darker");
        assert_eq!(theme.mode, ThemeMode::Dark);
        assert_eq!(theme.background, hex(0x1d2021));
        assert_eq!(theme.foreground, hex(0xebdbb2));
        assert_eq!(theme.primary, hex(0xd79921));
        assert_eq!(theme.secondary, hex(0x282828));
        assert_eq!(theme.border, hex(0x3c3836));
        assert_eq!(theme.link, hex(0x83a598));
        assert_eq!(theme.radius, px(0.0));
        assert_eq!(theme.radius_lg, px(0.0));
        assert_eq!(theme.window_radius, px(0.0));
    }
}
