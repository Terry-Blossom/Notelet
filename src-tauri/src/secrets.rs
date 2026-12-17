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
#[cfg(windows)]
const DPAPI_PREFIX: &str = "DPAPIv1:";

fn vault_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Default)]
struct DirSecretsCache {
    initialized: bool,
    master_key: Option<[u8; 32]>,
    vault_map: Option<HashMap<String, String>>,
    decrypted: HashMap<String, Option<String>>,
    generation: u64,
}

fn secrets_cache() -> &'static Mutex<HashMap<PathBuf, DirSecretsCache>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, DirSecretsCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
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

fn write_protected_master_key_fallback_in(dir: &Path, encoded_b64: &str) {
    ensure_vault_dir_in(dir);
    let path = master_key_fallback_path_in(dir);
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

/// Returns `(master_key, needs_upgrade)`.
/// On Windows, plaintext fallback keys are upgraded once to DPAPI.
/// On non-Windows platforms, DPAPI is unavailable so reads must never rewrite the key file.
fn read_master_key_file_with_meta(path: &Path) -> Option<([u8; 32], bool)> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    #[cfg(windows)]
    if let Some(rest) = trimmed.strip_prefix(DPAPI_PREFIX) {
        let protected = B64.decode(rest.trim()).ok()?;
        let plain = win_dpapi::unprotect(&protected)?;
        if plain.len() == 32 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&plain);
            return Some((key, false));
        }
        return None;
    }
    if let Ok(bytes) = B64.decode(trimmed) {
        if bytes.len() == 32 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            let needs_upgrade = cfg!(windows);
            return Some((key, needs_upgrade));
        }
    }
    None
}

fn read_protected_master_key_fallback_in(dir: &Path) -> Option<[u8; 32]> {
    let path = master_key_fallback_path_in(dir);
    let (key, needs_upgrade) = read_master_key_file_with_meta(&path)?;
    if needs_upgrade {
        // Upgrade legacy plaintext fallback key to DPAPI-protected / 0600 (Windows only).
        write_protected_master_key_fallback_in(dir, &B64.encode(key));
    }
    Some(key)
}

pub fn migrate_legacy_secrets() {}

fn raw_vault_dir() -> PathBuf {
    crate::storage::default_data_root().join("Notelet")
}

fn ensure_vault_dir_in(dir: &Path) {
    let mut caches = secrets_cache().lock().unwrap_or_else(|e| e.into_inner());
    let entry = caches.entry(dir.to_path_buf()).or_default();
    if !entry.initialized {
        let _ = fs::create_dir_all(dir);
        restrict_dir_permissions(dir);
        entry.initialized = true;
    }
}

fn master_key_fallback_path_in(dir: &Path) -> PathBuf {
    dir.join(".notelet_master_key")
}

fn secrets_vault_path_in(dir: &Path) -> PathBuf {
    dir.join("secrets_vault.json")
}

fn read_vault_map_from_disk_in(dir: &Path) -> HashMap<String, String> {
    let path = secrets_vault_path_in(dir);
    if let Ok(raw) = fs::read_to_string(path) {
        if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw) {
            return map;
        }
    }
    HashMap::new()
}

fn read_vault_map_cached_in(dir: &Path) -> (HashMap<String, String>, u64) {
    let gen_before = {
        let mut caches = secrets_cache().lock().unwrap_or_else(|e| e.into_inner());
        let entry = caches.entry(dir.to_path_buf()).or_default();
        if let Some(ref map) = entry.vault_map {
            return (map.clone(), entry.generation);
        }
        entry.generation
    };
    let map = read_vault_map_from_disk_in(dir);
    let mut caches = secrets_cache().lock().unwrap_or_else(|e| e.into_inner());
    let entry = caches.entry(dir.to_path_buf()).or_default();
    if entry.generation == gen_before {
        entry.vault_map = Some(map.clone());
    }
    (map, entry.generation)
}

