use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};

use yomichan_rs::settings::core::AudioOptions;

use crate::drafts::PendingNotesDb;
use crate::service::SharedYomichan;

use super::{fetch_term_audio_with_config, read_profile_audio_config};

struct PrefetchJob {
    drafts: PendingNotesDb,
    note_id: i64,
    term: String,
    reading: String,
    language: String,
    audio_opts: AudioOptions,
}

static PREFETCH_TX: OnceLock<Sender<PrefetchJob>> = OnceLock::new();

fn prefetch_sender() -> &'static Sender<PrefetchJob> {
    PREFETCH_TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<PrefetchJob>();
        let rx = Arc::new(Mutex::new(rx));
        for worker_idx in 0..2 {
            let rx = Arc::clone(&rx);
            let _ = std::thread::Builder::new()
                .name(format!("yomichan-audio-prefetch-{worker_idx}"))
                .spawn(move || {
                    loop {
                        let job = {
                            let guard = rx.lock().unwrap_or_else(|p| p.into_inner());
                            guard.recv()
                        };
                        let Ok(job) = job else { break };
                        match fetch_term_audio_with_config(
                            &job.language,
                            &job.audio_opts,
                            &job.term,
                            &job.reading,
                        ) {
                            Ok(audio) => {
                                let filename = audio.suggested_filename();
                                if let Err(err) = job.drafts.attach_term_audio_if_matching(
                                    job.note_id,
                                    &job.term,
                                    &filename,
                                    &audio.data,
                                ) {
                                    tracing::debug!(
                                        "Failed to store prefetched term audio for draft {}: {}",
                                        job.note_id,
                                        err
                                    );
                                }
                            }
                            Err(err) => {
                                tracing::debug!(
                                    "Background term audio prefetch skipped for '{}': {}",
                                    job.term,
                                    err
                                );
                            }
                        }
                    }
                });
        }
        tx
    })
}

/// Spawns a non-blocking background job to download the first matching term audio track for
/// a newly saved draft note and persist its bytes in [`PendingNotesDb`].
pub fn spawn_prefetch_draft_term_audio(
    ycd: &SharedYomichan,
    drafts: &PendingNotesDb,
    note_id: i64,
    term: String,
    reading: String,
) {
    let trimmed_term = term.trim().to_string();
    if trimmed_term.is_empty() {
        return;
    }

    let Ok((language, audio_opts, has_term_audio_mapping)) = read_profile_audio_config(ycd) else {
        return;
    };
    if !has_term_audio_mapping || !audio_opts.enabled || language.is_empty() {
        return;
    }

    let _ = prefetch_sender().send(PrefetchJob {
        drafts: drafts.clone(),
        note_id,
        term: trimmed_term,
        reading: reading.trim().to_string(),
        language,
        audio_opts,
    });
}
