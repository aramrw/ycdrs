use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use rapidhash::HashMapExt as _;
use rodio::{Decoder, DeviceSinkBuilder, Player};
use yomichan_rs::anki::MediaInput;
use yomichan_rs::audio::{
    AudioClient, AudioRequest, DownloadedAudio, ResolvedAudio, SourceResolution,
    download_audio_with_options, resolve_audio_with_options,
};
use yomichan_rs::settings::core::AudioOptions;

use crate::FastHashMap;
use crate::service::SharedYomichan;

enum PlaybackCmd {
    Play {
        id: u64,
        decoder: Decoder<Cursor<Vec<u8>>>,
        volume: f32,
    },
    Stop,
}

struct TermAudioState {
    client: AudioClient,
    resolutions_cache: Mutex<FastHashMap<(String, String, String, String), Vec<SourceResolution>>>,
    url_audio_cache: Mutex<FastHashMap<String, DownloadedAudio>>,
    preferred_candidate: Mutex<FastHashMap<(String, String, String, String), ResolvedAudio>>,
    next_playback_id: AtomicU64,
    active_playback_id: Arc<AtomicU64>,
    playback_tx: Sender<PlaybackCmd>,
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

fn spawn_playback_worker(active_playback_id: Arc<AtomicU64>) -> Result<Sender<PlaybackCmd>, String> {
    let (tx, rx) = mpsc::channel::<PlaybackCmd>();
    std::thread::Builder::new()
        .name("yomichan-audio".to_string())
        .spawn(move || {
            let mut pending: Option<PlaybackCmd> = None;

            loop {
                let cmd = match pending.take() {
                    Some(c) => c,
                    None => match rx.recv() {
                        Ok(c) => c,
                        Err(_) => break,
                    },
                };

                let PlaybackCmd::Play {
                    id,
                    decoder,
                    volume,
                } = cmd
                else {
                    active_playback_id.store(0, Ordering::SeqCst);
                    continue;
                };

                let Ok(mut sink) = DeviceSinkBuilder::open_default_sink() else {
                    tracing::warn!("Could not open default audio output sink");
                    let _ = active_playback_id.compare_exchange(
                        id,
                        0,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    );
                    continue;
                };
                sink.log_on_drop(false);

                let player = Player::connect_new(sink.mixer());
                player.set_volume(volume);
                player.append(decoder);

                loop {
                    if player.empty() {
                        break;
                    }
                    match rx.recv_timeout(Duration::from_millis(40)) {
                        Ok(next_cmd) => {
                            player.stop();
                            pending = Some(next_cmd);
                            break;
                        }
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => {
                            player.stop();
                            drop(player);
                            drop(sink);
                            let _ = active_playback_id.compare_exchange(
                                id,
                                0,
                                Ordering::SeqCst,
                                Ordering::SeqCst,
                            );
                            return;
                        }
                    }
                }

                drop(player);
                drop(sink);
                let _ = active_playback_id.compare_exchange(
                    id,
                    0,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                );
            }
        })
        .map_err(|e| format!("Failed to spawn audio playback thread: {e}"))?;

    Ok(tx)
}

fn audio_state() -> Result<&'static TermAudioState, String> {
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

fn read_profile_audio_config(ycd: &SharedYomichan) -> Result<(String, AudioOptions, bool), String> {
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

fn decode_audio_bytes(data: Vec<u8>, extension: &str) -> Result<Decoder<Cursor<Vec<u8>>>, String> {
    if let Ok(decoder) = Decoder::new(Cursor::new(data.clone())) {
        return Ok(decoder);
    }

    let ext = extension.trim().trim_start_matches('.').to_ascii_lowercase();
    let fallback = match ext.as_str() {
        "ogg" | "oga" => Decoder::new_vorbis(Cursor::new(data)),
        "mp3" => Decoder::new_mp3(Cursor::new(data)),
        "wav" => Decoder::new_wav(Cursor::new(data)),
        "flac" => Decoder::new_flac(Cursor::new(data)),
        "aac" => Decoder::new_aac(Cursor::new(data)),
        "mp4" | "m4a" => Decoder::new_mp4(Cursor::new(data)),
        _ => Decoder::new(Cursor::new(data)),
    };

    fallback.map_err(|e| format!("Failed to decode audio ({extension}): {e}"))
}

fn candidate_from_downloaded(audio: &DownloadedAudio) -> ResolvedAudio {
    ResolvedAudio {
        url: audio.url.clone(),
        name: audio.name.clone(),
        source: audio.source.clone(),
        extra: Default::default(),
    }
}

/// Resolves (or returns cached) candidate audio sources for `(term, reading)` in the active profile.
///
/// Drops the [`SharedYomichan`] lock before performing any HTTP requests.
pub fn resolve_term_audio_sources(
    ycd: &SharedYomichan,
    term: &str,
    reading: &str,
) -> Result<Vec<SourceResolution>, String> {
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
        if let Some(cached) = cache.get(&key) {
            return Ok(cached.clone());
        }
    }

    let resolutions =
        resolve_audio_with_options(&state.client, &audio_opts, &language, term, reading);

    {
        let mut cache = state
            .resolutions_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.insert(key, resolutions.clone());
    }

    Ok(resolutions)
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
            let req = AudioRequest::new(term, reading, &language);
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

    let fingerprint = audio_sources_fingerprint(&audio_opts);
    let key = (language, fingerprint, term.to_string(), reading.to_string());
    {
        let mut preferred = state
            .preferred_candidate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        preferred.insert(key, candidate.clone());
    }

    Ok((downloaded, audio_opts.volume))
}

/// Fetches (or returns cached) term audio for `(term, reading)` using the active profile's
/// language and configured audio sources, honoring any pinned speaker selection.
pub fn fetch_term_audio(
    ycd: &SharedYomichan,
    term: &str,
    reading: &str,
) -> Result<(DownloadedAudio, u8), String> {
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

    let pinned_candidate = {
        let preferred = state
            .preferred_candidate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        preferred.get(&key).cloned()
    };

    if let Some(candidate) = pinned_candidate {
        return fetch_candidate_and_pin(ycd, &candidate, term, reading);
    }

    let downloaded = download_audio_with_options(
        &state.client,
        &audio_opts,
        &language,
        term,
        reading,
        None,
    )
    .map_err(|e| e.to_string())?;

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

/// Decodes `audio.data` in-process via `rodio` and plays it on the dedicated audio worker thread.
pub fn play_audio(audio: &DownloadedAudio, volume: u8) -> Result<u64, String> {
    let state = audio_state()?;
    let decoder = decode_audio_bytes(audio.data.clone(), &audio.extension)?;
    let vol = (volume.min(100) as f32) / 100.0;

    let id = state.next_playback_id.fetch_add(1, Ordering::SeqCst);
    state.active_playback_id.store(id, Ordering::SeqCst);
    if let Err(err) = state.playback_tx.send(PlaybackCmd::Play {
        id,
        decoder,
        volume: vol,
    }) {
        let _ = state
            .active_playback_id
            .compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst);
        return Err(format!("Audio playback thread stopped: {err}"));
    }

    Ok(id)
}

/// Returns `true` if `playback_id` is still actively playing.
pub fn is_playback_active(playback_id: u64) -> bool {
    let Ok(state) = audio_state() else {
        return false;
    };
    playback_id != 0 && state.active_playback_id.load(Ordering::SeqCst) == playback_id
}

/// Stops any active in-process audio playback immediately.
pub fn stop_audio() {
    let Ok(state) = audio_state() else {
        return;
    };
    state.active_playback_id.store(0, Ordering::SeqCst);
    let _ = state.playback_tx.send(PlaybackCmd::Stop);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;
    use std::thread;
    use yomichan_rs::anki_direct::model::{FullModelDetails, ModelStyling, ModelTemplates};
    use yomichan_rs::indexmap::IndexMap;
    use yomichan_rs::settings::core::{AnkiTermFieldType, AudioSourceOptions, AudioSourceType};

    fn temp_ycd(name: &str) -> (PathBuf, SharedYomichan) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base = std::env::temp_dir().join(format!("{name}_{}_{}", std::process::id(), nanos));
        fs::create_dir_all(&base).unwrap();
        let db_path = base.join("test.ycd");
        let ycd = SharedYomichan::open(&db_path).unwrap();
        (base, ycd)
    }

