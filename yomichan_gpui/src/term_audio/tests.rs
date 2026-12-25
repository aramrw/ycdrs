use super::playback::decode_audio_bytes;
use super::*;
use crate::drafts::PendingNotesDb;
use std::sync::atomic::Ordering;
use std::time::Duration;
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
    let speaker_b = match &resolutions[0].state {
        SourceEntryState::Resolved { entries, error } => {
            assert!(error.is_none());
            assert_eq!(entries.len(), 2);
            &entries[1]
        }
        other => panic!("expected resolved entries, got {other:?}"),
    };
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

#[test]
fn spawn_prefetch_draft_term_audio_persists_bytes_in_background() {
    use crate::drafts::DraftMediaKind;
    use yomichan_ipc::DraftNotePayload;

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
                    br#"{"type":"audioSourceList","audioSources":[{"name":"S1","url":"/prefetched.mp3"}]}"#.to_vec(),
                )
            } else {
                ("audio/mpeg", b"PREFETCHED_TERM_BYTES".to_vec())
            };
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(hdr.as_bytes());
            let _ = stream.write_all(&body);
        }
    });

    let (base, ycd) = temp_ycd("gpui_term_audio_prefetch_test");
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

    let drafts = PendingNotesDb::in_memory().unwrap();
    let unmapped_id = drafts
        .insert_payload(&DraftNotePayload {
            term: "風".to_string(),
            reading: "かぜ".to_string(),
            definition: "wind".to_string(),
            sentence: None,
            audio_path: None,
            image_path: None,
            tags: Vec::new(),
            serialized_entry_json: None,
            profile: None,
        })
        .unwrap();

    // Without TermAudio mapping -> zero HTTP requests
    setup_anki_model(&ycd, false);
    spawn_prefetch_draft_term_audio(&ycd, &drafts, unmapped_id, "風".into(), "かぜ".into());
    thread::sleep(Duration::from_millis(60));
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert!(drafts.get_media(unmapped_id, DraftMediaKind::TermAudio).unwrap().is_none());

    // With TermAudio mapping -> downloads and persists bytes asynchronously
    setup_anki_model(&ycd, true);
    let mapped_id = drafts
        .insert_payload(&DraftNotePayload {
            term: "月".to_string(),
            reading: "つき".to_string(),
            definition: "moon".to_string(),
            sentence: None,
            audio_path: None,
            image_path: None,
            tags: Vec::new(),
            serialized_entry_json: None,
            profile: None,
        })
        .unwrap();

    spawn_prefetch_draft_term_audio(&ycd, &drafts, mapped_id, "月".into(), "つき".into());

    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut stored = None;
    while std::time::Instant::now() < deadline {
        if let Some(media) = drafts.get_media(mapped_id, DraftMediaKind::TermAudio).unwrap() {
            stored = Some(media);
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }

    let stored = stored.expect("expected prefetched TermAudio blob to be stored");
    assert_eq!(stored.filename, "yomichan_audio_月_つき.mp3");
    assert_eq!(stored.data, b"PREFETCHED_TERM_BYTES");
    assert!(drafts.list_revisions(mapped_id).unwrap().is_empty());
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    let _ = server.join();
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn profile_volume_and_preview_do_not_modify_preferred_url() {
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
                    br#"{"type":"audioSourceList","audioSources":[{"name":"Preview A","url":"/preview_a.ogg"}]}"#.to_vec(),
                )
            } else {
                ("audio/ogg", b"PREVIEW_OGG".to_vec())
            };
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(hdr.as_bytes());
            let _ = stream.write_all(&body);
        }
    });

    let (base, ycd) = temp_ycd("gpui_preview_audio_test");
    {
        let guard = ycd.0.write();
        guard
            .with_profile_mut(|p| {
                p.set_language("de");
                p.options.audio.enabled = true;
                p.options.audio.volume = 65;
                p.options.audio.enable_default_audio_sources = false;
                p.options.audio.sources = vec![AudioSourceOptions {
                    audio_source_type: AudioSourceType::CustomJson,
                    url: format!("{base_url}/speakers?term={{term}}"),
                    voice: String::new(),
                }];
            })
            .unwrap();
    }

    assert_eq!(profile_audio_volume(&ycd), 65);
    assert!(get_preferred_url(&ycd, "wohl", "").is_none());

    let resolutions = resolve_term_audio_sources(&ycd, "wohl", "").unwrap();
    let candidate = match &resolutions[0].state {
        SourceEntryState::Resolved { entries, error } => {
            assert!(error.is_none());
            &entries[0]
        }
        other => panic!("expected resolved entries, got {other:?}"),
    };
    let (dl, vol) = fetch_candidate_preview(&ycd, candidate, "wohl", "").unwrap();
    assert_eq!(dl.data, b"PREVIEW_OGG");
    assert_eq!(vol, 65);
    assert!(get_preferred_url(&ycd, "wohl", "").is_none());

    let _ = server.join();
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn lazy_resolve_stops_at_first_hit_and_resolves_untried_on_demand() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let hits_s1 = Arc::new(AtomicUsize::new(0));
    let hits_s2 = Arc::new(AtomicUsize::new(0));
    let hits_s3 = Arc::new(AtomicUsize::new(0));
    let (h1, h2, h3) = (hits_s1.clone(), hits_s2.clone(), hits_s3.clone());

    let server = thread::spawn(move || {
        for _ in 0..3 {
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
            let (status, ct, body): (&str, &str, Vec<u8>) = if path.starts_with("/s1") {
                h1.fetch_add(1, Ordering::SeqCst);
                ("500 Internal Server Error", "text/plain", b"fail".to_vec())
            } else if path.starts_with("/s2") {
                h2.fetch_add(1, Ordering::SeqCst);
                (
                    "200 OK",
                    "application/json",
                    br#"{"type":"audioSourceList","audioSources":[{"name":"S2A","url":"/s2a.mp3"},{"name":"S2B","url":"/s2b.mp3"}]}"#.to_vec(),
                )
            } else {
                h3.fetch_add(1, Ordering::SeqCst);
                (
                    "200 OK",
                    "application/json",
                    br#"{"type":"audioSourceList","audioSources":[{"name":"S3A","url":"/s3a.ogg"}]}"#.to_vec(),
                )
            };
            let hdr = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(hdr.as_bytes());
            let _ = stream.write_all(&body);
        }
    });

    let (base, ycd) = temp_ycd("gpui_lazy_resolve_test");
    let s1 = AudioSourceOptions {
        audio_source_type: AudioSourceType::CustomJson,
        url: format!("{base_url}/s1?term={{term}}"),
        voice: String::new(),
    };
    let s2 = AudioSourceOptions {
        audio_source_type: AudioSourceType::CustomJson,
        url: format!("{base_url}/s2?term={{term}}"),
        voice: String::new(),
    };
    let s3 = AudioSourceOptions {
        audio_source_type: AudioSourceType::CustomJson,
        url: format!("{base_url}/s3?term={{term}}"),
        voice: String::new(),
    };
    {
        let guard = ycd.0.write();
        guard
            .with_profile_mut(|p| {
                p.set_language("de");
                p.options.audio.enabled = true;
                p.options.audio.enable_default_audio_sources = false;
                p.options.audio.sources = vec![s1, s2, s3.clone()];
            })
            .unwrap();
    }

    let initial = resolve_term_audio_sources(&ycd, "früher", "").unwrap();
    assert_eq!(initial.len(), 3);
    assert!(matches!(
        &initial[0].state,
        SourceEntryState::Resolved { entries, error: Some(_) } if entries.is_empty()
    ));
    assert!(matches!(
        &initial[1].state,
        SourceEntryState::Resolved { entries, error: None } if entries.len() == 2
    ));
    assert_eq!(initial[2].state, SourceEntryState::Untried);
    assert_eq!(hits_s1.load(Ordering::SeqCst), 1);
    assert_eq!(hits_s2.load(Ordering::SeqCst), 1);
    assert_eq!(hits_s3.load(Ordering::SeqCst), 0);

    // Second call serves from cache with zero HTTP hits.
    let cached = resolve_term_audio_sources(&ycd, "früher", "").unwrap();
    assert_eq!(cached, initial);
    assert_eq!(hits_s1.load(Ordering::SeqCst), 1);
    assert_eq!(hits_s2.load(Ordering::SeqCst), 1);
    assert_eq!(hits_s3.load(Ordering::SeqCst), 0);

    // On-demand query hits only source 3 and updates its slot while preserving 1 and 2.
    let src3 = AudioSource::CustomJson { url: s3.url };
    let resolved3 = resolve_single_term_audio_source(&ycd, &src3, "früher", "").unwrap();
    assert!(matches!(
        &resolved3,
        SourceEntryState::Resolved { entries, error: None } if entries.len() == 1
    ));
    assert_eq!(hits_s3.load(Ordering::SeqCst), 1);

    let after = resolve_term_audio_sources(&ycd, "früher", "").unwrap();
    assert_eq!(after[0], initial[0]);
    assert_eq!(after[1], initial[1]);
    assert_eq!(after[2].state, resolved3);

    let _ = server.join();
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn default_effective_sources_prioritize_language_pod_101() {
    let opts = AudioOptions::default();
    assert_eq!(
        effective_audio_sources_from_profile(&opts),
        vec![
            AudioSource::LanguagePod101,
            AudioSource::LinguaLibre,
            AudioSource::Wiktionary,
        ]
    );
}