fn write_vault_map_in(dir: &Path, map: &HashMap<String, String>) -> Result<(), String> {
    ensure_vault_dir_in(dir);
    let path = secrets_vault_path_in(dir);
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

fn has_existing_encrypted_data_in(dir: &Path) -> bool {
    let has_encrypted_vault = {
        let vault_path = secrets_vault_path_in(dir);
        vault_path.is_file()
            && read_vault_map_from_disk_in(dir)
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

/// Windows always keeps a DPAPI-protected fallback copy.
/// Non-Windows avoids writing a plaintext Base64 master key when the OS keychain succeeded,
/// falling back to the 0600 file only when the keychain is unavailable or errored.
fn should_write_master_key_fallback(is_windows: bool, keyring_succeeded: bool) -> bool {
    is_windows || !keyring_succeeded
}

fn get_or_create_secret_cipher_key_in<G, S>(
    dir: &Path,
    keyring_get: G,
    keyring_set: S,
) -> Result<[u8; 32], String>
where
    G: FnOnce() -> Option<String>,
    S: FnOnce(&str) -> bool,
{
    ensure_legacy_migration();
    let _guard = vault_lock().lock().unwrap_or_else(|e| e.into_inner());
    ensure_vault_dir_in(dir);
    {
        let caches = secrets_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(key) = caches.get(dir).and_then(|c| c.master_key) {
            return Ok(key);
        }
    }

    if let Some(encoded) = keyring_get() {
        if let Ok(bytes) = B64.decode(encoded.trim()) {
            if bytes.len() == 32 {
                let mut key = [0u8; 32];
                key.copy_from_slice(&bytes);
                if should_write_master_key_fallback(cfg!(windows), true) {
                    let fallback_path = master_key_fallback_path_in(dir);
                    let already_synced = matches!(
                        read_master_key_file_with_meta(&fallback_path),
                        Some((existing, false)) if existing == key
                    );
                    if !already_synced {
                        write_protected_master_key_fallback_in(dir, encoded.trim());
                    }
                }
                let mut caches = secrets_cache().lock().unwrap_or_else(|e| e.into_inner());
                caches.entry(dir.to_path_buf()).or_default().master_key = Some(key);
                return Ok(key);
            }
        }
    }

    if let Some(key) = read_protected_master_key_fallback_in(dir) {
        let encoded = B64.encode(key);
        let _ = keyring_set(&encoded);
        let mut caches = secrets_cache().lock().unwrap_or_else(|e| e.into_inner());
        caches.entry(dir.to_path_buf()).or_default().master_key = Some(key);
        return Ok(key);
    }

    if has_existing_encrypted_data_in(dir) {
        return Err("OS キーチェーンまたはマスターキーが利用できないため、既存の暗号化データを復号できません。キーチェーンのロックを解除してから再試行してください。".to_string());
    }

    let mut key = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut key);
    let encoded = B64.encode(key);
    let stored_in_keyring = keyring_set(&encoded);
    if should_write_master_key_fallback(cfg!(windows), stored_in_keyring) {
        write_protected_master_key_fallback_in(dir, &encoded);
    }
    let mut caches = secrets_cache().lock().unwrap_or_else(|e| e.into_inner());
    caches.entry(dir.to_path_buf()).or_default().master_key = Some(key);
    Ok(key)
}

fn store_master_key_in_keyring(encoded: &str) -> bool {
    Entry::new(SERVICE_NAME, KEYCHAIN_ACCOUNT)
        .and_then(|key_entry| key_entry.set_password(encoded))
        .is_ok()
}

fn get_or_create_secret_cipher_key_for_dir(dir: &Path) -> Result<[u8; 32], String> {
    get_or_create_secret_cipher_key_in(
        dir,
        || {
            Entry::new(SERVICE_NAME, KEYCHAIN_ACCOUNT)
                .ok()?
                .get_password()
                .ok()
        },
        store_master_key_in_keyring,
    )
}

fn encrypt_secret_value_with_key(key: &[u8; 32], plain: &str) -> Result<String, String> {
    let cipher =
        Aes256Gcm::new_from_slice(key).map_err(|e| format!("暗号化器の初期化に失敗: {e}"))?;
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

fn decrypt_secret_value_with_key_provider<F>(
    stored: &str,
    get_key: F,
) -> Result<String, String>
where
    F: FnOnce() -> Result<[u8; 32], String>,
{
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
    let key = get_key()?;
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

fn set_secret_in<G, S, E>(
    dir: &Path,
    key: &str,
    value: &str,
    master_get: G,
    master_set: S,
    entry_set: E,
) -> Result<(), String>
where
    G: FnOnce() -> Option<String>,
    S: FnOnce(&str) -> bool,
    E: FnOnce(&str),
{
    let cleaned = sanitize_secret_value(key, value);
    if cleaned.is_empty() {
        // Never wipe an existing secret when an empty string is submitted by a "Save" button.
        // Deletion is handled explicitly via delete_secret(key).
        return Ok(());
    }
    let master_key = get_or_create_secret_cipher_key_in(dir, master_get, master_set)?;
    let encrypted = encrypt_secret_value_with_key(&master_key, &cleaned)?;

    {
        let _guard = vault_lock().lock().unwrap_or_else(|e| e.into_inner());
        let (mut vault, _) = read_vault_map_cached_in(dir);
        vault.insert(key.to_string(), encrypted.clone());
        write_vault_map_in(dir, &vault)?;
        let mut caches = secrets_cache().lock().unwrap_or_else(|e| e.into_inner());
        let entry = caches.entry(dir.to_path_buf()).or_default();
        entry.vault_map = Some(vault);
        entry.decrypted.insert(key.to_string(), Some(cleaned));
        entry.generation = entry.generation.wrapping_add(1);
    }

    entry_set(&encrypted);
    Ok(())
}

pub fn set_secret(key: &str, value: &str) -> Result<(), String> {
    let dir = raw_vault_dir();
    set_secret_in(
        &dir,
        key,
        value,
        || {
            Entry::new(SERVICE_NAME, KEYCHAIN_ACCOUNT)
                .ok()?
                .get_password()
                .ok()
        },
        store_master_key_in_keyring,
        |encrypted| {
            if let Ok(entry) = Entry::new(SERVICE_NAME, key) {
                let _ = entry.set_password(encrypted);
            }
        },
    )
}

fn get_secret_in<K, E>(
    dir: &Path,
    key: &str,
    get_master_key: K,
    keyring_get: E,
) -> Result<Option<String>, String>
where
    K: FnOnce() -> Result<[u8; 32], String>,
    E: FnOnce() -> Option<String>,
{
    ensure_vault_dir_in(dir);
    let cached = {
        let caches = secrets_cache().lock().unwrap_or_else(|e| e.into_inner());
        caches.get(dir).and_then(|c| c.decrypted.get(key).cloned())
    };
    if let Some(hit) = cached {
        return Ok(hit);
    }

    // Check secrets_vault.json first so newly updated keys always take precedence
    // even if the OS keyring failed to overwrite a stale entry.
    let (stored_opt, store_gen) = {
        let _guard = vault_lock().lock().unwrap_or_else(|e| e.into_inner());
        let (vault, gen) = read_vault_map_cached_in(dir);
        (vault.get(key).cloned(), gen)
    };

    let mut resolved = None;
    let mut master_key_fn = Some(get_master_key);
    let mut cached_key: Option<[u8; 32]> = None;
    let mut fetch_key = || -> Result<[u8; 32], String> {
        if let Some(k) = cached_key {
            return Ok(k);
        }
        let f = master_key_fn
            .take()
            .ok_or_else(|| "マスターキーの取得に失敗しました".to_string())?;
        let k = f()?;
        cached_key = Some(k);
        Ok(k)
    };

    if let Some(stored) = stored_opt {
        if let Ok(dec) = decrypt_secret_value_with_key_provider(&stored, &mut fetch_key) {
            let cleaned = sanitize_secret_value(key, &dec);
            if !cleaned.is_empty() {
                resolved = Some(cleaned);
            }
        }
    }

    if resolved.is_none() {
        if let Some(pw) = keyring_get() {
            if let Ok(dec) = decrypt_secret_value_with_key_provider(&pw, &mut fetch_key) {
                let cleaned = sanitize_secret_value(key, &dec);
                if !cleaned.is_empty() {
                    resolved = Some(cleaned);
                }
            }
        }
    }

    let mut caches = secrets_cache().lock().unwrap_or_else(|e| e.into_inner());
    let entry = caches.entry(dir.to_path_buf()).or_default();
    if entry.generation == store_gen {
        entry.decrypted.insert(key.to_string(), resolved.clone());
    }
    Ok(resolved)
}

pub fn get_secret(key: &str) -> Result<Option<String>, String> {
    let dir = raw_vault_dir();
    get_secret_in(
        &dir,
        key,
        || get_or_create_secret_cipher_key_for_dir(&dir),
        || Entry::new(SERVICE_NAME, key).ok()?.get_password().ok(),
    )
}

pub fn has_secret(key: &str) -> bool {
    matches!(get_secret(key), Ok(Some(v)) if !v.trim().is_empty())
}

fn delete_secret_in<D>(dir: &Path, key: &str, entry_delete: D) -> Result<(), String>
where
    D: FnOnce(),
{
    let write_res = {
        let _guard = vault_lock().lock().unwrap_or_else(|e| e.into_inner());
        let (mut vault, _) = read_vault_map_cached_in(dir);
        vault.remove(key);
        let write_res = write_vault_map_in(dir, &vault);
        let mut caches = secrets_cache().lock().unwrap_or_else(|e| e.into_inner());
        let entry = caches.entry(dir.to_path_buf()).or_default();
        if write_res.is_ok() {
            entry.vault_map = Some(vault);
            entry.decrypted.insert(key.to_string(), None);
        } else {
            entry.vault_map = None;
            entry.decrypted.remove(key);
        }
        entry.generation = entry.generation.wrapping_add(1);
        write_res
    };

    write_res?;
    entry_delete();
    Ok(())
}

#[allow(dead_code)]
pub fn delete_secret(key: &str) -> Result<(), String> {
    let dir = raw_vault_dir();
    delete_secret_in(&dir, key, || {
        if let Ok(entry) = Entry::new(SERVICE_NAME, key) {
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(_) => {}
            }
        }
    })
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
    fn secrets_cache_hits_and_invalidates_on_set_and_delete_per_dir() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir_a = std::env::temp_dir().join(format!("notelet_secrets_a_{}", uuid::Uuid::new_v4()));
        let dir_b = std::env::temp_dir().join(format!("notelet_secrets_b_{}", uuid::Uuid::new_v4()));

        let keyring_calls = AtomicUsize::new(0);
        let master_calls = AtomicUsize::new(0);

        // First read of missing key queries keyring once and caches None.
        let r1 = get_secret_in(
            &dir_a,
            "openai_api_key",
            || {
                master_calls.fetch_add(1, Ordering::SeqCst);
                Ok([7u8; 32])
            },
            || {
                keyring_calls.fetch_add(1, Ordering::SeqCst);
                None
            },
        )
        .unwrap();
        assert_eq!(r1, None);
        assert_eq!(keyring_calls.load(Ordering::SeqCst), 1);

        // Second read hits cache without touching keyring again.
        let r2 = get_secret_in(
            &dir_a,
            "openai_api_key",
            || {
                master_calls.fetch_add(1, Ordering::SeqCst);
                Ok([7u8; 32])
            },
            || {
                keyring_calls.fetch_add(1, Ordering::SeqCst);
                Some("stale_keyring_value".to_string())
            },
        )
        .unwrap();
        assert_eq!(r2, None);
        assert_eq!(keyring_calls.load(Ordering::SeqCst), 1);

        // set_secret updates disk and cache atomically using an isolated test master key.
        set_secret_in(
            &dir_a,
            "openai_api_key",
            "Bearer sk-cached-123",
            || Some(B64.encode([7u8; 32])),
            |_| true,
            |_| {},
        )
        .unwrap();
        let r3 = get_secret_in(
            &dir_a,
            "openai_api_key",
            || {
                master_calls.fetch_add(1, Ordering::SeqCst);
                Ok([9u8; 32])
            },
            || {
                keyring_calls.fetch_add(1, Ordering::SeqCst);
                None
            },
        )
        .unwrap();
        assert_eq!(r3.as_deref(), Some("sk-cached-123"));
        assert_eq!(master_calls.load(Ordering::SeqCst), 0);
        assert_eq!(keyring_calls.load(Ordering::SeqCst), 1);

        // Different temp dir is completely isolated from dir_a's cache.
        let rb = get_secret_in(
            &dir_b,
            "openai_api_key",
            || Ok([9u8; 32]),
            || None,
        )
        .unwrap();
        assert_eq!(rb, None);

        // delete_secret updates cache immediately to None.
        delete_secret_in(&dir_a, "openai_api_key", || {}).unwrap();
        let r4 = get_secret_in(
            &dir_a,
            "openai_api_key",
            || Ok([9u8; 32]),
            || {
                keyring_calls.fetch_add(1, Ordering::SeqCst);
                None
            },
        )
        .unwrap();
        assert_eq!(r4, None);
        assert_eq!(keyring_calls.load(Ordering::SeqCst), 1);

        let _ = fs::remove_dir_all(&dir_a);
        let _ = fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn master_key_fallback_is_cached_and_not_rewritten_repeatedly() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = std::env::temp_dir().join(format!("notelet_mkey_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let key = [11u8; 32];
        let key_path = master_key_fallback_path_in(&dir);
        fs::write(&key_path, B64.encode(key)).unwrap();

        let (parsed, needs_upgrade) = read_master_key_file_with_meta(&key_path).unwrap();
        assert_eq!(parsed, key);
        assert_eq!(needs_upgrade, cfg!(windows));

        let keyring_gets = AtomicUsize::new(0);
        let k1 = get_or_create_secret_cipher_key_in(
            &dir,
            || {
                keyring_gets.fetch_add(1, Ordering::SeqCst);
                None
            },
            |_| false,
        )
        .unwrap();
        let mtime_after_first = fs::metadata(&key_path).unwrap().modified().unwrap();
        let k2 = get_or_create_secret_cipher_key_in(
            &dir,
            || {
                keyring_gets.fetch_add(1, Ordering::SeqCst);
                None
            },
            |_| false,
        )
        .unwrap();
        let mtime_after_second = fs::metadata(&key_path).unwrap().modified().unwrap();
        assert_eq!(k1, key);
        assert_eq!(k2, key);
        assert_eq!(keyring_gets.load(Ordering::SeqCst), 1);
        assert_eq!(mtime_after_first, mtime_after_second);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_secret_in_aborts_keyring_delete_when_vault_write_fails() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let parent = std::env::temp_dir().join(format!("notelet_del_fail_{}", uuid::Uuid::new_v4()));
        let file_as_dir = parent.join("not_a_dir");
        fs::create_dir_all(&parent).unwrap();
        fs::write(&file_as_dir, b"blocker").unwrap();

        let deleted = AtomicBool::new(false);
        let res = delete_secret_in(&file_as_dir, "openai_api_key", || {
            deleted.store(true, Ordering::SeqCst);
        });
        assert!(res.is_err());
        assert!(!deleted.load(Ordering::SeqCst));

        let _ = fs::remove_dir_all(&parent);
    }

    #[test]
    fn non_windows_skips_plaintext_master_key_fallback_when_keyring_succeeds() {
        assert!(should_write_master_key_fallback(true, true));
        assert!(should_write_master_key_fallback(true, false));
        assert!(!should_write_master_key_fallback(false, true));
        assert!(should_write_master_key_fallback(false, false));

        #[cfg(not(windows))]
        {
            let dir_ok =
                std::env::temp_dir().join(format!("notelet_mkey_ok_{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&dir_ok).unwrap();
            let k_read = get_or_create_secret_cipher_key_in(
                &dir_ok,
                || Some(B64.encode([21u8; 32])),
                |_| true,
            )
            .unwrap();
            assert_eq!(k_read, [21u8; 32]);
            assert!(!master_key_fallback_path_in(&dir_ok).exists());
            let _ = fs::remove_dir_all(&dir_ok);

            let dir_new_ok =
                std::env::temp_dir().join(format!("notelet_mkey_new_ok_{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&dir_new_ok).unwrap();
            let _ = get_or_create_secret_cipher_key_in(&dir_new_ok, || None, |_| true).unwrap();
            assert!(!master_key_fallback_path_in(&dir_new_ok).exists());
            let _ = fs::remove_dir_all(&dir_new_ok);

            let dir_new_fail = std::env::temp_dir()
                .join(format!("notelet_mkey_new_fail_{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&dir_new_fail).unwrap();
            let _ = get_or_create_secret_cipher_key_in(&dir_new_fail, || None, |_| false).unwrap();
            assert!(master_key_fallback_path_in(&dir_new_fail).exists());
            let _ = fs::remove_dir_all(&dir_new_fail);
        }
    }
}
