use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc as async_mpsc;

/// Lock-free live `mpv` playback position (`time-pos` in seconds) updated on the IPC reader thread.
#[derive(Clone, Debug)]
pub struct LiveTimePos(Arc<AtomicU64>);

impl Default for LiveTimePos {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveTimePos {
    pub fn new() -> Self {
        Self(Arc::new(AtomicU64::new(f64::NAN.to_bits())))
    }

    pub fn get(&self) -> Option<f64> {
        let v = f64::from_bits(self.0.load(Ordering::Relaxed));
        v.is_finite().then_some(v)
    }

    pub fn set(&self, val: Option<f64>) {
        let bits = val
            .filter(|v| v.is_finite())
            .unwrap_or(f64::NAN)
            .to_bits();
        self.0.store(bits, Ordering::Relaxed);
    }
}

/// Active subtitle track metadata observed from `mpv`'s `track-list`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubtitleTrackInfo {
    pub external_filename: Option<String>,
    pub ff_index: Option<u32>,
    pub track_id: Option<u32>,
    pub codec: Option<String>,
}

/// Live synchronized playback & subtitle state observed from `mpv`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MpvState {
    pub connected: bool,
    pub sub_text: String,
    pub sub_start: Option<f64>,
    pub sub_end: Option<f64>,
    pub sub_delay: f64,
    pub time_pos: Option<f64>,
    pub duration: Option<f64>,
    pub active_sub_track: Option<SubtitleTrackInfo>,
    pub paused: bool,
    pub window_minimized: bool,
    pub window_focused: Option<bool>,
    pub media_path: Option<String>,
    pub media_title: Option<String>,
    pub working_directory: Option<String>,
}

/// Property & connection events emitted by [`MpvClient`].
#[derive(Clone, Debug, PartialEq)]
pub enum MpvEvent {
    Connected,
    Disconnected,
    SubText(String),
    SubStart(Option<f64>),
    SubEnd(Option<f64>),
    SubDelay(f64),
    TimePos(Option<f64>),
    Duration(Option<f64>),
    ActiveSubTrack(Option<SubtitleTrackInfo>),
    Paused(bool),
    WindowMinimized(bool),
    WindowFocused(Option<bool>),
    MediaPath(Option<String>),
    MediaTitle(Option<String>),
    WorkingDirectory(Option<String>),
}

impl MpvState {
    /// Resolves a path reported by `mpv` against `working-directory` when relative.
    pub fn resolve_path(&self, raw: &str) -> PathBuf {
        let p = Path::new(raw);
        if p.is_absolute() {
            p.to_path_buf()
        } else if let Some(wd) = self.working_directory.as_deref().filter(|s| !s.is_empty()) {
            Path::new(wd).join(p)
        } else {
            p.to_path_buf()
        }
    }

