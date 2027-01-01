use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use ycdrs_ipc::default_ui_settings_path;

fn default_host() -> String {
    "http://127.0.0.1:11434".to_string()
}

fn default_model() -> String {
    "qwen3.5:4b".to_string()
}

fn default_keep_alive() -> String {
    "-1".to_string()
}

fn default_num_ctx() -> u32 {
    4096
}

fn default_temperature() -> f32 {
    0.15
}

fn default_true() -> bool {
    true
}

fn default_idle_unload_minutes() -> u32 {
    15
}

fn default_target_lang() -> String {
    "English".to_string()
}

fn default_target_languages() -> Vec<String> {
    vec![
        "English".to_string(),
        "Japanese".to_string(),
        "Spanish".to_string(),
        "German".to_string(),
        "French".to_string(),
    ]
}

fn default_profile_name() -> String {
    "default".to_string()
}

fn default_preset_id() -> String {
    "literal".to_string()
}

/// Named Ollama runtime profile specifying model, host, context size, and thinking settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OllamaProfile {
    pub name: String,
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default = "default_keep_alive")]
    pub keep_alive: String,
    #[serde(default)]
    pub think: bool,
    #[serde(default = "default_num_ctx")]
    pub num_ctx: u32,
    #[serde(default = "default_temperature")]
    pub temperature: f32,
}

impl Default for OllamaProfile {
    fn default() -> Self {
        Self {
            name: default_profile_name(),
            host: default_host(),
            model: default_model(),
            keep_alive: default_keep_alive(),
            think: false,
            num_ctx: default_num_ctx(),
            temperature: default_temperature(),
        }
    }
}

/// User-editable prompt template preset selectable inside the popup or exposed as its own button.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PromptPreset {
    pub id: String,
    pub name: String,
    pub system_prompt: String,
    pub user_template: String,
    #[serde(default)]
    pub ollama_profile: Option<String>,
    #[serde(default)]
    pub register_button: bool,
    #[serde(default)]
    pub button_icon: Option<String>,
}

impl Default for PromptPreset {
    fn default() -> Self {
        Self {
            id: "custom".to_string(),
            name: "Custom".to_string(),
            system_prompt: "You are a helpful language assistant.".to_string(),
            user_template: "Input ({source_lang} -> {target_lang}): {text}".to_string(),
            ollama_profile: None,
            register_button: false,
            button_icon: Some("sparkles".to_string()),
        }
    }
}

