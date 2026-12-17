//! 録音中フローティング・アイランド（Android 専用オーバーレイ）の橋渡し。
//!
//! 責務:
//! - 設定「録音中のライブアラート」（既定 OFF）を Android 側 SharedPreferences へ永続化する。
//! - 設定・オーバーレイ権限・録音状態を 500ms 周期で見張り、
//!   `IslandOverlayService` の起動／停止を Kotlin 側へ委譲する。
//! - アイランド上の一時停止／再開／停止ボタンを既存の録音コマンドへ橋渡しする。
//!
//! 設定の正本は Android 側 SharedPreferences であり、`AppSettings` には追加しない
//! （デスクトップ版や JSON 契約テストへ影響させない）。

use serde::Serialize;
use std::sync::OnceLock;

/// フロントエンド（設定 UI）から受け付ける操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandOverlayCommand {
    /// 現在の状態を返す。
    Get,
    /// 有効／無効を切り替えて永続化する。
    Set,
    /// オーバーレイ権限の設定画面を開く。
    RequestPermission,
}

/// フロントエンドからの操作文字列を解釈する。
pub fn parse_command(raw: &str) -> Result<IslandOverlayCommand, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "get" | "status" => Ok(IslandOverlayCommand::Get),
        "set" => Ok(IslandOverlayCommand::Set),
        "request_permission" | "requestpermission" => Ok(IslandOverlayCommand::RequestPermission),
        other => Err(format!("unknown island_overlay action: {other}")),
    }
}

/// アイランド上のボタンから届く操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandAction {
    Pause,
    Resume,
    Stop,
}

/// アイランドのボタン操作文字列を解釈する。未知の操作は `None`。
pub fn parse_island_action(raw: &str) -> Option<IslandAction> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pause" => Some(IslandAction::Pause),
        "resume" => Some(IslandAction::Resume),
        "stop" => Some(IslandAction::Stop),
        _ => None,
    }
}

/// Kotlin 側 `IslandOverlayBridge.statusMask()` が返すビット定義。
pub const STATUS_SUPPORTED: i32 = 1;
pub const STATUS_ENABLED: i32 = 2;
pub const STATUS_PERMISSION: i32 = 4;

/// フロントエンドへ返す状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct IslandOverlayState {
    /// API 26 未満（`TYPE_APPLICATION_OVERLAY` 非対応）では false。
    pub supported: bool,
    /// 設定「録音中のライブアラート」が ON か。
    pub enabled: bool,
    /// `SYSTEM_ALERT_WINDOW` 権限が付与済みか。
    pub permission_granted: bool,
}

/// `statusMask()` のビット列を状態へ変換する純粋関数。
pub fn decode_status_mask(mask: i32) -> IslandOverlayState {
    IslandOverlayState {
        supported: mask & STATUS_SUPPORTED != 0,
        enabled: mask & STATUS_ENABLED != 0,
        permission_granted: mask & STATUS_PERMISSION != 0,
    }
}

/// アイランドのボタン操作を既存の録音コマンドへ橋渡しするため、
/// Tauri コマンド経由で受け取った `AppHandle` を保持する。
static APP_HANDLE: OnceLock<tauri::AppHandle> = OnceLock::new();

fn remember_app_handle(app: &tauri::AppHandle) {
    if APP_HANDLE.get().is_none() {
        let _ = APP_HANDLE.set(app.clone());
    }
}

/// 設定 UI から呼ばれる唯一のコマンド。
///
/// `action` は `get` / `set` / `request_permission` のいずれか。
/// `set` のときだけ `enabled` を受け取り、SharedPreferences へ永続化する。
#[tauri::command]
pub fn island_overlay_control(
    app: tauri::AppHandle,
    action: String,
    enabled: Option<bool>,
) -> Result<IslandOverlayState, String> {
    remember_app_handle(&app);
    match parse_command(&action)? {
        IslandOverlayCommand::Get => {}
        IslandOverlayCommand::Set => {
            let value = enabled.ok_or_else(|| "enabled is required for action=set".to_string())?;
            platform::set_enabled(value);
        }
        IslandOverlayCommand::RequestPermission => platform::request_overlay_permission(),
    }
    platform::ensure_watcher();
    Ok(platform::state())
}

#[cfg(target_os = "android")]
mod platform {
    use super::{decode_status_mask, parse_island_action, IslandAction, IslandOverlayState};
    use crate::AppState;
    use jni::objects::{JClass, JObject, JString, JValue};
    use jni::sys::jboolean;
    use jni::{JNIEnv, JavaVM};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    use tauri::Manager;

