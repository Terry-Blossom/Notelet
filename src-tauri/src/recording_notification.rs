use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 通知更新の最短間隔（ミリ秒）。Android SystemUI への頻繁な wake-up を防ぐため 5 秒に間引く。
pub const MIN_UPDATE_INTERVAL_MS: u64 = 5_000;

/// 通知本文に表示する文字起こしの最新行数（BigTextStyle 用）。
pub const DEFAULT_MAX_LINES: usize = 3;

/// 1 行あたりの最大文字数（通知表示崩れ・JNI 負荷防止）。
pub const MAX_LINE_CHARS: usize = 160;

/// 内部バッファに保持する直近セグメントの上限。
const MAX_RETAINED_SEGMENTS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationPayload {
    pub title: String,
    pub body: String,
    pub public_text: String,
    pub show_on_lock_screen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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
pub fn build_notification_payload(
    segments: &[String],
    paused: bool,
    ui_language: &str,
    show_on_lock_screen: bool,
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
            inner.throttler.reset();
            build_notification_payload(&[], false, &inner.ui_language, inner.show_on_lock_screen)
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
            let payload = build_notification_payload(
                &inner.recent_segments,
                inner.paused,
                &inner.ui_language,
                inner.show_on_lock_screen,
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
            inner.flush_scheduled = false;
            inner.flush_id = inner.flush_id.wrapping_add(1);
            let next = build_notification_payload(
                &inner.recent_segments,
                inner.paused,
                &inner.ui_language,
                inner.show_on_lock_screen,
            );
            let now_ms = inner.started_at.elapsed().as_millis() as u64;
            inner.throttler.submit_immediate(next, now_ms)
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
            let next = build_notification_payload(
                &inner.recent_segments,
                inner.paused,
                &inner.ui_language,
                inner.show_on_lock_screen,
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
            inner.throttler.reset();
            was_active
        };
        if was_active {
            self.sink.stop();
        }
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
    use super::NotificationPayload;
    use jni::objects::{JClass, JObject, JValue};
    use jni::JavaVM;

    const BRIDGE_CLASS: &str = "app.notelet.desktop.RecordingNotificationBridge";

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
                "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)V",
                &[
                    JValue::Object(context_obj),
                    JValue::Object(&j_title),
                    JValue::Object(&j_body),
                    JValue::Object(&j_public),
                    JValue::Bool(u8::from(payload.show_on_lock_screen)),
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
        }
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
        let mut throttler = NotificationThrottler::new(MIN_UPDATE_INTERVAL_MS);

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

    #[derive(Debug, PartialEq, Eq)]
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
}
