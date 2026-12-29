use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameEntry {
    pub id: String,
    pub title: String,
    pub platform: String, // "steam" | "epic" | "ubisoft" | "sandbox"
    pub store_id: String,
    pub installed: bool,
    pub install_dir: Option<String>,
    pub launch_cmd: Option<String>,
    pub cover_url: Option<String>,
    pub hero_url: Option<String>,
    pub playtime_mins: u64,
    pub account_label: Option<String>,
    pub account_id: Option<String>,
    pub protondb_tier: Option<String>,     // "native" | "platinum" | "gold" | "silver" | "bronze" | "borked" | "unknown"
    pub anticheat_status: Option<String>,  // "supported" | "running" | "broken" | "denied" | "planned" | "none"
    pub anticheat_name: Option<String>,
    pub linux_playable: bool,
    pub mangohud: bool,
    pub gamemode: bool,
    pub custom_env: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpicAccount {
    pub id: String,
    pub label: String,
    pub config_dir: String,
    pub display_name: Option<String>,
    pub game_count: usize,
    pub authenticated: bool,
    pub last_sync: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareSnapshot {
    pub os_name: String,
    pub is_windows: bool,
    pub cpu_model: String,
    pub cpu_cores: usize,
    pub cpu_usage_pct: f32,
    pub ram_used_gb: f64,
    pub ram_total_gb: f64,
    pub gpu_name: String,
    pub gpu_driver: String,
    pub gpu_temp_c: Option<i32>,
    pub gpu_util_pct: Option<i32>,
    pub vram_used_mib: Option<u64>,
    pub vram_total_mib: Option<u64>,
    pub gpu_clock_mhz: Option<u32>,
    pub gpu_power_w: Option<f32>,
    pub display_mode: String,
    pub display_hz: u32,
    pub vram_warning: bool,
    pub disks_free: Vec<DiskSpaceInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskSpaceInfo {
    pub label: String,
    pub mount: String,
    pub free_gb: f64,
    pub total_gb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompatInfo {
    pub protondb_tier: String,
    pub protondb_score: Option<f64>,
    pub anticheat_status: String,
    pub anticheat_name: Option<String>,
    pub linux_playable: bool,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameSettingsUpdate {
    pub mangohud: bool,
    pub gamemode: bool,
    pub custom_env: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigFileDetected {
    pub path: String,
    pub engine: String,
    pub format: String, // "ini" | "xml" | "json" | "vdf" | "dxvk"
    pub backup_exists: bool,
    pub current_values: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetryMetrics {
    pub fps_avg: f64,
    pub fps_1_low: f64,
    pub frametime_ms: f64,
    pub gpu_util_avg: f64,
    pub vram_peak_mib: u64,
    pub temp_peak_c: i32,
    pub samples: usize,
    pub source: String, // "mangohud+nvidia-smi" | "presentmon+nvidia-smi" | "nvidia-smi"
    pub duration_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigDiffEntry {
    pub file: String,
    pub key: String,
    pub before: String,
    pub after: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OptimizerRun {
    pub id: String,
    pub game_id: String,
    pub game_title: String,
    pub engine: String,
    pub target_fps: u32,
    pub bottleneck: String,
    pub status: String, // "probed" | "measuring_baseline" | "baseline_ready" | "tuned" | "measuring_verify" | "verified" | "reverted"
    pub baseline: Option<TelemetryMetrics>,
    pub verified: Option<TelemetryMetrics>,
    pub diffs: Vec<ConfigDiffEntry>,
    pub backup_files: Vec<String>,
    pub notes: Vec<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuarantineJob {
    pub id: String,
    pub source: String,
    pub source_type: String, // "gdrive" | "local"
    pub status: String,      // "queued" | "running" | "clean" | "malicious" | "error"
    pub stage: String,
    pub progress: u8,
    pub logs: Vec<String>,
    pub sha256: Option<String>,
    pub av_engine: String,
    pub av_result: Option<String>,
    pub ioc_hits: Vec<String>,
    pub sandbox_path: Option<String>,
    pub launcher_cmd: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoffPayload {
    pub target_os: String, // "windows" | "linux"
    pub game_id: Option<String>,
    pub game_title: Option<String>,
    pub platform: Option<String>,
    pub store_id: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemStatus {
    pub os: String,
    pub hostname: String,
    pub is_windows: bool,
    pub data_dir: String,
    pub shared_bridge_dir: Option<String>,
    pub has_legendary: bool,
    pub has_mangohud: bool,
    pub has_gamemode: bool,
    pub has_clamav: bool,
    pub has_bwrap: bool,
    pub has_presentmon: bool,
    pub has_windows_efi: bool,
    pub has_console_scripts: bool,
    pub windows_efi_id: Option<String>,
    pub ubisoft_configured: bool,
    pub heroic_importable: bool,
    pub pending_handoff: Option<HandoffPayload>,
}