    const BRIDGE_CLASS: &str = "app.notelet.desktop.IslandOverlayBridge";
    const ACTIVITY_CLASS: &str = "app.notelet.desktop.MainActivity";

    /// `RecordingLiveState` を 500ms 周期で読む監視間隔。
    const WATCH_INTERVAL_MS: u64 = 500;

    static WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

    fn with_class<T, F>(class_name: &str, call: F) -> Result<T, String>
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
            .call_method(
                &context_obj,
                "getClassLoader",
                "()Ljava/lang/ClassLoader;",
                &[],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                let _ = env.exception_clear();
                format!("getClassLoader failed: {e}")
            })?;
        let j_name = env
            .new_string(class_name)
            .map_err(|e| format!("class name alloc failed: {e}"))?;
        let class_obj = env
            .call_method(
                &class_loader,
                "loadClass",
                "(Ljava/lang/String;)Ljava/lang/Class;",
                &[JValue::Object(&j_name)],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                let _ = env.exception_clear();
                format!("loadClass({class_name}) failed: {e}")
            })?;
        let class = JClass::from(class_obj);
        let result = call(&mut env, &context_obj, class);
        if result.is_err() {
            let _ = env.exception_clear();
        }
        result
    }

    fn status_mask() -> i32 {
        match with_class(BRIDGE_CLASS, |env, context_obj, class| {
            let value = env
                .call_static_method(
                    class,
                    "statusMask",
                    "(Landroid/content/Context;)I",
                    &[JValue::Object(context_obj)],
                )
                .and_then(|v| v.i())
                .map_err(|e| format!("statusMask failed: {e}"))?;
            Ok(value)
        }) {
            Ok(mask) => mask,
            Err(err) => {
                eprintln!("[island_overlay] statusMask failed: {err}");
                0
            }
        }
    }

    pub fn state() -> IslandOverlayState {
        decode_status_mask(status_mask())
    }

    pub fn set_enabled(enabled: bool) {
        if let Err(err) = with_class(BRIDGE_CLASS, |env, context_obj, class| {
            env.call_static_method(
                class,
                "setEnabled",
                "(Landroid/content/Context;Z)V",
                &[JValue::Object(context_obj), JValue::Bool(u8::from(enabled))],
            )
            .map_err(|e| format!("setEnabled failed: {e}"))?;
            Ok(())
        }) {
            eprintln!("[island_overlay] setEnabled failed: {err}");
        }
    }

    pub fn request_overlay_permission() {
        if let Err(err) = with_class(ACTIVITY_CLASS, |env, _context_obj, class| {
            env.call_static_method(class, "requestOverlayPermission", "()V", &[])
                .map_err(|e| format!("requestOverlayPermission failed: {e}"))?;
            Ok(())
        }) {
            eprintln!("[island_overlay] requestOverlayPermission failed: {err}");
        }
    }

    fn sync_from_native() {
        if let Err(err) = with_class(BRIDGE_CLASS, |env, context_obj, class| {
            env.call_static_method(
                class,
                "syncFromNative",
                "(Landroid/content/Context;)V",
                &[JValue::Object(context_obj)],
            )
            .map_err(|e| format!("syncFromNative failed: {e}"))?;
            Ok(())
        }) {
            eprintln!("[island_overlay] syncFromNative failed: {err}");
        }
    }

    /// 設定・権限・録音状態を見てサービスの起動／停止を同期する監視スレッドを 1 本だけ起動する。
    ///
    /// 監視本体（ポリシー）は Kotlin 側 `IslandOverlayBridge.syncFromNative()` にあり、
    /// ここはアプリがバックグラウンドにある間も動き続ける heartbeat のみを担当する。
    pub fn ensure_watcher() {
        if WATCHER_STARTED.swap(true, Ordering::SeqCst) {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("notelet-island-watch".to_string())
            .spawn(|| loop {
                std::thread::sleep(Duration::from_millis(WATCH_INTERVAL_MS));
                sync_from_native();
            });
        if let Err(err) = spawned {
            WATCHER_STARTED.store(false, Ordering::SeqCst);
            eprintln!("[island_overlay] failed to spawn watcher thread: {err}");
        }
    }

    /// アイランドのボタン操作を既存の録音コマンドへ橋渡しする。
    ///
    /// `AppHandle` を保持できていない（設定画面を一度も開いていない）場合は false を返し、
    /// Kotlin 側はアプリを前面へ戻すフォールバックへ進む。
    fn dispatch(action: IslandAction) -> bool {
        let Some(app) = super::APP_HANDLE.get().cloned() else {
            return false;
        };
        tauri::async_runtime::spawn(async move {
            let state = app.state::<AppState>();
            match action {
                IslandAction::Pause => {
                    let _ = crate::commands::recording::pause_recording(state).await;
                }
                IslandAction::Resume => {
                    let _ = crate::commands::recording::resume_recording(state).await;
                }
                IslandAction::Stop => {
                    let _ = crate::commands::recording::stop_recording(app.clone(), state).await;
                }
            }
        });
        true
    }

    #[no_mangle]
    pub extern "system" fn Java_app_notelet_desktop_IslandOverlayBridge_nativeArmIslandOverlay(
        _env: JNIEnv<'_>,
        _class: JClass<'_>,
    ) {
        ensure_watcher();
    }

    #[no_mangle]
    pub extern "system" fn Java_app_notelet_desktop_IslandOverlayBridge_nativeOnIslandAction(
        mut env: JNIEnv<'_>,
        _class: JClass<'_>,
        action: JString<'_>,
    ) -> jboolean {
        let accepted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> bool {
            let Ok(text) = env.get_string(&action) else {
                return false;
            };
            let raw = text.to_string_lossy().into_owned();
            let Some(parsed) = parse_island_action(&raw) else {
                return false;
            };
            dispatch(parsed)
        }))
        .unwrap_or(false);
        u8::from(accepted)
    }
}