    /// Returns the resolved [`PathBuf`] for `media_path`, if present.
    pub fn resolved_media_path(&self) -> Option<PathBuf> {
        self.media_path
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|p| self.resolve_path(p))
    }

    /// Applies a single [`MpvEvent`] to this state snapshot, returning `true` if a visible
    /// UI field changed.
    pub fn apply_event(&mut self, ev: &MpvEvent) -> bool {
        match ev {
            MpvEvent::Connected => {
                if !self.connected {
                    self.connected = true;
                    return true;
                }
            }
            MpvEvent::Disconnected => {
                if self.connected
                    || !self.sub_text.is_empty()
                    || self.window_minimized
                    || self.window_focused.is_some()
                    || self.sub_delay != 0.0
                    || self.time_pos.is_some()
                    || self.duration.is_some()
                    || self.active_sub_track.is_some()
                    || self.sub_start.is_some()
                    || self.sub_end.is_some()
                    || self.media_path.is_some()
                    || self.media_title.is_some()
                    || self.working_directory.is_some()
                {
                    self.connected = false;
                    self.sub_text.clear();
                    self.sub_start = None;
                    self.sub_end = None;
                    self.sub_delay = 0.0;
                    self.time_pos = None;
                    self.duration = None;
                    self.active_sub_track = None;
                    self.window_minimized = false;
                    self.window_focused = None;
                    self.media_path = None;
                    self.media_title = None;
                    self.working_directory = None;
                    return true;
                }
            }
            MpvEvent::SubText(text) => {
                if self.sub_text != *text {
                    self.sub_text = text.clone();
                    return true;
                }
            }
            MpvEvent::SubStart(val) => {
                if self.sub_start != *val {
                    self.sub_start = *val;
                }
            }
            MpvEvent::SubEnd(val) => {
                if self.sub_end != *val {
                    self.sub_end = *val;
                }
            }
            MpvEvent::SubDelay(delay) => {
                if (self.sub_delay - *delay).abs() > 1e-4 {
                    self.sub_delay = *delay;
                    return true;
                }
            }
            MpvEvent::TimePos(pos) => {
                self.time_pos = *pos;
            }
            MpvEvent::Duration(dur) => {
                self.duration = *dur;
            }
            MpvEvent::ActiveSubTrack(track) => {
                if self.active_sub_track != *track {
                    self.active_sub_track = track.clone();
                }
            }
            MpvEvent::Paused(paused) => {
                if self.paused != *paused {
                    self.paused = *paused;
                    return true;
                }
            }
            MpvEvent::WindowMinimized(minimized) => {
                if self.window_minimized != *minimized {
                    self.window_minimized = *minimized;
                    return true;
                }
            }
            MpvEvent::WindowFocused(focused) => {
                if self.window_focused != *focused {
                    self.window_focused = *focused;
                }
            }
            MpvEvent::MediaPath(path) => {
                if self.media_path != *path {
                    self.media_path = path.clone();
                }
            }
            MpvEvent::MediaTitle(title) => {
                if self.media_title != *title {
                    self.media_title = title.clone();
                    return true;
                }
            }
            MpvEvent::WorkingDirectory(dir) => {
                if self.working_directory != *dir {
                    self.working_directory = dir.clone();
                }
            }
        }
        false
    }
}

/// Outbound commands sent to `mpv`'s JSON IPC socket.
#[derive(Clone, Debug)]
pub enum MpvCommand {
    SetPause(bool),
    ScreenshotToFile(PathBuf),
    SubSeek(i32),
    SeekRelative(f64),
    SeekAbsolute(f64),
    AddSubDelay(f64),
    SetSubDelay(f64),
}

impl MpvCommand {
    #[cfg(unix)]
    fn to_json_line(&self) -> String {
        let payload = match self {
            Self::SetPause(paused) => json!({ "command": ["set_property", "pause", *paused] }),
            Self::ScreenshotToFile(path) => {
                json!({ "command": ["screenshot-to-file", path.to_string_lossy(), "video"] })
            }
            Self::SubSeek(offset) => json!({ "command": ["sub-seek", *offset] }),
            Self::SeekRelative(seconds) => json!({ "command": ["seek", *seconds, "relative"] }),
            Self::SeekAbsolute(seconds) => {
                json!({ "command": ["seek", *seconds, "absolute+exact"] })
            }
            Self::AddSubDelay(delta) => json!({ "command": ["add", "sub-delay", *delta] }),
            Self::SetSubDelay(seconds) => {
                json!({ "command": ["set_property", "sub-delay", *seconds] })
            }
        };
        format!("{payload}\n")
    }
}

enum ParsedMpvLine {
    Shutdown,
    Event(MpvEvent),
    Ignored,
}

