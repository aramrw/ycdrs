mod playback;
mod prefetch;

#[cfg(test)]
mod tests;

use std::sync::atomic::AtomicU64;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};

use rapidhash::HashMapExt as _;
use yomichan_rs::anki::MediaInput;
use yomichan_rs::audio::{
    AudioClient, AudioRequest, AudioSource, DownloadedAudio, ResolvedAudio,
    effective_audio_sources_from_profile,
};
use yomichan_rs::settings::core::AudioOptions;

use crate::FastHashMap;
use crate::service::SharedYomichan;

pub use playback::{is_playback_active, play_audio, play_audio_bytes, stop_audio};
pub use prefetch::spawn_prefetch_draft_term_audio;

use playback::{PlaybackCmd, spawn_playback_worker};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceEntryState {
    /// Not yet queried (rendered dimmed; clickable to query on demand).
    Untried,
    /// Currently being queried on demand.
    Loading,
    /// Queried; empty `entries` or `Some(error)` indicates no audio was found.
    Resolved {
        entries: Vec<ResolvedAudio>,
        error: Option<String>,
    },
}

/// A single source entry in the speaker picker dropdown, in profile priority order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceMenuItem {
    pub source: AudioSource,
    pub state: SourceEntryState,
}


pub(super) struct TermAudioState {
    client: AudioClient,
    resolutions_cache: Mutex<FastHashMap<(String, String, String, String), Vec<SourceMenuItem>>>,
    url_audio_cache: Mutex<FastHashMap<String, DownloadedAudio>>,
    preferred_candidate: Mutex<FastHashMap<(String, String, String, String), ResolvedAudio>>,
    pub(super) next_playback_id: AtomicU64,
    pub(super) active_playback_id: Arc<AtomicU64>,
    pub(super) playback_tx: Sender<PlaybackCmd>,
}

fn audio_sources_fingerprint(opts: &AudioOptions) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = write!(out, "{}:", opts.enable_default_audio_sources);
    for src in &opts.sources {
        let _ = write!(out, "{:?}|{}|{};", src.audio_source_type, src.url, src.voice);
    }
    out
}

/// Clears all cached audio resolutions, downloaded audio clips, and pinned speaker selections.
pub fn clear_audio_cache() {
    let Ok(state) = audio_state() else {
        return;
    };
    if let Ok(mut c) = state.resolutions_cache.lock() {
        c.clear();
    }
    if let Ok(mut c) = state.url_audio_cache.lock() {
        c.clear();
    }
    if let Ok(mut c) = state.preferred_candidate.lock() {
        c.clear();
    }
}

static TERM_AUDIO_STATE: OnceLock<Result<TermAudioState, String>> = OnceLock::new();


pub(super) fn audio_state() -> Result<&'static TermAudioState, String> {
    let res = TERM_AUDIO_STATE.get_or_init(|| {
        let client = AudioClient::new().map_err(|e| e.to_string())?;
        let active_playback_id = Arc::new(AtomicU64::new(0));
        let playback_tx = spawn_playback_worker(Arc::clone(&active_playback_id))?;
        Ok(TermAudioState {
            client,
            resolutions_cache: Mutex::new(FastHashMap::new()),
            url_audio_cache: Mutex::new(FastHashMap::new()),
            preferred_candidate: Mutex::new(FastHashMap::new()),
            next_playback_id: AtomicU64::new(1),
            active_playback_id,
            playback_tx,
        })
    });
    res.as_ref().map_err(Clone::clone)
}

pub(super) fn read_profile_audio_config(ycd: &SharedYomichan) -> Result<(String, AudioOptions, bool), String> {
    let guard = ycd.0.read();
    let has_term_audio_mapping = guard.anki().has_term_audio_mapping();
    let (language, audio_opts) = guard
        .with_profile(|profile| {
            (
                profile.options().general.language.trim().to_string(),
                profile.options().audio.clone(),
            )
        })
        .map_err(|e| e.to_string())?;
    Ok((language, audio_opts, has_term_audio_mapping))
}


fn candidate_from_downloaded(audio: &DownloadedAudio) -> ResolvedAudio {
    ResolvedAudio {
        url: audio.url.clone(),
        name: audio.name.clone(),
        source: audio.source.clone(),
        extra: Default::default(),
    }
}