#[cfg(not(target_os = "android"))]
mod platform {
    use super::IslandOverlayState;

    /// デスクトップ / iOS ではオーバーレイ自体が非対応。
    pub const UNSUPPORTED: IslandOverlayState = IslandOverlayState {
        supported: false,
        enabled: false,
        permission_granted: false,
    };

    pub fn state() -> IslandOverlayState {
        UNSUPPORTED
    }

    pub fn set_enabled(_enabled: bool) {}

    pub fn request_overlay_permission() {}

    pub fn ensure_watcher() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_commands_case_insensitively() {
        assert_eq!(parse_command("get"), Ok(IslandOverlayCommand::Get));
        assert_eq!(parse_command(" STATUS "), Ok(IslandOverlayCommand::Get));
        assert_eq!(parse_command("Set"), Ok(IslandOverlayCommand::Set));
        assert_eq!(
            parse_command("request_permission"),
            Ok(IslandOverlayCommand::RequestPermission)
        );
        assert_eq!(
            parse_command("requestPermission"),
            Ok(IslandOverlayCommand::RequestPermission)
        );
    }

    #[test]
    fn rejects_unknown_commands() {
        let err = parse_command("explode").expect_err("unknown action must fail");
        assert!(err.contains("explode"));
    }

    #[test]
    fn parses_island_actions_and_ignores_others() {
        assert_eq!(parse_island_action("pause"), Some(IslandAction::Pause));
        assert_eq!(parse_island_action(" Resume "), Some(IslandAction::Resume));
        assert_eq!(parse_island_action("STOP"), Some(IslandAction::Stop));
        assert_eq!(parse_island_action("open"), None);
        assert_eq!(parse_island_action(""), None);
    }

    #[test]
    fn decodes_status_mask_bits() {
        assert_eq!(
            decode_status_mask(0),
            IslandOverlayState {
                supported: false,
                enabled: false,
                permission_granted: false,
            }
        );
        assert_eq!(
            decode_status_mask(STATUS_SUPPORTED | STATUS_PERMISSION),
            IslandOverlayState {
                supported: true,
                enabled: false,
                permission_granted: true,
            }
        );
        assert_eq!(
            decode_status_mask(STATUS_SUPPORTED | STATUS_ENABLED | STATUS_PERMISSION),
            IslandOverlayState {
                supported: true,
                enabled: true,
                permission_granted: true,
            }
        );
    }

    #[test]
    fn serialized_state_uses_snake_case_contract() {
        let json = serde_json::to_value(IslandOverlayState {
            supported: true,
            enabled: false,
            permission_granted: true,
        })
        .expect("serialize");
        let mut keys: Vec<&str> = json
            .as_object()
            .expect("object")
            .keys()
            .map(|k| k.as_str())
            .collect();
        // Object key order is not part of the JSON contract, so compare sorted keys.
        keys.sort_unstable();
        assert_eq!(keys, vec!["enabled", "permission_granted", "supported"]);
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn non_android_platform_is_unsupported_and_disabled() {
        let state = platform::state();
        assert!(!state.supported);
        assert!(!state.enabled);
        assert!(!state.permission_granted);
    }
}
