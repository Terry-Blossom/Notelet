use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use keyring::Entry;
use rand::RngCore;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const SERVICE_NAME: &str = "app.notelet.desktop";
const KEYCHAIN_ACCOUNT: &str = "__notelet_master_key__";
const ENC_PREFIX: &str = "ENCv1:";
const DPAPI_PREFIX: &str = "DPAPIv1:";

/// ユーザーが設定 UI から保存できるシークレットキーの許可リスト。
/// ここにないキー（内部用の `__notelet_master_key__` / `audio_encryption_key` /
/// `sync.*` や未知キー）は `set_user_secret` で拒否する。
const ALLOWED_USER_SECRET_KEYS: &[&str] = &[
    "openai_api_key",
    "deepgram_api_key",
    "groq_api_key",
    "stepfun_api_key",
    "google_stt_api_key",
    "google_ai_studio_api_key",
    "soniox_api_key",
    "llm_openai_api_key",
    "llm_openai_compatible_api_key",
    "llm_anthropic_api_key",
    "llm_gemini_api_key",
    "slack_webhook_url",
    "github_update_token",
    "granola_api_key",
    "github_issue_token",
    "linear_api_key",
    "jira_api_token",
    "notion_access_token",
];

pub fn is_allowed_user_secret_key(key: &str) -> bool {
    ALLOWED_USER_SECRET_KEYS.contains(&key)
}

fn vault_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn ensure_legacy_migration() {
    static MIGRATION: OnceLock<()> = OnceLock::new();
    MIGRATION.get_or_init(migrate_legacy_secrets);
}

fn restrict_dir_permissions(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

fn restrict_file_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

#[cfg(windows)]
mod win_dpapi {
    use core::ffi::c_void;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    fn protect_with_entropy(plain: &[u8], entropy: &[u8]) -> Option<Vec<u8>> {
        let mut entropy_buf = entropy.to_vec();
        let mut in_buf = plain.to_vec();
        let in_blob = DataBlob {
            cb_data: u32::try_from(in_buf.len()).ok()?,
            pb_data: in_buf.as_mut_ptr(),
        };
        let entropy_blob = DataBlob {
            cb_data: u32::try_from(entropy_buf.len()).ok()?,
            pb_data: entropy_buf.as_mut_ptr(),
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: core::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                core::ptr::null(),
                &entropy_blob,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return None;
        }
        let slice = unsafe { core::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) };
        let result = slice.to_vec();
        unsafe {
            LocalFree(out_blob.pb_data as *mut c_void);
        }
        Some(result)
    }

    fn unprotect_with_entropy(cipher: &[u8], entropy: &[u8]) -> Option<Vec<u8>> {
        let mut entropy_buf = entropy.to_vec();
        let mut in_buf = cipher.to_vec();
        let in_blob = DataBlob {
            cb_data: u32::try_from(in_buf.len()).ok()?,
            pb_data: in_buf.as_mut_ptr(),
        };
        let entropy_blob = DataBlob {
            cb_data: u32::try_from(entropy_buf.len()).ok()?,
            pb_data: entropy_buf.as_mut_ptr(),
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: core::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                core::ptr::null_mut(),
                &entropy_blob,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return None;
        }
        let slice = unsafe { core::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) };
        let result = slice.to_vec();
        unsafe {
            LocalFree(out_blob.pb_data as *mut c_void);
        }
        Some(result)
    }

    const ENTROPY: &[u8] = b"app.notelet.desktop.vault.v1";

    pub fn protect(plain: &[u8]) -> Option<Vec<u8>> {
        protect_with_entropy(plain, ENTROPY)
    }

    pub fn unprotect(cipher: &[u8]) -> Option<Vec<u8>> {
        unprotect_with_entropy(cipher, ENTROPY)
    }

}

fn write_protected_master_key_fallback(encoded_b64: &str) {
    let path = master_key_fallback_path();
    #[cfg(windows)]
    {
        if let Ok(raw_key) = B64.decode(encoded_b64.trim()) {
            if let Some(protected) = win_dpapi::protect(&raw_key) {
                let payload = format!("{DPAPI_PREFIX}{}", B64.encode(protected));
                let _ = fs::write(&path, payload);
                restrict_file_permissions(&path);
                return;
            }
        }
    }
    let _ = fs::write(&path, encoded_b64.trim());
    restrict_file_permissions(&path);
}

