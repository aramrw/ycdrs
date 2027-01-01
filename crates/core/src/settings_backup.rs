use std::fs;
use std::path::Path;

use anyhow::Context as _;
use serde::{Deserialize, Serialize};
use yomichan_rs::settings::core::YomichanOptions;

use crate::service::SharedYomichan;
use crate::ui_config::{SharedUiSettings, UiSettings};

pub const SETTINGS_BACKUP_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_EXPORT_FILENAME: &str = "ycdrs-settings.json";

fn default_schema_version() -> u32 {
    SETTINGS_BACKUP_SCHEMA_VERSION
}

/// Portable JSON snapshot of `ycdrs` settings (`YomichanOptions` + `UiSettings`),
/// excluding dictionary tables and pending Anki drafts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettingsBackup {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub yomichan_options: YomichanOptions,
    #[serde(default)]
    pub ui_settings: UiSettings,
}

/// Captures an in-memory [`SettingsBackup`] snapshot from `ycd` and `ui_settings`.
pub fn capture_settings_backup(
    ycd: &SharedYomichan,
    ui_settings: &SharedUiSettings,
) -> SettingsBackup {
    let yomichan_options = ycd.0.read().options().read().clone();
    let ui_settings = ui_settings.snapshot();
    SettingsBackup {
        schema_version: SETTINGS_BACKUP_SCHEMA_VERSION,
        yomichan_options,
        ui_settings,
    }
}

/// Serializes all settings into a pretty-printed JSON file at `path`.
pub fn export_settings_to_path(
    ycd: &SharedYomichan,
    ui_settings: &SharedUiSettings,
    path: impl AsRef<Path>,
) -> anyhow::Result<SettingsBackup> {
    let path = path.as_ref();
    let backup = capture_settings_backup(ycd, ui_settings);
    let body =
        serde_json::to_string_pretty(&backup).context("Failed to serialize settings backup")?;

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).with_context(|| {
                format!("Failed to create export directory '{}'", parent.display())
            })?;
        }
    }

    fs::write(path, body)
        .with_context(|| format!("Failed to write settings backup to '{}'", path.display()))?;
    Ok(backup)
}

/// Validates and normalizes deserialized [`YomichanOptions`] so profile indices and
/// shared [`GlobalAnkiOptions`](yomichan_rs::settings::core::GlobalAnkiOptions) pointers
/// remain consistent.
pub fn normalize_imported_options(opts: &mut YomichanOptions) -> anyhow::Result<()> {
    if opts.profiles.is_empty() {
        anyhow::bail!("Settings file contains no profiles.");
    }
    if opts.current_profile >= opts.profiles.len() {
        opts.current_profile = 0;
    }
    if opts.id().is_empty() {
        opts.set_id("global_user_options".to_string());
    }

    let shared_anki = opts.anki.clone();
    for profile_ptr in opts.profiles.values() {
        profile_ptr.with_ptr_mut(|profile| {
            profile
                .anki_options_mut()
                .set_global_anki_options(shared_anki.clone());
        });
    }
    Ok(())
}

