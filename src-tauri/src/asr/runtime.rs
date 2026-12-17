use super::*;

fn find_file_recursive(dir: &Path, target_name: &str) -> Option<PathBuf> {
    if !dir.exists() {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(found) = find_file_recursive(&p, target_name) {
                return Some(found);
            }
        } else if p.file_name().and_then(|n| n.to_str()) == Some(target_name) {
            return Some(p);
        }
    }
    None
}

const WHISPER_CLI_BINARY_CANDIDATES: &[&str] = if cfg!(windows) {
    &[
        "whisper-cli.exe",
        "whisper-cpp-win32-x64-cpu.exe",
        "whisper-cpp-win32-x64-cuda.exe",
    ]
} else if cfg!(target_os = "macos") {
    if cfg!(target_arch = "aarch64") {
        &[
            "whisper-cpp-darwin-arm64",
            "whisper-cli",
            "whisper-cpp-darwin-x64",
        ]
    } else {
        &[
            "whisper-cpp-darwin-x64",
            "whisper-cli",
            "whisper-cpp-darwin-arm64",
        ]
    }
} else {
    &[
        "whisper-cli",
        "whisper-cpp-linux-x64-cpu",
        "whisper-cpp-linux-x64-cuda",
    ]
};

fn is_whisper_cli_file_name(name: &str) -> bool {
    WHISPER_CLI_BINARY_CANDIDATES.contains(&name)
        || ((name.starts_with("whisper-cli") || name.starts_with("whisper-cpp"))
            && !name.starts_with("whisper-server"))
}

fn find_cli_in_dir(dir: &Path) -> Option<PathBuf> {
    if !dir.exists() {
        return None;
    }
    for name in WHISPER_CLI_BINARY_CANDIDATES {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if let Some(found) = find_cli_in_dir(&p) {
                    return Some(found);
                }
            } else if let Some(fname) = p.file_name().and_then(|n| n.to_str()) {
                if is_whisper_cli_file_name(fname) {
                    return Some(p);
                }
            }
        }
    }
    None
}

