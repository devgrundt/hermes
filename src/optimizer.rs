use crate::db::Database;
#[cfg(target_os = "windows")]
use crate::hardware::cmd_quiet;
use crate::hardware::query_nvidia;
use crate::library;
use crate::models::{ConfigDiffEntry, ConfigFileDetected, GameEntry, OptimizerRun, TelemetryMetrics};
use crate::paths::HermesPaths;
use chrono::Utc;
use regex::Regex;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use walkdir::WalkDir;

#[derive(Debug, Default)]
pub struct OptimizerControl {
    pub trigger_now: AtomicBool,
    pub cancel: AtomicBool,
}

impl OptimizerControl {
    pub fn reset(&self) {
        self.trigger_now.store(false, Ordering::SeqCst);
        self.cancel.store(false, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone)]
pub struct ActiveBenchmarkState {
    pub run_id: String,
    pub phase: String, // "probe" | "waiting_baseline" | "baseline" | "apply" | "waiting_verify" | "verify" | "done" | "error"
    pub progress_pct: u8,
    pub message: String,
    pub running: bool,
    pub waiting_for_gameplay: bool,
}

fn notify_user(title: &str, body: &str) {
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("notify-send")
            .args(["-a", "Hermes", "-t", "6000", title, body])
            .spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = (title, body);
    }
}