pub fn default_presets() -> Vec<PromptPreset> {
    vec![
        PromptPreset {
            id: "literal".to_string(),
            name: "Literal".to_string(),
            system_prompt: concat!(
                "You are a literal linguistic glosser. Translate the input into {target_lang} strictly word-for-word in the exact original word order.\n",
                "NEVER smooth grammar into natural phrasing, NEVER localize idioms, NEVER omit pronouns/reflexives/modal particles (doch, ja, se, etc.), and NEVER add explanations or quotes.\n",
                "Input may come from video subtitles with speech-to-text/OCR typos; if a word is an obvious typo or non-word, gloss the likely intended word with [typo?] inline while keeping a single line.\n",
                "Output ONLY the literal gloss on a single line.\n\n",
                "Example 1:\n",
                "Source (de -> English): Du willst mich doch jetzt gerade verarschen.\n",
                "Gloss: You want me indeed now right mess-with.\n\n",
                "Example 2:\n",
                "Source (es -> English): No se ha hecho nada todavía.\n",
                "Gloss: Not itself has made/done nothing still.\n\n",
                "Example 3:\n",
                "Source (es -> English): se ha hecho\n",
                "Gloss: itself has made/done"
            )
            .to_string(),
            user_template: "{context_line}Source ({source_lang} -> {target_lang}): {text}\n{target_line}{hint_line}Gloss:".to_string(),
            ollama_profile: None,
            register_button: false,
            button_icon: Some("languages".to_string()),
        },
        PromptPreset {
            id: "natural".to_string(),
            name: "Natural".to_string(),
            system_prompt: concat!(
                "Translate the given {source_lang} text naturally and concisely into {target_lang}.\n",
                "Input may come from video subtitles with speech-to-text/OCR typos; if a word looks garbled, infer the likely intended word from context.\n",
                "Output ONLY the translation with no preamble, quotes, or extra notes."
            )
            .to_string(),
            user_template: "{context_line}Text: {text}\n{target_line}{hint_line}Translation ({target_lang}):".to_string(),
            ollama_profile: None,
            register_button: false,
            button_icon: Some("globe".to_string()),
        },
        PromptPreset {
            id: "breakdown".to_string(),
            name: "Breakdown".to_string(),
            system_prompt: concat!(
                "You are a concise multilingual linguistics tutor explaining in {target_lang}.\n",
                "Line 1: Write a strict word-for-word literal gloss in {target_lang} keeping the original word order.\n",
                "Line 2+: In 1 to 3 short sentences, break down the target word/phrase (literal root/etymology, register/slang nuance, and grammar role; include a brief Japanese/German/Spanish cross-reference if helpful).\n",
                "Input may come from video subtitles with speech-to-text/OCR typos; if a word is not real or looks garbled, explicitly flag it as a likely subtitle typo and suggest the closest phonetically similar real word instead of inventing an etymology or fake meaning.\n",
                "Keep it compact and skip filler.\n\n",
                "Example:\n",
                "Source (de -> English): Du willst mich doch jetzt gerade verarschen.\n",
                "Target: verarschen\n",
                "Output:\n",
                "\"You want me indeed now right mess-with.\"\n",
                "verarschen is colloquial/vulgar slang meaning \"to mess with / pull someone's leg\" (literally from der Arsch). Similar to ふざける."
            )
            .to_string(),
            user_template: "{context_line}Source ({source_lang} -> {target_lang}): {text}\n{target_line}{hint_line}Output:".to_string(),
            ollama_profile: None,
            register_button: false,
            button_icon: Some("message-square".to_string()),
        },
    ]
}

/// Persisted TOML configuration for `yomichan-ollama`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OllamaConfig {
    #[serde(default = "default_profile_name")]
    pub default_ollama_profile: String,
    #[serde(default)]
    pub profiles: Vec<OllamaProfile>,
    #[serde(default)]
    pub yomichan_profile_bindings: BTreeMap<String, String>,
    #[serde(default = "default_true")]
    pub preload_on_start: bool,
    #[serde(default = "default_true")]
    pub unload_previous_on_switch: bool,
    #[serde(default = "default_true")]
    pub unload_on_exit: bool,
    #[serde(default)]
    pub auto_unload_on_idle: bool,
    #[serde(default = "default_idle_unload_minutes")]
    pub idle_unload_minutes: u32,
    #[serde(default = "default_target_lang")]
    pub default_target_lang: String,
    #[serde(default = "default_target_languages")]
    pub target_languages: Vec<String>,
    #[serde(default = "default_preset_id")]
    pub default_preset_id: String,
    #[serde(default)]
    pub auto_pin_popup: bool,
    #[serde(default)]
    pub focus_target_word: bool,
    #[serde(default = "default_true")]
    pub include_surrounding_context: bool,
    #[serde(default = "default_true")]
    pub subtitle_typo_aware: bool,
    #[serde(default)]
    pub presets: Vec<PromptPreset>,
}

impl Default for OllamaConfig {
    fn default() -> Self {
        Self {
            default_ollama_profile: default_profile_name(),
            profiles: vec![OllamaProfile::default()],
            yomichan_profile_bindings: BTreeMap::new(),
            preload_on_start: true,
            unload_previous_on_switch: true,
            unload_on_exit: true,
            auto_unload_on_idle: false,
            idle_unload_minutes: default_idle_unload_minutes(),
            default_target_lang: default_target_lang(),
            target_languages: default_target_languages(),
            default_preset_id: default_preset_id(),
            auto_pin_popup: false,
            focus_target_word: false,
            include_surrounding_context: true,
            subtitle_typo_aware: true,
            presets: default_presets(),
        }
    }
}