pub fn resolve_whisper_cli(custom_path: &str) -> Option<PathBuf> {
    if !custom_path.trim().is_empty() {
        let p = PathBuf::from(custom_path.trim());
        if p.is_dir() {
            if let Some(found) = find_cli_in_dir(&p) {
                return Some(found);
            }
        }
        if p.is_file() {
            let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !fname.starts_with("whisper-server") {
                return Some(p);
            }
            // whisper-server が指定された場合は、同じディレクトリの CLI を探す。
            if let Some(parent) = p.parent() {
                if let Some(found) = find_cli_in_dir(parent) {
                    return Some(found);
                }
            }
        }
    }
    let local_bin_dir = storage::app_data_dir().join("bin");
    if let Some(found) = find_cli_in_dir(&local_bin_dir) {
        return Some(found);
    }
    // PATH 検索
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for bin_name in WHISPER_CLI_BINARY_CANDIDATES {
                let cand = dir.join(bin_name);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

pub fn resolve_parakeet_cli(custom_path: &str) -> Option<PathBuf> {
    if !custom_path.trim().is_empty() {
        let p = PathBuf::from(custom_path.trim());
        if p.exists() {
            return Some(p);
        }
    }
    let bin_name = if cfg!(windows) {
        "sherpa-onnx-offline.exe"
    } else {
        "sherpa-onnx-offline"
    };
    let local_bin_dir = storage::app_data_dir().join("bin");
    if let Some(found) = find_file_recursive(&local_bin_dir, bin_name) {
        return Some(found);
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(bin_name);
            if cand.exists() {
                return Some(cand);
            }
        }
    }
    None
}

pub(super) fn parse_sha256_digest(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches("W/").trim_matches('"').trim();
    let hex = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .unwrap_or(trimmed);
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

/// 固定バージョンの実行バイナリの既知 SHA-256。
pub(super) fn pinned_runtime_sha256(asset_name: &str) -> Option<&'static str> {
    Some(match asset_name {
        "whisper-server-darwin-arm64.zip" => {
            "d248c01c8824271487fb3dea5aab1aa20ba4a47e04d99b5e0fa13e9efb25d313"
        }
        "whisper-server-darwin-x64.zip" => {
            "3a952899bf01d959f7459e1240bd900f7e2855a4fa0ce875e05885f2952a7b61"
        }
        "whisper-server-win32-x64-cpu.zip" => {
            "7fca73533d5ac5d30f8f6aa0967672321861887c8ea1000cb13196a7d5135fd3"
        }
        "whisper-server-win32-x64-cuda.zip" => {
            "5d0ce15234aed4e30c075010c13dd23771fb5c714c48047e287306ab340eea9a"
        }
        "whisper-server-win32-x64-vulkan.zip" => {
            "24790f91e3ffb161f4c2c9d1f3f6e9d138a23898808d13741b6cdd8921258029"
        }
        "whisper-server-linux-x64-cpu.zip" => {
            "d184b6037f33d15f639cf3363c583148a6b2cb8d0ae7b73aafb8e71950f9fbe7"
        }
        "whisper-server-linux-x64-cuda.zip" => {
            "702478df828069aca6e687b869b2f68d20105143328046cdb070551637b0b198"
        }
        "whisper-server-linux-x64-vulkan.zip" => {
            "aa14ad4196ceedbc958366ea5957b1f0497c9999eeef78a4159baa04236af497"
        }
        "ffmpeg-6.1-win-64.zip" => {
            "b0fb4bcef9d4b5f7a77d2e4854f80d4ce3e43809bc29fd1f97caa1b467f96993"
        }
        "ffmpeg-6.1-macos-64.zip" => {
            "ffcd56ce5ef50c4d36d675b0ee80674f5a0869f94746460ff5d058a33cbd3128"
        }
        "ffmpeg-6.1-linux-64.zip" => {
            "8bb4a27f5fd02f3dd9a5e75c9eddf6ace1d50a08929ee0d20bbf17eb467fb711"
        }
        _ => return None,
    })
}

/// Hugging Face の非 LFS ファイルは SHA-1 の ETag しか返さないため、既知ファイルは SHA-256 を固定する。
pub(super) fn pinned_model_sha256(url: &str) -> Option<&'static str> {
    match url.trim() {
        "https://huggingface.co/csukuangfj2/sherpa-onnx-qwen3-asr-0.6B-int8-2026-03-25/resolve/main/tokenizer/merges.txt" => {
            Some("8831e4f1a044471340f7c0a83d7bd71306a5b867e95fd870f74d0c5308a904d5")
        }
        "https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main/tokens.txt" => {
            Some("f449eb28dc567533d7fa59be34e2abca8784f771850c78a47fb731a31429a1dc")
        }
        "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt_ctc-0.6b-ja-35000-int8/resolve/main/tokens.txt" => {
            Some("732f64c53909f2620c713f4106b487d92e6f54a6915b3cd3d1dbd32f9f4f392a")
        }
        _ => None,
    }
}

/// Hugging Face の LFS は X-Linked-ETag に SHA-256 を返す。取得できなければ失敗させる。
async fn fetch_remote_sha256(url: &str) -> Result<String, String> {
    if let Some(pinned) = pinned_model_sha256(url) {
        return Ok(pinned.to_string());
    }
    let client = reqwest::Client::builder()
        .user_agent("Notelet-Desktop/0.1")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| format!("HTTPクライアント初期化失敗: {e}"))?;
    let resp = client
        .head(url)
        .send()
        .await
        .map_err(|e| format!("検証情報の取得に失敗しました: {e}"))?;
    if !resp.status().is_success() && !resp.status().is_redirection() {
        return Err(format!("検証情報の取得に失敗しました (HTTP {})", resp.status()));
    }
    resp.headers()
        .get("x-linked-etag")
        .or_else(|| resp.headers().get("etag"))
        .and_then(|v| v.to_str().ok())
        .and_then(parse_sha256_digest)
        .ok_or_else(|| {
            "ダウンロード元から SHA-256 検証情報を取得できませんでした。安全のため中止します。"
                .to_string()
        })
}

