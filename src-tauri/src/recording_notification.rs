use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// 通知更新の最短間隔（ミリ秒）。
/// ライブ表示（経過時間クロノメーター・入力レベル・進捗バー）を 1 秒刻みで追従させるため 1 秒に間引く。
pub const MIN_UPDATE_INTERVAL_MS: u64 = 1_000;

/// 通知本文に表示する文字起こしの最新行数（BigTextStyle 用）。
pub const DEFAULT_MAX_LINES: usize = 3;

/// 1 行あたりの最大文字数（通知表示崩れ・JNI 負荷防止）。
pub const MAX_LINE_CHARS: usize = 160;

/// 内部バッファに保持する直近セグメントの上限。
const MAX_RETAINED_SEGMENTS: usize = 32;

/// 通知のライブ表示（クロノメーター・進捗バー・`RecordingLiveState`）に使う録音進行状況。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecordingProgress {
    /// 録音開始時刻（UNIX epoch ミリ秒）。`Notification.setWhen()` に使う。
    /// 0 の場合は Kotlin 側が `elapsed_ms` から逆算する。
    pub started_at_ms: i64,
    /// 録音開始からの経過時間（ミリ秒）。一時停止中は凍結する。
    pub elapsed_ms: u64,
    /// 入力レベル（0.0〜1.0）。
    pub level: f32,
}

impl Default for RecordingProgress {
    fn default() -> Self {
        Self {
            started_at_ms: 0,
            elapsed_ms: 0,
            level: 0.0,
        }
    }
}

/// 入力 RMS（0.0〜1.0）を見やすい 0.0〜1.0 のレベルへ変換する純粋関数。
/// 小さな RMS でも波形が潰れないよう `audio.rs` の波形表示と同じ知覚カーブを使う。
pub fn normalize_input_level(rms: f32) -> f32 {
    if !rms.is_finite() || rms < 0.0015 {
        return 0.0;
    }
    (rms * 14.0).sqrt().clamp(0.05, 1.0)
}

/// 現在時刻（UNIX epoch ミリ秒）。`Notification.setWhen()` の起点に使う。
fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq)]
pub struct NotificationPayload {
    pub title: String,
    pub body: String,
    pub public_text: String,
    pub show_on_lock_screen: bool,
    /// 一時停止中か（通知アクションの表示切替・クロノメーター停止・進捗固定に使う）。
    pub paused: bool,
    pub progress: RecordingProgress,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ThrottleDecision {
    /// 即時に通知を更新してよい。
    EmitNow(NotificationPayload),
    /// 最短間隔内のため遅延する。呼び出し側は `delay_ms` 後に `poll_flush` を実行する。
    Defer { delay_ms: u64 },
    /// 直前の送信内容（または待機中内容）と同一のため何もしない。
    Skip,
}

/// 1 行の文字列を UTF-8 文字境界を保ったまま最大文字数へ丸める。
fn truncate_line(line: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = line.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let shortened: String = prefix.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{shortened}…")
    } else {
        prefix
    }
}

