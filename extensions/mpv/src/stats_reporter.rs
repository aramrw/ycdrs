use std::collections::HashMap;
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

use ycdrs_ipc::IpcClient;

const EXTENSION_ID: &str = "ycdrs-mpv";
const EVENT_SUBJECT_LOOKUP: &str = "subject_lookup";
const EVENT_SUBJECT_MINE: &str = "subject_mine";
const EVENT_DURATION_SEC: &str = "duration_sec";

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(60);
const MIN_FLUSH_DURATION_SEC: f64 = 5.0;
const LOOKUP_COOLDOWN: Duration = Duration::from_secs(60);
const CHANNEL_CAPACITY: usize = 128;

enum ReporterMsg {
    Playback {
        connected: bool,
        paused: bool,
        subject: Option<String>,
    },
    Lookup {
        subject: String,
        term: String,
        pos_ratio: Option<f64>,
    },
    Mine {
        subject: String,
    },
    Shutdown {
        reply: SyncSender<()>,
    },
}

/// Non-blocking, fire-and-forget background stats reporter for `ycdrs-mpv`.
///
/// Uses a bounded channel with `try_send` so playback, Anime4K shaders, and the
/// subtitle overlay thread can never stall even if `ycdrs` is busy or offline.
#[derive(Clone)]
pub struct MpvStatsReporter {
    tx: SyncSender<ReporterMsg>,
}

impl MpvStatsReporter {
    pub fn new(ipc_addr: String) -> Self {
        let (tx, rx) = mpsc::sync_channel::<ReporterMsg>(CHANNEL_CAPACITY);
        let _ = std::thread::Builder::new()
            .name("mpv-stats-reporter".to_string())
            .spawn(move || {
                let client = IpcClient::new(ipc_addr);
                run_reporter(rx, |event_type, subject, value_num| {
                    let _ = client.record_stat_event(
                        EXTENSION_ID,
                        event_type,
                        Some(subject),
                        None,
                        Some(value_num),
                        None,
                    );
                });
            });
        Self { tx }
    }

    pub fn update_playback(&self, connected: bool, paused: bool, subject: Option<String>) {
        let _ = self.tx.try_send(ReporterMsg::Playback {
            connected,
            paused,
            subject,
        });
    }

    pub fn record_lookup(&self, subject: String, term: String, pos_ratio: Option<f64>) {
        let subject = subject.trim().to_string();
        let term = term.trim().to_string();
        if subject.is_empty() || term.is_empty() {
            return;
        }
        let pos_ratio = pos_ratio.filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0));
        let _ = self.tx.try_send(ReporterMsg::Lookup {
            subject,
            term,
            pos_ratio,
        });
    }

    pub fn record_mine(&self, subject: String) {
        let subject = subject.trim().to_string();
        if subject.is_empty() {
            return;
        }
        let _ = self.tx.try_send(ReporterMsg::Mine { subject });
    }

    pub fn shutdown(&self) {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self.tx.try_send(ReporterMsg::Shutdown { reply: reply_tx }).is_ok() {
            let _ = reply_rx.recv_timeout(Duration::from_millis(750));
        }
    }
}

struct ReporterState {
    connected: bool,
    paused: bool,
    current_subject: Option<String>,
    active_since: Option<Instant>,
    accumulated_sec: f64,
    cooldown: HashMap<(String, String), Instant>,
}

impl ReporterState {
    fn new() -> Self {
        Self {
            connected: false,
            paused: false,
            current_subject: None,
            active_since: None,
            accumulated_sec: 0.0,
            cooldown: HashMap::new(),
        }
    }

    fn pause_timer(&mut self, now: Instant) {
        if let Some(start) = self.active_since.take() {
            self.accumulated_sec += now.saturating_duration_since(start).as_secs_f64();
        }
    }

    fn sync_timer(&mut self, now: Instant) {
        let should_run = self.connected && !self.paused && self.current_subject.is_some();
        if should_run {
            if self.active_since.is_none() {
                self.active_since = Some(now);
            }
        } else {
            self.pause_timer(now);
        }
    }

    fn flush_duration(&mut self, now: Instant, emit: &mut impl FnMut(&str, String, f64)) {
        if let Some(start) = self.active_since {
            self.accumulated_sec += now.saturating_duration_since(start).as_secs_f64();
            self.active_since = Some(now);
        }
        if self.accumulated_sec >= MIN_FLUSH_DURATION_SEC {
            if let Some(subject) = self.current_subject.clone() {
                let secs = self.accumulated_sec.round();
                self.accumulated_sec = 0.0;
                emit(EVENT_DURATION_SEC, subject, secs);
            } else {
                self.accumulated_sec = 0.0;
            }
        }
    }

