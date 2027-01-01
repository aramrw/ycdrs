use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config::OllamaProfile;

/// Single message in an Ollama `/api/chat` conversation history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: content.into(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.into(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct TagsResponse {
    #[serde(default)]
    models: Vec<TagEntry>,
}

#[derive(Debug, Deserialize)]
struct TagEntry {
    name: String,
}

#[derive(Debug, Deserialize)]
struct ChatChunk {
    #[serde(default)]
    message: Option<ChatChunkMessage>,
    #[serde(default)]
    done: bool,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChatChunkMessage {
    #[serde(default)]
    content: String,
}

/// Converts a config `keep_alive` string into Ollama's expected JSON type
/// (integer `-1` / `0` / seconds when numeric, otherwise duration string like `"15m"`).
pub fn keep_alive_json(raw: &str) -> serde_json::Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return json!(-1);
    }
    if let Ok(num) = trimmed.parse::<i64>() {
        return json!(num);
    }
    json!(trimmed)
}

/// Parses a single NDJSON line from Ollama's `/api/chat` stream.
/// Returns `Ok(Some((delta, done)))` for valid lines, `Ok(None)` for empty lines.
pub fn parse_chat_ndjson_line(line: &str) -> anyhow::Result<Option<(String, bool)>> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let chunk: ChatChunk = serde_json::from_str(trimmed)?;
    if let Some(err) = chunk.error.filter(|s| !s.is_empty()) {
        anyhow::bail!("{err}");
    }
    let delta = chunk.message.map(|m| m.content).unwrap_or_default();
    Ok(Some((delta, chunk.done)))
}

#[derive(Default)]
struct LoadedModelState {
    loaded: Option<(String, String)>,
    last_activity: Option<Instant>,
}

struct OllamaInner {
    http: reqwest::Client,
    rt: tokio::runtime::Runtime,
    state: Mutex<LoadedModelState>,
    in_flight: AtomicUsize,
}

struct InFlightGuard {
    inner: Arc<OllamaInner>,
}