/// 文字起こしセグメント列から通知本文用の最新 `max_lines` 行を組み立てる純粋関数。
pub fn format_recent_transcript_lines(segments: &[String], max_lines: usize) -> String {
    if max_lines == 0 {
        return String::new();
    }
    let mut lines: Vec<String> = Vec::new();
    for seg in segments {
        for raw_line in seg.lines() {
            let trimmed = raw_line.trim();
            if !trimmed.is_empty() {
                lines.push(truncate_line(trimmed, MAX_LINE_CHARS));
            }
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

/// UI 言語・一時停止状態・ロック画面プライバシー設定から通知ペイロードを構築する純粋関数。
/// 進行状況（経過時間・入力レベル）は既定値のままにする（MediaProjection 起動時の初期通知用）。
pub fn build_notification_payload(
    segments: &[String],
    paused: bool,
    ui_language: &str,
    show_on_lock_screen: bool,
) -> NotificationPayload {
    build_notification_payload_with_progress(
        segments,
        paused,
        ui_language,
        show_on_lock_screen,
        RecordingProgress::default(),
    )
}

/// 進行状況（録音開始時刻・経過時間・入力レベル）を含む通知ペイロードを構築する純粋関数。
pub fn build_notification_payload_with_progress(
    segments: &[String],
    paused: bool,
    ui_language: &str,
    show_on_lock_screen: bool,
    progress: RecordingProgress,
) -> NotificationPayload {
    let is_en = ui_language.eq_ignore_ascii_case("en");
    let status_label = match (is_en, paused) {
        (true, false) => "Recording",
        (true, true) => "Recording paused",
        (false, false) => "録音中",
        (false, true) => "録音一時停止中",
    };

    NotificationPayload {
        title: status_label.to_string(),
        body: format_recent_transcript_lines(segments, DEFAULT_MAX_LINES),
        public_text: status_label.to_string(),
        show_on_lock_screen,
        paused,
        progress,
    }
}

/// 通知更新の間引きロジック（最短 `min_interval_ms` 間隔・最後の更新は必ず反映）。
/// 時刻 `now_ms` を引数で受け取る純粋な状態機械として実装している。
#[derive(Debug, Clone)]
pub struct NotificationThrottler {
    min_interval_ms: u64,
    last_emitted_ms: Option<u64>,
    last_sent: Option<NotificationPayload>,
    pending: Option<NotificationPayload>,
}

impl NotificationThrottler {
    pub fn new(min_interval_ms: u64) -> Self {
        Self {
            min_interval_ms,
            last_emitted_ms: None,
            last_sent: None,
            pending: None,
        }
    }

    pub fn reset(&mut self) {
        self.last_emitted_ms = None;
        self.last_sent = None;
        self.pending = None;
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// 新しい通知ペイロードを投入し、即時送信・遅延・スキップのいずれかを返す。
    pub fn submit(&mut self, payload: NotificationPayload, now_ms: u64) -> ThrottleDecision {
        match self.last_emitted_ms {
            None => {
                self.last_emitted_ms = Some(now_ms);
                self.pending = None;
                self.last_sent = Some(payload.clone());
                ThrottleDecision::EmitNow(payload)
            }
            Some(last_ms) => {
                let elapsed = now_ms.saturating_sub(last_ms);
                if elapsed >= self.min_interval_ms {
                    if self.pending.is_none() && self.last_sent.as_ref() == Some(&payload) {
                        return ThrottleDecision::Skip;
                    }
                    self.last_emitted_ms = Some(now_ms);
                    self.pending = None;
                    self.last_sent = Some(payload.clone());
                    ThrottleDecision::EmitNow(payload)
                } else {
                    if self.pending.as_ref() == Some(&payload) {
                        return ThrottleDecision::Skip;
                    }
                    if self.pending.is_none() && self.last_sent.as_ref() == Some(&payload) {
                        return ThrottleDecision::Skip;
                    }
                    let delay_ms = self.min_interval_ms - elapsed;
                    self.pending = Some(payload);
                    ThrottleDecision::Defer { delay_ms }
                }
            }
        }
    }

    /// プライバシー設定変更や一時停止切替など、遅延せず即時反映すべき更新を適用する。
    pub fn submit_immediate(
        &mut self,
        payload: NotificationPayload,
        now_ms: u64,
    ) -> Option<NotificationPayload> {
        self.pending = None;
        if self.last_sent.as_ref() == Some(&payload) {
            return None;
        }
        self.last_emitted_ms = Some(now_ms);
        self.last_sent = Some(payload.clone());
        Some(payload)
    }

    /// 最短間隔が経過していれば待機中の最新ペイロードを取り出して返す。
    pub fn poll_flush(&mut self, now_ms: u64) -> Option<NotificationPayload> {
        self.pending.as_ref()?;
        if let Some(last_ms) = self.last_emitted_ms {
            if now_ms.saturating_sub(last_ms) < self.min_interval_ms {
                return None;
            }
        }
        let payload = self.pending.take()?;
        if self.last_sent.as_ref() == Some(&payload) {
            return None;
        }
        self.last_emitted_ms = Some(now_ms);
        self.last_sent = Some(payload.clone());
        Some(payload)
    }

    /// 待機中ペイロードの送信までに残っている待機時間（ミリ秒）を返す。
    pub fn remaining_delay_ms(&self, now_ms: u64) -> Option<u64> {
        self.pending.as_ref()?;
        let last_ms = self.last_emitted_ms?;
        let elapsed = now_ms.saturating_sub(last_ms);
        if elapsed >= self.min_interval_ms {
            Some(0)
        } else {
            Some(self.min_interval_ms - elapsed)
        }
    }
}

pub trait NotificationSink: Send + Sync + 'static {
    fn start(&self, payload: &NotificationPayload);
    fn update(&self, payload: &NotificationPayload);
    fn stop(&self);
}

#[derive(Debug, Default)]
pub struct PlatformNotificationSink;

impl NotificationSink for PlatformNotificationSink {
    fn start(&self, payload: &NotificationPayload) {
        #[cfg(target_os = "android")]
        android_bridge::start(payload);
        #[cfg(not(target_os = "android"))]
        let _ = payload;
    }

    fn update(&self, payload: &NotificationPayload) {
        #[cfg(target_os = "android")]
        android_bridge::update(payload);
        #[cfg(not(target_os = "android"))]
        let _ = payload;
    }

    fn stop(&self) {
        #[cfg(target_os = "android")]
        android_bridge::stop();
    }
}

struct ControllerInner {
    active: bool,
    generation: u64,
    flush_id: u64,
    flush_scheduled: bool,
    started_at: Instant,
    recent_segments: Vec<String>,
    paused: bool,
    ui_language: String,
    show_on_lock_screen: bool,
    progress: RecordingProgress,
    throttler: NotificationThrottler,
}

/// 録音ライフサイクルと文字起こし更新を Android 前景サービス通知へ橋渡しするコントローラ。
pub struct RecordingNotificationController<S: NotificationSink = PlatformNotificationSink> {
    sink: S,
    supported: bool,
    inner: Mutex<ControllerInner>,
}

impl RecordingNotificationController<PlatformNotificationSink> {
    pub fn new() -> Self {
        // デスクトップ / iOS では通知もバッファリングも行わない。
        Self::with_sink_and_support(
            PlatformNotificationSink,
            MIN_UPDATE_INTERVAL_MS,
            cfg!(target_os = "android"),
        )
    }
}

impl Default for RecordingNotificationController<PlatformNotificationSink> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: NotificationSink> RecordingNotificationController<S> {
    pub fn with_sink(sink: S, min_interval_ms: u64) -> Self {
        Self::with_sink_and_support(sink, min_interval_ms, true)
    }

    fn with_sink_and_support(sink: S, min_interval_ms: u64, supported: bool) -> Self {
        Self {
            sink,
            supported,
            inner: Mutex::new(ControllerInner {
                active: false,
                generation: 0,
                flush_id: 0,
                flush_scheduled: false,
                started_at: Instant::now(),
                recent_segments: Vec::new(),
                paused: false,
                ui_language: "ja".to_string(),
                show_on_lock_screen: false,
                progress: RecordingProgress::default(),
                throttler: NotificationThrottler::new(min_interval_ms),
            }),
        }
    }

    pub fn on_recording_started(&self, ui_language: &str, show_on_lock_screen: bool) {
        if !self.supported {
            return;
        }
        let payload = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.active = true;
            inner.generation = inner.generation.wrapping_add(1);
            inner.flush_id = inner.flush_id.wrapping_add(1);
            inner.flush_scheduled = false;
            inner.started_at = Instant::now();
            inner.recent_segments.clear();
            inner.paused = false;
            inner.ui_language = ui_language.to_string();
            inner.show_on_lock_screen = show_on_lock_screen;
            inner.progress = RecordingProgress {
                started_at_ms: unix_now_ms(),
                elapsed_ms: 0,
                level: 0.0,
            };
            inner.throttler.reset();
            build_notification_payload_with_progress(
                &[],
                false,
                &inner.ui_language,
                inner.show_on_lock_screen,
                inner.progress,
            )
        };
        self.sink.start(&payload);
    }

    pub fn on_transcript_segment(self: &Arc<Self>, text: &str) {
        if !self.supported {
            return;
        }
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let action = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !inner.active {
                return;
            }
            inner.recent_segments.push(trimmed.to_string());
            if inner.recent_segments.len() > MAX_RETAINED_SEGMENTS {
                let overflow = inner.recent_segments.len() - MAX_RETAINED_SEGMENTS;
                inner.recent_segments.drain(0..overflow);
            }
            let payload = build_notification_payload_with_progress(
                &inner.recent_segments,
                inner.paused,
                &inner.ui_language,
                inner.show_on_lock_screen,
                inner.progress,
            );
            let now_ms = inner.started_at.elapsed().as_millis() as u64;
            match inner.throttler.submit(payload, now_ms) {
                ThrottleDecision::EmitNow(p) => Some(PendingAction::EmitNow(p)),
                ThrottleDecision::Defer { delay_ms } => {
                    if !inner.flush_scheduled {
                        inner.flush_scheduled = true;
                        inner.flush_id = inner.flush_id.wrapping_add(1);
                        Some(PendingAction::ScheduleFlush {
                            generation: inner.generation,
                            flush_id: inner.flush_id,
                            delay_ms,
                        })
                    } else {
                        None
                    }
                }
                ThrottleDecision::Skip => None,
            }
        };

        match action {
            Some(PendingAction::EmitNow(payload)) => self.sink.update(&payload),
            Some(PendingAction::ScheduleFlush {
                generation,
                flush_id,
                delay_ms,
            }) => {
                spawn_flush_task(Arc::clone(self), generation, flush_id, delay_ms);
            }
            None => {}
        }
    }

    pub fn on_paused_changed(&self, paused: bool) {
        if !self.supported {
            return;
        }
        let payload = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !inner.active || inner.paused == paused {
                return;
            }
            inner.paused = paused;
            // 一時停止中は入力レベルを 0 に戻す（進捗バーと波形を停止状態に見せる）。
            if paused {
                inner.progress.level = 0.0;
            }
            inner.flush_scheduled = false;
            inner.flush_id = inner.flush_id.wrapping_add(1);
            let next = build_notification_payload_with_progress(
                &inner.recent_segments,
                inner.paused,
                &inner.ui_language,
                inner.show_on_lock_screen,
                inner.progress,
            );
            let now_ms = inner.started_at.elapsed().as_millis() as u64;
            inner.throttler.submit_immediate(next, now_ms)
        };
        if let Some(p) = payload {
            self.sink.update(&p);
        }
    }

    /// 経過時間・入力レベルの定期更新（ライブ表示用）。
    ///
    /// 呼び出し側は 100〜300ms 周期で呼び出してよい。実際の通知更新は
    /// `NotificationThrottler` が `MIN_UPDATE_INTERVAL_MS` 間隔へ間引く。
    /// 遅延フラッシュは予約しない（次の tick で確実に再投入されるため）。
    pub fn on_tick(&self, elapsed_ms: u64, level_rms: f32) {
        if !self.supported {
            return;
        }
        let payload = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !inner.active {
                return;
            }
            let level = if inner.paused {
                0.0
            } else {
                normalize_input_level(level_rms)
            };
            if inner.progress.elapsed_ms == elapsed_ms && inner.progress.level == level {
                return;
            }
            inner.progress.elapsed_ms = elapsed_ms;
            inner.progress.level = level;
            let payload = build_notification_payload_with_progress(
                &inner.recent_segments,
                inner.paused,
                &inner.ui_language,
                inner.show_on_lock_screen,
                inner.progress,
            );
            let now_ms = inner.started_at.elapsed().as_millis() as u64;
            match inner.throttler.submit(payload, now_ms) {
                ThrottleDecision::EmitNow(p) => Some(p),
                ThrottleDecision::Defer { .. } | ThrottleDecision::Skip => None,
            }
        };
        if let Some(p) = payload {
            self.sink.update(&p);
        }
    }

    pub fn on_settings_updated(&self, ui_language: &str, show_on_lock_screen: bool) {
        if !self.supported {
            return;
        }
        let payload = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !inner.active {
                return;
            }
            if inner.ui_language == ui_language && inner.show_on_lock_screen == show_on_lock_screen
            {
                return;
            }
            inner.ui_language = ui_language.to_string();
            inner.show_on_lock_screen = show_on_lock_screen;
            inner.flush_scheduled = false;
            inner.flush_id = inner.flush_id.wrapping_add(1);
            let next = build_notification_payload_with_progress(
                &inner.recent_segments,
                inner.paused,
                &inner.ui_language,
                inner.show_on_lock_screen,
                inner.progress,
            );
            let now_ms = inner.started_at.elapsed().as_millis() as u64;
            inner.throttler.submit_immediate(next, now_ms)
        };
        if let Some(p) = payload {
            self.sink.update(&p);
        }
    }

    pub fn on_recording_stopped(&self) {
        if !self.supported {
            return;
        }
        let was_active = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let was_active = inner.active;
            inner.active = false;
            inner.generation = inner.generation.wrapping_add(1);
            inner.flush_id = inner.flush_id.wrapping_add(1);
            inner.flush_scheduled = false;
            inner.recent_segments.clear();
            inner.paused = false;
            inner.progress = RecordingProgress::default();
            inner.throttler.reset();
            was_active
        };
        if was_active {
            self.sink.stop();
        }
    }
}

