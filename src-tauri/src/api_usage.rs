use chrono::{Datelike, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ApiUsageDayPoint {
    pub day: String,
    pub asr_usd: f64,
    pub llm_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ApiUsageTotals {
    pub asr_requests: u64,
    pub llm_requests: u64,
    pub asr_estimated_usd: f64,
    pub llm_estimated_usd: f64,
    #[serde(default)]
    pub daily: Vec<ApiUsageDayPoint>,
}

fn usage_path() -> PathBuf {
    crate::storage::app_data_dir().join("api_usage.json")
}

pub fn load_usage_totals() -> ApiUsageTotals {
    let path = usage_path();
    let Ok(raw) = fs::read_to_string(&path) else {
        return ApiUsageTotals::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_usage_totals(totals: &ApiUsageTotals) -> Result<(), String> {
    let path = usage_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("usage save mkdir: {e}"))?;
    }
    let json = serde_json::to_string_pretty(totals).map_err(|e| format!("usage serialize: {e}"))?;
    fs::write(&path, json).map_err(|e| format!("usage write: {e}"))
}

fn today_key() -> String {
    let now = Utc::now();
    format!("{}-{:02}-{:02}", now.year(), now.month(), now.day())
}

/// Rough heuristic for UI totals (not vendor billing).
pub fn record_asr_request(audio_duration_sec: u32) {
    let minutes = (audio_duration_sec.max(1) as f64) / 60.0;
    let est = minutes * 0.006;
    let mut totals = load_usage_totals();
    totals.asr_requests = totals.asr_requests.saturating_add(1);
    totals.asr_estimated_usd += est;
    upsert_daily(&mut totals, est, 0.0);
    let _ = save_usage_totals(&totals);
}

pub fn record_llm_request(estimated_usd: f64) {
    let est = estimated_usd.max(0.002);
    let mut totals = load_usage_totals();
    totals.llm_requests = totals.llm_requests.saturating_add(1);
    totals.llm_estimated_usd += est;
    upsert_daily(&mut totals, 0.0, est);
    let _ = save_usage_totals(&totals);
}

fn upsert_daily(totals: &mut ApiUsageTotals, asr_usd: f64, llm_usd: f64) {
    let day = today_key();
    if let Some(row) = totals.daily.iter_mut().find(|d| d.day == day) {
        row.asr_usd += asr_usd;
        row.llm_usd += llm_usd;
        return;
    }
    totals.daily.push(ApiUsageDayPoint {
        day,
        asr_usd,
        llm_usd,
    });
    totals.daily.sort_by(|a, b| a.day.cmp(&b.day));
    if totals.daily.len() > 45 {
        let drop = totals.daily.len() - 45;
        totals.daily.drain(0..drop);
    }
}