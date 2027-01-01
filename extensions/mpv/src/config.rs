use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::{KeyDownEvent, KeyUpEvent};
use serde::{Deserialize, Serialize};
use ycdrs_ipc::default_ui_settings_path;

/// When the asbplayer-style Trim & Preview popup should appear when mining a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TrimPopupMode {
    #[default]
    Always,
    HotkeyOnly,
    Never,
}

/// Where `mpv` should seek after successfully mining or updating a clip from the Trim & Preview popup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PostMineSeekMode {
    /// Seek to the end of the recorded/trimmed clip so playback resumes after it.
    #[default]
    ClipEnd,
    /// Rewind to the start of the recorded/trimmed clip.
    RewindToStart,
}

/// Picture format generated for mined Anki cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MediaImageFormat {
    #[default]
    StillJpeg,
    AnimatedWebp,
    Gif,
}

impl MediaImageFormat {
    pub fn short_label(self) -> &'static str {
        match self {
            Self::StillJpeg => "Still",
            Self::AnimatedWebp => "WebP",
            Self::Gif => "GIF",
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_keybind() -> String {
    "m".to_string()
}
fn default_record_keybind() -> String {
    "r".to_string()
}
fn default_action_keybind() -> String {
    "t".to_string()
}
fn default_context_before() -> u32 {
    3
}
fn default_context_after() -> u32 {
    1
}
fn default_fps() -> u32 {
    12
}
fn default_width() -> u32 {
    640
}
fn default_padding_ms() -> u32 {
    150
}
fn default_delay_step_ms() -> u32 {
    100
}
fn default_font_size() -> u32 {
    24
}

/// Persisted settings for `yomichan-mpv`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MpvConfig {
    pub auto_hover: bool,
    #[serde(default = "default_true")]
    pub auto_pause: bool,
    pub prefer_popup: bool,
    #[serde(default = "default_true")]
    pub controls_visible: bool,
    pub trim_popup_mode: TrimPopupMode,
    pub post_mine_seek_mode: PostMineSeekMode,
    #[serde(default = "default_keybind")]
    pub trim_popup_keybind: String,
    #[serde(default = "default_record_keybind")]
    pub record_clip_keybind: String,
    #[serde(default = "default_action_keybind")]
    pub action_popup_keybind: String,
    #[serde(default = "default_true")]
    pub pause_on_action_popup: bool,
    #[serde(default)]
    pub auto_pin_action_popup: bool,
    #[serde(default = "default_context_before")]
    pub surrounding_context_before: u32,
    #[serde(default = "default_context_after")]
    pub surrounding_context_after: u32,
    pub image_format: MediaImageFormat,
    #[serde(default = "default_fps")]
    pub anim_fps: u32,
    #[serde(default = "default_width")]
    pub media_width: u32,
    #[serde(default)]
    pub anim_max_duration_ms: u32,
    #[serde(default = "default_padding_ms")]
    pub audio_padding_ms: u32,
    #[serde(default = "default_delay_step_ms")]
    pub sub_delay_step_ms: u32,
    #[serde(default = "default_font_size")]
    pub subtitle_font_size: u32,
    #[serde(default = "default_true")]
    pub record_audio: bool,
    #[serde(default = "default_true")]
    pub record_image: bool,
    #[serde(default = "default_true")]
    pub follow_mpv_focus: bool,
    #[serde(default)]
    pub close_when_mpv_closes: bool,
    #[serde(default = "default_true")]
    pub minimize_when_mpv_minimizes: bool,
    #[serde(default)]
    pub last_video_path: Option<String>,
}

impl Default for MpvConfig {
    fn default() -> Self {
        Self {
            auto_hover: false,
            auto_pause: true,
            prefer_popup: false,
            controls_visible: true,
            trim_popup_mode: TrimPopupMode::Always,
            post_mine_seek_mode: PostMineSeekMode::ClipEnd,
            trim_popup_keybind: default_keybind(),
            record_clip_keybind: default_record_keybind(),
            action_popup_keybind: default_action_keybind(),
            pause_on_action_popup: true,
            auto_pin_action_popup: false,
            surrounding_context_before: default_context_before(),
            surrounding_context_after: default_context_after(),
            image_format: MediaImageFormat::StillJpeg,
            anim_fps: default_fps(),
            media_width: default_width(),
            anim_max_duration_ms: 0,
            audio_padding_ms: default_padding_ms(),
            sub_delay_step_ms: default_delay_step_ms(),
            subtitle_font_size: default_font_size(),
            record_audio: true,
            record_image: true,
            follow_mpv_focus: true,
            close_when_mpv_closes: false,
            minimize_when_mpv_minimizes: true,
            last_video_path: None,
        }
    }
}

/// Canonical path to `mpv_config.json` next to `ui_settings.toml`.
pub fn default_mpv_config_path() -> PathBuf {
    let ui_path = default_ui_settings_path();
    match ui_path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join("mpv_config.json"),
        _ => PathBuf::from("mpv_config.json"),
    }
}