    fn handle_playback(
        &mut self,
        now: Instant,
        connected: bool,
        paused: bool,
        subject: Option<String>,
        emit: &mut impl FnMut(&str, String, f64),
    ) {
        let subject = subject
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let subject_changed = subject != self.current_subject;
        let disconnected = self.connected && !connected;

        if subject_changed || disconnected {
            self.pause_timer(now);
            self.flush_duration(now, emit);
            self.accumulated_sec = 0.0;
            self.current_subject = if connected { subject } else { None };
        }
        self.connected = connected;
        self.paused = paused;
        self.sync_timer(now);
    }

    fn should_record_lookup(&mut self, now: Instant, subject: &str, term: &str) -> bool {
        let key = (subject.to_string(), term.trim().to_lowercase());
        if let Some(&last) = self.cooldown.get(&key) {
            if now.saturating_duration_since(last) < LOOKUP_COOLDOWN {
                return false;
            }
        }
        self.cooldown.insert(key, now);
        if self.cooldown.len() > 1_024 {
            self.cooldown
                .retain(|_, &mut t| now.saturating_duration_since(t) < LOOKUP_COOLDOWN);
        }
        true
    }
}

fn run_reporter(rx: mpsc::Receiver<ReporterMsg>, mut emit: impl FnMut(&str, String, f64)) {
    let mut state = ReporterState::new();
    loop {
        match rx.recv_timeout(HEARTBEAT_INTERVAL) {
            Ok(ReporterMsg::Playback {
                connected,
                paused,
                subject,
            }) => {
                state.handle_playback(Instant::now(), connected, paused, subject, &mut emit);
            }
            Ok(ReporterMsg::Lookup {
                subject,
                term,
                pos_ratio,
            }) => {
                let now = Instant::now();
                if state.should_record_lookup(now, &subject, &term) {
                    emit(EVENT_SUBJECT_LOOKUP, subject, pos_ratio.unwrap_or(-1.0));
                }
            }
            Ok(ReporterMsg::Mine { subject }) => {
                emit(EVENT_SUBJECT_MINE, subject, 1.0);
            }
            Ok(ReporterMsg::Shutdown { reply }) => {
                let now = Instant::now();
                state.pause_timer(now);
                state.flush_duration(now, &mut emit);
                let _ = reply.send(());
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                state.flush_duration(Instant::now(), &mut emit);
            }
            Err(RecvTimeoutError::Disconnected) => {
                let now = Instant::now();
                state.pause_timer(now);
                state.flush_duration(now, &mut emit);
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedups_lookups_within_cooldown_and_flushes_active_duration_on_switch() {
        let mut state = ReporterState::new();
        let t0 = Instant::now();
        let mut events: Vec<(String, String, f64)> = Vec::new();
        let mut emit = |et: &str, subj: String, val: f64| {
            events.push((et.to_string(), subj, val));
        };

        assert!(state.should_record_lookup(t0, "Ep 01", "食べる"));
        assert!(!state.should_record_lookup(t0 + Duration::from_secs(10), "Ep 01", "食べる"));
        assert!(state.should_record_lookup(t0 + Duration::from_secs(10), "Ep 02", "食べる"));
        assert!(state.should_record_lookup(t0 + Duration::from_secs(61), "Ep 01", "食べる"));

        state.handle_playback(t0, true, false, Some("Ep 01".to_string()), &mut emit);
        state.handle_playback(
            t0 + Duration::from_secs(20),
            true,
            true,
            Some("Ep 01".to_string()),
            &mut emit,
        );
        // Paused time should not accumulate.
        state.handle_playback(
            t0 + Duration::from_secs(120),
            true,
            false,
            Some("Ep 01".to_string()),
            &mut emit,
        );
        // Switching episode flushes active time (~20s, not 120s).
        state.handle_playback(
            t0 + Duration::from_secs(130),
            true,
            false,
            Some("Ep 02".to_string()),
            &mut emit,
        );

        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, EVENT_DURATION_SEC);
        assert_eq!(events[0].1, "Ep 01");
        assert!((events[0].2 - 30.0).abs() < 1.0);
    }
}
