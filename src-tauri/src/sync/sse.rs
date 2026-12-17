use super::engine::{presence_visible_to_peer, run_sync_and_emit};
use super::tailscale::{build_sse_client, TailscaleServerProvider};
use super::{is_provider_configured, load_provider_secrets, normalize_provider_id, PresenceInfo};
use crate::models::RemoteRecordingInfo;
use crate::storage;
use chrono::Utc;
use rand::Rng;
use reqwest::StatusCode;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::oneshot;

const SSE_BACKOFF_BASE_MS: u64 = 1_000;
const SSE_BACKOFF_MAX_MS: u64 = 60_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
}

#[derive(Debug, Default)]
pub struct SseParser {
    byte_buf: Vec<u8>,
    current_event: Option<String>,
    data_lines: Vec<String>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed_bytes(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.byte_buf.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(pos) = self.byte_buf.iter().position(|&b| b == b'\n') {
            let mut line_bytes: Vec<u8> = self.byte_buf.drain(..=pos).collect();
            // Strip trailing '\n' and optional '\r'.
            if line_bytes.last() == Some(&b'\n') {
                line_bytes.pop();
            }
            if line_bytes.last() == Some(&b'\r') {
                line_bytes.pop();
            }
            let line = String::from_utf8_lossy(&line_bytes);
            if let Some(ev) = self.process_line(&line) {
                events.push(ev);
            }
        }
        events
    }

    #[cfg(test)]
    pub fn feed(&mut self, chunk: &str) -> Vec<SseEvent> {
        self.feed_bytes(chunk.as_bytes())
    }

    fn process_line(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            if self.data_lines.is_empty() {
                self.current_event = None;
                return None;
            }
            let event = self
                .current_event
                .take()
                .unwrap_or_else(|| "message".to_string());
            let data = self.data_lines.join("\n");
            self.data_lines.clear();
            return Some(SseEvent { event, data });
        }
        if line.starts_with(':') {
            // Comment / keep-alive line.
            return None;
        }
        let (field, raw_val) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => {
                self.current_event = Some(raw_val.to_string());
            }
            "data" => {
                self.data_lines.push(raw_val.to_string());
            }
            _ => {}
        }
        None
    }
}

/// Jittered exponential backoff: 1s -> 2s -> 4s ... capped at 60s.
/// `jitter_unit` is in `[0.0, 1.0]`.
pub fn sse_backoff_ms(attempt: u32, jitter_unit: f64) -> u64 {
    let exponent = attempt.saturating_sub(1).min(6);
    let base = SSE_BACKOFF_BASE_MS
        .saturating_mul(1u64 << exponent)
        .min(SSE_BACKOFF_MAX_MS);
    let j = jitter_unit.clamp(0.0, 1.0);
    let factor = 0.8 + 0.4 * j;
    ((base as f64) * factor)
        .round()
        .clamp(SSE_BACKOFF_BASE_MS as f64, SSE_BACKOFF_MAX_MS as f64) as u64
}

#[derive(Debug, Clone)]
pub struct SseStatusSnapshot {
    pub state: String, // "offline" | "connected" | "reconnecting" | "unsupported"
    pub server_version: Option<String>,
    pub latest_seq: Option<i64>,
    pub last_error: Option<String>,
}

impl Default for SseStatusSnapshot {
    fn default() -> Self {
        Self {
            state: "offline".to_string(),
            server_version: None,
            latest_seq: None,
            last_error: None,
        }
    }
}

pub struct SseManager {
    generation: Arc<AtomicU64>,
    cancel_tx: Mutex<Option<oneshot::Sender<()>>>,
    status: Arc<Mutex<SseStatusSnapshot>>,
}

impl Default for SseManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SseManager {
    pub fn new() -> Self {
        Self {
            generation: Arc::new(AtomicU64::new(0)),
            cancel_tx: Mutex::new(None),
            status: Arc::new(Mutex::new(SseStatusSnapshot::default())),
        }
    }