impl OllamaConfig {
    pub fn ensure_valid(&mut self) {
        if self.profiles.is_empty() {
            self.profiles.push(OllamaProfile::default());
        }
        if !self
            .profiles
            .iter()
            .any(|p| p.name == self.default_ollama_profile)
        {
            self.default_ollama_profile = self.profiles[0].name.clone();
        }
        if self.presets.is_empty() {
            self.presets = default_presets();
        }
        if !self.presets.iter().any(|p| p.id == self.default_preset_id) {
            self.default_preset_id = self.presets[0].id.clone();
        }
        if self.target_languages.is_empty() {
            self.target_languages = default_target_languages();
        }
        if self.default_target_lang.trim().is_empty() {
            self.default_target_lang = self.target_languages[0].clone();
        }
        if self.idle_unload_minutes == 0 {
            self.idle_unload_minutes = default_idle_unload_minutes();
        }
    }

    pub fn idle_unload_timeout(&self) -> Option<Duration> {
        if self.auto_unload_on_idle && self.idle_unload_minutes > 0 {
            Some(Duration::from_secs(u64::from(self.idle_unload_minutes) * 60))
        } else {
            None
        }
    }

    pub fn resolve_profile(
        &self,
        yomichan_profile: Option<&str>,
        preset_override: Option<&str>,
    ) -> OllamaProfile {
        if let Some(override_name) = preset_override.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(p) = self.profiles.iter().find(|p| p.name == override_name) {
                return p.clone();
            }
        }
        if let Some(yc_profile) = yomichan_profile.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(bound_name) = self.yomichan_profile_bindings.get(yc_profile) {
                if let Some(p) = self.profiles.iter().find(|p| p.name == *bound_name) {
                    return p.clone();
                }
            }
        }
        self.profiles
            .iter()
            .find(|p| p.name == self.default_ollama_profile)
            .or_else(|| self.profiles.first())
            .cloned()
            .unwrap_or_default()
    }

    pub fn preset_by_id(&self, id: &str) -> Option<&PromptPreset> {
        self.presets.iter().find(|p| p.id == id)
    }

    pub fn default_preset(&self) -> PromptPreset {
        self.preset_by_id(&self.default_preset_id)
            .or_else(|| self.presets.first())
            .cloned()
            .unwrap_or_else(|| default_presets().into_iter().next().unwrap())
    }
}

#[derive(Clone, Debug)]
pub struct PromptVars<'a> {
    pub text: &'a str,
    pub target: Option<&'a str>,
    pub source_lang: Option<&'a str>,
    pub target_lang: &'a str,
    pub definition: Option<&'a str>,
    pub context: Option<&'a str>,
    pub subtitle_typo_aware: bool,
}

/// Renders `(system_prompt, user_prompt)` for a preset with template variables substituted.
///
/// Supported placeholders: `{text}`, `{target}`, `{source_lang}`, `{target_lang}`, `{definition}`,
/// `{context}`, plus `{context_line}`, `{target_line}`, and `{hint_line}` convenience lines that
/// collapse cleanly when absent.
pub fn render_prompt(preset: &PromptPreset, vars: &PromptVars<'_>) -> (String, String) {
    let source_lang = vars
        .source_lang
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto");
    let target = vars.target.map(str::trim).unwrap_or("");
    let definition = vars.definition.map(str::trim).unwrap_or("");
    let context = vars.context.map(str::trim).unwrap_or("");
    let context_line = if context.is_empty() {
        String::new()
    } else {
        format!("Surrounding dialogue (context only — do NOT translate this):\n{context}\n\n")
    };
    let target_line = if target.is_empty() {
        String::new()
    } else {
        format!("Target: {target}\n")
    };
    let hint_line = if definition.is_empty() {
        String::new()
    } else {
        format!("Dictionary hint: {definition}\n")
    };

    let apply = |tpl: &str| -> String {
        tpl.replace("{text}", vars.text)
            .replace("{target}", target)
            .replace("{source_lang}", source_lang)
            .replace("{target_lang}", vars.target_lang)
            .replace("{definition}", definition)
            .replace("{context}", context)
            .replace("{context_line}", &context_line)
            .replace("{target_line}", &target_line)
            .replace("{hint_line}", &hint_line)
    };

    let mut system = apply(&preset.system_prompt);
    let mut user = apply(&preset.user_template);

    // Ensure legacy user templates still receive surrounding dialogue context when provided.
    let template_uses_context =
        preset.user_template.contains("{context") || preset.system_prompt.contains("{context");
    if !context_line.is_empty() && !template_uses_context {
        user = format!("{context_line}{user}");
    }

    // Ensure legacy presets still get the subtitle typo escape hatch unless already present.
    if vars.subtitle_typo_aware && !system.to_ascii_lowercase().contains("typo") {
        let guard = if preset.id == "literal" {
            "\nInput may come from video subtitles with speech-to-text/OCR typos; if a word is an obvious typo or non-word, gloss the likely intended word with [typo?] inline while keeping a single line."
        } else {
            "\nInput may come from video subtitles with speech-to-text/OCR typos; if a word is not real or looks garbled, explicitly flag it as a likely subtitle typo and suggest the closest phonetically similar real word instead of inventing an etymology or fake meaning."
        };
        system.push_str(guard);
    }

    (system, user)
}