    fn setup_anki_model(ycd: &SharedYomichan, with_term_audio: bool) {
        let guard = ycd.0.read();
        {
            let opts_ptr = guard.options();
            let opts = opts_ptr.read();
            let mut global_anki = opts.anki().write();
            let mut models = IndexMap::new();
            let mut fields = vec!["Word".to_string()];
            if with_term_audio {
                fields.push("TermAudio".to_string());
            }
            models.insert(
                "test_model".to_string(),
                FullModelDetails {
                    name: "test_model".to_string(),
                    fields,
                    templates: ModelTemplates {
                        inner: IndexMap::new(),
                    },
                    styling: ModelStyling {
                        css: String::new(),
                        is_cloze: false,
                    },
                },
            );
            *global_anki.note_models_map_mut() = models.into();
            let mut decks = IndexMap::new();
            decks.insert("Default".to_string(), None);
            *global_anki.decks_map_mut() = decks.into();
        }

        let mut mappings = vec![AnkiTermFieldType::Term("Word".to_string())];
        if with_term_audio {
            mappings.push(AnkiTermFieldType::TermAudio("TermAudio".to_string()));
        }
        guard
            .anki()
            .configure_note_creation_by_names("test_model", "Default", &mappings, false)
            .unwrap();
    }

    #[test]
    fn fetch_for_anki_note_respects_mapping_and_caches_downloads() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = hits.clone();

        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                hits_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/");
                let (ct, body): (&str, Vec<u8>) = if path.starts_with("/list") {
                    (
                        "application/json",
                        br#"{"type":"audioSourceList","audioSources":[{"name":"S1","url":"/clip.mp3"}]}"#.to_vec(),
                    )
                } else {
                    ("audio/mpeg", b"GPUI_TERM_AUDIO".to_vec())
                };
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(&body);
            }
        });

        let (base, ycd) = temp_ycd("gpui_term_audio_test");
        {
            let guard = ycd.0.write();
            guard
                .with_profile_mut(|p| {
                    p.set_language("ja");
                    p.options.audio.enabled = true;
                    p.options.audio.volume = 80;
                    p.options.audio.enable_default_audio_sources = false;
                    p.options.audio.sources = vec![AudioSourceOptions {
                        audio_source_type: AudioSourceType::CustomJson,
                        url: format!("{base_url}/list?term={{term}}"),
                        voice: String::new(),
                    }];
                })
                .unwrap();
        }

        // Without TermAudio mapping -> returns None without hitting server
        setup_anki_model(&ycd, false);
        assert!(fetch_for_anki_note(&ycd, "花", "はな").is_none());
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // With TermAudio mapping -> fetches once from server
        setup_anki_model(&ycd, true);
        let media = fetch_for_anki_note(&ycd, "花", "はな").expect("expected term audio bytes");
        match media {
            MediaInput::Bytes(in_mem) => {
                assert_eq!(in_mem.filename, "yomichan_audio_花_はな.mp3");
                assert_eq!(in_mem.data, b"GPUI_TERM_AUDIO");
            }
            MediaInput::Path(_) => panic!("expected MediaInput::Bytes"),
        }
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // Second fetch hits in-memory cache (still only 2 HTTP hits total)
        let (cached, vol) = fetch_term_audio(&ycd, "花", "はな").unwrap();
        assert_eq!(cached.data, b"GPUI_TERM_AUDIO");
        assert_eq!(vol, 80);
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // Disabled audio -> returns None
        {
            let guard = ycd.0.write();
            guard
                .with_profile_mut(|p| p.options.audio.enabled = false)
                .unwrap();
        }
        assert!(fetch_for_anki_note(&ycd, "花", "はな").is_none());

        let _ = server.join();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn resolve_and_pin_speaker_routes_selected_speaker_to_anki() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");

        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/");
                let (ct, body): (&str, Vec<u8>) = if path.starts_with("/speakers") {
                    (
                        "application/json",
                        br#"{"type":"audioSourceList","audioSources":[{"name":"Speaker A","url":"/a.wav"},{"name":"Speaker B","url":"/b.ogg"}]}"#.to_vec(),
                    )
                } else {
                    ("audio/ogg", b"SPEAKER_B_OGG".to_vec())
                };
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(&body);
            }
        });

        let (base, ycd) = temp_ycd("gpui_pin_speaker_test");
        {
            let guard = ycd.0.write();
            guard
                .with_profile_mut(|p| {
                    p.set_language("de");
                    p.options.audio.enabled = true;
                    p.options.audio.volume = 90;
                    p.options.audio.enable_default_audio_sources = false;
                    p.options.audio.sources = vec![AudioSourceOptions {
                        audio_source_type: AudioSourceType::CustomJson,
                        url: format!("{base_url}/speakers?term={{term}}"),
                        voice: String::new(),
                    }];
                })
                .unwrap();
        }
        setup_anki_model(&ycd, true);

        let resolutions = resolve_term_audio_sources(&ycd, "sehen", "").unwrap();
        assert_eq!(resolutions.len(), 1);
        assert_eq!(resolutions[0].entries.len(), 2);

        let speaker_b = &resolutions[0].entries[1];
        let (dl, vol) = fetch_candidate_and_pin(&ycd, speaker_b, "sehen", "").unwrap();
        assert_eq!(dl.data, b"SPEAKER_B_OGG");
        assert_eq!(dl.extension, ".ogg");
        assert_eq!(vol, 90);
        assert_eq!(
            get_preferred_url(&ycd, "sehen", "").as_deref(),
            Some(speaker_b.url.as_str())
        );

        let media = fetch_for_anki_note(&ycd, "sehen", "").expect("expected pinned speaker audio");
        match media {
            MediaInput::Bytes(in_mem) => {
                assert_eq!(in_mem.filename, "yomichan_audio_sehen.ogg");
                assert_eq!(in_mem.data, b"SPEAKER_B_OGG");
            }
            MediaInput::Path(_) => panic!("expected MediaInput::Bytes"),
        }

        let _ = server.join();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rodio_decodes_synthesized_wav_bytes() {
        // Minimal 1-channel 16-bit PCM WAV header + 4 zero samples (8 bytes of audio)
        let data_size: u32 = 8;
        let file_size: u32 = 36 + data_size;
        let mut wav = Vec::with_capacity(44 + data_size as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&file_size.to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM format
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&22050u32.to_le_bytes()); // sample rate
        wav.extend_from_slice(&(22050u32 * 2).to_le_bytes()); // byte rate
        wav.extend_from_slice(&2u16.to_le_bytes()); // block align
        wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_size.to_le_bytes());
        wav.extend_from_slice(&[0u8; 8]);

        let decoder = decode_audio_bytes(wav, ".wav").expect("rodio should decode PCM WAV bytes");
        assert!(decoder.count() > 0);
    }
}