    pub fn status(&self) -> SseStatusSnapshot {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set_status_and_emit(
        status: &Arc<Mutex<SseStatusSnapshot>>,
        app: &AppHandle,
        next: SseStatusSnapshot,
    ) {
        {
            let mut guard = status.lock().unwrap_or_else(|e| e.into_inner());
            *guard = next.clone();
        }
        let mut payload = json!({ "state": next.state });
        if let Some(obj) = payload.as_object_mut() {
            if let Some(ver) = next.server_version {
                obj.insert("server_version".to_string(), Value::String(ver));
            }
            if let Some(seq) = next.latest_seq {
                obj.insert("latest_seq".to_string(), json!(seq));
            }
            if let Some(err) = next.last_error {
                obj.insert("error".to_string(), Value::String(err));
            }
        }
        let _ = app.emit("sync-sse-status", payload);
    }

    pub fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(tx) = self
            .cancel_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = tx.send(());
        }
        let mut guard = self.status.lock().unwrap_or_else(|e| e.into_inner());
        *guard = SseStatusSnapshot::default();
    }

    pub fn start_or_restart(&self, app: AppHandle) {
        let gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(tx) = self
            .cancel_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = tx.send(());
        }

        let settings = {
            let st = app.state::<crate::AppState>();
            crate::lock_data(st.inner()).settings.clone()
        };
        let provider_id = normalize_provider_id(&settings.sync_provider);
        if provider_id != super::tailscale::PROVIDER_ID
            || !is_provider_configured(&provider_id, &settings.sync_values)
        {
            Self::set_status_and_emit(&self.status, &app, SseStatusSnapshot::default());
            return;
        }
        let (secret_values, _) = match load_provider_secrets(&provider_id) {
            Ok(v) => v,
            Err(err) => {
                Self::set_status_and_emit(
                    &self.status,
                    &app,
                    SseStatusSnapshot {
                        state: "offline".to_string(),
                        last_error: Some(err),
                        ..Default::default()
                    },
                );
                return;
            }
        };
        let provider = match TailscaleServerProvider::from_config(&settings.sync_values, &secret_values)
        {
            Ok(p) => p,
            Err(err) => {
                Self::set_status_and_emit(
                    &self.status,
                    &app,
                    SseStatusSnapshot {
                        state: "offline".to_string(),
                        last_error: Some(err),
                        ..Default::default()
                    },
                );
                return;
            }
        };

        let (tx, rx) = oneshot::channel::<()>();
        {
            let mut cancel_guard = self.cancel_tx.lock().unwrap_or_else(|e| e.into_inner());
            *cancel_guard = Some(tx);
        }
        let status = Arc::clone(&self.status);
        let generation = Arc::clone(&self.generation);

        tauri::async_runtime::spawn(async move {
            run_sse_loop(app, provider, generation, gen, status, rx).await;
        });
    }
}

fn spawn_delta_sync(app: &AppHandle) {
    let app_clone = app.clone();
    tauri::async_runtime::spawn(async move {
        let (data, active_rec, sync_protection, device_id, device_name) = {
            let st = app_clone.state::<crate::AppState>();
            let _ = crate::resolve_effective_active_recording_note_id(
                &st.active_recording_note_id,
                &st.audio,
            );
            let mut guard = crate::lock_data(st.inner());
            (
                Arc::clone(&st.data),
                Arc::clone(&st.active_recording_note_id),
                Arc::clone(&st.sync_protection),
                crate::ensure_settings_device_id(&mut guard.settings),
                crate::local_device_name(),
            )
        };
        let _ = run_sync_and_emit(
            app_clone,
            data,
            Some(active_rec),
            Some(sync_protection),
            device_id,
            device_name,
            false,
        )
        .await;
    });
}