fn parse_mpv_message(line: &str) -> ParsedMpvLine {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return ParsedMpvLine::Ignored;
    }

    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return ParsedMpvLine::Ignored;
    };
    let Some(event_name) = val.get("event").and_then(|e| e.as_str()) else {
        return ParsedMpvLine::Ignored;
    };
    if event_name == "shutdown" {
        return ParsedMpvLine::Shutdown;
    }
    if event_name != "property-change" {
        return ParsedMpvLine::Ignored;
    }

    let Some(prop_name) = val.get("name").and_then(|n| n.as_str()) else {
        return ParsedMpvLine::Ignored;
    };
    let data = val.get("data");

    let ev = match prop_name {
        "sub-text" => {
            let text = data
                .and_then(|d| d.as_str())
                .unwrap_or_default()
                .to_string();
            Some(MpvEvent::SubText(text))
        }
        "sub-start" => Some(MpvEvent::SubStart(data.and_then(|d| d.as_f64()))),
        "sub-end" => Some(MpvEvent::SubEnd(data.and_then(|d| d.as_f64()))),
        "sub-delay" => Some(MpvEvent::SubDelay(
            data.and_then(|d| d.as_f64()).unwrap_or(0.0),
        )),
        "time-pos" => Some(MpvEvent::TimePos(data.and_then(|d| d.as_f64()))),
        "track-list" => {
            let selected = data.and_then(|d| d.as_array()).and_then(|tracks| {
                let mut fallback: Option<SubtitleTrackInfo> = None;
                for item in tracks {
                    let Some(kind) = item.get("type").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let is_selected = item
                        .get("selected")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if kind != "sub" || !is_selected {
                        continue;
                    }
                    let info = SubtitleTrackInfo {
                        external_filename: item
                            .get("external-filename")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned),
                        ff_index: item
                            .get("ff-index")
                            .and_then(|v| v.as_u64())
                            .and_then(|n| u32::try_from(n).ok()),
                        track_id: item
                            .get("id")
                            .and_then(|v| v.as_u64())
                            .and_then(|n| u32::try_from(n).ok()),
                        codec: item
                            .get("codec")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned),
                    };
                    let main_sel = item.get("main-selection").and_then(|v| v.as_u64());
                    if matches!(main_sel, None | Some(0)) {
                        return Some(info);
                    }
                    if fallback.is_none() {
                        fallback = Some(info);
                    }
                }
                fallback
            });
            Some(MpvEvent::ActiveSubTrack(selected))
        }
        "pause" => Some(MpvEvent::Paused(
            data.and_then(|d| d.as_bool()).unwrap_or(false),
        )),
        "window-minimized" => Some(MpvEvent::WindowMinimized(
            data.and_then(|d| d.as_bool()).unwrap_or(false),
        )),
        "focused" => Some(MpvEvent::WindowFocused(data.and_then(|d| d.as_bool()))),
        "path" => Some(MpvEvent::MediaPath(
            data.and_then(|d| d.as_str()).map(ToOwned::to_owned),
        )),
        "media-title" => Some(MpvEvent::MediaTitle(
            data.and_then(|d| d.as_str()).map(ToOwned::to_owned),
        )),
        "working-directory" => Some(MpvEvent::WorkingDirectory(
            data.and_then(|d| d.as_str()).map(ToOwned::to_owned),
        )),
        "duration" => Some(MpvEvent::Duration(
            data.and_then(|d| d.as_f64())
                .filter(|v| v.is_finite() && *v > 0.0),
        )),
        _ => None,
    };

    match ev {
        Some(ev) => ParsedMpvLine::Event(ev),
        None => ParsedMpvLine::Ignored,
    }
}

/// Parses a single newline-delimited JSON line from `mpv`'s IPC socket into an [`MpvEvent`].
pub fn parse_mpv_line(line: &str) -> Option<MpvEvent> {
    match parse_mpv_message(line) {
        ParsedMpvLine::Event(ev) => Some(ev),
        ParsedMpvLine::Shutdown | ParsedMpvLine::Ignored => None,
    }
}

/// Returns `true` if `line` is an `mpv` `"shutdown"` event JSON line.
pub fn is_shutdown_event(line: &str) -> bool {
    matches!(parse_mpv_message(line), ParsedMpvLine::Shutdown)
}

