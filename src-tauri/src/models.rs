use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlanTier {
    #[default]
    Basic,
    Business,
    Enterprise,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioSourceMode {
    #[default]
    Mic,
    System,
    Both,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub kind: String, // "input" | "loopback"
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioCaptureCapabilities {
    pub supports_system_audio: bool,
    pub android_api_level: Option<u32>,
    pub unsupported_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingStatus {
    pub state: String, // "idle" | "recording" | "paused" | "error"
    pub elapsed_ms: u64,
    pub level_rms: f32,
    pub waveform: Vec<f32>,
    pub device_name: String,
    pub source_mode: AudioSourceMode,
    pub is_silent_warning: bool,
    pub error_message: Option<String>,
    pub recovery_hint: Option<String>,
    pub temp_wav_path: Option<String>,
    #[serde(default)]
    pub fallback_reason: Option<String>,
    #[serde(default)]
    pub fallback_detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AsrProviderKind {
    LocalWhisper,
    LocalParakeet,
    LocalQwen,
    #[serde(rename = "cloud_openai", alias = "cloud_open_ai")]
    CloudOpenAi,
    CloudDeepgram,
    CloudGroq,
    #[serde(rename = "cloud_stepfun", alias = "cloud_step_fun")]
    CloudStepFun,
    #[serde(rename = "cloud_google", alias = "cloud_google_stt")]
    CloudGoogleStt,
    #[serde(rename = "cloud_google_ai_studio")]
    CloudGoogleAiStudio,
    #[serde(rename = "cloud_soniox")]
    CloudSoniox,
    #[serde(rename = "notelet_server")]
    NoteletServer,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsrModelInfo {
    pub id: String,
    pub name: String,
    pub provider: AsrProviderKind,
    pub is_local: bool,
    pub languages: Vec<String>,
    pub environment: String,
    pub memory_mb: u32,
    pub license: String,
    pub size_mb: u32,
    pub download_url: String,
    pub filename: String,
    pub supports_realtime: bool,
    pub supports_diarization: bool,
    pub is_compatible: bool,
    pub compatibility_reason: Option<String>,
    pub installed: bool,
    pub data_handling: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranscriptSegment {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActionItem {
    pub id: String,
    pub text: String,
    pub assignee: String,
    pub done: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteRecordingInfo {
    pub device_id: String,
    pub device_name: String,
    #[serde(default)]
    pub note_id: String,
    pub heartbeat_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct SyncState {
    #[serde(default = "default_sync_status")]
    pub status: String, // "local" | "pending" | "synced" | "failed" | "conflict"
    #[serde(default)]
    pub last_synced_at: Option<String>,
    #[serde(default, alias = "last_error")]
    pub error: Option<String>,
    #[serde(default)]
    pub retry_count: u32,
    #[serde(default)]
    pub next_retry_at: Option<String>,
    #[serde(default)]
    pub remote_version: u64,
    #[serde(default)]
    pub local_rev: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncOutboxEntry {
    pub entity_type: String,
    pub entity_id: String,
    pub op: String, // "upsert" | "delete"
    pub local_rev: u64,
    pub base_version: Option<u64>,
    pub idempotency_key: String,
    pub retry_count: u32,
    pub next_retry_at: Option<String>,
    pub last_error: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncConflictRecord {
    pub id: String,
    pub entity_type: String,
    pub entity_id: String,
    pub reason: String,
    pub server_version: u64,
    pub local_payload: String,
    pub remote_payload: String,
    pub local_updated_at: String,
    pub remote_updated_at: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct SyncHandshakeInfo {
    #[serde(default)]
    pub v2_supported: bool,
    #[serde(default)]
    pub protocol_version: u32,
    #[serde(default)]
    pub server_version: String,
    #[serde(default)]
    pub server_time: Option<String>,
    #[serde(default)]
    pub latest_seq: i64,
    #[serde(default)]
    pub auth_required: bool,
    #[serde(default)]
    pub auth_ok: bool,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub entity_counts: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct SyncDiagnostics {
    pub sse_state: String, // "connected" | "reconnecting" | "offline" | "unsupported"
    pub server_version: Option<String>,
    pub protocol_version: Option<u32>,
    pub v2_supported: bool,
    pub outbox_pending_count: u64,
    pub outbox_retry_count: u64,
    pub conflict_count: u64,
    pub last_sync_at: Option<String>,
    pub last_error_redacted: Option<String>,
    pub last_server_seq: i64,
}

fn default_sync_status() -> String {
    "local".to_string()
}

fn normalize_sync_status(raw: &str) -> String {
    match raw.trim() {
        "" => "local".to_string(),
        "not_synced" | "syncing" => "pending".to_string(),
        other => other.to_string(),
    }
}

impl SyncState {
    pub fn normalize_legacy_fields(&mut self) {
        self.status = normalize_sync_status(&self.status);
    }
}

fn deserialize_storage_mode<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    Ok(if raw == "cloud_only" {
        "cloud_only".to_string()
    } else if raw.trim().is_empty() {
        "local".to_string()
    } else {
        raw
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SummaryRevision {
    pub id: String,
    pub created_at: String,
    pub model_label: String,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    pub duration_sec: u64,
    pub folder_id: String,
    pub tags: Vec<String>,
    pub participants: Vec<String>,
    pub manual_notes: String,
    pub segments: Vec<TranscriptSegment>,
    pub summary: String,
    pub decisions: Vec<String>,
    pub action_items: Vec<ActionItem>,
    pub follow_up_draft: String,
    pub asr_model_id: String,
    pub asr_provider_label: String,
    pub language: String,
    pub diarization_supported: bool,
    #[serde(default, alias = "notion_sync")]
    pub sync: SyncState,
    pub audio_path: Option<String>,
    pub audio_encrypted: bool,
    #[serde(default = "default_storage_mode", deserialize_with = "deserialize_storage_mode")]
    pub storage_mode: String, // "local" | "cloud_only"
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub summary_history: Vec<SummaryRevision>,
    #[serde(default)]
    pub transcribe_pending: bool,
    /// 他デバイスでの録音状態（クラウド presence から反映）。
    #[serde(default, alias = "notion_remote_recording")]
    pub remote_recording: Option<RemoteRecordingInfo>,
    /// Notion 取り込み元ページ ID（重複防止）。
    #[serde(default)]
    pub imported_notion_page_id: Option<String>,
}

impl Note {
    pub fn normalize_legacy_fields(&mut self) {
        self.sync.normalize_legacy_fields();
        if self.storage_mode == "cloud_only" {
            self.storage_mode = "cloud_only".to_string();
        }
        if let Some(ref mut rr) = self.remote_recording {
            if rr.note_id.trim().is_empty() {
                rr.note_id = self.id.clone();
            }
        }
    }
}

fn default_storage_mode() -> String {
    "local".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Folder {
    pub id: String,
    pub name: String,
    pub is_shared: bool,
    pub permission: String, // "owner" | "editor" | "viewer"
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub remote_version: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DictionaryEntry {
    pub id: String,
    pub term: String,
    pub reading: String,
    pub note: String,
    pub scope: String, // "personal" | "workspace"
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub remote_version: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recipe {
    pub id: String,
    pub name: String,
    pub description: String,
    pub prompt: String,
    pub is_builtin: bool,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub remote_version: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalendarEventMock {
    pub id: String,
    pub title: String,
    pub start_time: String,
    pub end_time: String,
    pub participants: Vec<String>,
    pub provider: String,
}

fn default_ui_language() -> String {
    "en".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub plan_tier: PlanTier,
    pub active_asr_model_id: String,
    pub active_asr_provider: AsrProviderKind,
    #[serde(default)]
    pub asr_custom_model: String,
    #[serde(default)]
    pub asr_custom_endpoint: String,
    #[serde(default)]
    pub asr_models_by_provider: BTreeMap<String, String>,
    #[serde(default)]
    pub asr_endpoints_by_provider: BTreeMap<String, String>,
    pub language: String, // "auto" | "ja" | "en"
    #[serde(default = "default_ui_language")]
    pub ui_language: String, // "en" | "ja"
    pub allow_cloud_asr: bool,
    #[serde(default = "default_true")]
    pub realtime_transcription_enabled: bool,
    pub llm_provider: String, // "none" | "openai" | "anthropic" | "gemini" | "ollama"
    pub llm_model: String,
    pub llm_endpoint: String,
    pub record_shortcut: String,
    pub voice_typing_shortcut: String,
    pub delete_audio_after_transcribe: bool,
    pub encrypt_retained_audio: bool,
    pub retention_days: u32, // 0 = unlimited
    pub participant_notice_enabled: bool,
    pub participant_notice_text: String,
    pub admin_enforced_notice: bool,
    pub opt_out_model_training: bool,
    pub org_opt_out_model_training: bool,
    pub copy_format: String, // "markdown" | "plain"
    #[serde(default = "default_sync_provider")]
    pub sync_provider: String,
    #[serde(default)]
    pub sync_values: BTreeMap<String, String>,
    #[serde(default)]
    pub cloud_only_mode: bool,
    pub whisper_cli_path: String,
    pub parakeet_cli_path: String,
    pub slack_webhook_configured: bool,
    pub generic_webhook_url: String,
    pub mcp_enabled: bool,
    pub mcp_scope: String, // "personal_30d" | "workspace" | "admin_custom"
    pub active_template_id: String,
    #[serde(default)]
    pub recording_overlay_x: Option<f64>,
    #[serde(default)]
    pub recording_overlay_y: Option<f64>,
    #[serde(default)]
    pub recording_overlay_width: Option<f64>,
    #[serde(default)]
    pub recording_overlay_height: Option<f64>,
    #[serde(default)]
    pub recording_overlay_scale: Option<f64>,
    #[serde(default)]
    pub llm_custom_prompt: String,
    #[serde(default)]
    pub main_window_x: Option<f64>,
    #[serde(default)]
    pub main_window_y: Option<f64>,
    #[serde(default)]
    pub main_window_width: Option<f64>,
    #[serde(default)]
    pub main_window_height: Option<f64>,
    #[serde(default)]
    pub user_speaker_name: String,
    #[serde(default)]
    pub remote_speaker_name: String,
    #[serde(default)]
    pub calendar_ics_url: String,
    #[serde(default)]
    pub github_repo: String,
    #[serde(default)]
    pub linear_team_id: String,
    #[serde(default)]
    pub jira_base_url: String,
    #[serde(default)]
    pub jira_email: String,
    #[serde(default)]
    pub jira_project_key: String,
    #[serde(default)]
    pub enable_local_diarization: bool,
    #[serde(default)]
    pub silence_skip_enabled: bool,
    #[serde(default = "default_true")]
    pub enable_gpu_asr: bool,
    #[serde(default = "default_summary_presets")]
    pub summary_presets: Vec<SummaryPreset>,
    #[serde(default = "default_theme")]
    pub theme: String, // "light" | "dark" | "system"
    #[serde(default = "default_gain")]
    pub mic_gain: f32,
    #[serde(default = "default_gain")]
    pub system_gain: f32,
    #[serde(default)]
    pub auto_share_slack_folder_ids: Vec<String>,
    #[serde(default)]
    pub calendar_reminder_enabled: bool,
    #[serde(default)]
    pub preferred_mic_device_id: Option<String>,
    #[serde(default)]
    pub audio_source_mode: AudioSourceMode,
    #[serde(default)]
    pub show_transcript_on_lock_screen: bool,
    /// このインストールを識別する UUID（デバイス間の録音状態共有に使用）。
    #[serde(default)]
    pub device_id: Option<String>,
}

fn default_sync_provider() -> String {
    "none".to_string()
}

fn default_true() -> bool {
    true
}

fn default_theme() -> String {
    "light".to_string()
}

fn default_gain() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuCapabilities {
    pub has_cuda: bool,
    pub has_metal: bool,
    pub gpu_name: String,
    pub recommended_backend: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SummaryPreset {
    pub id: String,
    pub name: String,
    pub prompt: String,
}

pub fn default_summary_presets() -> Vec<SummaryPreset> {
    vec![
        SummaryPreset {
            id: "standard".to_string(),
            name: "標準議事録".to_string(),
            prompt: "summaryフィールドには「## 概要」「## 議論の要点」「## 今後の進め方」の見出しを使って整理してください。".to_string(),
        },
        SummaryPreset {
            id: "1on1".to_string(),
            name: "1on1・面談".to_string(),
            prompt: "summaryフィールドには「## 相手の状況・共有事項」「## 課題・フィードバック」「## 次回までの目標・アクション」の見出しを使って整理してください。".to_string(),
        },
        SummaryPreset {
            id: "lecture".to_string(),
            name: "講義・セミナー".to_string(),
            prompt: "summaryフィールドには「## テーマ・重要概念」「## 講義の要点まとめ」「## 疑問点・復習ポイント」の見出しを使って整理してください。".to_string(),
        },
        SummaryPreset {
            id: "brainstorm".to_string(),
            name: "ブレスト・アイデア".to_string(),
            prompt: "summaryフィールドには「## 提案されたアイデア一覧」「## 有望案と優先度」「## 次の検証ステップ」の見出しを使って整理してください。".to_string(),
        },
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueCreateResult {
    pub provider: String,
    pub key: String,
    pub url: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            plan_tier: PlanTier::Basic,
            active_asr_model_id: String::new(),
            // Android ではローカル実行バイナリを動かせないため、クラウド ASR を既定にする。
            #[cfg(target_os = "android")]
            active_asr_provider: AsrProviderKind::CloudOpenAi,
            #[cfg(not(target_os = "android"))]
            active_asr_provider: AsrProviderKind::LocalWhisper,
            asr_custom_model: String::new(),
            asr_custom_endpoint: String::new(),
            asr_models_by_provider: BTreeMap::new(),
            asr_endpoints_by_provider: BTreeMap::new(),
            language: "ja".to_string(),
            ui_language: "en".to_string(),
            #[cfg(target_os = "android")]
            allow_cloud_asr: true,
            #[cfg(not(target_os = "android"))]
            allow_cloud_asr: false,
            realtime_transcription_enabled: true,
            llm_provider: "none".to_string(),
            llm_model: "gpt-6.2-sol".to_string(),
            llm_endpoint: "http://localhost:11434".to_string(),
            record_shortcut: "CommandOrControl+Shift+R".to_string(),
            voice_typing_shortcut: "CommandOrControl+Shift+V".to_string(),
            delete_audio_after_transcribe: true,
            encrypt_retained_audio: true,
            retention_days: 0,
            participant_notice_enabled: false,
            participant_notice_text: "この会話はメモ作成のために録音・文字起こしを行っています。".to_string(),
            admin_enforced_notice: false,
            opt_out_model_training: true,
            org_opt_out_model_training: true,
            copy_format: "markdown".to_string(),
            sync_provider: default_sync_provider(),
            sync_values: BTreeMap::new(),
            cloud_only_mode: false,
            whisper_cli_path: String::new(),
            parakeet_cli_path: String::new(),
            slack_webhook_configured: false,
            generic_webhook_url: String::new(),
            mcp_enabled: false,
            mcp_scope: "workspace".to_string(),
            active_template_id: "standard".to_string(),
            recording_overlay_x: None,
            recording_overlay_y: None,
            recording_overlay_width: None,
            recording_overlay_height: None,
            recording_overlay_scale: None,
            llm_custom_prompt: String::new(),
            main_window_x: None,
            main_window_y: None,
            main_window_width: None,
            main_window_height: None,
            user_speaker_name: "自分".to_string(),
            remote_speaker_name: "相手".to_string(),
            calendar_ics_url: String::new(),
            github_repo: String::new(),
            linear_team_id: String::new(),
            jira_base_url: String::new(),
            jira_email: String::new(),
            jira_project_key: String::new(),
            enable_local_diarization: false,
            silence_skip_enabled: false,
            enable_gpu_asr: true,
            summary_presets: default_summary_presets(),
            theme: default_theme(),
            mic_gain: 1.0,
            system_gain: 1.0,
            auto_share_slack_folder_ids: Vec::new(),
            calendar_reminder_enabled: false,
            preferred_mic_device_id: None,
            audio_source_mode: AudioSourceMode::Mic,
            show_transcript_on_lock_screen: false,
            device_id: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AppSettings;

    #[test]
    fn default_settings_have_no_selected_asr_model() {
        assert!(AppSettings::default().active_asr_model_id.is_empty());
    }

    #[test]
    fn default_settings_have_no_preferred_mic_device() {
        assert!(AppSettings::default().preferred_mic_device_id.is_none());
    }

    #[test]
    fn settings_without_preferred_mic_device_remain_compatible() {
        let mut value = serde_json::to_value(AppSettings::default()).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .remove("preferred_mic_device_id");

        let settings: AppSettings = serde_json::from_value(value).unwrap();
        assert!(settings.preferred_mic_device_id.is_none());
    }

    #[test]
    fn sync_settings_defaults_to_local_only() {
        let settings = AppSettings::default();
        assert_eq!(settings.sync_provider, "none");
        assert!(!settings.cloud_only_mode);
    }

    #[test]
    fn show_transcript_on_lock_screen_defaults_to_false() {
        assert!(!AppSettings::default().show_transcript_on_lock_screen);
        let mut value = serde_json::to_value(AppSettings::default()).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .remove("show_transcript_on_lock_screen");
        let settings: AppSettings = serde_json::from_value(value).unwrap();
        assert!(!settings.show_transcript_on_lock_screen);
    }

    #[test]
    fn audio_source_mode_defaults_to_mic_and_remains_backwards_compatible() {
        assert_eq!(AppSettings::default().audio_source_mode, super::AudioSourceMode::Mic);
        let mut value = serde_json::to_value(AppSettings::default()).unwrap();
        value.as_object_mut().unwrap().remove("audio_source_mode");
        let settings: AppSettings = serde_json::from_value(value).unwrap();
        assert_eq!(settings.audio_source_mode, super::AudioSourceMode::Mic);
    }

    #[test]
    fn sync_v2_metadata_defaults_remain_backwards_compatible() {
        let sync_val = serde_json::json!({ "status": "conflict" });
        let sync: super::SyncState = serde_json::from_value(sync_val).unwrap();
        assert_eq!(sync.status, "conflict");
        assert_eq!(sync.remote_version, 0);
        assert_eq!(sync.local_rev, 0);

        let folder: super::Folder = serde_json::from_value(serde_json::json!({
            "id": "f1",
            "name": "一般",
            "is_shared": false,
            "permission": "owner"
        }))
        .unwrap();
        assert_eq!(folder.updated_at, "");
        assert_eq!(folder.remote_version, 0);

        let dict: super::DictionaryEntry = serde_json::from_value(serde_json::json!({
            "id": "d1",
            "term": "Notelet",
            "reading": "ノートレット",
            "note": "",
            "scope": "personal"
        }))
        .unwrap();
        assert_eq!(dict.updated_at, "");
        assert_eq!(dict.remote_version, 0);

        let recipe: super::Recipe = serde_json::from_value(serde_json::json!({
            "id": "r1",
            "name": "標準",
            "description": "",
            "prompt": "",
            "is_builtin": true
        }))
        .unwrap();
        assert_eq!(recipe.updated_at, "");
        assert_eq!(recipe.remote_version, 0);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageStats {
    pub audio_bytes: u64,
    pub audio_count: usize,
    pub models_bytes: u64,
    pub data_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveAssistResult {
    pub summary_points: Vec<String>,
    pub next_questions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrationAdapterInfo {
    pub id: String,
    pub name: String,
    pub category: String,
    pub status: String, // "implemented" | "adapter_ready" | "unimplemented"
    pub min_plan: PlanTier,
    pub description: String,
    pub required_config: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEvent {
    pub id: String,
    pub timestamp: String,
    pub action: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatCitation {
    pub note_id: String,
    pub note_title: String,
    pub timestamp: String,
    pub excerpt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatActionResult {
    pub action: String,
    pub target_id: Option<String>,
    pub description: String,
    pub success: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatActionProposal {
    pub id: String,
    pub action: String,
    pub target_id: Option<String>,
    pub description: String,
    /// 承認後に実行するアクション本体（LLM が生成した spec）。
    pub spec: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatAnswer {
    pub answer: String,
    pub citations: Vec<ChatCitation>,
    #[serde(default)]
    pub actions: Vec<ChatActionResult>,
    #[serde(default)]
    pub proposed_actions: Vec<ChatActionProposal>,
    #[serde(default)]
    pub thinking: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatHistoryItem {
    pub id: String,
    pub timestamp: String,
    pub space_id: Option<String>,
    pub question: String,
    pub answer: String,
    pub citations: Vec<ChatCitation>,
    #[serde(default)]
    pub actions: Vec<ChatActionResult>,
    #[serde(default)]
    pub thinking: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeletedNoteRecord {
    pub note_id: String,
    pub notion_page_id: Option<String>,
    pub deleted_at: String,
    #[serde(default)]
    pub synced: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PopupChatMessage {
    pub role: String,
    pub text: String,
    #[serde(default)]
    pub citations: Vec<ChatCitation>,
    #[serde(default)]
    pub actions: Vec<ChatActionResult>,
    #[serde(default)]
    pub thinking: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PopupChatSession {
    pub id: String,
    pub scope_key: String,
    pub title: String,
    pub updated_at: String,
    #[serde(default)]
    pub messages: Vec<PopupChatMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppDataSnapshot {
    pub notes: Vec<Note>,
    pub folders: Vec<Folder>,
    pub dictionary: Vec<DictionaryEntry>,
    pub recipes: Vec<Recipe>,
    pub settings: AppSettings,
    pub audit_logs: Vec<AuditEvent>,
    #[serde(default)]
    pub chat_history: Vec<ChatHistoryItem>,
    #[serde(default)]
    pub popup_chat_sessions: Vec<PopupChatSession>,
    #[serde(default)]
    pub deleted_notes: Vec<DeletedNoteRecord>,
}
