use crate::audio::SystemAudioCaptureAttempt;

/// Kotlin 側の `SystemAudioCaptureBridge.startCapture` の戻り値プロトコルを解釈する純粋関数。
pub fn parse_android_capture_result(raw: &str, api_level: u32) -> SystemAudioCaptureAttempt {
    let trimmed = raw.trim();
    if trimmed == "ok" {
        SystemAudioCaptureAttempt::Succeeded
    } else if trimmed == "api_unsupported" {
        SystemAudioCaptureAttempt::ApiUnsupported { api_level }
    } else if trimmed == "permission_denied" {
        SystemAudioCaptureAttempt::PermissionDenied
    } else if let Some(detail) = trimmed.strip_prefix("capture_failed:") {
        SystemAudioCaptureAttempt::CaptureFailed(detail.trim().to_string())
    } else if trimmed == "capture_failed" {
        SystemAudioCaptureAttempt::CaptureFailed(String::new())
    } else {
        SystemAudioCaptureAttempt::CaptureFailed(trimmed.to_string())
    }
}

#[cfg(target_os = "android")]
mod jni_bridge {
    use super::parse_android_capture_result;
    use crate::audio::{
        pcm_i16_interleaved_to_mono_f32, LinearResampler, SystemAudioCaptureAttempt,
        TARGET_SAMPLE_RATE,
    };
    use crate::recording_notification::NotificationPayload;
    use jni::objects::{JClass, JObject, JShortArray, JString, JValue};
    use jni::sys::jint;
    use jni::{JNIEnv, JavaVM};
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    const BRIDGE_CLASS: &str = "app.notelet.desktop.SystemAudioCaptureBridge";
    const MAX_QUEUE_SAMPLES: usize = 48_000;

    struct AndroidSystemAudioSink {
        queue: Arc<Mutex<VecDeque<f32>>>,
        paused: Arc<AtomicBool>,
        resampler: LinearResampler,
        revoked_flag: Arc<AtomicBool>,
        revoked_reason: Arc<Mutex<Option<String>>>,
    }

    static ACTIVE_SINK: Mutex<Option<AndroidSystemAudioSink>> = Mutex::new(None);

    pub fn register_sink(
        queue: Arc<Mutex<VecDeque<f32>>>,
        paused: Arc<AtomicBool>,
        revoked_flag: Arc<AtomicBool>,
        revoked_reason: Arc<Mutex<Option<String>>>,
    ) {
        if let Ok(mut guard) = ACTIVE_SINK.lock() {
            *guard = Some(AndroidSystemAudioSink {
                queue,
                paused,
                resampler: LinearResampler::new(48_000, TARGET_SAMPLE_RATE),
                revoked_flag,
                revoked_reason,
            });
        }
    }

    pub fn unregister_sink() {
        if let Ok(mut guard) = ACTIVE_SINK.lock() {
            *guard = None;
        }
    }

    fn with_bridge_class<T, F>(call: F) -> Result<T, String>
    where
        F: FnOnce(&mut JNIEnv<'_>, &JObject<'_>, JClass<'_>) -> Result<T, String>,
    {
        let ctx = ndk_context::android_context();
        let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) }
            .map_err(|e| format!("JavaVM unavailable: {e}"))?;
        let mut env = vm
            .attach_current_thread()
            .map_err(|e| format!("JNI attach failed: {e}"))?;
        let context_obj = unsafe { JObject::from_raw(ctx.context().cast()) };