/// Shared, auto-persisting handle to [`MpvConfig`] on the UI thread.
#[derive(Clone)]
pub struct SharedMpvConfig {
    path: PathBuf,
    inner: Rc<RefCell<MpvConfig>>,
}

impl SharedMpvConfig {
    pub fn load_or_default(path: PathBuf, cli_auto_hover: bool) -> Self {
        let mut cfg = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<MpvConfig>(&raw).ok())
            .unwrap_or_default();
        if cli_auto_hover {
            cfg.auto_hover = true;
        }
        Self {
            path,
            inner: Rc::new(RefCell::new(cfg)),
        }
    }

    pub fn get(&self) -> MpvConfig {
        self.inner.borrow().clone()
    }

    pub fn reload_from_disk(&self) {
        if let Ok(raw) = fs::read_to_string(&self.path) {
            if let Ok(cfg) = serde_json::from_str::<MpvConfig>(&raw) {
                *self.inner.borrow_mut() = cfg;
            }
        }
    }

    pub fn record_last_video_path(&self, path: &std::path::Path) {
        let next = path.to_string_lossy().into_owned();
        if next.is_empty() {
            return;
        }
        let unchanged = self.inner.borrow().last_video_path.as_deref() == Some(next.as_str());
        if !unchanged {
            self.update(|c| c.last_video_path = Some(next));
        }
    }

    pub fn update(&self, f: impl FnOnce(&mut MpvConfig)) {
        {
            let mut guard = self.inner.borrow_mut();
            f(&mut guard);
        }
        if let Err(err) = self.save() {
            tracing::warn!("Failed to persist {}: {err}", self.path.display());
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let body = serde_json::to_string_pretty(&*self.inner.borrow())?;
        fs::write(&self.path, body)?;
        Ok(())
    }
}

/// Checks whether `ev` matches a normalized keybind string such as `"m"`, `"cmd-m"`,
/// or `"ctrl-shift-space"`.
pub fn matches_keybind(ev: &KeyDownEvent, spec: &str) -> bool {
    let ks = &ev.keystroke;
    matches_keybind_parts(
        ks.modifiers.platform,
        ks.modifiers.control,
        ks.modifiers.alt,
        ks.modifiers.shift,
        &ks.key,
        spec,
    )
}

pub fn matches_keybind_parts(
    platform: bool,
    control: bool,
    alt: bool,
    shift: bool,
    key: &str,
    spec: &str,
) -> bool {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return false;
    }

    let parts: Vec<&str> = trimmed
        .split('-')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return false;
    }

    let mut want_platform = false;
    let mut want_control = false;
    let mut want_alt = false;
    let mut want_shift = false;
    let mut want_key: Option<String> = None;

    for (idx, part) in parts.iter().enumerate() {
        let lower = part.to_ascii_lowercase();
        let is_last = idx + 1 == parts.len();
        if !is_last {
            match lower.as_str() {
                "cmd" | "super" | "meta" | "platform" => want_platform = true,
                "ctrl" | "control" => want_control = true,
                "alt" | "option" | "opt" => want_alt = true,
                "shift" => want_shift = true,
                _ => return false,
            }
        } else {
            want_key = Some(lower);
        }
    }

    let Some(want_key) = want_key else {
        return false;
    };

    platform == want_platform
        && control == want_control
        && alt == want_alt
        && shift == want_shift
        && key.to_ascii_lowercase() == want_key
}

/// Formats a [`KeyDownEvent`] into a normalized keybind string, returning `None` for
/// bare modifier presses.
pub fn format_keybind(ev: &KeyDownEvent) -> Option<String> {
    let ks = &ev.keystroke;
    format_keybind_parts(
        ks.modifiers.platform,
        ks.modifiers.control,
        ks.modifiers.alt,
        ks.modifiers.shift,
        &ks.key,
    )
}

pub fn format_keybind_parts(
    platform: bool,
    control: bool,
    alt: bool,
    shift: bool,
    key: &str,
) -> Option<String> {
    let lower = key.trim().to_ascii_lowercase();
    if lower.is_empty()
        || matches!(
            lower.as_str(),
            "shift" | "control" | "ctrl" | "alt" | "option" | "platform" | "meta" | "super" | "capslock"
        )
    {
        return None;
    }

    let mut parts = Vec::new();
    if control {
        parts.push("ctrl");
    }
    if alt {
        parts.push("alt");
    }
    if shift {
        parts.push("shift");
    }
    if platform {
        parts.push("cmd");
    }
    parts.push(lower.as_str());
    Some(parts.join("-"))
}

/// Returns `true` if releasing a key matches the base key (or a required modifier)
/// of a keybind spec like `"t"` or `"cmd-shift-t"`.
pub fn key_up_matches_keybind(ev: &KeyUpEvent, spec: &str) -> bool {
    key_up_matches_keybind_parts(&ev.keystroke.key, spec)
}