fn handle_presence_sse(app: &AppHandle, raw_data: &str) {
    let Ok(val) = serde_json::from_str::<Value>(raw_data) else {
        return;
    };
    let action = val
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("upsert");
    let note_id = val
        .get("note_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let device_id = val
        .get("device_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !note_id.is_empty() && !device_id.is_empty() {
        let st = app.state::<crate::AppState>();
        let mut guard = crate::lock_data(st.inner());
        let local_device_id = crate::ensure_settings_device_id(&mut guard.settings);
        let mut changed = false;
        if let Some(note) = guard.notes.iter_mut().find(|n| n.id == note_id) {
            if action == "delete" {
                if note
                    .remote_recording
                    .as_ref()
                    .is_some_and(|rr| rr.device_id == device_id)
                {
                    note.remote_recording = None;
                    changed = true;
                }
            } else {
                let device_name = val
                    .get("device_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Other")
                    .to_string();
                let heartbeat_at = val
                    .get("heartbeat_at")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let p = PresenceInfo {
                    note_id: note_id.clone(),
                    device_id: device_id.clone(),
                    device_name,
                    heartbeat_at,
                };
                if presence_visible_to_peer(&p, &local_device_id, Utc::now()) {
                    let next_rr = Some(RemoteRecordingInfo {
                        device_id: p.device_id,
                        device_name: p.device_name,
                        note_id: p.note_id,
                        heartbeat_at: p.heartbeat_at,
                    });
                    if note.remote_recording != next_rr {
                        note.remote_recording = next_rr;
                        changed = true;
                    }
                }
            }
        }
        let snap = if changed {
            Some(guard.clone())
        } else {
            None
        };
        drop(guard);
        if let Some(snap) = snap {
            let _ = app.emit("snapshot-updated", snap);
        }
    }
    let _ = app.emit("presence-updated", val);
}

fn handle_sse_event(
    app: &AppHandle,
    provider: &TailscaleServerProvider,
    status: &Arc<Mutex<SseStatusSnapshot>>,
    attempt: &mut u32,
    ev: SseEvent,
) {
    match ev.event.as_str() {
        "connected" => {
            *attempt = 0;
            let parsed = serde_json::from_str::<Value>(&ev.data).ok();
            let server_version = parsed
                .as_ref()
                .and_then(|v| v.get("server_version"))
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let latest_seq = parsed
                .as_ref()
                .and_then(|v| v.get("latest_seq"))
                .and_then(|v| v.as_i64());
            SseManager::set_status_and_emit(
                status,
                app,
                SseStatusSnapshot {
                    state: "connected".to_string(),
                    server_version,
                    latest_seq,
                    last_error: None,
                },
            );
            if let Some(seq) = latest_seq {
                let current_seq = storage::get_last_server_seq(provider.base_url()).unwrap_or(0);
                if seq > current_seq {
                    spawn_delta_sync(app);
                }
            }
        }
        "change" => {
            let latest_seq = serde_json::from_str::<Value>(&ev.data)
                .ok()
                .and_then(|v| v.get("latest_seq").and_then(|s| s.as_i64()));
            if let Some(seq) = latest_seq {
                {
                    let mut guard = status.lock().unwrap_or_else(|e| e.into_inner());
                    guard.latest_seq = Some(guard.latest_seq.unwrap_or(0).max(seq));
                }
                let current_seq = storage::get_last_server_seq(provider.base_url()).unwrap_or(0);
                if seq > current_seq {
                    spawn_delta_sync(app);
                }
            } else {
                spawn_delta_sync(app);
            }
        }
        "presence" => {
            handle_presence_sse(app, &ev.data);
        }
        _ => {}
    }
}

async fn sleep_or_cancel(duration: Duration, cancel_rx: &mut oneshot::Receiver<()>) -> bool {
    tokio::select! {
        _ = &mut *cancel_rx => true,
        _ = tokio::time::sleep(duration) => false,
    }
}

async fn run_sse_loop(
    app: AppHandle,
    provider: TailscaleServerProvider,
    generation: Arc<AtomicU64>,
    my_gen: u64,
    status: Arc<Mutex<SseStatusSnapshot>>,
    mut cancel_rx: oneshot::Receiver<()>,
) {
    let client = build_sse_client(provider.no_proxy());
    let url = format!("{}/api/v2/events", provider.base_url());
    let mut attempt: u32 = 0;

    loop {
        if generation.load(Ordering::SeqCst) != my_gen {
            break;
        }
        let req = provider
            .apply_auth(client.get(&url))
            .header("Accept", "text/event-stream")
            .header("Cache-Control", "no-cache");

        let connect_res = tokio::select! {
            _ = &mut cancel_rx => break,
            res = req.send() => res,
        };

        let mut resp = match connect_res {
            Ok(r) => r,
            Err(err) => {
                if generation.load(Ordering::SeqCst) != my_gen {
                    break;
                }
                attempt = attempt.saturating_add(1);
                let msg = provider.format_reqwest_error("SSE 接続エラー", &err);
                SseManager::set_status_and_emit(
                    &status,
                    &app,
                    SseStatusSnapshot {
                        state: "reconnecting".to_string(),
                        last_error: Some(msg),
                        ..Default::default()
                    },
                );
                let jitter = rand::thread_rng().gen::<f64>();
                if sleep_or_cancel(
                    Duration::from_millis(sse_backoff_ms(attempt, jitter)),
                    &mut cancel_rx,
                )
                .await
                {
                    break;
                }
                continue;
            }
        };

        let http_status = resp.status();
        if matches!(
            http_status,
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
        ) {
            if generation.load(Ordering::SeqCst) == my_gen {
                SseManager::set_status_and_emit(
                    &status,
                    &app,
                    SseStatusSnapshot {
                        state: "unsupported".to_string(),
                        ..Default::default()
                    },
                );
            }
            break;
        }
        if !http_status.is_success() {
            if generation.load(Ordering::SeqCst) != my_gen {
                break;
            }
            attempt = attempt.saturating_add(1);
            let msg = provider.sanitize(format!("SSE 接続エラー ({http_status})"));
            SseManager::set_status_and_emit(
                &status,
                &app,
                SseStatusSnapshot {
                    state: "reconnecting".to_string(),
                    last_error: Some(msg),
                    ..Default::default()
                },
            );
            let jitter = rand::thread_rng().gen::<f64>();
            if sleep_or_cancel(
                Duration::from_millis(sse_backoff_ms(attempt, jitter)),
                &mut cancel_rx,
            )
            .await
            {
                break;
            }
            continue;
        }

        let mut parser = SseParser::new();
        let disconnect_reason: Option<String>;

        loop {
            if generation.load(Ordering::SeqCst) != my_gen {
                return;
            }
            let chunk_res = tokio::select! {
                _ = &mut cancel_rx => return,
                res = resp.chunk() => res,
            };
            match chunk_res {
                Ok(Some(bytes)) => {
                    for ev in parser.feed_bytes(&bytes) {
                        handle_sse_event(&app, &provider, &status, &mut attempt, ev);
                    }
                }
                Ok(None) => {
                    disconnect_reason = Some("SSE ストリームが切断されました".to_string());
                    break;
                }
                Err(err) => {
                    disconnect_reason =
                        Some(provider.format_reqwest_error("SSE 受信エラー", &err));
                    break;
                }
            }
        }

        if generation.load(Ordering::SeqCst) != my_gen {
            break;
        }
        attempt = attempt.saturating_add(1);
        SseManager::set_status_and_emit(
            &status,
            &app,
            SseStatusSnapshot {
                state: "reconnecting".to_string(),
                last_error: disconnect_reason,
                ..Default::default()
            },
        );
        let jitter = rand::thread_rng().gen::<f64>();
        if sleep_or_cancel(
            Duration::from_millis(sse_backoff_ms(attempt, jitter)),
            &mut cancel_rx,
        )
        .await
        {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_parser_handles_events_comments_multiline_data_and_split_utf8() {
        let mut parser = SseParser::new();

        // Keep-alive comment produces no events.
        assert!(parser.feed(": keep-alive\n\n").is_empty());

        // Split across chunks including multi-byte Japanese UTF-8.
        let full = "event: connected\r\ndata: {\"latest_seq\":226,\"server_version\":\"0.4.0\"}\r\n\r\n\
                    event: change\ndata: {\"latest_seq\":227,\"entity_type\":\"note\"}\n\n\
                    event: presence\ndata: {\"action\":\"upsert\",\ndata: \"device_name\":\"日本語端末\"}\n\n";
        let bytes = full.as_bytes();
        let mut out = Vec::new();
        for chunk in bytes.chunks(7) {
            out.extend(parser.feed_bytes(chunk));
        }
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].event, "connected");
        assert_eq!(
            out[0].data,
            r#"{"latest_seq":226,"server_version":"0.4.0"}"#
        );
        assert_eq!(out[1].event, "change");
        assert_eq!(out[1].data, r#"{"latest_seq":227,"entity_type":"note"}"#);
        assert_eq!(out[2].event, "presence");
        assert_eq!(
            out[2].data,
            "{\"action\":\"upsert\",\n\"device_name\":\"日本語端末\"}"
        );
    }

    #[test]
    fn sse_backoff_grows_exponentially_with_jitter_and_caps_at_60s() {
        // Mid jitter (0.5) => multiplier 1.0
        assert_eq!(sse_backoff_ms(1, 0.5), 1_000);
        assert_eq!(sse_backoff_ms(2, 0.5), 2_000);
        assert_eq!(sse_backoff_ms(3, 0.5), 4_000);
        assert_eq!(sse_backoff_ms(4, 0.5), 8_000);
        assert_eq!(sse_backoff_ms(5, 0.5), 16_000);
        assert_eq!(sse_backoff_ms(6, 0.5), 32_000);
        assert_eq!(sse_backoff_ms(7, 0.5), 60_000);
        assert_eq!(sse_backoff_ms(20, 0.5), 60_000);

        // Bounds check for min/max jitter
        assert_eq!(sse_backoff_ms(1, 0.0), 1_000);
        assert_eq!(sse_backoff_ms(1, 1.0), 1_200);
        assert_eq!(sse_backoff_ms(10, 1.0), 60_000);
        let mid = sse_backoff_ms(4, 0.0);
        let high = sse_backoff_ms(4, 1.0);
        assert!(mid >= 6_000 && mid < high && high <= 10_000);
    }
}