async fn download_single_file(
    app: &tauri::AppHandle,
    model_id: &str,
    url: &str,
    dest: &Path,
    base_pct: f64,
    span_pct: f64,
    fallback_bytes: u64,
) -> Result<(), String> {
    let expected = fetch_remote_sha256(url).await?;
    download_single_file_verified(
        Some(app),
        model_id,
        url,
        dest,
        base_pct,
        span_pct,
        fallback_bytes,
        Some(&expected),
        1,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn download_single_file_verified(
    app: Option<&tauri::AppHandle>,
    model_id: &str,
    url: &str,
    dest: &Path,
    base_pct: f64,
    span_pct: f64,
    fallback_bytes: u64,
    expected_sha256: Option<&str>,
    min_bytes: u64,
) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use std::io::Write;

    const MAX_DOWNLOAD_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB
    let tmp = dest.with_extension("part");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(600))
        .user_agent("Notelet-Desktop/0.1")
        .build()
        .map_err(|e| format!("HTTPクライアント初期化失敗: {e}"))?;
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("ダウンロード接続に失敗しました: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("ダウンロードエラー: HTTP {} ({url})", resp.status()));
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_DOWNLOAD_BYTES {
            return Err("ダウンロードサイズが上限を超えています。".to_string());
        }
    }

    let total = resp.content_length().unwrap_or(fallback_bytes.max(1));
    let mut downloaded: u64 = 0;
    let mut hasher = Sha256::new();
    let mut file = fs::File::create(&tmp).map_err(|e| format!("一時ファイル作成失敗: {e}"))?;

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("受信中にエラーが発生しました: {e}")
        })?
    {
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > MAX_DOWNLOAD_BYTES {
            drop(file);
            let _ = fs::remove_file(&tmp);
            return Err("ダウンロードサイズが上限を超えています。".to_string());
        }
        hasher.update(&chunk);
        file.write_all(&chunk).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("ファイル書き込み失敗: {e}")
        })?;
        if let Some(app_handle) = app {
            let ratio = (downloaded as f64 / total.max(1) as f64).min(1.0);
            let pct = (base_pct + ratio * span_pct).min(100.0) as u8;
            let _ = app_handle.emit(
                "asr-download-progress",
                serde_json::json!({ "model_id": model_id, "progress": pct }),
            );
        }
    }
    drop(file);

    if downloaded < min_bytes {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "ダウンロードファイルが不完全です ({downloaded} bytes < {min_bytes} bytes)"
        ));
    }

    if let Some(expected) = expected_sha256.filter(|s| !s.trim().is_empty()) {
        let actual = format!("{:x}", hasher.finalize());
        if !actual.eq_ignore_ascii_case(expected.trim()) {
            let _ = fs::remove_file(&tmp);
            return Err(format!(
                "SHA-256 整合性検証に失敗しました (expected={}, actual={actual})",
                expected.trim()
            ));
        }
    }

    fs::rename(&tmp, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("モデルファイルの配置に失敗: {e}")
    })?;
    Ok(())
}

pub(super) fn extract_zip_safely(zip_path: &Path, dest_dir: &Path, max_total_bytes: u64) -> Result<(), String> {
    let file = fs::File::open(zip_path)
        .map_err(|e| format!("ZIP アーカイブを開けませんでした: {e}"))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("ZIP アーカイブの解析に失敗しました: {e}"))?;

    let mut total_uncompressed: u64 = 0;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("ZIP エントリの読み込みに失敗しました: {e}"))?;
        let rel_path = entry
            .enclosed_name()
            .ok_or_else(|| format!("不正なアーカイブパスを検出しました (Zip Slip): {}", entry.name()))?;
        let out_path = dest_dir.join(rel_path);

        if entry.is_dir() {
            fs::create_dir_all(&out_path)
                .map_err(|e| format!("展開先ディレクトリ作成に失敗しました: {e}"))?;
            continue;
        }

        total_uncompressed = total_uncompressed
            .checked_add(entry.size())
            .ok_or_else(|| "ZIP 展開サイズが上限を超えています。".to_string())?;
        if total_uncompressed > max_total_bytes {
            return Err("ZIP 展開サイズが安全上限を超えています。".to_string());
        }
        // ヘッダーの size は偽装できるため、実書き込みバイト数で上限を強制する。
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("展開先親ディレクトリ作成に失敗しました: {e}"))?;
        }
        let mut out_file = fs::File::create(&out_path)
            .map_err(|e| format!("展開ファイル作成に失敗しました: {e}"))?;
        let remaining = max_total_bytes.saturating_sub(total_uncompressed);
        let mut limited = std::io::Read::take(&mut entry, remaining.saturating_add(1));
        let copied = std::io::copy(&mut limited, &mut out_file)
            .map_err(|e| format!("ZIP エントリの展開に失敗しました: {e}"))?;
        if copied > remaining {
            drop(out_file);
            let _ = fs::remove_file(&out_path);
            return Err("ZIP 展開サイズが安全上限を超えています。".to_string());
        }
        total_uncompressed += copied;

        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(mode & 0o777));
        }
    }
    Ok(())
}