fn read_master_key_file(path: &Path) -> Option<[u8; 32]> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    #[cfg(windows)]
    if let Some(rest) = trimmed.strip_prefix(DPAPI_PREFIX) {
        let protected = B64.decode(rest.trim()).ok()?;
        let plain = win_dpapi::unprotect(&protected)?;
        if plain.len() == 32 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&plain);
            return Some(key);
        }
        return None;
    }
    if let Ok(bytes) = B64.decode(trimmed) {
        if bytes.len() == 32 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            return Some(key);
        }
    }
    None
}

fn read_protected_master_key_fallback() -> Option<[u8; 32]> {
    let path = master_key_fallback_path();
    let key = read_master_key_file(&path)?;
    let raw = fs::read_to_string(&path).ok()?;
    if !raw.trim().starts_with(DPAPI_PREFIX) {
        // Upgrade legacy plaintext fallback key to DPAPI-protected / 0600
        write_protected_master_key_fallback(&B64.encode(key));
    }
    Some(key)
}

pub fn migrate_legacy_secrets() {}

fn vault_dir() -> PathBuf {
    let dir = crate::storage::default_data_root().join("Notelet");
    let _ = fs::create_dir_all(&dir);
    restrict_dir_permissions(&dir);
    dir
}

fn master_key_fallback_path() -> PathBuf {
    vault_dir().join(".notelet_master_key")
}

fn secrets_vault_path() -> PathBuf {
    vault_dir().join("secrets_vault.json")
}

fn read_vault_map() -> HashMap<String, String> {
    let path = secrets_vault_path();
    if let Ok(raw) = fs::read_to_string(path) {
        if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw) {
            return map;
        }
    }
    HashMap::new()
}

fn write_vault_map(map: &HashMap<String, String>) -> Result<(), String> {
    let path = secrets_vault_path();
    let raw = serde_json::to_string_pretty(map)
        .map_err(|e| format!("シークレット保存データの生成に失敗しました: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    if fs::write(&tmp, &raw).is_ok() {
        restrict_file_permissions(&tmp);
        if fs::rename(&tmp, &path).is_ok() {
            restrict_file_permissions(&path);
            return Ok(());
        }
    }
    let _ = fs::remove_file(&tmp);
    fs::write(&path, raw)
        .map_err(|e| format!("APIキーの保存に失敗しました: {e}"))?;
    restrict_file_permissions(&path);
    Ok(())
}

fn can_generate_new_master_key(has_encrypted_vault: bool, has_encrypted_audio: bool) -> bool {
    !has_encrypted_vault && !has_encrypted_audio
}

/// Whether to persist a master-key fallback file on disk.
/// - Windows: keep DPAPI-protected fallback behavior intact.
/// - Linux/macOS: only persist fallback when OS keychain is unavailable/fails.
fn should_persist_master_key_fallback(keychain_available: bool) -> bool {
    if keychain_available {
        cfg!(windows)
    } else {
        true
    }
}

fn has_existing_encrypted_data() -> bool {
    let has_encrypted_vault = {
        let vault_path = secrets_vault_path();
        vault_path.is_file()
            && read_vault_map()
                .values()
                .any(|v| v.starts_with(ENC_PREFIX))
    };
    let audio_dir = crate::storage::audio_dir();
    let has_encrypted_audio = fs::read_dir(&audio_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            entry
                .file_name()
                .to_str()
                .map(|n| n.ends_with(".enc"))
                .unwrap_or(false)
        });
    !can_generate_new_master_key(has_encrypted_vault, has_encrypted_audio)
}

fn get_or_create_secret_cipher_key() -> Result<[u8; 32], String> {
    ensure_legacy_migration();
    let key_entry = Entry::new(SERVICE_NAME, KEYCHAIN_ACCOUNT).ok();

    if let Some(ref entry) = key_entry {
        if let Ok(encoded) = entry.get_password() {
            if let Ok(bytes) = B64.decode(encoded.trim()) {
                if bytes.len() == 32 {
                    let mut key = [0u8; 32];
                    key.copy_from_slice(&bytes);
                    if should_persist_master_key_fallback(true) {
                        write_protected_master_key_fallback(encoded.trim());
                    } else {
                        let _ = fs::remove_file(master_key_fallback_path());
                    }
                    return Ok(key);
                }
            }
        }
    }

    if let Some(key) = read_protected_master_key_fallback() {
        let encoded = B64.encode(key);
        let mut stored_in_keychain = false;
        if let Some(ref entry) = key_entry {
            stored_in_keychain = entry.set_password(&encoded).is_ok();
        }
        if !stored_in_keychain {
            // Keep fallback because keychain is unavailable.
            write_protected_master_key_fallback(&encoded);
        } else if should_persist_master_key_fallback(true) {
            // Windows: keep DPAPI-protected fallback behavior intact.
            write_protected_master_key_fallback(&encoded);
        } else {
            let _ = fs::remove_file(master_key_fallback_path());
        }
        return Ok(key);
    }

    if has_existing_encrypted_data() {
        return Err("OS キーチェーンまたはマスターキーが利用できないため、既存の暗号化データを復号できません。キーチェーンのロックを解除してから再試行してください。".to_string());
    }

    let mut key = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut key);
    let encoded = B64.encode(key);

    let stored_in_keychain = key_entry
        .as_ref()
        .and_then(|entry| entry.set_password(&encoded).ok())
        .is_some();
    if should_persist_master_key_fallback(stored_in_keychain) {
        write_protected_master_key_fallback(&encoded);
    } else {
        let _ = fs::remove_file(master_key_fallback_path());
    }
    Ok(key)
}