/// Background `mpv` JSON IPC client.
#[derive(Clone)]
pub struct MpvClient {
    cmd_tx: Sender<MpvCommand>,
    live_time_pos: LiveTimePos,
}

impl MpvClient {
    /// Spawns background IPC connection loop(s) for `socket_path` and returns
    /// `(client, event_receiver)`.
    pub fn connect(socket_path: PathBuf) -> (Self, async_mpsc::UnboundedReceiver<MpvEvent>) {
        let (event_tx, event_rx) = async_mpsc::unbounded_channel();
        let (cmd_tx, cmd_rx) = mpsc::channel::<MpvCommand>();
        let live_time_pos = LiveTimePos::new();

        #[cfg(unix)]
        {
            let shared_writer: Arc<Mutex<Option<std::os::unix::net::UnixStream>>> =
                Arc::new(Mutex::new(None));
            let writer_slot = shared_writer.clone();
            thread::Builder::new()
                .name("mpv-ipc-writer".to_string())
                .spawn(move || run_ipc_writer(cmd_rx, writer_slot))
                .expect("failed to spawn mpv-ipc-writer thread");

            let live_reader = live_time_pos.clone();
            thread::Builder::new()
                .name("mpv-ipc-reader".to_string())
                .spawn(move || run_ipc_loop(socket_path, shared_writer, live_reader, event_tx))
                .expect("failed to spawn mpv-ipc-reader thread");
        }

        #[cfg(not(unix))]
        {
            thread::Builder::new()
                .name("mpv-ipc".to_string())
                .spawn(move || run_ipc_loop(socket_path, cmd_rx, event_tx))
                .expect("failed to spawn mpv-ipc thread");
        }

        (
            Self {
                cmd_tx,
                live_time_pos,
            },
            event_rx,
        )
    }