fn validate_tar_entries(archive_path: &Path) -> Result<(), String> {
    let mut cmd = Command::new("tar");
    configure_bg_command(&mut cmd);
    let output = cmd
        .arg("-tvjf")
        .arg(archive_path)
        .output()
        .map_err(|e| format!("tar アーカイブ検証に失敗しました: {e}"))?;
    if !output.status.success() {
        return Err("tar.bz2 アーカイブの検証に失敗しました。".to_string());
    }
    let listing = String::from_utf8_lossy(&output.stdout);
    let mut total_bytes: u64 = 0;
    for line in listing.lines() {
        let p = line.trim();
        if p.is_empty() {
            continue;
        }
        // シンボリックリンク・ハードリンク・デバイス等は展開させない。
        match p.chars().next() {
            Some('-') | Some('d') => {}
            _ => {
                return Err(format!(
                    "アーカイブ内に許可されないエントリ種別 (リンク等) を検出しました: {p}"
                ))
            }
        }
        if p.contains(" -> ") {
            return Err(format!("アーカイブ内にシンボリックリンクを検出しました: {p}"));
        }
        let fields: Vec<&str> = p.split_whitespace().collect();
        // パスは末尾。空白入りパスは完全には扱えないが、危険な指定は拒否できる。
        let name = fields.last().copied().unwrap_or("");
        if name.starts_with('/')
            || name.starts_with('\\')
            || name.split(['/', '\\']).any(|seg| seg == "..")
        {
            return Err(format!("不正なアーカイブパスを検出しました: {name}"));
        }
        // サイズ列（3番目）を合算し、展開後の総量を制限する。
        if let Some(size) = fields.get(2).and_then(|s| s.parse::<u64>().ok()) {
            total_bytes = total_bytes.saturating_add(size);
            if total_bytes > 2 * 1024 * 1024 * 1024 {
                return Err("アーカイブの展開サイズが上限を超えています。".to_string());
            }
        }
    }
    Ok(())
}