fn resolve_single_with_client(
    client: &AudioClient,
    source: &AudioSource,
    req: &AudioRequest,
) -> SourceEntryState {
    match client.resolve_source(source, req) {
        Ok(entries) => SourceEntryState::Resolved {
            entries,
            error: None,
        },
        Err(err) => SourceEntryState::Resolved {
            entries: Vec::new(),
            error: Some(err.to_string()),
        },
    }
}

fn load_or_init_menu_items(
    state: &TermAudioState,
    key: &(String, String, String, String),
    audio_opts: &AudioOptions,
) -> Vec<SourceMenuItem> {
    let cache = state
        .resolutions_cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(cached) = cache.get(key) {
        return cached.clone();
    }
    effective_audio_sources_from_profile(audio_opts)
        .into_iter()
        .map(|source| SourceMenuItem {
            source,
            state: SourceEntryState::Untried,
        })
        .collect()
}

fn update_cached_source_state(
    state: &TermAudioState,
    key: &(String, String, String, String),
    audio_opts: &AudioOptions,
    source: &AudioSource,
    resolved: SourceEntryState,
) -> Vec<SourceMenuItem> {
    let mut cache = state
        .resolutions_cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let items = cache.entry(key.clone()).or_insert_with(|| {
        effective_audio_sources_from_profile(audio_opts)
            .into_iter()
            .map(|src| SourceMenuItem {
                source: src,
                state: SourceEntryState::Untried,
            })
            .collect()
    });
    if let Some(slot) = items.iter_mut().find(|item| &item.source == source) {
        slot.state = resolved;
    }
    items.clone()
}

/// Lazily resolves candidate audio sources for `(term, reading)` in the active profile.
///
/// Walks effective sources in priority order (`LanguagePod101` first among defaults), stopping
/// at the first source that returns audio entries and leaving subsequent sources `Untried` so
/// they can be queried on demand. Drops the [`SharedYomichan`] lock before HTTP requests.
pub fn resolve_term_audio_sources(
    ycd: &SharedYomichan,
    term: &str,
    reading: &str,
) -> Result<Vec<SourceMenuItem>, String> {
    let state = audio_state()?;
    let (language, audio_opts, _) = read_profile_audio_config(ycd)?;
    if language.is_empty() {
        return Err("No active language set in profile".to_string());
    }

    let fingerprint = audio_sources_fingerprint(&audio_opts);
    let key = (
        language.clone(),
        fingerprint,
        term.to_string(),
        reading.to_string(),
    );
    let items = load_or_init_menu_items(state, &key, &audio_opts);

    let has_hit = items.iter().any(|item| {
        matches!(
            &item.state,
            SourceEntryState::Resolved { entries, error: None } if !entries.is_empty()
        )
    });
    let has_untried = items
        .iter()
        .any(|item| matches!(item.state, SourceEntryState::Untried));
    if has_hit || !has_untried {
        let mut cache = state
            .resolutions_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.entry(key).or_insert_with(|| items.clone());
        return Ok(items);
    }

    let req = AudioRequest::new(term, reading, &language);
    let mut latest = items.clone();
    for item in &items {
        match &item.state {
            SourceEntryState::Resolved {
                entries,
                error: None,
            } if !entries.is_empty() => break,
            SourceEntryState::Resolved { .. } => continue,
            SourceEntryState::Untried | SourceEntryState::Loading => {
                let resolved = resolve_single_with_client(&state.client, &item.source, &req);
                let found_entries = matches!(
                    &resolved,
                    SourceEntryState::Resolved { entries, error: None } if !entries.is_empty()
                );
                latest =
                    update_cached_source_state(state, &key, &audio_opts, &item.source, resolved);
                if found_entries {
                    break;
                }
            }
        }
    }

    Ok(latest)
}