fn newest_csv_after(dirs_to_check: &[PathBuf], after: std::time::SystemTime) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for dir in dirs_to_check {
        if let Ok(entries) = fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("csv") {
                    if let Ok(md) = e.metadata() {
                        if let Ok(mt) = md.modified() {
                            if mt >= after {
                                let is_newer = best.as_ref().map(|(prev, _)| mt > *prev).unwrap_or(true);
                                if is_newer {
                                    best = Some((mt, p));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

fn quality_rank(val: &str) -> Option<u8> {
    match val.trim().to_uppercase().as_str() {
        "OFF" | "DISABLE" | "DISABLED" | "0" => Some(0),
        "LOW" | "1" => Some(1),
        "MEDIUM" | "MED" | "2" => Some(2),
        "HIGH" | "3" => Some(3),
        "MAX" | "MAXIMUM" | "ULTRA" | "EPIC" | "4" => Some(4),
        _ => None,
    }
}

fn should_apply_setting(current: &str, proposed: &str, bottleneck_tight: bool) -> bool {
    if current.eq_ignore_ascii_case(proposed) {
        return false;
    }
    if bottleneck_tight {
        if let (Some(cur_r), Some(prop_r)) = (quality_rank(current), quality_rank(proposed)) {
            // Never RAISE a quality setting when diagnosing a VRAM or GPU bottleneck!
            if prop_r > cur_r {
                return false;
            }
        }
    }
    true
}

fn is_known_graphics_key(k: &str) -> bool {
    let low = k.trim().to_lowercase();
    matches!(
        low.as_str(),
        "shadowquality"
            | "texturequality"
            | "multisamplemode"
            | "antialiasingmode"
            | "antialiasing"
            | "terraintesselationquality"
            | "environment quality"
            | "environmentquality"
            | "ambientocclusion"
            | "volumetricfog"
            | "volumetricquality"
            | "volumetriceffectquality"
            | "postprocessquality"
            | "reflectionquality"
            | "ssao"
            | "hbao"
            | "motionblur"
            | "depthoffield"
            | "foliagequality"
            | "grassquality"
            | "viewdistancequality"
            | "effectsquality"
            | "shaderquality"
            | "raytracing"
            | "raytracingquality"
            | "bloom"
            | "anisotropy"
            | "pixelscale"
            | "resolutionscale"
            | "renderscale"
            | "qualitypreset"
    ) || low.starts_with("sg.")
}

fn suggest_generic_ini_value(key: &str, current: &str, vram_tight: bool, gpu_tight: bool) -> Option<(String, &'static str)> {
    let low = key.trim().to_lowercase();
    let cur = current.trim();
    let cur_low = cur.to_lowercase();

    // Numeric settings (e.g. Steep / Ubisoft Anvil / CryEngine / RE Engine)
    if let Ok(n) = cur.parse::<i64>() {
        return match low.as_str() {
            "multisamplemode" if n > 0 => Some(("0".to_string(), "Desactiva MSAA pesado (alto ahorro de GPU y VRAM)")),
            "terraintesselationquality" if n > 1 => Some(("1".to_string(), "Reduce teselación de terreno para ganar FPS estables")),
            "shadowquality" if n > 1 => Some(("1".to_string(), "Reduce calidad de sombras para bajar carga de GPU y VRAM")),
            "environment quality" | "environmentquality" | "foliagequality" | "grassquality" | "effectsquality" | "postprocessquality" | "reflectionquality"
                if n > 1 && (gpu_tight || vram_tight) =>
            {
                Some(("1".to_string(), "Equilibra geometría/efectos para subir FPS manteniendo nitidez"))
            }
            "ambientocclusion" | "ssao" | "hbao" if n > 1 => Some(("1".to_string(), "Reduce costo de oclusión ambiental")),
            "ambientocclusion" | "ssao" | "hbao" if n == 1 && gpu_tight => Some(("0".to_string(), "Libera GPU desactivando oclusión ambiental pesada")),
            "volumetricfog" | "volumetricquality" | "volumetriceffectquality" | "raytracing" | "raytracingquality" | "motionblur" | "depthoffield"
                if n > 0 =>
            {
                Some(("0".to_string(), "Reduce efecto costoso con mínimo impacto visual"))
            }
            "texturequality" if n > 1 && vram_tight => Some(("1".to_string(), "Ajusta texturas para evitar saturación de VRAM")),
            "anisotropy" if n > 4 && vram_tight => Some(("4".to_string(), "Mantiene nitidez en ángulos reduciendo ancho de banda")),
            _ => None,
        };
    }

    // Text-based settings (High/Ultra/On/True)
    let is_high = matches!(cur_low.as_str(), "ultra" | "veryhigh" | "very_high" | "max" | "epic" | "high");
    let is_on = matches!(cur_low.as_str(), "on" | "true" | "enable" | "enabled");
    match low.as_str() {
        "raytracing" | "raytracingquality" | "motionblur" | "depthoffield" | "volumetricfog" | "volumetricquality" if is_on => {
            Some((if cur_low == "true" { "False" } else { "Off" }.to_string(), "Desactiva efecto costoso para priorizar fluidez"))
        }
        "shadowquality" | "volumetricquality" | "volumetricfog" | "effectsquality" | "foliagequality" | "grassquality" | "reflectionquality" | "postprocessquality"
            if is_high =>
        {
            Some((if vram_tight { "Low" } else { "Medium" }.to_string(), "Reduce carga de GPU/VRAM preservando calidad visual"))
        }
        "texturequality" if is_high && vram_tight => {
            Some(("Medium".to_string(), "Ajusta texturas a la VRAM disponible"))
        }
        _ => None,
    }
}

#[allow(dead_code)]
fn find_main_game_exe_windows(install_dir: &str) -> Option<PathBuf> {
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in WalkDir::new(install_dir).max_depth(3).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let p = entry.path();
        let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
        if ext != "exe" {
            continue;
        }
        let nm = p.file_name().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
        if nm.contains("unins") || nm.contains("crash") || nm.contains("redist") || nm.contains("setup") || nm.contains("vcredist") || nm.contains("dxsetup") || nm.contains("updater") {
            continue;
        }
        let sz = entry.metadata().map(|m| m.len()).unwrap_or(0);
        if best.as_ref().map(|(b, _)| sz > *b).unwrap_or(true) {
            best = Some((sz, p.to_path_buf()));
        }
    }
    best.map(|(_, p)| p)
}

fn find_candidate_roots(game: &GameEntry) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = &game.install_dir {
        let p = PathBuf::from(dir);
        if p.exists() {
            roots.push(p.clone());
            // Check sibling compat/pfx for sandboxes
            if let Some(parent) = p.parent() {
                let compat = parent.join("compat/pfx/drive_c/users/steamuser");
                if compat.exists() {
                    roots.push(compat);
                }
            }
            let inner_compat = p.join("compat/pfx/drive_c/users/steamuser");
            if inner_compat.exists() {
                roots.push(inner_compat);
            }
        }
    }

    // Steam Proton prefix on Linux (dynamic libraryfolders.vdf discovery)
    #[cfg(target_os = "linux")]
    {
        if game.platform == "steam" {
            if let Some(home) = dirs::home_dir() {
                let mut steam_bases: Vec<PathBuf> = vec![
                    home.join(".local/share/Steam"),
                    home.join(".steam/steam"),
                ];
                let vdf = home.join(".local/share/Steam/steamapps/libraryfolders.vdf");
                if let Ok(raw) = fs::read_to_string(&vdf) {
                    if let Ok(re) = Regex::new(r#""path"\s+"([^"]+)""#) {
                        for cap in re.captures_iter(&raw) {
                            let p = PathBuf::from(cap[1].replace("\\\\", "/"));
                            if !steam_bases.contains(&p) {
                                steam_bases.push(p);
                            }
                        }
                    }
                }
                for base in steam_bases {
                    let pfx = base
                        .join("steamapps/compatdata")
                        .join(&game.store_id)
                        .join("pfx/drive_c/users/steamuser");
                    if pfx.exists() && !roots.contains(&pfx) {
                        roots.push(pfx);
                    }
                }
            }
        }
    }

    // Windows AppData & Documents
    #[cfg(target_os = "windows")]
    {
        if let Some(home) = dirs::home_dir() {
            for sub in ["AppData/Local", "AppData/Roaming", "Documents/My Games"] {
                let base = home.join(sub);
                if let Ok(entries) = fs::read_dir(&base) {
                    let key: String = game
                        .title
                        .to_lowercase()
                        .chars()
                        .filter(|c| c.is_ascii_alphanumeric())
                        .take(8)
                        .collect();
                    for e in entries.flatten() {
                        let nm: String = e
                            .file_name()
                            .to_string_lossy()
                            .to_lowercase()
                            .chars()
                            .filter(|c| c.is_ascii_alphanumeric())
                            .collect();
                        if !key.is_empty() && nm.contains(&key) {
                            roots.push(e.path());
                        }
                    }
                }
            }
        }
    }

    roots
}

fn parse_ini_values(content: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') || trimmed.starts_with('[') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    map
}

fn read_text_auto(path: &Path) -> Result<(String, bool, bool), String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let has_bom = bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE;
    let looks_utf16le = has_bom || (bytes.len() >= 4 && bytes[0] == b'<' && bytes[1] == 0x00);
    if looks_utf16le {
        let start = if has_bom { 2 } else { 0 };
        let u16s: Vec<u16> = bytes[start..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        Ok((String::from_utf16_lossy(&u16s), true, has_bom))
    } else {
        Ok((String::from_utf8_lossy(&bytes).to_string(), false, false))
    }
}

fn write_text_auto(path: &Path, text: &str, is_utf16le: bool, has_bom: bool) -> Result<(), String> {
    if is_utf16le {
        let mut out = Vec::with_capacity((if has_bom { 2 } else { 0 }) + text.len() * 2);
        if has_bom {
            out.extend_from_slice(&[0xFF, 0xFE]);
        }
        for u in text.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        fs::write(path, out).map_err(|e| e.to_string())
    } else {
        fs::write(path, text).map_err(|e| e.to_string())
    }
}

fn parse_xml_values(content: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Ok(re) = Regex::new(r"<([A-Za-z0-9_-]+)>([^<]+)</[A-Za-z0-9_-]+>") {
        for cap in re.captures_iter(content) {
            map.insert(cap[1].to_string(), cap[2].trim().to_string());
        }
    }
    map
}

pub fn probe_game_configs(game: &GameEntry) -> (String, Vec<ConfigFileDetected>) {
    let roots = find_candidate_roots(game);
    let mut detected = Vec::new();
    let mut primary_engine = "PC / DirectX-Vulkan".to_string();

    for root in roots {
        for entry in WalkDir::new(&root).max_depth(10).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let path_low = path.to_string_lossy().to_lowercase();
            if path_low.contains("/windows/") || path_low.contains("\\windows\\") || path_low.contains("/backups/") {
                continue;
            }
            let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let low = fname.to_lowercase();

            let matched = if low == "gameusersettings.ini" {
                primary_engine = "Unreal Engine".to_string();
                Some(("Unreal Engine", "ini"))
            } else if low == "graphicsconfig.xml" || low == "graphicsconfig.gold.xml" {
                primary_engine = "FromSoftware Engine".to_string();
                Some(("FromSoftware Engine", "xml"))
            } else if low == "re_chunk_000.pak" {
                primary_engine = "RE Engine (Capcom)".to_string();
                None
            } else if low == "config.ini" && path_low.contains("resident") {
                primary_engine = "RE Engine (Capcom)".to_string();
                Some(("RE Engine (Capcom)", "generic_ini"))
            } else if low == "cs2_video.txt" || low == "video.txt" {
                primary_engine = "Source / Source 2".to_string();
                Some(("Source / Source 2", "vdf"))
            } else if low == "dxvk.conf" {
                Some(("DXVK Layer", "dxvk"))
            } else if (low.ends_with(".ini") || low.ends_with(".cfg"))
                && !matches!(low.as_str(), "system.ini" | "win.ini" | "desktop.ini" | "steam_emu.ini" | "config.vdf")
                && entry.metadata().map(|m| m.len() <= 262_144).unwrap_or(false)
                && detected.len() < 8
            {
                let content = read_text_auto(path).map(|(t, _, _)| t).unwrap_or_default();
                let vals = parse_ini_values(&content);
                let gfx_hits = vals.keys().filter(|k| is_known_graphics_key(k)).count();
                if gfx_hits >= 2 {
                    if primary_engine == "PC / DirectX-Vulkan" {
                        primary_engine = format!("Motor PC ({})", fname);
                    }
                    Some(("Motor PC (INI gráfico)", "generic_ini"))
                } else {
                    None
                }
            } else {
                None
            };

            if let Some((engine, fmt)) = matched {
                let p_str = path.to_string_lossy().to_string();
                if detected.iter().any(|d: &ConfigFileDetected| d.path == p_str) {
                    continue;
                }
                let content = read_text_auto(path).map(|(t, _, _)| t).unwrap_or_default();
                let vals = match fmt {
                    "xml" => parse_xml_values(&content),
                    _ => parse_ini_values(&content),
                };
                let bak = PathBuf::from(format!("{}.hermes.bak", p_str)).exists();
                detected.push(ConfigFileDetected {
                    path: p_str,
                    engine: engine.to_string(),
                    format: fmt.to_string(),
                    backup_exists: bak,
                    current_values: vals,
                });
            }
        }
    }

    // Also inspect install_dir for engine markers if no config file yet
    if let Some(dir) = &game.install_dir {
        let p = Path::new(dir);
        if primary_engine == "PC / DirectX-Vulkan" {
            for entry in WalkDir::new(p).max_depth(3).into_iter().flatten() {
                let nm = entry.file_name().to_string_lossy().to_lowercase();
                if nm.contains("unityplayer.dll") {
                    primary_engine = "Unity Engine".to_string();
                    break;
                } else if nm.contains("ue4") || nm.contains("ue5") || nm == "engine" {
                    primary_engine = "Unreal Engine".to_string();
                    break;
                } else if nm.contains("re_chunk") {
                    primary_engine = "RE Engine (Capcom)".to_string();
                    break;
                }
            }
        }
        // Always include virtual dxvk.conf slot in game install_dir on Linux
        #[cfg(target_os = "linux")]
        {
            let dxvk_path = p.join("dxvk.conf");
            let dxvk_str = dxvk_path.to_string_lossy().to_string();
            if !detected.iter().any(|d| d.path == dxvk_str) {
                let vals = fs::read_to_string(&dxvk_path)
                    .map(|c| parse_ini_values(&c))
                    .unwrap_or_default();
                detected.push(ConfigFileDetected {
                    path: dxvk_str.clone(),
                    engine: "DXVK Layer".to_string(),
                    format: "dxvk".to_string(),
                    backup_exists: PathBuf::from(format!("{}.hermes.bak", dxvk_str)).exists(),
                    current_values: vals,
                });
            }
        }
    }

    (primary_engine, detected)
}

fn compute_1_percent_low(mut fps_samples: Vec<f64>) -> f64 {
    if fps_samples.is_empty() {
        return 0.0;
    }
    fps_samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = ((fps_samples.len() as f64) * 0.01).ceil().max(1.0) as usize;
    let slice = &fps_samples[..n.min(fps_samples.len())];
    let avg = slice.iter().sum::<f64>() / (slice.len() as f64);
    (avg * 10.0).round() / 10.0
}

fn parse_mangohud_csv_file(csv: &Path) -> Option<(f64, f64, f64, usize)> {
    let content = fs::read_to_string(csv).ok()?;
    let mut fps_vals = Vec::new();
    let mut ft_vals = Vec::new();
    let mut fps_col = None;
    let mut ft_col = None;

    for line in content.lines() {
        let cols: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
        if fps_col.is_none() {
            for (i, c) in cols.iter().enumerate() {
                if c.eq_ignore_ascii_case("fps") {
                    fps_col = Some(i);
                } else if c.eq_ignore_ascii_case("frametime") {
                    ft_col = Some(i);
                }
            }
            continue;
        }
        if let Some(fi) = fps_col {
            if let Some(raw) = cols.get(fi) {
                if let Ok(v) = raw.parse::<f64>() {
                    if v > 1.0 && v < 2000.0 {
                        fps_vals.push(v);
                    }
                }
            }
        }
        if let Some(ti) = ft_col {
            if let Some(raw) = cols.get(ti) {
                if let Ok(v) = raw.parse::<f64>() {
                    if v > 0.1 && v < 1000.0 {
                        ft_vals.push(v);
                    }
                }
            }
        }
    }

    if fps_vals.is_empty() {
        return None;
    }
    let fps_avg = (fps_vals.iter().sum::<f64>() / fps_vals.len() as f64 * 10.0).round() / 10.0;
    let fps_1 = compute_1_percent_low(fps_vals.clone());
    let ft_avg = if !ft_vals.is_empty() {
        (ft_vals.iter().sum::<f64>() / ft_vals.len() as f64 * 100.0).round() / 100.0
    } else if fps_avg > 0.0 {
        ((1000.0 / fps_avg) * 100.0).round() / 100.0
    } else {
        0.0
    };
    Some((fps_avg, fps_1, ft_avg, fps_vals.len()))
}

#[cfg(target_os = "windows")]
fn parse_presentmon_csv(csv_path: &Path) -> Option<(f64, f64, f64, usize)> {
    let content = fs::read_to_string(csv_path).ok()?;
    let mut ms_col = None;
    let mut fps_vals = Vec::new();
    let mut ft_vals = Vec::new();
    for line in content.lines() {
        let cols: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
        if ms_col.is_none() {
            for (i, c) in cols.iter().enumerate() {
                if c.eq_ignore_ascii_case("MsBetweenPresents") || c.eq_ignore_ascii_case("FrameTime") {
                    ms_col = Some(i);
                    break;
                }
            }
            continue;
        }
        if let Some(idx) = ms_col {
            if let Some(raw) = cols.get(idx) {
                if let Ok(ms) = raw.parse::<f64>() {
                    if ms > 0.5 && ms < 500.0 {
                        ft_vals.push(ms);
                        fps_vals.push(1000.0 / ms);
                    }
                }
            }
        }
    }
    if fps_vals.is_empty() {
        return None;
    }
    let fps_avg = (fps_vals.iter().sum::<f64>() / fps_vals.len() as f64 * 10.0).round() / 10.0;
    let fps_1 = compute_1_percent_low(fps_vals.clone());
    let ft_avg = (ft_vals.iter().sum::<f64>() / ft_vals.len() as f64 * 100.0).round() / 100.0;
    Some((fps_avg, fps_1, ft_avg, fps_vals.len()))
}

pub async fn run_live_telemetry_capture(
    db: Arc<Database>,
    paths: Arc<HermesPaths>,
    game: GameEntry,
    run_id: String,
    phase: String,
    duration_secs: u64,
    launch_now: bool,
    bench_state: Arc<Mutex<Option<ActiveBenchmarkState>>>,
    control: Arc<OptimizerControl>,
    pct_range: (u8, u8),
    finish_running: bool,
) -> Result<(TelemetryMetrics, u64), String> {
    let duration = duration_secs.clamp(15, 120);
    let run_dir = paths.optimizer_dir.join(&run_id).join(&phase);
    let _ = fs::remove_dir_all(&run_dir);
    let _ = fs::create_dir_all(&run_dir);
    let baseline_dir = paths.optimizer_dir.join(&run_id).join("baseline");
    let watch_dirs = if phase == "verify" {
        vec![run_dir.clone(), baseline_dir]
    } else {
        vec![run_dir.clone()]
    };
    let wait_started = std::time::SystemTime::now();
    let (pct_start, pct_end) = pct_range;
    let idle_vram = query_nvidia().vram_used_mib.unwrap_or(0);
    control.trigger_now.store(false, Ordering::SeqCst);

    let wait_phase = if phase == "verify" {
        "waiting_verify"
    } else {
        "waiting_baseline"
    };

    {
        if let Ok(mut guard) = bench_state.lock() {
            *guard = Some(ActiveBenchmarkState {
                run_id: run_id.clone(),
                phase: wait_phase.to_string(),
                progress_pct: pct_start,
                message: format!(
                    "Abriendo {}... Entra a una partida real (NO en el menú) y pulsa F9 dentro del juego (o el botón 'Ya estoy jugando').",
                    game.title
                ),
                running: true,
                waiting_for_gameplay: true,
            });
        }
    }

    // Launch game with MangoHud hotkey F9 (NO autostart_log so it NEVER records the title menu!)
    if launch_now {
        #[allow(unused_mut)]
        let mut extra = HashMap::new();
        #[cfg(target_os = "linux")]
        {
            extra.insert("MANGOHUD".to_string(), "1".to_string());
            extra.insert(
                "MANGOHUD_CONFIG".to_string(),
                format!(
                    "output_folder={},log_duration={},toggle_logging=F9,fps,frametime,vram,gpu_stats,hud_compact",
                    run_dir.display(),
                    duration
                ),
            );
        }
        let mut launch_game_copy = game.clone();
        launch_game_copy.mangohud = true;
        if let Err(e) = library::launch_game(&db, &paths, &launch_game_copy, Some(extra)) {
            return Err(format!("No se pudo abrir {}: {}", game.title, e));
        }

        notify_user(
            &format!("Hermes · {} ({})", game.title, if phase == "verify" { "Verificación" } else { "Línea Base" }),
            "Juego abierto. Entra a una partida real (no en el menú) y pulsa F9 para medir 30 segundos reales.",
        );
    }

    // Wait up to 10 minutes for REAL gameplay trigger: either a NEW MangoHud CSV via F9 OR user clicks 'Ya estoy jugando'
    let mut triggered = false;
    for _ in 0..1500 {
        if control.cancel.load(Ordering::SeqCst) {
            return Err("Optimización cancelada por el usuario.".to_string());
        }
        if newest_csv_after(&watch_dirs, wait_started).is_some() || control.trigger_now.load(Ordering::SeqCst) {
            triggered = true;
            break;
        }
        let nv = query_nvidia();
        if let Ok(mut guard) = bench_state.lock() {
            if let Some(st) = guard.as_mut() {
                st.waiting_for_gameplay = true;
                st.message = format!(
                    "Esperando partida real en {} (NO medir en menú) · GPU {}% · VRAM {} MiB · Pulsa F9 en el juego o 'Ya estoy jugando'",
                    game.title,
                    nv.util_pct.unwrap_or(0),
                    nv.vram_used_mib.unwrap_or(0)
                );
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    }

    if !triggered {
        return Err("Tiempo de espera agotado esperando entrada a partida real.".to_string());
    }

    // Gameplay capture started!
    notify_user(
        "Hermes · Midiendo partida real",
        &format!("Grabando {} segundos reales de FPS, 1% Low y VRAM. Juega con normalidad.", duration),
    );
    if let Ok(mut guard) = bench_state.lock() {
        if let Some(st) = guard.as_mut() {
            st.phase = phase.clone();
            st.waiting_for_gameplay = false;
        }
    }

    // On Windows, spawn PresentMon.exe right when real gameplay capture begins
    #[cfg(target_os = "windows")]
    let presentmon_csv = run_dir.join("presentmon.csv");
    #[cfg(target_os = "windows")]
    let mut presentmon_child = paths.presentmon_bin().and_then(|pm| {
        cmd_quiet(&pm.to_string_lossy())
            .args([
                "--output_file",
                &presentmon_csv.to_string_lossy(),
                "--timed",
                &duration.to_string(),
                "--stop_existing_session",
                "--terminate_after_timed",
                "--no_console_stats",
            ])
            .spawn()
            .ok()
    });

    // Sample nvidia-smi every 500ms for the FULL requested wall-clock duration (strictly 30s!)
    let started_at = std::time::Instant::now();
    let mut gpu_utils: Vec<f64> = Vec::new();
    let mut vram_peak: u64 = 0;
    let mut temp_peak: i32 = 0;
    let span = pct_end.saturating_sub(pct_start).max(1) as f64;

    while started_at.elapsed().as_secs() < duration {
        if control.cancel.load(Ordering::SeqCst) {
            return Err("Optimización cancelada por el usuario.".to_string());
        }
        let elapsed_s = started_at.elapsed().as_secs();
        let nv = query_nvidia();
        if let Some(u) = nv.util_pct {
            gpu_utils.push(u as f64);
        }
        if let Some(v) = nv.vram_used_mib {
            if v > vram_peak {
                vram_peak = v;
            }
        }
        if let Some(t) = nv.temp_c {
            if t > temp_peak {
                temp_peak = t;
            }
        }
        let pct = (pct_start as f64 + (elapsed_s as f64 / duration as f64) * span)
            .min(pct_end as f64) as u8;
        if let Ok(mut guard) = bench_state.lock() {
            if let Some(st) = guard.as_mut() {
                st.progress_pct = pct;
                st.waiting_for_gameplay = false;
                st.message = format!(
                    "Midiendo partida real ({}/{}s) · GPU {}% · VRAM pico {} MiB (NO cierres el juego)",
                    elapsed_s,
                    duration,
                    nv.util_pct.unwrap_or(0),
                    vram_peak
                );
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }

    // Give MangoHud / PresentMon 2 seconds to flush final CSV lines to disk
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;

    #[cfg(target_os = "windows")]
    if let Some(mut child) = presentmon_child.take() {
        let _ = child.wait();
    }

    let gpu_avg = if !gpu_utils.is_empty() {
        (gpu_utils.iter().sum::<f64>() / gpu_utils.len() as f64 * 10.0).round() / 10.0
    } else {
        0.0
    };

    #[cfg(target_os = "linux")]
    let frame_stats = newest_csv_after(&watch_dirs, wait_started)
        .and_then(|csv| parse_mangohud_csv_file(&csv));
    #[cfg(target_os = "windows")]
    let frame_stats = parse_presentmon_csv(&presentmon_csv);

    let (fps_avg, fps_1_low, frametime_ms, samples, source) = match frame_stats {
        Some((avg, low, ft, n)) => (
            avg,
            low,
            ft,
            n,
            if cfg!(windows) {
                "presentmon+nvidia-smi".to_string()
            } else {
                "mangohud+nvidia-smi".to_string()
            },
        ),
        None => (
            0.0,
            0.0,
            0.0,
            gpu_utils.len(),
            "nvidia-smi (usa F9 dentro del juego para capturar también CSV de FPS/1% Low)".to_string(),
        ),
    };

    let metrics = TelemetryMetrics {
        fps_avg,
        fps_1_low,
        frametime_ms,
        gpu_util_avg: gpu_avg,
        vram_peak_mib: vram_peak,
        temp_peak_c: temp_peak,
        samples,
        source,
        duration_secs: duration,
    };

    if let Ok(mut guard) = bench_state.lock() {
        if let Some(st) = guard.as_mut() {
            st.progress_pct = pct_end;
            st.running = !finish_running;
            st.waiting_for_gameplay = false;
            st.message = format!(
                "Captura {} lista · GPU {}% · VRAM pico {} MiB{}",
                phase,
                metrics.gpu_util_avg,
                metrics.vram_peak_mib,
                if metrics.fps_avg > 0.0 {
                    format!(" · {} FPS (1% Low {})", metrics.fps_avg, metrics.fps_1_low)
                } else {
                    String::new()
                }
            );
        }
    }

    Ok((metrics, idle_vram))
}

fn ensure_backup(path: &Path) -> Result<String, String> {
    let bak = PathBuf::from(format!("{}.hermes.bak", path.display()));
    if !bak.exists() && path.exists() {
        fs::copy(path, &bak).map_err(|e| format!("Error creando respaldo {}: {e}", bak.display()))?;
    }
    Ok(bak.to_string_lossy().to_string())
}

fn upsert_ini_key(content: &str, key: &str, new_val: &str) -> (String, Option<String>) {
    let mut found = false;
    let mut old_val = None;
    let mut lines: Vec<String> = content
        .lines()
        .map(|line| {
            let trimmed = line.trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                if k.trim().eq_ignore_ascii_case(key) {
                    found = true;
                    old_val = Some(v.trim().to_string());
                    return format!("{}={}", k.trim(), new_val);
                }
            }
            line.to_string()
        })
        .collect();

    if !found {
        lines.push(format!("{}={}", key, new_val));
    }
    (lines.join("\n") + "\n", old_val)
}

fn upsert_xml_tag(content: &str, tag: &str, new_val: &str) -> (String, Option<String>) {
    let pattern = format!(r"<{0}>([^<]*)</{0}>", regex::escape(tag));
    if let Ok(re) = Regex::new(&pattern) {
        if let Some(cap) = re.captures(content) {
            let old = cap[1].trim().to_string();
            let replaced = re
                .replace(content, format!("<{0}>{1}</{0}>", tag, new_val))
                .to_string();
            return (replaced, Some(old));
        }
    }
    (content.to_string(), None)
}

pub fn apply_real_optimization(
    db: &Database,
    game: &GameEntry,
    mut run: OptimizerRun,
) -> Result<OptimizerRun, String> {
    let nv = query_nvidia();
    let vram_total = nv.vram_total_mib.unwrap_or(4096);
    let safe_vram_limit = ((vram_total as f64) * 0.85) as u64; // ~3481 MiB on 4 GB GTX 1650

    let (engine, configs) = probe_game_configs(game);
    run.engine = engine.clone();

    // Diagnose real bottleneck from measured baseline (or hardware ceiling if not yet measured)
    let (bottleneck, vram_tight, gpu_tight, stutter_tight) = match &run.baseline {
        Some(m) => {
            let vt = m.vram_peak_mib >= safe_vram_limit;
            let gt = m.gpu_util_avg >= 92.0 && (m.fps_avg == 0.0 || m.fps_avg < run.target_fps as f64);
            let st = m.fps_avg > 0.0 && m.fps_1_low < (m.fps_avg * 0.68);
            let label = if vt && gt {
                format!(
                    "Saturación VRAM ({} / {} MiB) + GPU al {:.0}%",
                    m.vram_peak_mib, vram_total, m.gpu_util_avg
                )
            } else if vt {
                format!("Límite de VRAM ({} / {} MiB)", m.vram_peak_mib, vram_total)
            } else if gt {
                format!(
                    "Cuello GPU ({:.0}% uso · {:.1} FPS < objetivo {} FPS)",
                    m.gpu_util_avg, m.fps_avg, run.target_fps
                )
            } else if st {
                format!(
                    "Stuttering / Frametime irregular (1% Low {:.1} vs {:.1} FPS)",
                    m.fps_1_low, m.fps_avg
                )
            } else {
                "Equilibrado — Ajuste fino de eficiencia y estabilidad sin pérdida visual".to_string()
            };
            (label, vt, gt, st)
        }
        None => (
            format!(
                "Perfil preventivo por hardware real ({} · {} MiB VRAM)",
                nv.name, vram_total
            ),
            vram_total <= 4096,
            true,
            true,
        ),
    };

    run.bottleneck = bottleneck;
    run.diffs.clear();
    run.backup_files.clear();
    run.notes.clear();

    for cfg in configs {
        let p = PathBuf::from(&cfg.path);
        match cfg.format.as_str() {
            "ini" if cfg.engine == "Unreal Engine" => {
                if !p.exists() {
                    continue;
                }
                let bak = ensure_backup(&p)?;
                run.backup_files.push(bak);
                let mut content = fs::read_to_string(&p).map_err(|e| e.to_string())?;

                // Quality-preserving tuning: keep sg.TextureQuality & sg.ViewDistanceQuality high whenever possible!
                let mut plan: Vec<(&str, &str, &str)> = vec![
                    ("sg.PostProcessQuality", "1", "Reduce bloom/motion blur costoso sin perder nitidez"),
                    ("sg.FoliageQuality", if gpu_tight { "1" } else { "2" }, "Alivia carga de geometría en GPU"),
                    ("sg.EffectsQuality", if gpu_tight { "1" } else { "2" }, "Evita caídas de FPS en partículas"),
                    ("sg.ShadingQuality", "2", "Preserva iluminación moderna con menos costo"),
                    ("sg.AntiAliasingQuality", "2", "AA limpio sin sobre-muestreo costoso"),
                ];
                if vram_tight {
                    plan.push(("sg.ShadowQuality", "1", "Recorta mapas de sombra para bajar pico de VRAM (<3.5 GB)"));
                    plan.push(("sg.GlobalIlluminationQuality", "1", "Evita desborde de VRAM y stutter en 4 GB"));
                    plan.push(("sg.TextureQuality", "2", "Texturas Altas controladas dentro del margen de 4 GB VRAM"));
                } else {
                    plan.push(("sg.ShadowQuality", "2", "Sombras nítidas equilibradas"));
                    plan.push(("sg.TextureQuality", "3", "Preserva máxima nitidez de texturas"));
                }
                if gpu_tight {
                    plan.push(("sg.ResolutionQuality", "88.000000", "Escalado interno sutil (~88%) para ganar ~20% FPS con mínima pérdida"));
                }

                let tight = vram_tight || gpu_tight;
                for (k, v, reason) in plan {
                    let (updated, old) = upsert_ini_key(&content, k, v);
                    let prev = old.unwrap_or_else(|| "(no definido)".to_string());
                    if should_apply_setting(&prev, v, tight) {
                        content = updated;
                        run.diffs.push(ConfigDiffEntry {
                            file: cfg.path.clone(),
                            key: k.to_string(),
                            before: prev,
                            after: v.to_string(),
                            reason: reason.to_string(),
                        });
                    }
                }
                fs::write(&p, content).map_err(|e| e.to_string())?;
            }
            "xml" if cfg.engine == "FromSoftware Engine" => {
                if !p.exists() {
                    continue;
                }
                let bak = ensure_backup(&p)?;
                run.backup_files.push(bak);
                let (mut content, is_utf16, has_bom) = read_text_auto(&p)?;

                let vram_gb_label = format!("{:.0} GB", (vram_total as f64) / 1024.0);
                let rt_reason = format!("Desactiva Ray Tracing para priorizar fluidez ({} VRAM)", vram_gb_label);
                let sh_reason = format!("Controla uso de VRAM (<{} MiB) y estabiliza frametime", safe_vram_limit);
                let tx_reason = format!("Ajusta texturas a la VRAM disponible ({})", vram_gb_label);
                let mut plan: Vec<(&str, &str, String)> = vec![
                    ("VolumetricEffectQuality", "DISABLE", "Evita caídas de FPS en niebla manteniendo nitidez".to_string()),
                    ("VolumetricQuality", "LOW", "Reduce carga de VRAM y GPU manteniendo atmósfera".to_string()),
                    ("ShadowQuality", if vram_tight { "LOW" } else { "MEDIUM" }, sh_reason),
                    ("EffectsQuality", if vram_tight || gpu_tight { "LOW" } else { "MEDIUM" }, "Evita tirones en partículas y combates".to_string()),
                    ("SSAO", "LOW", "Reduce costo de oclusión ambiental con impacto visual mínimo".to_string()),
                    ("DepthOfField", "DISABLE", "Mayor nitidez visual y menos costo de post-proceso".to_string()),
                    ("MotionBlur", "DISABLE", "Imagen más nítida en movimiento".to_string()),
                    ("GrassQuality", if vram_tight || gpu_tight { "LOW" } else { "MEDIUM" }, "Estabiliza el 1% low en zonas abiertas".to_string()),
                    ("TextureQuality", if vram_tight { "MEDIUM" } else { "HIGH" }, tx_reason),
                ];
                if vram_total <= 8192 || vram_tight || gpu_tight {
                    plan.insert(0, ("RayTracingQuality", "OFF", rt_reason));
                }
                let tight = vram_tight || gpu_tight;
                for (tag, val, reason) in plan {
                    let (updated, old) = upsert_xml_tag(&content, tag, val);
                    if let Some(prev) = old {
                        if should_apply_setting(&prev, val, tight) {
                            content = updated;
                            run.diffs.push(ConfigDiffEntry {
                                file: cfg.path.clone(),
                                key: tag.to_string(),
                                before: prev,
                                after: val.to_string(),
                                reason,
                            });
                        }
                    }
                }
                write_text_auto(&p, &content, is_utf16, has_bom)?;
            }
            "generic_ini" => {
                if !p.exists() {
                    continue;
                }
                let (mut content, is_utf16, has_bom) = read_text_auto(&p)?;
                let existing = parse_ini_values(&content);
                let mut changed = false;
                let mut backed_up = false;

                let mut keys: Vec<String> = existing.keys().cloned().collect();
                keys.sort();
                for orig_key in keys {
                    if let Some(cur_val) = existing.get(&orig_key) {
                        if let Some((new_val, reason)) =
                            suggest_generic_ini_value(&orig_key, cur_val, vram_tight, gpu_tight)
                        {
                            if new_val != *cur_val {
                                if !backed_up {
                                    let bak = ensure_backup(&p)?;
                                    run.backup_files.push(bak);
                                    backed_up = true;
                                }
                                let (updated, old) = upsert_ini_key(&content, &orig_key, &new_val);
                                content = updated;
                                changed = true;
                                run.diffs.push(ConfigDiffEntry {
                                    file: cfg.path.clone(),
                                    key: orig_key,
                                    before: old.unwrap_or_else(|| cur_val.clone()),
                                    after: new_val,
                                    reason: reason.to_string(),
                                });
                            }
                        }
                    }
                }
                if changed {
                    write_text_auto(&p, &content, is_utf16, has_bom)?;
                }
            }
            "dxvk" => {
                #[cfg(target_os = "linux")]
                {
                    if p.exists() {
                        let bak = ensure_backup(&p)?;
                        run.backup_files.push(bak);
                    }
                    let mut content = fs::read_to_string(&p).unwrap_or_default();
                    let threads = std::thread::available_parallelism()
                        .map(|n| (n.get() / 2).clamp(2, 8))
                        .unwrap_or(4)
                        .to_string();
                    let max_vram_str = ((vram_total as f64 * 0.875).round() as u64).to_string();
                    let mut plan: Vec<(&str, String, String)> = vec![
                        ("dxvk.enableStateCache", "True".to_string(), "Elimina tirones por compilación repetida de shaders".to_string()),
                        ("dxvk.numCompilerThreads", threads, "Aprovecha hilos reales de la CPU para compilar shaders".to_string()),
                    ];
                    // Only cache dynamic DX11 resources on >6 GB VRAM GPUs (prevents VRAM bloat on 4 GB cards)
                    if vram_total > 6144 {
                        plan.push(("d3d11.cachedDynamicResources", "a".to_string(), "Acelera buffers dinámicos en DirectX 11 (>6 GB VRAM)".to_string()));
                    }
                    if vram_total <= 6144 {
                        plan.push((
                            "dxgi.maxDeviceMemory",
                            max_vram_str,
                            format!("Protege el margen de {} MiB de VRAM para evitar swaps a RAM", vram_total),
                        ));
                    }
                    if stutter_tight {
                        plan.push(("dxvk.maxFrameLatency", "1".to_string(), "Reduce latencia de entrada y estabiliza frametime".to_string()));
                    }
                    for (k, v, reason) in plan {
                        let (updated, old) = upsert_ini_key(&content, k, &v);
                        let prev = old.unwrap_or_else(|| "(defecto DXVK)".to_string());
                        if prev != v {
                            content = updated;
                            run.diffs.push(ConfigDiffEntry {
                                file: cfg.path.clone(),
                                key: k.to_string(),
                                before: prev,
                                after: v,
                                reason,
                            });
                        }
                    }
                    if let Some(parent) = p.parent() {
                        if parent.exists() {
                            fs::write(&p, content).map_err(|e| e.to_string())?;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // Apply verified runtime launch optimizations in Hermes DB for this game
    #[allow(unused_mut)]
    let mut env_parts: Vec<&str> = Vec::new();
    let is_nvidia_gpu = nv.name.to_lowercase().contains("nvidia");
    #[cfg(target_os = "linux")]
    if game.platform != "sandbox" {
        env_parts.push("PROTON_NO_ESYNC=0");
        env_parts.push("PROTON_NO_FSYNC=0");
        if is_nvidia_gpu {
            env_parts.push("PROTON_ENABLE_NVAPI=1");
            env_parts.push("__GL_SHADER_DISK_CACHE=1");
            env_parts.push("__GL_SHADER_DISK_CACHE_SKIP_CLEANUP=1");
            env_parts.push("__GL_THREADED_OPTIMIZATIONS=1");
            env_parts.push("VKD3D_CONFIG=no_upload_hsync");
            run.notes.push("GameMode habilitado + caché persistente de shaders NVIDIA + Fsync/NVAPI.".to_string());
        } else {
            env_parts.push("MESA_SHADER_CACHE_MAX_SIZE=12G");
            run.notes.push("GameMode habilitado + caché ampliada de shaders Mesa/Vulkan + Fsync.".to_string());
        }
    }
    #[cfg(target_os = "windows")]
    {
        let _ = is_nvidia_gpu;
        // Universal Windows Fallback (no Admin/UAC needed): High-Performance GPU preference + Game Mode
        if let Some(dir) = &game.install_dir {
            if let Some(exe_path) = find_main_game_exe_windows(dir) {
                let exe_str = exe_path.to_string_lossy().to_string();
                let ok = cmd_quiet("reg")
                    .args([
                        "add",
                        r"HKCU\Software\Microsoft\DirectX\UserGpuPreferences",
                        "/v",
                        &exe_str,
                        "/t",
                        "REG_SZ",
                        "/d",
                        "GpuPreference=2;",
                        "/f",
                    ])
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                if ok {
                    run.diffs.push(ConfigDiffEntry {
                        file: "Windows DirectX GPU Preference (HKCU)".to_string(),
                        key: exe_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("game.exe")
                            .to_string(),
                        before: "Auto".to_string(),
                        after: "GpuPreference=2 (Alto rendimiento)".to_string(),
                        reason: "Fuerza GPU dedicada al máximo rendimiento sin permisos de Admin".to_string(),
                    });
                }
            }
        }
        let _ = cmd_quiet("reg")
            .args([
                "add",
                r"HKCU\Software\Microsoft\GameBar",
                "/v",
                "AutoGameModeEnabled",
                "/t",
                "REG_DWORD",
                "/d",
                "1",
                "/f",
            ])
            .status();
        run.notes.push(format!(
            "Perfil ajustado para {} ({} MiB VRAM) + GPU Alto Rendimiento + Modo Juego Windows.",
            if nv.name.is_empty() { "GPU detectada" } else { &nv.name },
            vram_total
        ));
    }

    let settings = crate::models::GameSettingsUpdate {
        mangohud: game.mangohud,
        gamemode: true,
        custom_env: if env_parts.is_empty() {
            game.custom_env.clone()
        } else {
            Some(env_parts.join(" "))
        },
    };
    db.save_game_settings(&game.id, &settings);

    run.status = "tuned".to_string();
    if run.created_at.is_empty() {
        run.created_at = Utc::now().to_rfc3339();
    }
    db.save_optimizer_run(&run);
    Ok(run)
}

fn snapshot_pids() -> std::collections::HashSet<u32> {
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All);
    sys.processes().keys().map(|p| p.as_u32()).collect()
}

fn cleanup_spawned_game_processes(before_pids: &std::collections::HashSet<u32>) {
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All);
    for (pid, proc_info) in sys.processes() {
        let raw_pid = pid.as_u32();
        if before_pids.contains(&raw_pid) {
            continue;
        }
        let nm = proc_info.name().to_string_lossy().to_lowercase();
        // Never touch Hermes, Steam client, desktop shell, Tailscale, or SSH
        if nm.contains("hermes")
            || nm == "steam"
            || nm == "steamwebhelper"
            || nm.contains("tailscale")
            || nm.contains("sshd")
            || nm.contains("python")
            || nm.contains("webkit")
            || nm.contains("msedge")
        {
            continue;
        }
        if nm.ends_with(".exe")
            || nm.contains("wine")
            || nm.contains("proton")
            || nm.contains("pressure-vessel")
            || nm.contains("reaper")
            || nm.contains("bwrap")
            || nm.contains("gamemoderun")
        {
            let _ = proc_info.kill();
        }
    }
}

fn set_auto_progress(
    bench_state: &Arc<Mutex<Option<ActiveBenchmarkState>>>,
    run_id: &str,
    phase: &str,
    pct: u8,
    msg: impl Into<String>,
    running: bool,
) {
    if let Ok(mut guard) = bench_state.lock() {
        *guard = Some(ActiveBenchmarkState {
            run_id: run_id.to_string(),
            phase: phase.to_string(),
            progress_pct: pct,
            message: msg.into(),
            running,
            waiting_for_gameplay: false,
        });
    }
}

pub async fn run_full_auto_optimize(
    db: Arc<Database>,
    paths: Arc<HermesPaths>,
    game: GameEntry,
    run_id: String,
    target_fps: u32,
    run_benchmark: bool,
    bench_state: Arc<Mutex<Option<ActiveBenchmarkState>>>,
    control: Arc<OptimizerControl>,
) {
    control.reset();

    // STAGE 1: Probe real engine & config files
    set_auto_progress(
        &bench_state,
        &run_id,
        "probe",
        10,
        format!("Etapa 1/4 · Escaneando motor y archivos reales de {}...", game.title),
        true,
    );

    let (engine, _configs) = probe_game_configs(&game);
    let mut run = OptimizerRun {
        id: run_id.clone(),
        game_id: game.id.clone(),
        game_title: game.title.clone(),
        engine,
        target_fps,
        bottleneck: String::new(),
        status: "probed".to_string(),
        baseline: None,
        verified: None,
        diffs: vec![],
        backup_files: vec![],
        notes: vec![],
        created_at: Utc::now().to_rfc3339(),
    };
    db.save_optimizer_run(&run);

    // STAGE 2: Real gameplay baseline pass (opens game, waits for F9/button, NEVER kills your game!)
    if run_benchmark {
        let baseline_res = run_live_telemetry_capture(
            db.clone(),
            paths.clone(),
            game.clone(),
            run_id.clone(),
            "baseline".to_string(),
            30,
            true,
            bench_state.clone(),
            control.clone(),
            (15, 48),
            false,
        )
        .await;

        match baseline_res {
            Ok((m, idle_vram)) => {
                run.baseline = Some(m.clone());
                // Anti-ghost guard: refuse to apply blind/ghost configs if we saw neither real FPS nor real 3D GPU/VRAM load!
                let looks_like_menu_or_idle =
                    m.fps_avg == 0.0 && m.gpu_util_avg < 40.0 && m.vram_peak_mib < idle_vram.saturating_add(400);
                if looks_like_menu_or_idle {
                    run.status = "aborted_no_gameplay".to_string();
                    run.bottleneck = "No se detectó carga 3D de partida real (parece menú o pantalla sin render). No se aplicaron ajustes fantasma.".to_string();
                    db.save_optimizer_run(&run);
                    set_auto_progress(
                        &bench_state,
                        &run_id,
                        "error",
                        100,
                        "Abortado por seguridad: carga 3D muy baja (parece menú). Entra a una partida real y pulsa F9 para medir de verdad.",
                        false,
                    );
                    return;
                }
                run.status = "baseline_ready".to_string();
                db.save_optimizer_run(&run);
            }
            Err(e) => {
                run.status = "cancelled".to_string();
                db.save_optimizer_run(&run);
                set_auto_progress(&bench_state, &run_id, "error", 100, e, false);
                return;
            }
        }
    }

    // STAGE 3: Diagnose real gameplay bottleneck, create .hermes.bak backups, and tune config files
    set_auto_progress(
        &bench_state,
        &run_id,
        "apply",
        if run_benchmark { 56 } else { 70 },
        "Etapa 3/4 · Diagnosticando cuello real medido en partida y aplicando ajustes con respaldo .hermes.bak...",
        true,
    );

    match apply_real_optimization(&db, &game, run.clone()) {
        Ok(tuned) => {
            run = tuned;
        }
        Err(e) => {
            set_auto_progress(
                &bench_state,
                &run_id,
                "error",
                100,
                format!("Error aplicando ajustes: {e}"),
                false,
            );
            return;
        }
    }

    // STAGE 4: Verification re-measurement pass — NEVER kills the game; waits for user to reload/play & press F9!
    if run_benchmark {
        notify_user(
            "Hermes · Mejoras aplicadas",
            "Configuraciones optimizadas guardadas (.hermes.bak). Reinicia el juego para cargar los cambios y pulsa F9 en partida para verificar 30s.",
        );
        let refreshed_game = library::scan_all_games(&db, &paths)
            .into_iter()
            .find(|g| g.id == game.id)
            .unwrap_or(game.clone());

        let verify_res = run_live_telemetry_capture(
            db.clone(),
            paths.clone(),
            refreshed_game,
            run_id.clone(),
            "verify".to_string(),
            30,
            false, // Do NOT kill or duplicate-launch while user is in-game; user reloads when ready and presses F9/button!
            bench_state.clone(),
            control.clone(),
            (64, 96),
            false,
        )
        .await;

        if let Ok((m, _)) = verify_res {
            run.verified = Some(m);
            run.status = "verified".to_string();
            db.save_optimizer_run(&run);
        }
    }

    notify_user(
        "Hermes · Optimización completada",
        &format!("{} optimizado con {} ajuste(s) y respaldo .hermes.bak.", run.game_title, run.diffs.len()),
    );
    set_auto_progress(
        &bench_state,
        &run_id,
        "done",
        100,
        format!(
            "Optimización real completada para {} ({} parámetro(s) ajustado(s) con respaldo .hermes.bak).",
            run.game_title,
            run.diffs.len()
        ),
        false,
    );
}

pub fn revert_optimization(db: &Database, run_id: &str) -> Result<OptimizerRun, String> {
    let mut run = db
        .get_optimizer_run(run_id)
        .ok_or_else(|| "Ejecución del optimizador no encontrada.".to_string())?;

    let mut restored = 0usize;
    for bak_str in &run.backup_files {
        let bak = Path::new(bak_str);
        if bak.exists() {
            let orig_str = bak_str.trim_end_matches(".hermes.bak");
            fs::copy(bak, orig_str).map_err(|e| format!("Error restaurando {orig_str}: {e}"))?;
            restored += 1;
        }
    }

    // Remove newly created dxvk.conf if it had no backup
    for diff in &run.diffs {
        if diff.file.ends_with("dxvk.conf") {
            let bak = format!("{}.hermes.bak", diff.file);
            if !Path::new(&bak).exists() && Path::new(&diff.file).exists() {
                let _ = fs::remove_file(&diff.file);
            }
        }
    }

    run.status = "reverted".to_string();
    run.notes.push(format!(
        "Configuración original restaurada con éxito ({} archivo(s) recuperado(s) desde .hermes.bak).",
        restored
    ));
    db.save_optimizer_run(&run);
    Ok(run)
}