/// Renders the system prompt used for multi-turn follow-up questions in the popup.
pub fn render_followup_system_prompt(
    source_lang: Option<&str>,
    target_lang: &str,
    subtitle_typo_aware: bool,
) -> String {
    let source_lang = source_lang
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto");
    let mut prompt = format!(
        "You are a concise, honest linguistics tutor answering follow-up questions in {target_lang} about the {source_lang} text discussed above.\n\
Answer directly in 1 to 4 short sentences unless asked for more detail.\n\
If a previous answer was wrong or unsupported, correct it plainly instead of defending it."
    );
    if subtitle_typo_aware {
        prompt.push_str(
            "\nInput may come from video subtitles with speech-to-text/OCR typos; when asked about an unusual word, honestly check whether it is a real word or a likely subtitle/ASR typo and suggest the closest phonetically similar real word.",
        );
    }
    prompt
}

/// Canonical path to `ollama_config.toml` next to `ui_settings.toml`.
pub fn default_ollama_config_path() -> PathBuf {
    let ui_path = default_ui_settings_path();
    match ui_path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join("ollama_config.toml"),
        _ => PathBuf::from("ollama_config.toml"),
    }
}

struct ConfigInner {
    path: PathBuf,
    config: OllamaConfig,
    last_mtime: Option<SystemTime>,
}

/// Thread-safe, auto-persisting handle to [`OllamaConfig`].
#[derive(Clone)]
pub struct SharedOllamaConfig(Arc<RwLock<ConfigInner>>);

impl SharedOllamaConfig {
    pub fn load_or_default(path: PathBuf) -> Self {
        let mut config = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| toml::from_str::<OllamaConfig>(&raw).ok())
            .unwrap_or_default();
        config.ensure_valid();
        let last_mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
        let store = Self(Arc::new(RwLock::new(ConfigInner {
            path: path.clone(),
            config,
            last_mtime,
        })));
        if !path.exists() {
            let _ = store.save();
        }
        store
    }

    pub fn path(&self) -> PathBuf {
        self.0.read().path.clone()
    }

    pub fn get(&self) -> OllamaConfig {
        self.0.read().config.clone()
    }

    /// Reloads from disk if the file's mtime changed; returns `true` if reloaded.
    pub fn reload_if_changed(&self) -> bool {
        let path = self.0.read().path.clone();
        let mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
        let prev_mtime = self.0.read().last_mtime;
        if mtime.is_some() && mtime == prev_mtime {
            return false;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            return false;
        };
        let Ok(mut parsed) = toml::from_str::<OllamaConfig>(&raw) else {
            return false;
        };
        parsed.ensure_valid();
        let mut guard = self.0.write();
        guard.config = parsed;
        guard.last_mtime = mtime;
        true
    }

    pub fn update(&self, f: impl FnOnce(&mut OllamaConfig)) {
        {
            let mut guard = self.0.write();
            f(&mut guard.config);
            guard.config.ensure_valid();
        }
        let _ = self.save();
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let (path, encoded) = {
            let guard = self.0.read();
            let encoded = toml::to_string_pretty(&guard.config)?;
            (guard.path.clone(), encoded)
        };
        save_atomic(&path, &encoded)?;
        let mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
        self.0.write().last_mtime = mtime;
        Ok(())
    }
}