/// Resolves a single audio source on demand for `(term, reading)`, reusing cached results if
/// already resolved and updating only that source's slot in `resolutions_cache`.
pub fn resolve_single_term_audio_source(
    ycd: &SharedYomichan,
    source: &AudioSource,
    term: &str,
    reading: &str,
) -> Result<SourceEntryState, String> {
    let state = audio_state()?;
    let (language, audio_opts, _) = read_profile_audio_config(ycd)?;
    if language.is_empty() {
        return Err("No active language set in profile".to_string());
    }

    let fingerprint = audio_sources_fingerprint(&audio_opts);
    let key = (
        language.clone(),
        fingerprint,
        term.to_string(),
        reading.to_string(),
    );
    {
        let cache = state
            .resolutions_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(items) = cache.get(&key) {
            if let Some(item) = items.iter().find(|i| &i.source == source) {
                if matches!(item.state, SourceEntryState::Resolved { .. }) {
                    return Ok(item.state.clone());
                }
            }
        }
    }

    let req = AudioRequest::new(term, reading, &language);
    let resolved = resolve_single_with_client(&state.client, source, &req);
    update_cached_source_state(state, &key, &audio_opts, source, resolved.clone());
    Ok(resolved)
}

/// Returns the currently pinned/preferred audio URL for `(term, reading)` in the active language, if any.
pub fn get_preferred_url(ycd: &SharedYomichan, term: &str, reading: &str) -> Option<String> {
    let state = audio_state().ok()?;
    let (language, audio_opts, _) = read_profile_audio_config(ycd).ok()?;
    if language.is_empty() {
        return None;
    }
    let fingerprint = audio_sources_fingerprint(&audio_opts);
    let key = (language, fingerprint, term.to_string(), reading.to_string());
    let preferred = state
        .preferred_candidate
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    preferred.get(&key).map(|c| c.url.clone())
}

/// Downloads (or returns cached) bytes for a specific [`ResolvedAudio`] candidate and pins it as
/// the preferred speaker for `(term, reading)` so subsequent quick-plays and Anki exports use it.
pub fn fetch_candidate_and_pin(
    ycd: &SharedYomichan,
    candidate: &ResolvedAudio,
    term: &str,
    reading: &str,
) -> Result<(DownloadedAudio, u8), String> {
    let state = audio_state()?;
    let (language, audio_opts, _) = read_profile_audio_config(ycd)?;
    if language.is_empty() {
        return Err("No active language set in profile".to_string());
    }

    let downloaded =
        fetch_candidate_with_config(state, candidate, &language, &audio_opts, term, reading, true)?;
    Ok((downloaded, audio_opts.volume))
}

/// Downloads (or returns cached) bytes for a specific [`ResolvedAudio`] candidate without
/// modifying the pinned speaker preference for `(term, reading)`.
pub fn fetch_candidate_preview(
    ycd: &SharedYomichan,
    candidate: &ResolvedAudio,
    term: &str,
    reading: &str,
) -> Result<(DownloadedAudio, u8), String> {
    let state = audio_state()?;
    let (language, audio_opts, _) = read_profile_audio_config(ycd)?;
    if language.is_empty() {
        return Err("No active language set in profile".to_string());
    }

    let downloaded = fetch_candidate_with_config(
        state,
        candidate,
        &language,
        &audio_opts,
        term,
        reading,
        false,
    )?;
    Ok((downloaded, audio_opts.volume))
}

/// Returns the active profile's configured audio playback volume (0..=100), defaulting to 100.
pub fn profile_audio_volume(ycd: &SharedYomichan) -> u8 {
    read_profile_audio_config(ycd)
        .map(|(_, opts, _)| opts.volume)
        .unwrap_or(100)
}

fn fetch_candidate_with_config(
    state: &TermAudioState,
    candidate: &ResolvedAudio,
    language: &str,
    audio_opts: &AudioOptions,
    term: &str,
    reading: &str,
    pin: bool,
) -> Result<DownloadedAudio, String> {
    let cached_opt = {
        let url_cache = state
            .url_audio_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        url_cache.get(&candidate.url).cloned()
    };

    let downloaded = match cached_opt {
        Some(audio) => audio,
        None => {
            let req = AudioRequest::new(term, reading, language);
            let audio = state
                .client
                .download(candidate, &req)
                .map_err(|e| e.to_string())?;
            let mut url_cache = state
                .url_audio_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            url_cache.insert(candidate.url.clone(), audio.clone());
            audio
        }
    };

    if pin {
        let fingerprint = audio_sources_fingerprint(audio_opts);
        let key = (
            language.to_string(),
            fingerprint,
            term.to_string(),
            reading.to_string(),
        );
        let mut preferred = state
            .preferred_candidate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        preferred.insert(key, candidate.clone());
    }

    Ok(downloaded)
}