        let class_loader = env
            .call_method(&context_obj, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])
            .and_then(|v| v.l())
            .map_err(|e| {
                let _ = env.exception_clear();
                format!("getClassLoader failed: {e}")
            })?;
        let class_name = env.new_string(BRIDGE_CLASS).map_err(|e| {
            let _ = env.exception_clear();
            format!("class name alloc failed: {e}")
        })?;
        let bridge_class_obj = env
            .call_method(
                &class_loader,
                "loadClass",
                "(Ljava/lang/String;)Ljava/lang/Class;",
                &[JValue::Object(&class_name)],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                let _ = env.exception_clear();
                format!("loadClass({BRIDGE_CLASS}) failed: {e}")
            })?;
        let bridge_class = JClass::from(bridge_class_obj);
        let result = call(&mut env, &context_obj, bridge_class);
        if result.is_err() {
            let _ = env.exception_clear();
        }
        result
    }

    pub fn get_api_level() -> u32 {
        match with_bridge_class(|env, _context_obj, bridge_class| {
            let level = env
                .call_static_method(bridge_class, "getApiLevel", "()I", &[])
                .and_then(|v| v.i())
                .map_err(|e| format!("getApiLevel failed: {e}"))?;
            Ok(level.max(0) as u32)
        }) {
            Ok(level) => level,
            Err(err) => {
                eprintln!("[android_audio] get_api_level failed: {err}");
                0
            }
        }
    }

    /// MediaProjection 種別で前景サービスを起動し、本体音声キャプチャを開始する。
    ///
    /// `notif` のうち JNI で渡すのは `title` / `body` / `public_text` / `show_on_lock_screen` のみ。
    /// ライブ表示用の進行状況（`progress` / `paused`）は `SystemAudioCaptureBridge.startCapture` の
    /// シグネチャに含まれないためここでは渡さず、起動直後の
    /// `RecordingNotificationController::on_tick` による通知更新で追って反映される。
    pub fn start_system_audio_capture(
        include_mic: bool,
        notif: &NotificationPayload,
    ) -> SystemAudioCaptureAttempt {
        let api_level = get_api_level();
        let raw_result = with_bridge_class(|env, context_obj, bridge_class| {
            let j_title = env
                .new_string(&notif.title)
                .map_err(|e| format!("title string failed: {e}"))?;
            let j_body = env
                .new_string(&notif.body)
                .map_err(|e| format!("body string failed: {e}"))?;
            let j_public = env
                .new_string(&notif.public_text)
                .map_err(|e| format!("public_text string failed: {e}"))?;
            let ret_obj = env
                .call_static_method(
                    bridge_class,
                    "startCapture",
                    "(Landroid/content/Context;ZLjava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)Ljava/lang/String;",
                    &[
                        JValue::Object(context_obj),
                        JValue::Bool(u8::from(include_mic)),
                        JValue::Object(&j_title),
                        JValue::Object(&j_body),
                        JValue::Object(&j_public),
                        JValue::Bool(u8::from(notif.show_on_lock_screen)),
                    ],
                )
                .and_then(|v| v.l())
                .map_err(|e| format!("startCapture failed: {e}"))?;
            if ret_obj.is_null() {
                return Ok("capture_failed:null_result".to_string());
            }
            let j_str = JString::from(ret_obj);
            let rust_str = env
                .get_string(&j_str)
                .map_err(|e| format!("get_string failed: {e}"))?;
            Ok(rust_str.to_string_lossy().into_owned())
        });

        match raw_result {
            Ok(raw) => parse_android_capture_result(&raw, api_level),
            Err(err) => SystemAudioCaptureAttempt::CaptureFailed(err),
        }
    }

    pub fn stop_system_audio_capture(keep_service_alive: bool) {
        let _ = with_bridge_class(|env, context_obj, bridge_class| {
            env.call_static_method(
                bridge_class,
                "stopCapture",
                "(Landroid/content/Context;Z)V",
                &[
                    JValue::Object(context_obj),
                    JValue::Bool(u8::from(keep_service_alive)),
                ],
            )
            .map_err(|e| format!("stopCapture failed: {e}"))?;
            Ok(())
        });
    }

    #[no_mangle]
    pub extern "system" fn Java_app_notelet_desktop_SystemAudioCaptureBridge_nativeOnPcmData(
        env: JNIEnv<'_>,
        _class: JClass<'_>,
        samples: JShortArray<'_>,
        count: jint,
        sample_rate: jint,
        channels: jint,
    ) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if count <= 0 || sample_rate <= 0 || channels <= 0 {
                return;
            }
            let sample_count = count as usize;
            let mut raw = vec![0i16; sample_count];
            if env.get_short_array_region(&samples, 0, &mut raw).is_err() {
                return;
            }

            let Ok(mut guard) = ACTIVE_SINK.lock() else {
                return;
            };
            let Some(sink) = guard.as_mut() else {
                return;
            };
            if sink.paused.load(Ordering::SeqCst) {
                return;
            }

            let rate = sample_rate as u32;
            if sink.resampler.in_rate() != rate {
                sink.resampler = LinearResampler::new(rate, TARGET_SAMPLE_RATE);
            }
            let mono = pcm_i16_interleaved_to_mono_f32(&raw, channels as usize);
            let resampled = sink.resampler.process(&mono);
            if resampled.is_empty() {
                return;
            }

            if let Ok(mut q) = sink.queue.lock() {
                q.extend(resampled);
                while q.len() > MAX_QUEUE_SAMPLES {
                    q.pop_front();
                }
            };
        }));
    }

    #[no_mangle]
    pub extern "system" fn Java_app_notelet_desktop_SystemAudioCaptureBridge_nativeOnCaptureStopped(
        mut env: JNIEnv<'_>,
        _class: JClass<'_>,
        reason: JString<'_>,
    ) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let reason_text = if reason.is_null() {
                "projection_stopped".to_string()
            } else {
                env.get_string(&reason)
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| "projection_stopped".to_string())
            };
            if let Ok(guard) = ACTIVE_SINK.lock() {
                if let Some(sink) = guard.as_ref() {
                    if let Ok(mut r) = sink.revoked_reason.lock() {
                        *r = Some(reason_text);
                    }
                    sink.revoked_flag.store(true, Ordering::SeqCst);
                }
            };
        }));
    }
}

#[cfg(target_os = "android")]
pub use jni_bridge::{
    get_api_level, register_sink, start_system_audio_capture, stop_system_audio_capture,
    unregister_sink,
};

#[cfg(test)]
mod tests {
    use super::parse_android_capture_result;
    use crate::audio::SystemAudioCaptureAttempt;

    #[test]
    fn parses_android_bridge_protocol_responses() {
        assert_eq!(
            parse_android_capture_result("ok", 34),
            SystemAudioCaptureAttempt::Succeeded
        );
        assert_eq!(
            parse_android_capture_result("api_unsupported", 28),
            SystemAudioCaptureAttempt::ApiUnsupported { api_level: 28 }
        );
        assert_eq!(
            parse_android_capture_result("permission_denied", 34),
            SystemAudioCaptureAttempt::PermissionDenied
        );
        assert_eq!(
            parse_android_capture_result("capture_failed:audio_record_init_failed", 34),
            SystemAudioCaptureAttempt::CaptureFailed("audio_record_init_failed".to_string())
        );
        assert_eq!(
            parse_android_capture_result("unexpected_error", 34),
            SystemAudioCaptureAttempt::CaptureFailed("unexpected_error".to_string())
        );
    }
}