fn encrypt_secret_value(plain: &str) -> Result<String, String> {
    let key = get_or_create_secret_cipher_key()?;
    let cipher =
        Aes256Gcm::new_from_slice(&key).map_err(|e| format!("暗号化器の初期化に失敗: {e}"))?;
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plain.as_bytes())
        .map_err(|e| format!("APIキーの暗号化に失敗: {e}"))?;
    let mut out = Vec::with_capacity(12 + ciphertext.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(format!("{ENC_PREFIX}{}", B64.encode(out)))
}

fn decrypt_secret_value(stored: &str) -> Result<String, String> {
    if !stored.starts_with(ENC_PREFIX) {
        return Ok(stored.to_string());
    }
    let payload = &stored[ENC_PREFIX.len()..];
    let bytes = B64
        .decode(payload)
        .map_err(|e| format!("暗号化データのデコードに失敗: {e}"))?;
    if bytes.len() < 13 {
        return Err("暗号化データが破損しています".to_string());
    }
    let (nonce_bytes, ciphertext) = bytes.split_at(12);
    let key = get_or_create_secret_cipher_key()?;
    let cipher =
        Aes256Gcm::new_from_slice(&key).map_err(|e| format!("復号器の初期化に失敗: {e}"))?;
    let plain_bytes = cipher
        .decrypt(Nonce::from_slice(nonce_bytes), ciphertext)
        .map_err(|e| format!("APIキーの復号に失敗: {e}"))?;
    String::from_utf8(plain_bytes).map_err(|e| format!("UTF-8変換に失敗: {e}"))
}

fn sanitize_secret_value(key: &str, value: &str) -> String {
    let mut s = value
        .trim()
        .trim_matches(|c: char| matches!(c, '\u{feff}' | '\u{200b}' | '\r' | '\n'))
        .trim()
        .to_string();
    if key != "audio_encryption_key" {
        // Strip surrounding quotes if pasted from .env / JSON
        if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
            || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
        {
            s = s[1..s.len() - 1].trim().to_string();
        }
        // Strip accidental "Bearer " prefix
        if s.len() > 7 && s.is_char_boundary(7) && s[..7].eq_ignore_ascii_case("bearer ") {
            s = s[7..].trim().to_string();
        }
    }
    s
}

pub fn set_user_secret(key: &str, value: &str) -> Result<(), String> {
    if !is_allowed_user_secret_key(key) {
        return Err(format!("許可されていないシークレットキーです: {key}"));
    }
    set_secret(key, value)
}

pub fn set_secret(key: &str, value: &str) -> Result<(), String> {
    let cleaned = sanitize_secret_value(key, value);
    if cleaned.is_empty() {
        // Never wipe an existing secret when an empty string is submitted by a "Save" button.
        // Deletion is handled explicitly via delete_secret(key).
        return Ok(());
    }
    let encrypted = encrypt_secret_value(&cleaned)?;

    {
        let _guard = vault_lock().lock().unwrap_or_else(|e| e.into_inner());
        let mut vault = read_vault_map();
        vault.insert(key.to_string(), encrypted.clone());
        write_vault_map(&vault)?;
    }

    if let Ok(entry) = Entry::new(SERVICE_NAME, key) {
        let _ = entry.set_password(&encrypted);
    }
    Ok(())
}