pub(super) fn fetch_term_audio_with_config(
    language: &str,
    audio_opts: &AudioOptions,
    term: &str,
    reading: &str,
) -> Result<DownloadedAudio, String> {
    let state = audio_state()?;
    if language.is_empty() {
        return Err("No active language set in profile".to_string());
    }

    let fingerprint = audio_sources_fingerprint(audio_opts);
    let key = (
        language.to_string(),
        fingerprint,
        term.to_string(),
        reading.to_string(),
    );

    let pinned_candidate = {
        let preferred = state
            .preferred_candidate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        preferred.get(&key).cloned()
    };

    if let Some(candidate) = pinned_candidate {
        return fetch_candidate_with_config(
            state,
            &candidate,
            language,
            audio_opts,
            term,
            reading,
            true,
        );
    }

    let sources = effective_audio_sources_from_profile(audio_opts);
    let req = AudioRequest::new(term, reading, language);
    let mut errors = Vec::new();

    for source in sources {
        let cached_state = {
            let cache = state
                .resolutions_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            cache
                .get(&key)
                .and_then(|items| items.iter().find(|i| i.source == source))
                .map(|i| i.state.clone())
        };

        let resolved = match cached_state {
            Some(s @ SourceEntryState::Resolved { .. }) => s,
            _ => {
                let s = resolve_single_with_client(&state.client, &source, &req);
                update_cached_source_state(state, &key, audio_opts, &source, s.clone());
                s
            }
        };

        let SourceEntryState::Resolved { entries, error } = resolved else {
            continue;
        };
        if let Some(err) = error {
            errors.push(err);
            continue;
        }

        for candidate in entries {
            match state.client.download(&candidate, &req) {
                Ok(downloaded) => {
                    {
                        let mut url_cache = state
                            .url_audio_cache
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        url_cache.insert(downloaded.url.clone(), downloaded.clone());
                    }
                    {
                        let mut preferred = state
                            .preferred_candidate
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        preferred.insert(key, candidate_from_downloaded(&downloaded));
                    }
                    return Ok(downloaded);
                }
                Err(err) => errors.push(err.to_string()),
            }
        }
    }

    if errors.is_empty() {
        Err("No audio found".to_string())
    } else {
        Err(format!("No audio found: {}", errors.join("; ")))
    }
}

/// Fetches (or returns cached) term audio for `(term, reading)` using the active profile's
/// language and configured audio sources, honoring any pinned speaker selection.
pub fn fetch_term_audio(
    ycd: &SharedYomichan,
    term: &str,
    reading: &str,
) -> Result<(DownloadedAudio, u8), String> {
    let (language, audio_opts, _) = read_profile_audio_config(ycd)?;
    let downloaded = fetch_term_audio_with_config(&language, &audio_opts, term, reading)?;
    Ok((downloaded, audio_opts.volume))
}


/// Fetches term audio as [`MediaInput::Bytes`] for Anki note creation when the active profile
/// has `audio.enabled == true` and an Anki field mapped to `TermAudio`.
///
/// Honors any speaker pinned via the entry card's speaker picker menu. Returns `None` (without
/// failing card creation) if no `TermAudio` field is mapped, audio is disabled, or fetching fails.
pub fn fetch_for_anki_note(
    ycd: &SharedYomichan,
    term: &str,
    reading: &str,
) -> Option<MediaInput> {
    let trimmed_term = term.trim();
    if trimmed_term.is_empty() {
        return None;
    }

    let Ok((language, audio_opts, has_term_audio_mapping)) = read_profile_audio_config(ycd) else {
        return None;
    };
    if !has_term_audio_mapping || !audio_opts.enabled || language.is_empty() {
        return None;
    }

    match fetch_term_audio(ycd, trimmed_term, reading.trim()) {
        Ok((audio, _)) => Some(MediaInput::from(audio)),
        Err(err) => {
            tracing::warn!("Skipping term audio for '{}': {}", trimmed_term, err);
            None
        }
    }
}