pub async fn download_whisper_model(
    app: &tauri::AppHandle,
    model_id: &str,
    settings: &AppSettings,
) -> Result<String, String> {
    let models = list_models(settings);
    let model = models
        .into_iter()
        .find(|m| m.id == model_id)
        .ok_or_else(|| "指定されたモデルが見つかりません".to_string())?;

    if !model.is_local {
        return Err("クラウドモデルはダウンロード不要です。APIキーを設定して利用してください。".to_string());
    }

    if model.provider == AsrProviderKind::LocalWhisper {
        let dest = storage::models_dir().join(&model.filename);
        download_single_file(
            app,
            model_id,
            &model.download_url,
            &dest,
            0.0,
            100.0,
            model.size_mb as u64 * 1024 * 1024,
        )
        .await?;
        return Ok(dest.to_string_lossy().to_string());
    }

    if model.provider == AsrProviderKind::LocalQwen {
        let dir = storage::models_dir().join(&model.filename);
        let tok_dir = dir.join("tokenizer");
        fs::create_dir_all(&tok_dir).map_err(|e| format!("モデルディレクトリ作成失敗: {e}"))?;
        let base_url = model.download_url.trim_end_matches('/');
        let qwen_files = [
            ("tokenizer/vocab.json", tok_dir.join("vocab.json"), 0.0, 2.0, 2 * 1024 * 1024),
            ("tokenizer/merges.txt", tok_dir.join("merges.txt"), 2.0, 2.0, 2 * 1024 * 1024),
            ("tokenizer/tokenizer_config.json", tok_dir.join("tokenizer_config.json"), 4.0, 1.0, 64 * 1024),
            ("conv_frontend.onnx", dir.join("conv_frontend.onnx"), 5.0, 10.0, 100 * 1024 * 1024),
            ("encoder.int8.onnx", dir.join("encoder.int8.onnx"), 15.0, 45.0, (model.size_mb as u64 * 1024 * 1024) / 2),
            ("decoder.int8.onnx", dir.join("decoder.int8.onnx"), 60.0, 40.0, (model.size_mb as u64 * 1024 * 1024) / 2),
        ];
        for (remote, local, b, s, est) in qwen_files {
            download_single_file(app, model_id, &format!("{base_url}/{remote}"), &local, b, s, est).await?;
        }
        return Ok(dir.to_string_lossy().to_string());
    }

    // Parakeet ONNX モデルを直接ダウンロード
    let dir = storage::models_dir().join(&model.filename);
    fs::create_dir_all(&dir).map_err(|e| format!("モデルディレクトリ作成失敗: {e}"))?;
    let base_url = model.download_url.trim_end_matches('/');

    if model.id == "parakeet-tdt-ctc-0.6b-ja" || model.id == "sense-voice-int8-ja" {
        download_single_file(
            app,
            model_id,
            &format!("{base_url}/tokens.txt"),
            &dir.join("tokens.txt"),
            0.0,
            5.0,
            1024 * 512,
        )
        .await?;
        download_single_file(
            app,
            model_id,
            &format!("{base_url}/model.int8.onnx"),
            &dir.join("model.int8.onnx"),
            5.0,
            95.0,
            model.size_mb as u64 * 1024 * 1024,
        )
        .await?;
    } else {
        let files = [
            ("tokens.txt", 0.0, 4.0, 512 * 1024),
            ("decoder.int8.onnx", 4.0, 12.0, 20 * 1024 * 1024),
            ("joiner.int8.onnx", 16.0, 10.0, 15 * 1024 * 1024),
            ("encoder.int8.onnx", 26.0, 74.0, 600 * 1024 * 1024),
        ];
        for (fname, b, s, est) in files {
            download_single_file(
                app,
                model_id,
                &format!("{base_url}/{fname}"),
                &dir.join(fname),
                b,
                s,
                est,
            )
            .await?;
        }
    }

    Ok(dir.to_string_lossy().to_string())
}

pub fn whisper_runtime_dest_dir() -> PathBuf {
    storage::app_data_dir().join("bin").join("whisper")
}

/// 展開済みの whisper ランタイムから実行ファイルを解決する。
/// install_runtime_binary とテストで同じ配置・同じ解決処理を使う。
pub fn resolve_installed_whisper_runtime(dest_dir: &Path) -> Result<PathBuf, String> {
    crate::whisper_server::find_server_in_dir(dest_dir)
        .or_else(|| find_cli_in_dir(dest_dir))
        .or_else(|| crate::whisper_server::resolve_whisper_server(""))
        .or_else(|| resolve_whisper_cli(""))
        .ok_or_else(|| {
            "展開後に whisper-server / whisper-cli 実行ファイルが見つかりませんでした。".to_string()
        })
}