pub fn get_secret(key: &str) -> Result<Option<String>, String> {
    // Check secrets_vault.json first so newly updated keys always take precedence
    // even if the OS keyring failed to overwrite a stale entry.
    let stored_opt = {
        let _guard = vault_lock().lock().unwrap_or_else(|e| e.into_inner());
        let vault = read_vault_map();
        vault.get(key).cloned()
    };
    if let Some(stored) = stored_opt {
        if let Ok(dec) = decrypt_secret_value(&stored) {
            let cleaned = sanitize_secret_value(key, &dec);
            if !cleaned.is_empty() {
                return Ok(Some(cleaned));
            }
        }
    }

    if let Ok(entry) = Entry::new(SERVICE_NAME, key) {
        if let Ok(pw) = entry.get_password() {
            if let Ok(dec) = decrypt_secret_value(&pw) {
                let cleaned = sanitize_secret_value(key, &dec);
                if !cleaned.is_empty() {
                    return Ok(Some(cleaned));
                }
            }
        }
    }

    Ok(None)
}

pub fn has_secret(key: &str) -> bool {
    matches!(get_secret(key), Ok(Some(v)) if !v.trim().is_empty())
}

#[allow(dead_code)]
pub fn delete_secret(key: &str) -> Result<(), String> {
    {
        let _guard = vault_lock().lock().unwrap_or_else(|e| e.into_inner());
        let mut vault = read_vault_map();
        vault.remove(key);
        let _ = write_vault_map(&vault);
    }

    if let Ok(entry) = Entry::new(SERVICE_NAME, key) {
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(_) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_bearer_and_whitespace() {
        assert_eq!(sanitize_secret_value("openai_api_key", " Bearer  sk-test \n"), "sk-test");
        assert_eq!(sanitize_secret_value("notion_access_token", "  secret_abc  "), "secret_abc");
    }

    #[test]
    fn user_secret_key_allowlist_accepts_known_keys() {
        for key in [
            "openai_api_key",
            "deepgram_api_key",
            "groq_api_key",
            "stepfun_api_key",
            "google_stt_api_key",
            "google_ai_studio_api_key",
            "soniox_api_key",
            "llm_openai_api_key",
            "llm_openai_compatible_api_key",
            "llm_anthropic_api_key",
            "llm_gemini_api_key",
            "slack_webhook_url",
            "github_update_token",
            "granola_api_key",
            "github_issue_token",
            "linear_api_key",
            "jira_api_token",
            "notion_access_token",
        ] {
            assert!(is_allowed_user_secret_key(key), "{key} should be allowed");
        }
    }

    #[test]
    fn user_secret_key_allowlist_rejects_reserved_and_unknown() {
        for key in [
            "__notelet_master_key__",
            "audio_encryption_key",
            "sync.d1.api_token",
            "sync.tailscale.auth_token",
            "sync_turso_auth_token",
            "sync_d1_api_token",
            "sync_tailscale_token",
            "unknown_key",
            "",
        ] {
            assert!(!is_allowed_user_secret_key(key), "{key} should be rejected");
            let err = set_user_secret(key, "dummy").unwrap_err();
            assert!(
                err.contains("許可されていないシークレットキー"),
                "unexpected error for {key}: {err}"
            );
        }
    }

    #[test]
    fn aes_gcm_roundtrip_with_fixed_key() {
        let key = [42u8; 32];
        let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
        let mut nonce_bytes = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ct = cipher.encrypt(nonce, b"sk-roundtrip-secret".as_ref()).unwrap();
        let mut combined = nonce_bytes.to_vec();
        combined.extend_from_slice(&ct);
        let encoded = format!("{ENC_PREFIX}{}", B64.encode(&combined));
        assert!(encoded.starts_with(ENC_PREFIX));

        let raw = B64.decode(encoded.trim_start_matches(ENC_PREFIX)).unwrap();
        let (n, c) = raw.split_at(12);
        let pt = cipher.decrypt(Nonce::from_slice(n), c).unwrap();
        assert_eq!(String::from_utf8(pt).unwrap(), "sk-roundtrip-secret");
    }

    #[test]
    fn refuses_master_key_regeneration_when_encrypted_data_exists() {
        assert!(can_generate_new_master_key(false, false));
        assert!(!can_generate_new_master_key(true, false));
        assert!(!can_generate_new_master_key(false, true));
        assert!(!can_generate_new_master_key(true, true));
    }

    #[test]
    fn master_key_fallback_policy_matches_platform() {
        // Fallback is required when the OS keychain is unavailable.
        assert!(should_persist_master_key_fallback(false));
        // When keychain is available, keep DPAPI fallback on Windows only;
        // Linux/macOS must not persist a plaintext fallback file.
        assert_eq!(should_persist_master_key_fallback(true), cfg!(windows));
    }
}