/// Loads a JSON [`SettingsBackup`] from `path`, validates it, and persists both
/// `YomichanOptions` (into `db.ycd`) and `UiSettings` (into `ui_settings.toml`)
/// without altering dictionary data or pending drafts.
pub fn import_settings_from_path(
    ycd: &SharedYomichan,
    ui_settings: &SharedUiSettings,
    path: impl AsRef<Path>,
) -> anyhow::Result<SettingsBackup> {
    let path = path.as_ref();
    let raw = fs::read_to_string(path)
        .with_context(|| format!("Failed to read settings backup '{}'", path.display()))?;
    let mut backup: SettingsBackup = serde_json::from_str(&raw)
        .with_context(|| format!("Failed to parse settings backup '{}'", path.display()))?;

    normalize_imported_options(&mut backup.yomichan_options)?;

    let previous = {
        let guard = ycd.0.read();
        let opts_ptr = guard.options();
        let previous = {
            let mut opts_guard = opts_ptr.write();
            std::mem::replace(&mut *opts_guard, backup.yomichan_options.clone())
        };
        if let Err(err) = guard.save_settings() {
            *opts_ptr.write() = previous;
            return Err(anyhow::anyhow!(
                "Failed to persist imported settings to database: {err}"
            ));
        }
        previous
    };

    if let Err(err) = ui_settings.replace_all(backup.ui_settings.clone()) {
        let guard = ycd.0.read();
        *guard.options().write() = previous;
        let _ = guard.save_settings();
        return Err(err).context("Failed to persist imported UI settings");
    }

    Ok(backup)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use yomichan_rs::indexmap::IndexMap;
    use yomichan_rs::settings::core::{DecksMap, DictionaryOptions, SearchResolution};

    use super::{
        SETTINGS_BACKUP_SCHEMA_VERSION, SettingsBackup, export_settings_to_path,
        import_settings_from_path,
    };
    use crate::service::SharedYomichan;
    use crate::ui_config::{DictGroup, SharedUiSettings};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "yomichan_settings_backup_{name}_{}_{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn export_and_import_roundtrip_persists_across_reopen() {
        let dir = temp_dir("roundtrip");
        let src_db = dir.join("src.ycd");
        let src_ui_path = dir.join("src_ui.toml");
        let export_path = dir.join("nested").join("ycdrs-settings.json");

        let src_ycd = SharedYomichan::open(&src_db).expect("open src ycd");
        let src_ui = SharedUiSettings::load_or_default(&src_ui_path);

        {
            let guard = src_ycd.0.read();
            let opts_ptr = guard.options();
            {
                let mut opts = opts_ptr.write();
                opts.create_new_profile("Spanish")
                    .expect("create Spanish profile");
                opts.current_profile = 1;

                {
                    let mut global_anki = opts.anki.write();
                    *global_anki.decks_map_mut() =
                        DecksMap::from(IndexMap::from([("Mining".to_string(), None)]));
                }

                let default_prof = opts
                    .find_profile_by_name("Default")
                    .expect("default profile");
                {
                    let mut p = default_prof.write();
                    p.set_language("ja");
                    let mut dict = DictionaryOptions::new("JMdict".to_string());
                    dict.enabled = true;
                    dict.allow_secondary_searches = true;
                    p.dictionaries_mut().insert("JMdict".to_string(), dict);
                    p.anki_options_mut().set_server("8766".to_string());
                    p.anki_options_mut()
                        .set_tags(vec!["ycdrs".to_string(), "jp".to_string()]);
                }

                let es_prof = opts
                    .find_profile_by_name("Spanish")
                    .expect("Spanish profile");
                {
                    let mut p = es_prof.write();
                    p.set_language("es");
                    p.options_mut().translation.search_resolution = SearchResolution::Word;
                    let mut d1 = DictionaryOptions::new("wty-es-en".to_string());
                    d1.enabled = true;
                    let mut d2 = DictionaryOptions::new("freq-es".to_string());
                    d2.enabled = false;
                    p.dictionaries_mut().insert("wty-es-en".to_string(), d1);
                    p.dictionaries_mut().insert("freq-es".to_string(), d2);
                    p.reorder_dictionaries(&["freq-es".to_string(), "wty-es-en".to_string()]);
                }
            }
            guard.save_settings().expect("save src settings");
        }

        src_ui.set_queue_notes_by_default(false);
        src_ui.set_check_duplicates_on_open(false);
        src_ui.set_global_dictionary_groups(vec![DictGroup {
            id: "grp-es".to_string(),
            name: "Spanish".to_string(),
            members: vec!["wty-es-en".to_string()],
            collapsed: true,
        }]);
        src_ui.set_group_collapsed("Spanish", "grp-es", false);

        let exported = export_settings_to_path(&src_ycd, &src_ui, &export_path)
            .expect("export settings to json");
        assert_eq!(exported.schema_version, SETTINGS_BACKUP_SCHEMA_VERSION);
        assert!(export_path.is_file());

        let dst_db = dir.join("dst.ycd");
        let dst_ui_path = dir.join("dst_ui.toml");
        {
            let dst_ycd = SharedYomichan::open(&dst_db).expect("open dst ycd");
            let dst_ui = SharedUiSettings::load_or_default(&dst_ui_path);

            let imported = import_settings_from_path(&dst_ycd, &dst_ui, &export_path)
                .expect("import settings into dst");
            assert_eq!(
                imported.yomichan_options.profiles.keys().collect::<Vec<_>>(),
                vec!["Default", "Spanish"]
            );
            assert_eq!(dst_ycd.active_profile_name(), "Spanish");

            // Verify GlobalAnkiOptions shared pointer linkage across all profiles.
            {
                let guard = dst_ycd.0.read();
                let opts_ptr = guard.options();
                let opts = opts_ptr.read();
                opts.anki.write().decks_map_mut().insert(
                    "AddedAfterImport".to_string(),
                    None,
                );
                for profile_ptr in opts.profiles.values() {
                    let prof = profile_ptr.read();
                    assert!(
                        prof.anki_options()
                            .global_anki_options()
                            .read()
                            .decks_map()
                            .contains_key("AddedAfterImport")
                    );
                }
            }

            assert!(!dst_ui.queue_notes_by_default());
            assert!(!dst_ui.check_duplicates_on_open());
            assert_eq!(dst_ui.global_dictionary_groups().len(), 1);
            assert!(!dst_ui.is_group_collapsed("Spanish", "grp-es", true));
        }

        // Reopen from disk to verify persistence in db.ycd and ui_settings.toml.
        let reopened_ycd = SharedYomichan::open(&dst_db).expect("reopen dst ycd");
        let reopened_ui = SharedUiSettings::load_or_default(&dst_ui_path);
        assert_eq!(reopened_ycd.active_profile_name(), "Spanish");
        {
            let guard = reopened_ycd.0.read();
            let opts_ptr = guard.options();
            let opts = opts_ptr.read();
            assert_eq!(opts.current_profile, 1);

            let default_prof = opts.find_profile_by_name("Default").unwrap();
            let default_read = default_prof.read();
            assert_eq!(default_read.anki_options().server(), "8766");
            assert_eq!(default_read.anki_options().tags(), &vec!["ycdrs", "jp"]);
            assert!(
                default_read
                    .dictionaries()
                    .get("JMdict")
                    .is_some_and(|d| d.allow_secondary_searches)
            );

            let es_prof = opts.find_profile_by_name("Spanish").unwrap();
            let es_read = es_prof.read();
            assert_eq!(es_read.options().general.language, "es");
            assert_eq!(
                es_read.options().translation.search_resolution,
                SearchResolution::Word
            );
            assert_eq!(
                es_read.dictionaries().keys().cloned().collect::<Vec<_>>(),
                vec!["freq-es", "wty-es-en"]
            );
        }
        assert!(!reopened_ui.queue_notes_by_default());
        assert!(!reopened_ui.check_duplicates_on_open());
        assert_eq!(reopened_ui.global_dictionary_groups().len(), 1);
        assert!(!reopened_ui.is_group_collapsed("Spanish", "grp-es", true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_rejects_empty_profiles_without_clobbering_existing() {
        let dir = temp_dir("empty_profiles");
        let db_path = dir.join("db.ycd");
        let ui_path = dir.join("ui.toml");
        let bad_json = dir.join("bad.json");

        let ycd = SharedYomichan::open(&db_path).expect("open ycd");
        let ui = SharedUiSettings::load_or_default(&ui_path);

        {
            let guard = ycd.0.read();
            guard.set_language("de").expect("set language");
            guard.save_settings().expect("save settings");
        }
        ui.set_queue_notes_by_default(false);

        let mut empty_opts = ycd.0.read().options().read().clone();
        empty_opts.profiles.clear();
        let bad_backup = SettingsBackup {
            schema_version: 1,
            yomichan_options: empty_opts,
            ui_settings: Default::default(),
        };
        std::fs::write(&bad_json, serde_json::to_string(&bad_backup).unwrap())
            .expect("write bad json");

        let err = import_settings_from_path(&ycd, &ui, &bad_json)
            .expect_err("empty profiles must be rejected");
        assert!(err.to_string().contains("no profiles"));

        assert_eq!(ycd.0.read().language().unwrap(), "de");
        assert!(!ui.queue_notes_by_default());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_clamps_out_of_bounds_current_profile_and_defaults_optional_fields() {
        let dir = temp_dir("clamp_profile");
        let db_path = dir.join("db.ycd");
        let ui_path = dir.join("ui.toml");
        let json_path = dir.join("minimal.json");

        let ycd = SharedYomichan::open(&db_path).expect("open ycd");
        let ui = SharedUiSettings::load_or_default(&ui_path);

        let mut opts = ycd.0.read().options().read().clone();
        opts.current_profile = 99;
        let payload = serde_json::json!({
            "yomichan_options": opts
        });
        std::fs::write(&json_path, serde_json::to_string_pretty(&payload).unwrap())
            .expect("write minimal json");

        let imported = import_settings_from_path(&ycd, &ui, &json_path).expect("import minimal");
        assert_eq!(imported.schema_version, SETTINGS_BACKUP_SCHEMA_VERSION);
        assert_eq!(imported.yomichan_options.current_profile, 0);
        assert!(imported.ui_settings.queue_notes_by_default);
        assert_eq!(ycd.0.read().options().read().current_profile, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