fn save_atomic(path: &Path, content: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(path, content)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        OllamaConfig, OllamaProfile, PromptPreset, PromptVars, SharedOllamaConfig, default_presets,
        render_followup_system_prompt, render_prompt,
    };

    #[test]
    fn toml_roundtrip_and_reload() {
        let dir = std::env::temp_dir().join(format!("yomichan_ollama_cfg_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("ollama_config.toml");

        let store = SharedOllamaConfig::load_or_default(path.clone());
        assert!(path.exists());
        assert_eq!(store.get().default_ollama_profile, "default");
        assert!(!store.get().focus_target_word);
        assert!(store.get().include_surrounding_context);
        assert!(store.get().subtitle_typo_aware);
        assert!(!store.get().auto_unload_on_idle);
        assert_eq!(store.get().idle_unload_minutes, 15);
        assert_eq!(store.get().idle_unload_timeout(), None);
        assert_eq!(store.get().presets.len(), 3);

        store.update(|cfg| {
            cfg.profiles.push(OllamaProfile {
                name: "german-gemma".to_string(),
                model: "gemma3:4b".to_string(),
                ..Default::default()
            });
            cfg.yomichan_profile_bindings
                .insert("German".to_string(), "german-gemma".to_string());
            cfg.auto_pin_popup = true;
            cfg.focus_target_word = true;
            cfg.include_surrounding_context = false;
            cfg.subtitle_typo_aware = false;
            cfg.auto_unload_on_idle = true;
            cfg.idle_unload_minutes = 20;
        });

        let reloaded = SharedOllamaConfig::load_or_default(path);
        let cfg = reloaded.get();
        assert_eq!(cfg.profiles.len(), 2);
        assert_eq!(
            cfg.yomichan_profile_bindings.get("German").map(String::as_str),
            Some("german-gemma")
        );
        assert!(cfg.auto_pin_popup);
        assert!(cfg.focus_target_word);
        assert!(!cfg.include_surrounding_context);
        assert!(!cfg.subtitle_typo_aware);
        assert!(cfg.auto_unload_on_idle);
        assert_eq!(cfg.idle_unload_minutes, 20);
        assert_eq!(
            cfg.idle_unload_timeout(),
            Some(std::time::Duration::from_secs(1200))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_toml_and_zero_idle_timeout_default_cleanly() {
        let mut parsed: OllamaConfig = toml::from_str(
            r#"
            default_ollama_profile = "default"
            unload_on_exit = true
            "#,
        )
        .unwrap();
        assert!(!parsed.auto_unload_on_idle);
        assert!(parsed.include_surrounding_context);
        assert!(parsed.subtitle_typo_aware);
        assert_eq!(parsed.idle_unload_minutes, 15);

        parsed.auto_unload_on_idle = true;
        parsed.idle_unload_minutes = 0;
        assert_eq!(parsed.idle_unload_timeout(), None);
        parsed.ensure_valid();
        assert_eq!(parsed.idle_unload_minutes, 15);
        assert_eq!(
            parsed.idle_unload_timeout(),
            Some(std::time::Duration::from_secs(900))
        );
    }

    #[test]
    fn resolves_profile_with_expected_precedence() {
        let mut cfg = OllamaConfig::default();
        cfg.profiles.push(OllamaProfile {
            name: "bound".to_string(),
            model: "qwen3:4b-instruct".to_string(),
            ..Default::default()
        });
        cfg.profiles.push(OllamaProfile {
            name: "deep".to_string(),
            model: "qwen3:8b".to_string(),
            ..Default::default()
        });
        cfg.yomichan_profile_bindings
            .insert("Spanish".to_string(), "bound".to_string());

        // Fallback to default
        assert_eq!(cfg.resolve_profile(Some("Japanese"), None).name, "default");
        // Bound profile beats default
        assert_eq!(cfg.resolve_profile(Some("Spanish"), None).name, "bound");
        // Explicit preset override beats binding
        assert_eq!(
            cfg.resolve_profile(Some("Spanish"), Some("deep")).name,
            "deep"
        );
    }

    #[test]
    fn renders_prompt_templates_cleanly() {
        let preset = &default_presets()[2]; // breakdown
        let (sys, usr) = render_prompt(
            preset,
            &PromptVars {
                text: "No se ha hecho nada todavía.",
                target: Some("se ha hecho"),
                source_lang: Some("es"),
                target_lang: "English",
                definition: Some("hacer (past participle)"),
                context: Some("Previous lines:\n- Es increíble."),
                subtitle_typo_aware: true,
            },
        );
        assert!(sys.contains("English"));
        assert!(sys.to_ascii_lowercase().contains("typo"));
        assert!(usr.contains("Surrounding dialogue (context only — do NOT translate this):"));
        assert!(usr.contains("- Es increíble."));
        assert!(usr.contains("Source (es -> English): No se ha hecho nada todavía."));
        assert!(usr.contains("Target: se ha hecho"));
        assert!(usr.contains("Dictionary hint: hacer (past participle)"));

        let (_, usr_no_opt) = render_prompt(
            preset,
            &PromptVars {
                text: "se ha hecho",
                target: None,
                source_lang: None,
                target_lang: "English",
                definition: None,
                context: None,
                subtitle_typo_aware: true,
            },
        );
        assert!(usr_no_opt.contains("Source (auto -> English): se ha hecho"));
        assert!(!usr_no_opt.contains("Surrounding dialogue"));
        assert!(!usr_no_opt.contains("Target:"));
        assert!(!usr_no_opt.contains("Dictionary hint:"));
    }

    #[test]
    fn legacy_preset_gets_context_prepended_and_typo_guard_without_duplication() {
        let legacy = PromptPreset {
            id: "literal".to_string(),
            name: "Literal".to_string(),
            system_prompt: "Gloss into {target_lang} on one line.".to_string(),
            user_template: "Source: {text}".to_string(),
            ollama_profile: None,
            register_button: false,
            button_icon: None,
        };
        let (sys, usr) = render_prompt(
            &legacy,
            &PromptVars {
                text: "¡Vacinante!",
                target: None,
                source_lang: Some("es"),
                target_lang: "English",
                definition: None,
                context: Some("Previous lines:\n- Ese poder..."),
                subtitle_typo_aware: true,
            },
        );
        assert!(usr.starts_with("Surrounding dialogue (context only — do NOT translate this):"));
        assert!(usr.ends_with("Source: ¡Vacinante!"));
        assert!(sys.contains("[typo?]"));

        let (sys_no_guard, _) = render_prompt(
            &legacy,
            &PromptVars {
                text: "¡Vacinante!",
                target: None,
                source_lang: Some("es"),
                target_lang: "English",
                definition: None,
                context: None,
                subtitle_typo_aware: false,
            },
        );
        assert!(!sys_no_guard.to_ascii_lowercase().contains("typo"));

        // Default preset already contains "typo" -> not appended a second time
        let default_breakdown = &default_presets()[2];
        let (bd_sys, _) = render_prompt(
            default_breakdown,
            &PromptVars {
                text: "¡Vacinante!",
                target: None,
                source_lang: Some("es"),
                target_lang: "English",
                definition: None,
                context: None,
                subtitle_typo_aware: true,
            },
        );
        assert_eq!(bd_sys.matches("Input may come from video subtitles").count(), 1);
    }

    #[test]
    fn renders_followup_system_prompt_with_optional_typo_rule() {
        let with_typo = render_followup_system_prompt(Some("es"), "English", true);
        assert!(with_typo.contains("English"));
        assert!(with_typo.contains("es"));
        assert!(with_typo.to_ascii_lowercase().contains("typo"));

        let without_typo = render_followup_system_prompt(None, "English", false);
        assert!(without_typo.contains("auto"));
        assert!(!without_typo.to_ascii_lowercase().contains("typo"));
    }
}