/// 通知アクション（一時停止／再開／停止）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationAction {
    Pause,
    Resume,
    Stop,
}

impl NotificationAction {
    /// Kotlin 側（`RecordingNotificationBridge`）から渡されるアクション文字列を解釈する。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pause" => Some(Self::Pause),
            "resume" => Some(Self::Resume),
            "stop" => Some(Self::Stop),
            _ => None,
        }
    }
}

type ActionHandler = Arc<dyn Fn(NotificationAction) + Send + Sync>;

static ACTION_HANDLER: Mutex<Option<ActionHandler>> = Mutex::new(None);

/// 通知アクションを受け取ったときに実行するハンドラを登録する。
/// `commands::recording` が `pause_recording` / `resume_recording` / `stop_recording` へ橋渡しする。
pub fn set_action_handler(handler: ActionHandler) {
    let mut guard = ACTION_HANDLER.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(handler);
}

/// 登録済みの通知アクションハンドラを解除する（録音停止時に呼ぶ）。
pub fn clear_action_handler() {
    let mut guard = ACTION_HANDLER.lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

/// Kotlin 側の通知アクションをハンドラへ配送する。
pub fn dispatch_action(action: NotificationAction) {
    let handler = {
        let guard = ACTION_HANDLER.lock().unwrap_or_else(|e| e.into_inner());
        guard.clone()
    };
    if let Some(handler) = handler {
        handler(action);
    }
}

enum PendingAction {
    EmitNow(NotificationPayload),
    ScheduleFlush {
        generation: u64,
        flush_id: u64,
        delay_ms: u64,
    },
}

fn spawn_flush_task<S: NotificationSink>(
    controller: Arc<RecordingNotificationController<S>>,
    generation: u64,
    flush_id: u64,
    initial_delay_ms: u64,
) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    handle.spawn(async move {
        let mut wait_ms = initial_delay_ms;
        loop {
            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
            let next_step = {
                let mut inner = controller.inner.lock().unwrap_or_else(|e| e.into_inner());
                if !inner.active || inner.generation != generation || inner.flush_id != flush_id {
                    break;
                }
                let now_ms = inner.started_at.elapsed().as_millis() as u64;
                if let Some(payload) = inner.throttler.poll_flush(now_ms) {
                    inner.flush_scheduled = false;
                    FlushStep::Emit(payload)
                } else if let Some(rem) = inner.throttler.remaining_delay_ms(now_ms) {
                    FlushStep::WaitMore(rem.max(1))
                } else {
                    inner.flush_scheduled = false;
                    FlushStep::Done
                }
            };
            match next_step {
                FlushStep::Emit(payload) => {
                    controller.sink.update(&payload);
                    break;
                }
                FlushStep::WaitMore(rem) => {
                    wait_ms = rem;
                }
                FlushStep::Done => break,
            }
        }
    });
}