async fn wait_for_cancel(cancel: &AtomicBool) {
    while !cancel.load(Ordering::Relaxed) {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

impl InFlightGuard {
    fn acquire(inner: Arc<OllamaInner>) -> Self {
        inner.in_flight.fetch_add(1, Ordering::AcqRel);
        inner.state.lock().last_activity = Some(Instant::now());
        Self { inner }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        {
            let mut st = self.inner.state.lock();
            if st.loaded.is_some() {
                st.last_activity = Some(Instant::now());
            }
        }
        self.inner.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Lightweight local Ollama HTTP client with streaming chat and VRAM lifecycle tracking.
#[derive(Clone)]
pub struct OllamaClient(Arc<OllamaInner>);

impl OllamaClient {
    pub fn new() -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .build()?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        Ok(Self(Arc::new(OllamaInner {
            http,
            rt,
            state: Mutex::new(LoadedModelState::default()),
            in_flight: AtomicUsize::new(0),
        })))
    }

    pub fn loaded_model(&self) -> Option<(String, String)> {
        self.0.state.lock().loaded.clone()
    }

    fn normalize_host(host: &str) -> String {
        host.trim().trim_end_matches('/').to_string()
    }

    pub fn list_models(&self, host: &str) -> anyhow::Result<Vec<String>> {
        let url = format!("{}/api/tags", Self::normalize_host(host));
        let http = self.0.http.clone();
        self.0.rt.block_on(async move {
            let resp = http.get(url).timeout(Duration::from_secs(5)).send().await?;
            let status = resp.status();
            if !status.is_success() {
                let body = resp.text().await.unwrap_or_default();
                anyhow::bail!("Ollama /api/tags failed ({status}): {body}");
            }
            let tags: TagsResponse = resp.json().await?;
            Ok(tags.models.into_iter().map(|m| m.name).collect())
        })
    }

    pub fn unload_model(&self, host: &str, model: &str) -> anyhow::Result<()> {
        let url = format!("{}/api/generate", Self::normalize_host(host));
        let http = self.0.http.clone();
        let body = json!({
            "model": model,
            "keep_alive": 0
        });
        self.0.rt.block_on(async move {
            let resp = http
                .post(url)
                .json(&body)
                .timeout(Duration::from_secs(5))
                .send()
                .await?;
            if !resp.status().is_success() {
                let status = resp.status();
                let txt = resp.text().await.unwrap_or_default();
                anyhow::bail!("Ollama unload failed ({status}): {txt}");
            }
            Ok(())
        })
    }

    pub fn unload_current(&self) {
        let prev = {
            let mut st = self.0.state.lock();
            st.last_activity = None;
            st.loaded.take()
        };
        if let Some((host, model)) = prev {
            if let Err(err) = self.unload_model(&host, &model) {
                tracing::debug!("Failed to unload Ollama model {model}: {err}");
            }
        }
    }

    /// Unloads the currently tracked model if no request is in flight and it has been idle
    /// for at least `idle_timeout`. Returns `true` if an unload request succeeded.
    pub fn unload_if_idle(&self, idle_timeout: Duration) -> bool {
        if idle_timeout.is_zero() || self.0.in_flight.load(Ordering::Acquire) > 0 {
            return false;
        }
        let (host, model) = {
            let mut st = self.0.state.lock();
            if self.0.in_flight.load(Ordering::Acquire) > 0 {
                return false;
            }
            let is_idle = st
                .last_activity
                .is_some_and(|ts| ts.elapsed() >= idle_timeout);
            if !is_idle {
                return false;
            }
            let Some((host, model)) = st.loaded.take() else {
                return false;
            };
            st.last_activity = None;
            (host, model)
        };

        match self.unload_model(&host, &model) {
            Ok(()) => {
                tracing::info!(
                    "Auto-unloaded idle Ollama model {model} after {}s of inactivity",
                    idle_timeout.as_secs()
                );
                true
            }
            Err(err) => {
                tracing::debug!("Failed to idle-unload Ollama model {model}: {err}");
                false
            }
        }
    }

    fn unload_previous_if_switched(&self, next_host: &str, next_model: &str, unload_previous: bool) {
        if !unload_previous {
            return;
        }
        let prev = self.0.state.lock().loaded.clone();
        if let Some((prev_host, prev_model)) = prev {
            if prev_host != next_host || prev_model != next_model {
                let _ = self.unload_model(&prev_host, &prev_model);
                let mut st = self.0.state.lock();
                if st.loaded.as_ref() == Some(&(prev_host, prev_model)) {
                    st.loaded = None;
                    st.last_activity = None;
                }
            }
        }
    }

    pub fn ensure_model_loaded(
        &self,
        profile: &OllamaProfile,
        unload_previous: bool,
    ) -> anyhow::Result<()> {
        let _guard = InFlightGuard::acquire(self.0.clone());
        let host = Self::normalize_host(&profile.host);
        self.unload_previous_if_switched(&host, &profile.model, unload_previous);

        let url = format!("{host}/api/generate");
        let http = self.0.http.clone();
        let body = json!({
            "model": profile.model,
            "keep_alive": keep_alive_json(&profile.keep_alive),
            "options": {
                "num_ctx": profile.num_ctx,
            },
        });
        self.0.rt.block_on(async move {
            let resp = http
                .post(url)
                .json(&body)
                .timeout(Duration::from_secs(60))
                .send()
                .await?;
            let status = resp.status();
            if !status.is_success() {
                let txt = resp.text().await.unwrap_or_default();
                anyhow::bail!("Ollama warmup failed ({status}): {txt}");
            }
            Ok::<(), anyhow::Error>(())
        })?;

        let mut st = self.0.state.lock();
        st.loaded = Some((host, profile.model.clone()));
        st.last_activity = Some(Instant::now());
        Ok(())
    }

    #[allow(dead_code)]
    pub fn chat_stream(
        &self,
        profile: &OllamaProfile,
        system: String,
        user: String,
        unload_previous: bool,
        cancel: Arc<AtomicBool>,
        on_delta: impl FnMut(String) + Send,
    ) -> anyhow::Result<()> {
        self.chat_messages_stream(
            profile,
            vec![ChatMessage::system(system), ChatMessage::user(user)],
            unload_previous,
            cancel,
            on_delta,
        )
    }

    pub fn chat_messages_stream(
        &self,
        profile: &OllamaProfile,
        messages: Vec<ChatMessage>,
        unload_previous: bool,
        cancel: Arc<AtomicBool>,
        mut on_delta: impl FnMut(String) + Send,
    ) -> anyhow::Result<()> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let _guard = InFlightGuard::acquire(self.0.clone());
        let host = Self::normalize_host(&profile.host);
        self.unload_previous_if_switched(&host, &profile.model, unload_previous);

        let url = format!("{host}/api/chat");
        let http = self.0.http.clone();
        let body = json!({
            "model": profile.model,
            "think": profile.think,
            "stream": true,
            "keep_alive": keep_alive_json(&profile.keep_alive),
            "options": {
                "temperature": profile.temperature,
                "num_ctx": profile.num_ctx,
            },
            "messages": messages,
        });

        let model_name = profile.model.clone();
        let inner_ref = self.0.clone();

        self.0.rt.block_on(async move {
            let mut resp = tokio::select! {
                biased;
                _ = wait_for_cancel(&cancel) => return Ok(()),
                res = http
                    .post(url)
                    .json(&body)
                    .timeout(Duration::from_secs(120))
                    .send() => res?,
            };

            let status = resp.status();
            if !status.is_success() {
                let txt = resp.text().await.unwrap_or_default();
                anyhow::bail!("Ollama chat error ({status}): {txt}");
            }

            {
                let mut st = inner_ref.state.lock();
                st.loaded = Some((host, model_name));
                st.last_activity = Some(Instant::now());
            }

            let mut buf: Vec<u8> = Vec::new();
            loop {
                let chunk = tokio::select! {
                    biased;
                    _ = wait_for_cancel(&cancel) => return Ok(()),
                    res = resp.chunk() => match res? {
                        Some(chunk) => chunk,
                        None => break,
                    },
                };
                buf.extend_from_slice(&chunk);
                while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
                    let line = String::from_utf8_lossy(&line_bytes);
                    if let Some((delta, done)) = parse_chat_ndjson_line(&line)? {
                        if !delta.is_empty() {
                            on_delta(delta);
                        }
                        if done {
                            return Ok(());
                        }
                    }
                }
            }

            if !buf.is_empty() && !cancel.load(Ordering::Relaxed) {
                let tail = String::from_utf8_lossy(&buf);
                if let Some((delta, _)) = parse_chat_ndjson_line(&tail)? {
                    if !delta.is_empty() {
                        on_delta(delta);
                    }
                }
            }

            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use serde_json::json;

    use super::{ChatMessage, OllamaClient, keep_alive_json, parse_chat_ndjson_line};
    use crate::config::OllamaProfile;

    #[test]
    fn formats_keep_alive_as_int_or_duration_string() {
        assert_eq!(keep_alive_json("-1"), json!(-1));
        assert_eq!(keep_alive_json("0"), json!(0));
        assert_eq!(keep_alive_json("300"), json!(300));
        assert_eq!(keep_alive_json("15m"), json!("15m"));
        assert_eq!(keep_alive_json(""), json!(-1));
    }

    #[test]
    fn parses_streaming_ndjson_lines() {
        assert_eq!(parse_chat_ndjson_line("   ").unwrap(), None);
        let first = parse_chat_ndjson_line(
            r#"{"model":"qwen3.5:4b","message":{"role":"assistant","content":"itself "},"done":false}"#,
        )
        .unwrap();
        assert_eq!(first, Some(("itself ".to_string(), false)));

        let last = parse_chat_ndjson_line(
            r#"{"model":"qwen3.5:4b","message":{"role":"assistant","content":""},"done":true}"#,
        )
        .unwrap();
        assert_eq!(last, Some((String::new(), true)));

        let err = parse_chat_ndjson_line(r#"{"error":"model 'foo' not found"}"#);
        assert!(err.is_err());
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        let mut expected_total: Option<usize> = None;
        while let Ok(n) = stream.read(&mut chunk) {
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if expected_total.is_none() {
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&buf[..pos]);
                    let content_len = headers
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            if k.eq_ignore_ascii_case("content-length") {
                                v.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    expected_total = Some(pos + 4 + content_len);
                }
            }
            if let Some(total) = expected_total {
                if buf.len() >= total {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[test]
    fn unload_if_idle_respects_timeout_and_in_flight_requests() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = format!("http://{addr}");
        let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let reqs_bg = requests.clone();

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let raw = read_http_request(&mut stream);
            reqs_bg.lock().unwrap().push(raw);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
        });

        let client = OllamaClient::new().unwrap();
        {
            let mut st = client.0.state.lock();
            st.loaded = Some((host.clone(), "test-model".to_string()));
            st.last_activity = Some(Instant::now());
        }

        // Not idle yet
        assert!(!client.unload_if_idle(Duration::from_secs(60)));
        assert_eq!(client.loaded_model(), Some((host.clone(), "test-model".to_string())));

        // Backdate past timeout, but simulate an in-flight request
        client.0.state.lock().last_activity =
            Some(Instant::now() - Duration::from_secs(120));
        client.0.in_flight.store(1, Ordering::Release);
        assert!(!client.unload_if_idle(Duration::from_secs(60)));
        assert_eq!(client.loaded_model(), Some((host, "test-model".to_string())));

        // Request completes -> now idle unload fires once
        client.0.in_flight.store(0, Ordering::Release);
        assert!(client.unload_if_idle(Duration::from_secs(60)));
        assert_eq!(client.loaded_model(), None);

        // Subsequent call is a no-op
        assert!(!client.unload_if_idle(Duration::from_secs(60)));

        server.join().unwrap();
        let captured = requests.lock().unwrap();
        assert_eq!(captured.len(), 1);
        assert!(captured[0].starts_with("POST /api/generate "));
        let body = captured[0].split_once("\r\n\r\n").unwrap().1;
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(parsed["model"], json!("test-model"));
        assert_eq!(parsed["keep_alive"], json!(0));
    }

    #[test]
    fn chat_messages_stream_sends_multiturn_history_and_collects_deltas() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = format!("http://{addr}");
        let captured = Arc::new(Mutex::new(String::new()));
        let captured_bg = captured.clone();

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let raw = read_http_request(&mut stream);
            *captured_bg.lock().unwrap() = raw;
            let body = concat!(
                r#"{"message":{"role":"assistant","content":"Likely "},"done":false}"#,
                "\n",
                r#"{"message":{"role":"assistant","content":"a typo for fascinante."},"done":true}"#,
                "\n",
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        });

        let client = OllamaClient::new().unwrap();
        let profile = OllamaProfile {
            host,
            model: "qwen3.5:4b".to_string(),
            ..Default::default()
        };
        let messages = vec![
            ChatMessage::system("Follow-up tutor"),
            ChatMessage::user("Source: ¡Vacinante!"),
            ChatMessage::assistant("cowardly one"),
            ChatMessage::user("Is vacinante a real Spanish word?"),
        ];
        let mut out = String::new();
        client
            .chat_messages_stream(
                &profile,
                messages,
                false,
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
                |delta| out.push_str(&delta),
            )
            .unwrap();

        server.join().unwrap();
        assert_eq!(out, "Likely a typo for fascinante.");
        let raw = captured.lock().unwrap();
        assert!(raw.starts_with("POST /api/chat "));
        let body = raw.split_once("\r\n\r\n").unwrap().1;
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(parsed["messages"].as_array().unwrap().len(), 4);
        assert_eq!(parsed["messages"][3]["role"], json!("user"));
        assert_eq!(
            parsed["messages"][3]["content"],
            json!("Is vacinante a real Spanish word?")
        );
    }

    #[test]
    fn chat_messages_stream_aborts_promptly_when_cancelled() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = format!("http://{addr}");

        let (hold_tx, hold_rx) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            let _ = hold_rx.recv_timeout(Duration::from_secs(5));
        });

        let client = OllamaClient::new().unwrap();
        let profile = OllamaProfile {
            host,
            model: "qwen3.5:4b".to_string(),
            ..Default::default()
        };
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel_bg = cancel.clone();
        let flipper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            cancel_bg.store(true, Ordering::Relaxed);
        });

        let start = Instant::now();
        let res = client.chat_messages_stream(
            &profile,
            vec![ChatMessage::user("hello")],
            false,
            cancel,
            |_| {},
        );
        let elapsed = start.elapsed();

        let _ = hold_tx.send(());
        flipper.join().unwrap();
        server.join().unwrap();

        assert!(res.is_ok(), "expected Ok(()) on cancel, got {res:?}");
        assert!(
            elapsed < Duration::from_millis(500),
            "expected prompt cancellation under 500ms, took {elapsed:?}"
        );
    }
}