pub async fn install_runtime_binary(
    app: &tauri::AppHandle,
    kind: &str,
) -> Result<String, String> {
    let bin_root = storage::app_data_dir().join("bin");
    fs::create_dir_all(&bin_root).map_err(|e| format!("binディレクトリ作成失敗: {e}"))?;
    let client = reqwest::Client::builder()
        .user_agent("Notelet-Desktop/0.1")
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| format!("HTTPクライアント初期化失敗: {e}"))?;

    match kind {
        "whisper" => {
            crate::whisper_server::stop_server_async().await;
            let dest_dir = whisper_runtime_dest_dir();
            if dest_dir.exists() {
                let _ = fs::remove_dir_all(&dest_dir);
            }
            fs::create_dir_all(&dest_dir).map_err(|e| format!("展開先作成失敗: {e}"))?;
            let gpu = detect_gpu_capabilities();

            let asset_name = if cfg!(target_os = "macos") {
                if cfg!(target_arch = "aarch64") {
                    "whisper-server-darwin-arm64.zip"
                } else {
                    "whisper-server-darwin-x64.zip"
                }
            } else if cfg!(windows) {
                if gpu.has_cuda {
                    "whisper-server-win32-x64-cuda.zip"
                } else if Path::new(r"C:\Windows\System32\vulkan-1.dll").exists() {
                    "whisper-server-win32-x64-vulkan.zip"
                } else {
                    "whisper-server-win32-x64-cpu.zip"
                }
            } else if gpu.has_cuda {
                "whisper-server-linux-x64-cuda.zip"
            } else if Path::new("/usr/lib/libvulkan.so.1").exists()
                || Path::new("/usr/lib/x86_64-linux-gnu/libvulkan.so.1").exists()
            {
                "whisper-server-linux-x64-vulkan.zip"
            } else {
                "whisper-server-linux-x64-cpu.zip"
            };

            let asset_url = format!(
                "https://github.com/OpenWhispr/whisper.cpp/releases/download/0.0.11/{asset_name}"
            );
            let expected_sha256 = pinned_runtime_sha256(asset_name).ok_or_else(|| {
                "whisper 実行バイナリの検証情報が見つかりません。安全のため中止します。"
                    .to_string()
            })?;
            let zip_path = bin_root.join(asset_name);
            download_single_file_verified(
                Some(app),
                "runtime:whisper",
                &asset_url,
                &zip_path,
                0.0,
                90.0,
                20 * 1024 * 1024,
                Some(expected_sha256),
                1024,
            )
            .await?;

            let extract_res = extract_zip_safely(&zip_path, &dest_dir, 512 * 1024 * 1024);
            let _ = fs::remove_file(&zip_path);
            extract_res?;

            let _ = app.emit(
                "asr-download-progress",
                serde_json::json!({ "model_id": "runtime:whisper", "progress": 100 }),
            );
            let exe = resolve_installed_whisper_runtime(&dest_dir)?;
            Ok(exe.to_string_lossy().to_string())
        }
        "parakeet" => {
            let dest_dir = bin_root.join("parakeet");
            fs::create_dir_all(&dest_dir).map_err(|e| format!("展開先作成失敗: {e}"))?;
            let resp = client
                .get("https://api.github.com/repos/k2-fsa/sherpa-onnx/releases/latest")
                .send()
                .await
                .map_err(|e| format!("GitHub API 接続失敗: {e}"))?;
            let release: Value = resp.json().await.map_err(|e| format!("JSON解析失敗: {e}"))?;
            let target_suffix = if cfg!(windows) {
                "-win-x64-shared-MT-Release-no-tts.tar.bz2"
            } else if cfg!(target_os = "macos") {
                "-osx-universal2-shared-no-tts.tar.bz2"
            } else {
                return Err("このOS向けの sherpa-onnx 自動インストールは未対応です。".to_string());
            };
            let (asset_url, asset_sha256) = release["assets"]
                .as_array()
                .and_then(|arr| {
                    arr.iter().find_map(|a| {
                        let name = a["name"].as_str()?;
                        if !name.ends_with(target_suffix) {
                            return None;
                        }
                        let url = a["browser_download_url"].as_str()?.to_string();
                        let digest = a["digest"].as_str().and_then(parse_sha256_digest)?;
                        Some((url, digest))
                    })
                })
                .ok_or_else(|| {
                    "sherpa-onnx の配布アーカイブまたは SHA-256 検証情報が見つかりませんでした。"
                        .to_string()
                })?;

            let archive_path = bin_root.join("sherpa-onnx.tar.bz2");
            download_single_file_verified(
                Some(app),
                "runtime:parakeet",
                &asset_url,
                &archive_path,
                0.0,
                90.0,
                45 * 1024 * 1024,
                Some(&asset_sha256),
                1024,
            )
            .await?;

            if let Err(err) = validate_tar_entries(&archive_path) {
                let _ = fs::remove_file(&archive_path);
                return Err(err);
            }

            let mut cmd = Command::new("tar");
            configure_bg_command(&mut cmd);
            let status = cmd
                .arg("-xjf")
                .arg(&archive_path)
                .arg("-C")
                .arg(&dest_dir)
                .status()
                .map_err(|e| format!("tar.bz2 の展開に失敗しました: {e}"))?;
            let _ = fs::remove_file(&archive_path);
            if !status.success() {
                return Err("sherpa-onnx アーカイブの展開に失敗しました。".to_string());
            }
            let _ = app.emit(
                "asr-download-progress",
                serde_json::json!({ "model_id": "runtime:parakeet", "progress": 100 }),
            );
            let bin_name = if cfg!(windows) {
                "sherpa-onnx-offline.exe"
            } else {
                "sherpa-onnx-offline"
            };
            let exe = find_file_recursive(&dest_dir, bin_name)
                .ok_or_else(|| format!("展開後に {bin_name} が見つかりませんでした。"))?;
            Ok(exe.to_string_lossy().to_string())
        }
        other => Err(format!("未知のランタイム種別です: {other}")),
    }
}