enum FlushStep {
    Emit(NotificationPayload),
    WaitMore(u64),
    Done,
}

#[cfg(target_os = "android")]
mod android_bridge {
    use super::{dispatch_action, NotificationAction, NotificationPayload};
    use jni::objects::{JClass, JObject, JString, JValue};
    use jni::{JNIEnv, JavaVM};

    const BRIDGE_CLASS: &str = "app.notelet.desktop.RecordingNotificationBridge";

    /// `RecordingNotificationBridge.start/update` の JNI シグネチャ。
    /// `(Context, title, body, publicText, showOnLockScreen: Boolean, paused: Boolean, startedAtMs: Long, elapsedMs: Long, level: Float)V`
    const PAYLOAD_SIGNATURE: &str =
        "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ZZJJF)V";

    fn with_bridge_class<F>(call: F)
    where
        F: FnOnce(&mut jni::JNIEnv<'_>, &JObject<'_>, JClass<'_>) -> Result<(), String>,
    {
        let ctx = ndk_context::android_context();
        let Ok(vm) = (unsafe { JavaVM::from_raw(ctx.vm().cast()) }) else {
            return;
        };
        let Ok(mut env) = vm.attach_current_thread() else {
            return;
        };
        let context_obj = unsafe { JObject::from_raw(ctx.context().cast()) };

        let class_loader = match env
            .call_method(&context_obj, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])
            .and_then(|v| v.l())
        {
            Ok(loader) => loader,
            Err(_) => {
                let _ = env.exception_clear();
                return;
            }
        };
        let Ok(class_name) = env.new_string(BRIDGE_CLASS) else {
            let _ = env.exception_clear();
            return;
        };
        let bridge_class_obj = match env
            .call_method(
                &class_loader,
                "loadClass",
                "(Ljava/lang/String;)Ljava/lang/Class;",
                &[JValue::Object(&class_name)],
            )
            .and_then(|v| v.l())
        {
            Ok(cls) => cls,
            Err(_) => {
                let _ = env.exception_clear();
                return;
            }
        };
        let bridge_class = JClass::from(bridge_class_obj);
        if call(&mut env, &context_obj, bridge_class).is_err() {
            let _ = env.exception_clear();
        }
    }