pub fn key_up_matches_keybind_parts(key: &str, spec: &str) -> bool {
    let spec = spec.trim();
    if spec.is_empty() {
        return false;
    }
    let parts: Vec<&str> = spec
        .split('-')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let Some(base_key) = parts.last().map(|s| s.to_ascii_lowercase()) else {
        return false;
    };
    let released = key.trim().to_ascii_lowercase();
    if released.is_empty() {
        return false;
    }
    if released == base_key {
        return true;
    }
    for mod_part in &parts[..parts.len().saturating_sub(1)] {
        let lower = mod_part.to_ascii_lowercase();
        let matched = match lower.as_str() {
            "cmd" | "super" | "meta" | "platform" => {
                matches!(released.as_str(), "platform" | "meta" | "super" | "cmd")
            }
            "ctrl" | "control" => matches!(released.as_str(), "control" | "ctrl"),
            "alt" | "option" | "opt" => matches!(released.as_str(), "alt" | "option"),
            "shift" => released == "shift",
            _ => false,
        };
        if matched {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{
        MediaImageFormat, MpvConfig, PostMineSeekMode, SharedMpvConfig, TrimPopupMode,
        format_keybind_parts, key_up_matches_keybind_parts, matches_keybind_parts,
    };

    #[test]
    fn config_roundtrips_json() {
        let dir = std::env::temp_dir().join(format!("yomichan_mpv_cfg_{}", std::process::id()));
        let path = dir.join("mpv_config.json");
        let _ = std::fs::remove_dir_all(&dir);

        let store = SharedMpvConfig::load_or_default(path.clone(), false);
        assert_eq!(store.get().trim_popup_mode, TrimPopupMode::Always);
        assert_eq!(store.get().post_mine_seek_mode, PostMineSeekMode::ClipEnd);
        assert_eq!(store.get().trim_popup_keybind, "m");
        assert_eq!(store.get().record_clip_keybind, "r");
        assert_eq!(store.get().image_format, MediaImageFormat::StillJpeg);
        assert_eq!(store.get().last_video_path, None);

        store.update(|c| {
            c.trim_popup_mode = TrimPopupMode::HotkeyOnly;
            c.post_mine_seek_mode = PostMineSeekMode::RewindToStart;
            c.trim_popup_keybind = "cmd-shift-t".to_string();
            c.record_clip_keybind = "cmd-shift-r".to_string();
            c.image_format = MediaImageFormat::AnimatedWebp;
            c.anim_fps = 15;
            c.media_width = 480;
            c.anim_max_duration_ms = 2500;
            c.sub_delay_step_ms = 250;
            c.subtitle_font_size = 30;
            c.close_when_mpv_closes = true;
            c.minimize_when_mpv_minimizes = false;
            c.last_video_path = Some("/tmp/ep01.mkv".to_string());
        });

        let reloaded = SharedMpvConfig::load_or_default(path, false);
        let cfg = reloaded.get();
        assert_eq!(cfg, store.get());
        assert_eq!(cfg.anim_max_duration_ms, 2500);
        assert_eq!(cfg.subtitle_font_size, 30);
        assert!(cfg.close_when_mpv_closes);
        assert!(!cfg.minimize_when_mpv_minimizes);
        assert_eq!(cfg.last_video_path.as_deref(), Some("/tmp/ep01.mkv"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn matches_and_formats_keybinds() {
        assert!(matches_keybind_parts(false, false, false, false, "m", "m"));
        assert!(!matches_keybind_parts(true, false, false, false, "m", "m"));
        assert!(matches_keybind_parts(
            true,
            false,
            false,
            true,
            "t",
            "cmd-shift-T"
        ));
        assert!(matches_keybind_parts(
            false,
            true,
            true,
            false,
            "space",
            "ctrl-option-space"
        ));
        assert!(!matches_keybind_parts(false, false, false, false, "m", ""));

        assert_eq!(
            format_keybind_parts(false, false, false, false, "M"),
            Some("m".to_string())
        );
        assert_eq!(
            format_keybind_parts(true, false, false, true, "t"),
            Some("shift-cmd-t".to_string())
        );
        assert_eq!(format_keybind_parts(false, false, false, true, "shift"), None);
    }

    #[test]
    fn key_up_matches_base_or_modifier() {
        assert!(key_up_matches_keybind_parts("t", "t"));
        assert!(key_up_matches_keybind_parts("T", "t"));
        assert!(!key_up_matches_keybind_parts("x", "t"));
        assert!(key_up_matches_keybind_parts("t", "cmd-shift-t"));
        assert!(key_up_matches_keybind_parts("shift", "cmd-shift-t"));
        assert!(key_up_matches_keybind_parts("platform", "cmd-shift-t"));
        assert!(!key_up_matches_keybind_parts("t", ""));
    }

    #[test]
    fn legacy_config_defaults_action_popup_fields() {
        let legacy_json = r#"{"auto_hover":false,"auto_pause":true}"#;
        let cfg: MpvConfig = serde_json::from_str(legacy_json).expect("parse legacy mpv config");
        assert_eq!(cfg.action_popup_keybind, "t");
        assert_eq!(cfg.post_mine_seek_mode, PostMineSeekMode::ClipEnd);
        assert!(cfg.pause_on_action_popup);
        assert!(!cfg.auto_pin_action_popup);
        assert_eq!(cfg.surrounding_context_before, 3);
        assert_eq!(cfg.surrounding_context_after, 1);
    }
}
