use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

use rodio::{Decoder, DeviceSinkBuilder, Player};
use yomichan_rs::audio::DownloadedAudio;

use super::audio_state;

pub(super) enum PlaybackCmd {
    Play {
        id: u64,
        decoder: Decoder<Cursor<Vec<u8>>>,
        volume: f32,
    },
    Stop,
}


pub(super) fn spawn_playback_worker(active_playback_id: Arc<AtomicU64>) -> Result<Sender<PlaybackCmd>, String> {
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


pub(super) fn decode_audio_bytes(data: Vec<u8>, extension: &str) -> Result<Decoder<Cursor<Vec<u8>>>, String> {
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


/// Decodes raw audio bytes in-process via `rodio` and plays them on the dedicated audio worker thread.
pub fn play_audio_bytes(data: Vec<u8>, extension: &str, volume: u8) -> Result<u64, String> {
    let state = audio_state()?;
    let decoder = decode_audio_bytes(data, extension)?;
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

/// Decodes `audio.data` in-process via `rodio` and plays it on the dedicated audio worker thread.
pub fn play_audio(audio: &DownloadedAudio, volume: u8) -> Result<u64, String> {
    play_audio_bytes(audio.data.clone(), &audio.extension, volume)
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