async fn resolve_or_install_ffmpeg() -> Result<PathBuf, String> {
    let bin_name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let bin_dir = storage::app_data_dir().join("bin");
    let _ = fs::create_dir_all(&bin_dir);
    if let Some(found) = find_file_recursive(&bin_dir, bin_name) {
        return Ok(found);
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(bin_name);
            if cand.exists() {
                return Ok(cand);
            }
        }
    }

    // Auto-download portable ffmpeg binary into app_data_dir/bin
    let url = if cfg!(windows) {
        "https://github.com/ffbinaries/ffbinaries-prebuilt/releases/download/v6.1/ffmpeg-6.1-win-64.zip"
    } else if cfg!(target_os = "macos") {
        "https://github.com/ffbinaries/ffbinaries-prebuilt/releases/download/v6.1/ffmpeg-6.1-macos-64.zip"
    } else {
        "https://github.com/ffbinaries/ffbinaries-prebuilt/releases/download/v6.1/ffmpeg-6.1-linux-64.zip"
    };

    let zip_name = url.rsplit('/').next().unwrap_or("");
    let expected_sha256 = pinned_runtime_sha256(zip_name).ok_or_else(|| {
        "ffmpeg 実行バイナリの検証情報が見つかりません。安全のため中止します。".to_string()
    })?;
    let zip_path = bin_dir.join("ffmpeg.zip");
    download_single_file_verified(
        None,
        "runtime:ffmpeg",
        url,
        &zip_path,
        0.0,
        100.0,
        30 * 1024 * 1024,
        Some(expected_sha256),
        1024 * 100,
    )
    .await?;

    let ffmpeg_dest_dir = bin_dir.join("ffmpeg");
    let _ = fs::create_dir_all(&ffmpeg_dest_dir);

    let extract_res = extract_zip_safely(&zip_path, &ffmpeg_dest_dir, 256 * 1024 * 1024);
    let _ = fs::remove_file(&zip_path);
    extract_res?;

    find_file_recursive(&ffmpeg_dest_dir, bin_name)
        .ok_or_else(|| "展開後に ffmpeg が見つかりませんでした。".to_string())
}

pub(super) async fn ensure_local_wav(input_path: &Path) -> Result<(PathBuf, bool), String> {
    let ext = input_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    if ext == "wav" {
        return Ok((input_path.to_path_buf(), false));
    }
    let ffmpeg_bin = resolve_or_install_ffmpeg().await?;
    let converted = input_path.with_extension("converted_16k.wav");
    let mut cmd = Command::new(ffmpeg_bin);
    configure_bg_command(&mut cmd);
    let status = cmd
        .args([
            "-y",
            "-i",
            &input_path.to_string_lossy(),
            "-ar",
            "16000",
            "-ac",
            "1",
            "-c:a",
            "pcm_s16le",
            &converted.to_string_lossy(),
        ])
        .status();
    match status {
        Ok(st) if st.success() && converted.exists() => Ok((converted, true)),
        _ => Err(format!(
            "音声ファイル（.{ext}）の 16kHz WAV 変換に失敗しました。"
        )),
    }
}