    /// Sends a command to `mpv` (non-blocking).
    pub fn send(&self, cmd: MpvCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    /// Returns the latest `time-pos` (seconds) observed on the IPC reader thread.
    pub fn time_pos(&self) -> Option<f64> {
        self.live_time_pos.get()
    }

    /// Returns a shareable handle to the lock-free live `time-pos` atomic.
    pub fn live_time_pos(&self) -> LiveTimePos {
        self.live_time_pos.clone()
    }
}

#[cfg(unix)]
fn run_ipc_writer(
    cmd_rx: mpsc::Receiver<MpvCommand>,
    shared_writer: Arc<Mutex<Option<std::os::unix::net::UnixStream>>>,
) {
    use std::io::Write;

    let mut batch = String::new();
    while let Ok(first) = cmd_rx.recv() {
        batch.clear();
        batch.push_str(&first.to_json_line());
        while let Ok(next) = cmd_rx.try_recv() {
            batch.push_str(&next.to_json_line());
        }

        let mut guard = shared_writer.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(writer) = guard.as_mut() {
            if writer.write_all(batch.as_bytes()).is_err() || writer.flush().is_err() {
                *guard = None;
            }
        }
    }
}

#[cfg(unix)]
fn run_ipc_loop(
    socket_path: PathBuf,
    shared_writer: Arc<Mutex<Option<std::os::unix::net::UnixStream>>>,
    live_time_pos: LiveTimePos,
    event_tx: async_mpsc::UnboundedSender<MpvEvent>,
) {
    use std::os::unix::net::UnixStream;

    loop {
        if let Ok(stream) = UnixStream::connect(&socket_path) {
            if let Err(err) =
                handle_connected_stream(stream, &shared_writer, &live_time_pos, &event_tx)
            {
                tracing::debug!("mpv IPC stream ended: {err}");
            }
            *shared_writer.lock().unwrap_or_else(|e| e.into_inner()) = None;
            live_time_pos.set(None);
            let _ = event_tx.send(MpvEvent::Disconnected);
        }
        if event_tx.is_closed() {
            break;
        }
        thread::sleep(Duration::from_millis(750));
    }
}

#[cfg(not(unix))]
fn run_ipc_loop(
    _socket_path: PathBuf,
    cmd_rx: mpsc::Receiver<MpvCommand>,
    _event_tx: async_mpsc::UnboundedSender<MpvEvent>,
) {
    // Non-Unix targets (e.g. Windows named pipes) can be plugged in here cleanly.
    while cmd_rx.recv().is_ok() {}
}

#[cfg(unix)]
fn handle_connected_stream(
    stream: std::os::unix::net::UnixStream,
    shared_writer: &Arc<Mutex<Option<std::os::unix::net::UnixStream>>>,
    live_time_pos: &LiveTimePos,
    event_tx: &async_mpsc::UnboundedSender<MpvEvent>,
) -> anyhow::Result<()> {
    use std::io::{BufRead, BufReader, Write};

    let mut writer = stream.try_clone()?;
    let _ = writer.set_write_timeout(Some(Duration::from_millis(500)));
    stream.set_read_timeout(None)?;

    let observe_cmds = [
        r#"{"command":["observe_property",1,"sub-text"]}"#,
        r#"{"command":["observe_property",2,"sub-start"]}"#,
        r#"{"command":["observe_property",3,"sub-end"]}"#,
        r#"{"command":["observe_property",4,"pause"]}"#,
        r#"{"command":["observe_property",5,"path"]}"#,
        r#"{"command":["observe_property",6,"media-title"]}"#,
        r#"{"command":["observe_property",7,"window-minimized"]}"#,
        r#"{"command":["observe_property",8,"sub-delay"]}"#,
        r#"{"command":["observe_property",9,"time-pos"]}"#,
        r#"{"command":["observe_property",10,"track-list"]}"#,
        r#"{"command":["observe_property",11,"working-directory"]}"#,
        r#"{"command":["observe_property",12,"focused"]}"#,
        r#"{"command":["observe_property",13,"duration"]}"#,
    ];
    for line in observe_cmds {
        writer.write_all(line.as_bytes())?;
        writer.write_all(b"\n")?;
    }
    writer.flush()?;

    *shared_writer.lock().unwrap_or_else(|e| e.into_inner()) = Some(writer);
    if event_tx.send(MpvEvent::Connected).is_err() {
        return Ok(());
    }

    let mut reader = BufReader::new(stream);
    let mut line_buf = String::new();

    loop {
        line_buf.clear();
        match reader.read_line(&mut line_buf) {
            Ok(0) => return Ok(()),
            Ok(_) => match parse_mpv_message(&line_buf) {
                ParsedMpvLine::Shutdown => return Ok(()),
                ParsedMpvLine::Event(MpvEvent::TimePos(pos)) => {
                    live_time_pos.set(pos);
                }
                ParsedMpvLine::Event(ev) => {
                    if event_tx.send(ev).is_err() {
                        return Ok(());
                    }
                }
                ParsedMpvLine::Ignored => {}
            },
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MpvCommand, MpvEvent, SubtitleTrackInfo, is_shutdown_event, parse_mpv_line};
    use serde_json::json;

    #[cfg(unix)]
    #[test]
    fn serializes_mpv_commands() {
        let pause: serde_json::Value =
            serde_json::from_str(&MpvCommand::SetPause(true).to_json_line()).unwrap();
        assert_eq!(pause["command"], json!(["set_property", "pause", true]));

        let sub_seek: serde_json::Value =
            serde_json::from_str(&MpvCommand::SubSeek(-1).to_json_line()).unwrap();
        assert_eq!(sub_seek["command"], json!(["sub-seek", -1]));

        let seek: serde_json::Value =
            serde_json::from_str(&MpvCommand::SeekRelative(-5.0).to_json_line()).unwrap();
        assert_eq!(seek["command"], json!(["seek", -5.0, "relative"]));

        let seek_abs: serde_json::Value =
            serde_json::from_str(&MpvCommand::SeekAbsolute(12.34).to_json_line()).unwrap();
        assert_eq!(seek_abs["command"], json!(["seek", 12.34, "absolute+exact"]));

        let add_delay: serde_json::Value =
            serde_json::from_str(&MpvCommand::AddSubDelay(-0.1).to_json_line()).unwrap();
        assert_eq!(add_delay["command"], json!(["add", "sub-delay", -0.1]));

        let set_delay: serde_json::Value =
            serde_json::from_str(&MpvCommand::SetSubDelay(0.0).to_json_line()).unwrap();
        assert_eq!(set_delay["command"], json!(["set_property", "sub-delay", 0.0]));
    }

    #[test]
    fn parses_property_changes() {
        assert_eq!(
            parse_mpv_line(
                r#"{"event":"property-change","id":1,"name":"sub-text","data":"日本語が上手ですね"}"#
            ),
            Some(MpvEvent::SubText("日本語が上手ですね".to_string()))
        );
        assert_eq!(
            parse_mpv_line(r#"{"event":"property-change","id":2,"name":"sub-start","data":12.34}"#),
            Some(MpvEvent::SubStart(Some(12.34)))
        );
        assert_eq!(
            parse_mpv_line(r#"{"event":"property-change","id":3,"name":"sub-end","data":null}"#),
            Some(MpvEvent::SubEnd(None))
        );
        assert_eq!(
            parse_mpv_line(r#"{"event":"property-change","id":4,"name":"pause","data":true}"#),
            Some(MpvEvent::Paused(true))
        );
        assert_eq!(
            parse_mpv_line(
                r#"{"event":"property-change","id":5,"name":"path","data":"/tmp/ep01.mkv"}"#
            ),
            Some(MpvEvent::MediaPath(Some("/tmp/ep01.mkv".to_string())))
        );
        assert_eq!(
            parse_mpv_line(
                r#"{"event":"property-change","id":6,"name":"media-title","data":"Episode 1"}"#
            ),
            Some(MpvEvent::MediaTitle(Some("Episode 1".to_string())))
        );
        assert_eq!(
            parse_mpv_line(
                r#"{"event":"property-change","id":7,"name":"window-minimized","data":true}"#
            ),
            Some(MpvEvent::WindowMinimized(true))
        );
        assert_eq!(
            parse_mpv_line(
                r#"{"event":"property-change","id":7,"name":"window-minimized","data":false}"#
            ),
            Some(MpvEvent::WindowMinimized(false))
        );
        assert_eq!(
            parse_mpv_line(
                r#"{"event":"property-change","id":8,"name":"sub-delay","data":-0.25}"#
            ),
            Some(MpvEvent::SubDelay(-0.25))
        );
        assert_eq!(
            parse_mpv_line(
                r#"{"event":"property-change","id":9,"name":"time-pos","data":45.678}"#
            ),
            Some(MpvEvent::TimePos(Some(45.678)))
        );
        assert_eq!(
            parse_mpv_line(
                r#"{"event":"property-change","id":13,"name":"duration","data":1420.5}"#
            ),
            Some(MpvEvent::Duration(Some(1420.5)))
        );
        assert_eq!(
            parse_mpv_line(
                r#"{"event":"property-change","id":10,"name":"track-list","data":[{"id":1,"type":"video","selected":true},{"id":1,"type":"sub","selected":true,"external":true,"external-filename":"/tmp/ep01.srt","codec":"subrip"}]}"#
            ),
            Some(MpvEvent::ActiveSubTrack(Some(SubtitleTrackInfo {
                external_filename: Some("/tmp/ep01.srt".to_string()),
                ff_index: None,
                track_id: Some(1),
                codec: Some("subrip".to_string()),
            })))
        );
        assert_eq!(
            parse_mpv_line(
                r#"{"event":"property-change","id":10,"name":"track-list","data":[{"id":2,"type":"sub","selected":true,"external":false,"ff-index":3,"codec":"ass"}]}"#
            ),
            Some(MpvEvent::ActiveSubTrack(Some(SubtitleTrackInfo {
                external_filename: None,
                ff_index: Some(3),
                track_id: Some(2),
                codec: Some("ass".to_string()),
            })))
        );
        assert_eq!(
            parse_mpv_line(
                r#"{"event":"property-change","id":11,"name":"working-directory","data":"/Users/demo/Videos"}"#
            ),
            Some(MpvEvent::WorkingDirectory(Some(
                "/Users/demo/Videos".to_string()
            )))
        );
        assert_eq!(
            parse_mpv_line(r#"{"event":"property-change","id":12,"name":"focused","data":true}"#),
            Some(MpvEvent::WindowFocused(Some(true)))
        );
        assert_eq!(
            parse_mpv_line(r#"{"event":"property-change","id":12,"name":"focused","data":false}"#),
            Some(MpvEvent::WindowFocused(Some(false)))
        );
        assert_eq!(
            parse_mpv_line(r#"{"event":"property-change","id":12,"name":"focused","data":null}"#),
            Some(MpvEvent::WindowFocused(None))
        );
        assert_eq!(
            parse_mpv_line(
                r#"{"event":"property-change","id":10,"name":"track-list","data":[{"id":1,"type":"sub","selected":true,"main-selection":1,"external":true,"external-filename":"en.srt","codec":"subrip"},{"id":2,"type":"sub","selected":true,"main-selection":0,"external":true,"external-filename":"ja.srt","codec":"subrip"}]}"#
            ),
            Some(MpvEvent::ActiveSubTrack(Some(SubtitleTrackInfo {
                external_filename: Some("ja.srt".to_string()),
                ff_index: None,
                track_id: Some(2),
                codec: Some("subrip".to_string()),
            })))
        );
    }

    #[test]
    fn resolves_relative_paths_against_working_directory() {
        use super::MpvState;
        use std::path::PathBuf;

        let mut state = MpvState::default();
        state.apply_event(&MpvEvent::WorkingDirectory(Some(
            "/Users/demo/Videos".to_string(),
        )));
        state.apply_event(&MpvEvent::MediaPath(Some("ep01.mkv".to_string())));

        assert_eq!(
            state.resolved_media_path(),
            Some(PathBuf::from("/Users/demo/Videos/ep01.mkv"))
        );
        assert_eq!(
            state.resolve_path("/abs/sub.ass"),
            PathBuf::from("/abs/sub.ass")
        );
    }

    #[test]
    fn ignores_non_property_and_invalid_lines() {
        assert_eq!(parse_mpv_line(""), None);
        assert_eq!(parse_mpv_line("not json"), None);
        assert_eq!(parse_mpv_line(r#"{"event":"file-loaded"}"#), None);
        assert_eq!(
            parse_mpv_line(r#"{"data":null,"request_id":0,"error":"success"}"#),
            None
        );
        assert_eq!(
            parse_mpv_line(r#"{"event":"property-change","id":9,"name":"volume","data":80}"#),
            None
        );
        assert!(is_shutdown_event(r#"{"event":"shutdown"}"#));
        assert!(!is_shutdown_event(r#"{"event":"file-loaded"}"#));
        assert!(!is_shutdown_event(""));
    }

    #[test]
    fn live_time_pos_stores_finite_values_and_none() {
        use super::LiveTimePos;

        let live = LiveTimePos::new();
        assert_eq!(live.get(), None);

        live.set(Some(12.345));
        assert_eq!(live.get(), Some(12.345));

        live.set(Some(0.0));
        assert_eq!(live.get(), Some(0.0));

        live.set(Some(f64::NAN));
        assert_eq!(live.get(), None);

        live.set(Some(f64::INFINITY));
        assert_eq!(live.get(), None);

        live.set(Some(99.5));
        assert_eq!(live.get(), Some(99.5));
        live.set(None);
        assert_eq!(live.get(), None);
    }
}