    fn call_payload_method(method_name: &str, payload: &NotificationPayload) {
        with_bridge_class(|env, context_obj, bridge_class| {
            let j_title = env
                .new_string(&payload.title)
                .map_err(|e| format!("title string failed: {e}"))?;
            let j_body = env
                .new_string(&payload.body)
                .map_err(|e| format!("body string failed: {e}"))?;
            let j_public = env
                .new_string(&payload.public_text)
                .map_err(|e| format!("public_text string failed: {e}"))?;
            env.call_static_method(
                bridge_class,
                method_name,
                PAYLOAD_SIGNATURE,
                &[
                    JValue::Object(context_obj),
                    JValue::Object(&j_title),
                    JValue::Object(&j_body),
                    JValue::Object(&j_public),
                    JValue::Bool(u8::from(payload.show_on_lock_screen)),
                    JValue::Bool(u8::from(payload.paused)),
                    JValue::Long(payload.progress.started_at_ms),
                    JValue::Long(payload.progress.elapsed_ms.min(i64::MAX as u64) as i64),
                    JValue::Float(payload.progress.level),
                ],
            )
            .map_err(|e| format!("{method_name} failed: {e}"))?;
            Ok(())
        });
    }

    pub fn start(payload: &NotificationPayload) {
        call_payload_method("start", payload);
    }

    pub fn update(payload: &NotificationPayload) {
        call_payload_method("update", payload);
    }

    pub fn stop() {
        with_bridge_class(|env, context_obj, bridge_class| {
            env.call_static_method(
                bridge_class,
                "stop",
                "(Landroid/content/Context;)V",
                &[JValue::Object(context_obj)],
            )
            .map_err(|e| format!("stop failed: {e}"))?;
            Ok(())
        });
    }

    /// 通知アクション（一時停止／再開／停止）を Rust 側へ配送する JNI エントリポイント。
    #[no_mangle]
    pub extern "system" fn Java_app_notelet_desktop_RecordingNotificationBridge_nativeOnNotificationAction(
        mut env: JNIEnv<'_>,
        _class: JClass<'_>,
        action: JString<'_>,
    ) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let raw = if action.is_null() {
                String::new()
            } else {
                env.get_string(&action)
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            };
            if let Some(parsed) = NotificationAction::parse(&raw) {
                dispatch_action(parsed);
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_payload(body: &str, show_on_lock_screen: bool) -> NotificationPayload {
        NotificationPayload {
            title: "録音中".to_string(),
            body: body.to_string(),
            public_text: "録音中".to_string(),
            show_on_lock_screen,
            paused: false,
            progress: RecordingProgress::default(),
        }
    }

    #[test]
    fn normalizes_input_level_into_a_visible_zero_to_one_range() {
        assert_eq!(normalize_input_level(0.0), 0.0);
        assert_eq!(normalize_input_level(0.001), 0.0);
        assert_eq!(normalize_input_level(f32::NAN), 0.0);
        assert_eq!(normalize_input_level(f32::INFINITY), 0.0);
        assert!(normalize_input_level(0.01) > 0.05);
        assert_eq!(normalize_input_level(1.0), 1.0);
        assert_eq!(normalize_input_level(4.0), 1.0);
    }

    #[test]
    fn parses_notification_action_strings_from_kotlin() {
        assert_eq!(
            NotificationAction::parse("pause"),
            Some(NotificationAction::Pause)
        );
        assert_eq!(
            NotificationAction::parse(" RESUME "),
            Some(NotificationAction::Resume)
        );
        assert_eq!(
            NotificationAction::parse("Stop"),
            Some(NotificationAction::Stop)
        );
        assert_eq!(NotificationAction::parse("unknown"), None);
        assert_eq!(NotificationAction::parse(""), None);
    }

    #[test]
    fn builds_payload_with_progress_fields() {
        let progress = RecordingProgress {
            started_at_ms: 1_700_000_000_000,
            elapsed_ms: 12_345,
            level: 0.5,
        };
        let payload = build_notification_payload_with_progress(&[], false, "ja", false, progress);
        assert_eq!(payload.progress, progress);
        assert_eq!(payload.title, "録音中");
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn platform_controller_is_a_noop_outside_android() {
        let controller = RecordingNotificationController::new();
        controller.on_recording_started("ja", true);
        assert!(!controller.inner.lock().unwrap().active);
        controller.on_recording_stopped();
    }

    #[test]
    fn formats_latest_three_non_empty_lines_including_multiline_segments() {
        let segments = vec![
            "  最初の行  ".to_string(),
            "\n  ".to_string(),
            "2行目\n3行目".to_string(),
            "4行目".to_string(),
        ];
        assert_eq!(
            format_recent_transcript_lines(&segments, 3),
            "2行目\n3行目\n4行目"
        );
        assert_eq!(format_recent_transcript_lines(&segments, 2), "3行目\n4行目");
        assert_eq!(format_recent_transcript_lines(&[], 3), "");
    }

    #[test]
    fn truncates_overly_long_utf8_lines_safely() {
        let long_ja = "あ".repeat(MAX_LINE_CHARS + 20);
        let formatted = format_recent_transcript_lines(&[long_ja], 3);
        assert_eq!(formatted.chars().count(), MAX_LINE_CHARS);
        assert!(formatted.ends_with('…'));
    }

    #[test]
    fn builds_localized_payload_and_respects_lockscreen_flag() {
        let segs = vec!["Hello world".to_string(), "Next line".to_string()];
        let private_ja = build_notification_payload(&segs, false, "ja", false);
        assert_eq!(private_ja.title, "録音中");
        assert_eq!(private_ja.public_text, "録音中");
        assert_eq!(private_ja.body, "Hello world\nNext line");
        assert!(!private_ja.show_on_lock_screen);

        let public_en = build_notification_payload(&segs, true, "en", true);
        assert_eq!(public_en.title, "Recording paused");
        assert_eq!(public_en.public_text, "Recording paused");
        assert!(public_en.show_on_lock_screen);
    }

    #[test]
    fn throttler_enforces_min_interval_and_flushes_latest_update() {
        let mut throttler = NotificationThrottler::new(1500);

        // 初回は即時反映
        let p1 = sample_payload("1行目", false);
        assert_eq!(throttler.submit(p1.clone(), 0), ThrottleDecision::EmitNow(p1));

        // 500ms 後は間引かれ、残り 1000ms の遅延を指示
        let p2 = sample_payload("1行目\n2行目", false);
        assert_eq!(
            throttler.submit(p2, 500),
            ThrottleDecision::Defer { delay_ms: 1000 }
        );

        // 1000ms 後（さらに新しい更新）は待機内容を上書きし、残り 500ms
        let p3 = sample_payload("1行目\n2行目\n3行目", false);
        assert_eq!(
            throttler.submit(p3.clone(), 1000),
            ThrottleDecision::Defer { delay_ms: 500 }
        );

        // 1499ms ではまだフラッシュされない
        assert_eq!(throttler.poll_flush(1499), None);
        assert_eq!(throttler.remaining_delay_ms(1499), Some(1));

        // 1500ms で最後の更新 (p3) が確実に反映される
        assert_eq!(throttler.poll_flush(1500), Some(p3));
        assert!(!throttler.has_pending());
        assert_eq!(throttler.poll_flush(2000), None);
    }

    #[test]
    fn throttler_skips_duplicate_payloads_and_allows_immediate_privacy_update() {
        let mut throttler = NotificationThrottler::new(MIN_UPDATE_INTERVAL_MS);
        let p1 = sample_payload("発言A", true);
        assert_eq!(throttler.submit(p1.clone(), 100), ThrottleDecision::EmitNow(p1.clone()));

        // 同一内容はスキップ
        assert_eq!(throttler.submit(p1.clone(), 200), ThrottleDecision::Skip);
        assert_eq!(throttler.submit(p1, 5000), ThrottleDecision::Skip);

        // プライバシー設定変更は最短間隔内でも即時反映
        let p_private = sample_payload("発言A", false);
        assert_eq!(
            throttler.submit_immediate(p_private.clone(), 5100),
            Some(p_private)
        );
    }

    #[derive(Debug, PartialEq)]
    enum SinkEvent {
        Start(NotificationPayload),
        Update(NotificationPayload),
        Stop,
    }

    #[derive(Default)]
    struct MockSink {
        events: Mutex<Vec<SinkEvent>>,
    }

    impl MockSink {
        fn take_events(&self) -> Vec<SinkEvent> {
            std::mem::take(&mut *self.events.lock().unwrap())
        }
    }

    impl NotificationSink for Arc<MockSink> {
        fn start(&self, payload: &NotificationPayload) {
            self.events
                .lock()
                .unwrap()
                .push(SinkEvent::Start(payload.clone()));
        }

        fn update(&self, payload: &NotificationPayload) {
            self.events
                .lock()
                .unwrap()
                .push(SinkEvent::Update(payload.clone()));
        }

        fn stop(&self) {
            self.events.lock().unwrap().push(SinkEvent::Stop);
        }
    }

    #[tokio::test]
    async fn controller_throttles_bursts_and_delivers_trailing_update() {
        let sink = Arc::new(MockSink::default());
        let controller = Arc::new(RecordingNotificationController::with_sink(
            Arc::clone(&sink),
            80,
        ));

        controller.on_recording_started("ja", false);
        controller.on_transcript_segment("1つ目");
        controller.on_transcript_segment("2つ目");
        controller.on_transcript_segment("3つ目");
        controller.on_transcript_segment("4つ目");

        // 直後は Start + 初回セグメントの Update のみ
        {
            let events = sink.events.lock().unwrap();
            assert_eq!(events.len(), 2);
            assert!(matches!(&events[0], SinkEvent::Start(p) if p.body.is_empty()));
            assert!(matches!(&events[1], SinkEvent::Update(p) if p.body == "1つ目"));
        }

        // 間引き間隔後に最新の 3 行 (2つ目〜4つ目) が確実に届く
        tokio::time::sleep(Duration::from_millis(140)).await;
        let events = sink.take_events();
        assert_eq!(events.len(), 3);
        assert!(
            matches!(&events[2], SinkEvent::Update(p) if p.body == "2つ目\n3つ目\n4つ目" && !p.show_on_lock_screen)
        );

        // ロック画面設定の切替は即時反映
        controller.on_settings_updated("ja", true);
        let after_toggle = sink.take_events();
        assert_eq!(after_toggle.len(), 1);
        assert!(matches!(&after_toggle[0], SinkEvent::Update(p) if p.show_on_lock_screen));

        // 録音停止で通知停止
        controller.on_recording_stopped();
        assert_eq!(sink.take_events(), vec![SinkEvent::Stop]);

        // 停止後のセグメントは無視される
        controller.on_transcript_segment("停止後テキスト");
        assert!(sink.take_events().is_empty());
    }

    #[tokio::test]
    async fn controller_cancels_pending_flush_when_stopped() {
        let sink = Arc::new(MockSink::default());
        let controller = Arc::new(RecordingNotificationController::with_sink(
            Arc::clone(&sink),
            120,
        ));

        controller.on_recording_started("en", false);
        controller.on_transcript_segment("first");
        controller.on_transcript_segment("second");
        controller.on_recording_stopped();
        let _ = sink.take_events();

        // 遅延フラッシュのタイマーが過ぎても停止後は通知を更新しない
        tokio::time::sleep(Duration::from_millis(180)).await;
        assert!(sink.take_events().is_empty());
    }

    #[test]
    fn tick_publishes_elapsed_and_level_and_freezes_while_paused() {
        let sink = Arc::new(MockSink::default());
        let controller = RecordingNotificationController::with_sink(Arc::clone(&sink), 0);

        controller.on_recording_started("ja", false);
        let start_events = sink.take_events();
        assert_eq!(start_events.len(), 1);
        let started_at_ms = match &start_events[0] {
            SinkEvent::Start(p) => p.progress.started_at_ms,
            other => panic!("unexpected event: {other:?}"),
        };
        assert!(started_at_ms > 0, "開始時刻が設定される");

        // 経過時間・レベルが載った更新が届く
        controller.on_tick(3_000, 0.2);
        let events = sink.take_events();
        assert_eq!(events.len(), 1);
        match &events[0] {
            SinkEvent::Update(p) => {
                assert_eq!(p.progress.started_at_ms, started_at_ms);
                assert_eq!(p.progress.elapsed_ms, 3_000);
                assert!(p.progress.level > 0.0);
            }
            other => panic!("unexpected event: {other:?}"),
        }

        // 同じ値の再投入はスキップ
        controller.on_tick(3_000, 0.2);
        assert!(sink.take_events().is_empty());

        // 一時停止中はレベルが 0 に固定される
        controller.on_paused_changed(true);
        let _ = sink.take_events();
        controller.on_tick(4_000, 0.9);
        let events = sink.take_events();
        assert_eq!(events.len(), 1);
        match &events[0] {
            SinkEvent::Update(p) => {
                assert!(p.title.contains("一時停止"));
                assert_eq!(p.progress.level, 0.0);
                assert_eq!(p.progress.elapsed_ms, 4_000);
            }
            other => panic!("unexpected event: {other:?}"),
        }

        // 停止後は何もしない
        controller.on_recording_stopped();
        let _ = sink.take_events();
        controller.on_tick(5_000, 0.9);
        assert!(sink.take_events().is_empty());
    }

    #[test]
    fn action_handler_is_dispatched_and_cleared() {
        let seen = Arc::new(Mutex::new(Vec::<NotificationAction>::new()));
        let sink_seen = Arc::clone(&seen);
        set_action_handler(Arc::new(move |action| {
            sink_seen.lock().unwrap().push(action);
        }));

        dispatch_action(NotificationAction::Pause);
        dispatch_action(NotificationAction::Stop);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![NotificationAction::Pause, NotificationAction::Stop]
        );

        clear_action_handler();
        dispatch_action(NotificationAction::Resume);
        assert_eq!(seen.lock().unwrap().len(), 2);
    }
}
