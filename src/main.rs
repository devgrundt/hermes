#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod compat;
mod db;
mod hardware;
mod library;
mod models;
mod optimizer;
mod paths;
mod quarantine;
mod updater;
mod windows_mode;

use axum::{
    extract::{Path as AxumPath, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use chrono::Utc;
use db::Database;
use models::{GameSettingsUpdate, OptimizerRun, QuarantineJob, SystemStatus};
use optimizer::{ActiveBenchmarkState, OptimizerControl};
use paths::HermesPaths;
use quarantine::ActiveJobsMap;
use rand::RngCore;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

const INDEX_HTML: &str = include_str!("../web/index.html");
const STYLES_CSS: &str = include_str!("../web/styles.css");
const APP_JS: &str = include_str!("../web/app.js");
const ICON_SVG: &str = include_str!("../web/hermes-icon.svg");

struct AppState {
    token: String,
    db: Arc<Database>,
    paths: Arc<HermesPaths>,
    bench_state: Arc<Mutex<Option<ActiveBenchmarkState>>>,
    opt_control: Arc<OptimizerControl>,
    q_jobs: ActiveJobsMap,
    last_heartbeat_ms: Arc<std::sync::atomic::AtomicU64>,
    shutdown_flag: Arc<std::sync::atomic::AtomicBool>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

async fn api_heartbeat(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    state
        .last_heartbeat_ms
        .store(now_ms(), std::sync::atomic::Ordering::SeqCst);
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct ShutdownQuery {
    token: Option<String>,
}

async fn api_shutdown(
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<ShutdownQuery>,
    State(state): State<Arc<AppState>>,
) -> StatusCode {
    let hdr_tok = headers
        .get("x-hermes-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let q_tok = q.token.as_deref().unwrap_or("");
    if hdr_tok == state.token || q_tok == state.token {
        state
            .shutdown_flag
            .store(true, std::sync::atomic::Ordering::SeqCst);
        StatusCode::OK
    } else {
        StatusCode::UNAUTHORIZED
    }
}

fn check_auth(headers: &HeaderMap, state: &AppState) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    let provided = headers
        .get("x-hermes-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if provided == state.token {
        Ok(())
    } else {
        Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Token de sesión inválido" })),
        ))
    }
}

async fn serve_index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn serve_css() -> Response {
    ([("content-type", "text/css; charset=utf-8")], STYLES_CSS).into_response()
}

async fn serve_js() -> Response {
    (
        [("content-type", "application/javascript; charset=utf-8")],
        APP_JS,
    )
        .into_response()
}

async fn serve_icon() -> Response {
    ([("content-type", "image/svg+xml")], ICON_SVG).into_response()
}

async fn api_update_check(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let res = tokio::task::spawn_blocking(updater::check_for_updates)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;
    match res {
        Ok(info) => Ok(Json(serde_json::to_value(info).unwrap_or_default())),
        Err(e) => Err((StatusCode::BAD_GATEWAY, Json(json!({ "error": e })))),
    }
}

async fn api_update_apply(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let res = tokio::task::spawn_blocking(updater::apply_update)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;
    match res {
        Ok(msg) => Ok(Json(json!({ "ok": true, "message": msg }))),
        Err(e) => Err((StatusCode::BAD_REQUEST, Json(json!({ "error": e })))),
    }
}

async fn api_hardware(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let snap = tokio::task::spawn_blocking(hardware::collect_snapshot)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;
    Ok(Json(serde_json::to_value(snap).unwrap_or_default()))
}

async fn api_system(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Result<Json<SystemStatus>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let p = state.paths.clone();
    let status = tokio::task::spawn_blocking(move || {
        let win_efi = windows_mode::detect_windows_efi_id();
        let has_mangohud = !cfg!(windows) && Path::new("/usr/bin/mangohud").exists();
        let has_gamemode = !cfg!(windows) && Path::new("/usr/games/gamemoderun").exists();
        let has_clamav = !cfg!(windows) && Path::new("/usr/bin/clamscan").exists();
        let has_bwrap = !cfg!(windows) && Path::new("/usr/bin/bwrap").exists();
        let ubi_ok = if cfg!(windows) {
            library::find_ubisoft_exe_windows().is_some()
        } else {
            p.ubisoft_prefix_dir
                .join("pfx/drive_c/Program Files (x86)/Ubisoft/Ubisoft Game Launcher/UbisoftConnect.exe")
                .exists()
        };
        let has_console_scripts = !cfg!(windows)
            && dirs::home_dir()
                .map(|h| h.join(".local/bin/jugar-gtav-online").exists())
                .unwrap_or(false);
        let hostname = sysinfo::System::host_name().unwrap_or_else(|| "PC".to_string());
        let heroic_importable = if cfg!(windows) {
            false
        } else {
            dirs::home_dir()
                .map(|h| {
                    h.join(".var/app/com.heroicgameslauncher.hgl/config/heroic/legendaryConfig/legendary/user.json").exists()
                        || h.join(".config/heroic/legendaryConfig/legendary/user.json").exists()
                })
                .unwrap_or(false)
        };
        let pending_handoff = windows_mode::read_pending_handoff(&p);
        SystemStatus {
            os: sysinfo::System::long_os_version().unwrap_or_else(|| {
                if cfg!(windows) {
                    "Windows".to_string()
                } else {
                    "Linux".to_string()
                }
            }),
            hostname,
            is_windows: cfg!(windows),
            data_dir: p.data_dir.to_string_lossy().to_string(),
            shared_bridge_dir: p
                .shared_bridge_dir
                .as_ref()
                .map(|x| x.to_string_lossy().to_string()),
            has_legendary: p.legendary_bin().is_some(),
            has_mangohud,
            has_gamemode,
            has_clamav,
            has_bwrap,
            has_presentmon: p.presentmon_bin().is_some(),
            has_windows_efi: win_efi.is_some(),
            has_console_scripts,
            windows_efi_id: win_efi,
            ubisoft_configured: ubi_ok,
            heroic_importable,
            pending_handoff,
        }
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;

    Ok(Json(status))
}

async fn api_games(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let db = state.db.clone();
    let paths = state.paths.clone();
    let games = tokio::task::spawn_blocking(move || library::scan_all_games(&db, &paths))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;
    Ok(Json(json!({ "games": games })))
}

async fn api_save_game_settings(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    AxumPath(game_id): AxumPath<String>,
    Json(body): Json<GameSettingsUpdate>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    state.db.save_game_settings(&game_id, &body);
    Ok(Json(json!({ "ok": true })))
}

async fn api_launch_game(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    AxumPath(game_id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let db = state.db.clone();
    let paths = state.paths.clone();
    let res = tokio::task::spawn_blocking(move || {
        let games = library::scan_all_games(&db, &paths);
        let game = games
            .into_iter()
            .find(|g| g.id == game_id)
            .ok_or_else(|| "Juego no encontrado en la biblioteca.".to_string())?;
        library::launch_game(&db, &paths, &game, None)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;

    match res {
        Ok(msg) => Ok(Json(json!({ "ok": true, "message": msg }))),
        Err(e) => Err((StatusCode::BAD_REQUEST, Json(json!({ "error": e })))),
    }
}

async fn api_sync_compat(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let awacy_count = compat::ensure_anticheat_db(state.db.clone(), true)
        .await
        .unwrap_or(0);

    let db = state.db.clone();
    let paths = state.paths.clone();
    let games = tokio::task::spawn_blocking(move || library::scan_all_games(&db, &paths))
        .await
        .unwrap_or_default();

    // Resolve unknown Steam names first (top 40)
    let unknown_ids: Vec<String> = games
        .iter()
        .filter(|g| g.platform == "steam" && g.title.starts_with("Steam #"))
        .map(|g| g.store_id.clone())
        .collect();
    let resolved_names = library::resolve_unknown_steam_names(state.db.clone(), unknown_ids).await;

    // Fetch ProtonDB for installed + top played Steam games
    let steam_batch: Vec<(String, String, bool)> = games
        .iter()
        .filter(|g| g.platform == "steam")
        .take(50)
        .map(|g| {
            let native = g.protondb_tier.as_deref() == Some("native");
            (g.store_id.clone(), g.title.clone(), native)
        })
        .collect();
    let pdb_count = compat::refresh_protondb_for_steam(state.db.clone(), steam_batch).await;

    Ok(Json(json!({
        "ok": true,
        "message": format!(
            "Sincronizado: {} juegos Anti-Cheat, {} nombres Steam, {} perfiles ProtonDB.",
            awacy_count, resolved_names, pdb_count
        )
    })))
}

// ---------------- EPIC MULTI-ACCOUNT ----------------

#[derive(Deserialize)]
struct AddEpicReq {
    label: String,
    auth_code: Option<String>,
    #[serde(default)]
    import_heroic: bool,
}

async fn api_list_epic(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let accounts = state.db.list_epic_accounts();
    Ok(Json(json!({ "accounts": accounts })))
}

async fn api_add_epic(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Json(body): Json<AddEpicReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let db = state.db.clone();
    let paths = state.paths.clone();
    let res = tokio::task::spawn_blocking(move || {
        library::add_epic_account(&db, &paths, &body.label, body.auth_code.as_deref(), body.import_heroic)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;

    match res {
        Ok(acc) => Ok(Json(json!({ "ok": true, "account": acc }))),
        Err(e) => Err((StatusCode::BAD_REQUEST, Json(json!({ "error": e })))),
    }
}

async fn api_sync_epic(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let db = state.db.clone();
    let paths = state.paths.clone();
    let res = tokio::task::spawn_blocking(move || library::sync_epic_account(&db, &paths, &id))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;

    match res {
        Ok(n) => Ok(Json(json!({ "ok": true, "message": format!("Cuenta sincronizada ({n} juegos encontrados).") }))),
        Err(e) => Err((StatusCode::BAD_REQUEST, Json(json!({ "error": e })))),
    }
}

async fn api_delete_epic(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    state.db.delete_epic_account(&id);
    Ok(Json(json!({ "ok": true })))
}

async fn api_launch_ubisoft(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let paths = state.paths.clone();
    let res = tokio::task::spawn_blocking(move || library::launch_ubisoft_client(&paths))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;
    match res {
        Ok(msg) => Ok(Json(json!({ "ok": true, "message": msg }))),
        Err(e) => Err((StatusCode::BAD_REQUEST, Json(json!({ "error": e })))),
    }
}

// ---------------- REAL OPTIMIZER ----------------

#[derive(Deserialize)]
struct OptProbeReq {
    game_id: String,
    target_fps: Option<u32>,
}

async fn api_opt_probe(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Json(body): Json<OptProbeReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let db = state.db.clone();
    let paths = state.paths.clone();
    let target_fps = body.target_fps.unwrap_or(60);

    let res = tokio::task::spawn_blocking(move || {
        let games = library::scan_all_games(&db, &paths);
        let game = games
            .into_iter()
            .find(|g| g.id == body.game_id)
            .ok_or_else(|| "Juego no encontrado.".to_string())?;
        let (engine, configs) = optimizer::probe_game_configs(&game);
        let run = OptimizerRun {
            id: uuid::Uuid::new_v4().to_string()[..10].to_string(),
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
        Ok::<_, String>((run, configs))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;

    match res {
        Ok((run, configs)) => Ok(Json(json!({ "run": run, "configs": configs }))),
        Err(e) => Err((StatusCode::BAD_REQUEST, Json(json!({ "error": e })))),
    }
}

#[derive(Deserialize)]
struct OptMeasureReq {
    run_id: String,
    phase: String,
    duration_secs: Option<u64>,
    launch_now: Option<bool>,
}

async fn api_opt_measure(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Json(body): Json<OptMeasureReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let run = state
        .db
        .get_optimizer_run(&body.run_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, Json(json!({ "error": "Sesión no encontrada." }))))?;

    let db = state.db.clone();
    let paths = state.paths.clone();
    let games = library::scan_all_games(&db, &paths);
    let game = games
        .into_iter()
        .find(|g| g.id == run.game_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, Json(json!({ "error": "Juego no encontrado." }))))?;

    let bench_state = state.bench_state.clone();
    let opt_control = state.opt_control.clone();
    let run_id = body.run_id.clone();
    let phase = body.phase.clone();
    let dur = body.duration_secs.unwrap_or(35);
    let launch_now = body.launch_now.unwrap_or(true);

    tokio::spawn(async move {
        if let Ok((metrics, _)) = optimizer::run_live_telemetry_capture(
            db.clone(),
            paths,
            game,
            run_id.clone(),
            phase.clone(),
            dur,
            launch_now,
            bench_state,
            opt_control,
            (10, 100),
            true,
        )
        .await
        {
            if let Some(mut r) = db.get_optimizer_run(&run_id) {
                if phase == "verify" {
                    r.verified = Some(metrics);
                    r.status = "verified".to_string();
                } else {
                    r.baseline = Some(metrics);
                    r.status = "baseline_ready".to_string();
                }
                db.save_optimizer_run(&r);
            }
        }
    });

    Ok(Json(json!({ "ok": true, "message": "Captura de telemetría real iniciada" })))
}

#[derive(Deserialize)]
struct OptAutoReq {
    game_id: String,
    target_fps: Option<u32>,
    #[serde(default = "default_true")]
    run_benchmark: bool,
}

fn default_true() -> bool {
    true
}

async fn api_opt_auto(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Json(body): Json<OptAutoReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let db = state.db.clone();
    let paths = state.paths.clone();
    let games = library::scan_all_games(&db, &paths);
    let game = games
        .into_iter()
        .find(|g| g.id == body.game_id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, Json(json!({ "error": "Juego no encontrado." }))))?;

    let run_id = uuid::Uuid::new_v4().to_string()[..10].to_string();
    let target_fps = body.target_fps.unwrap_or(60);
    let bench_state = state.bench_state.clone();
    let opt_control = state.opt_control.clone();
    let rid = run_id.clone();

    tokio::spawn(async move {
        optimizer::run_full_auto_optimize(
            db,
            paths,
            game,
            rid,
            target_fps,
            body.run_benchmark,
            bench_state,
            opt_control,
        )
        .await;
    });

    Ok(Json(json!({
        "ok": true,
        "run_id": run_id,
        "message": "Optimización real iniciada: entra a una partida real y pulsa F9"
    })))
}

async fn api_opt_trigger(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    state.opt_control.trigger_now.store(true, std::sync::atomic::Ordering::SeqCst);
    Ok(Json(json!({ "ok": true })))
}

async fn api_opt_cancel(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    state.opt_control.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    Ok(Json(json!({ "ok": true })))
}

async fn api_opt_status(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let active = state.bench_state.lock().ok().and_then(|g| g.clone());
    let run = state.db.get_optimizer_run(&run_id);
    let configs = if let Some(r) = &run {
        let games = library::scan_all_games(&state.db, &state.paths);
        games
            .into_iter()
            .find(|g| g.id == r.game_id)
            .map(|g| optimizer::probe_game_configs(&g).1)
            .unwrap_or_default()
    } else {
        vec![]
    };
    Ok(Json(json!({
        "active": active.map(|a| json!({
            "run_id": a.run_id,
            "phase": a.phase,
            "progress_pct": a.progress_pct,
            "message": a.message,
            "running": a.running,
            "waiting_for_gameplay": a.waiting_for_gameplay
        })),
        "run": run,
        "configs": configs
    })))
}

#[derive(Deserialize)]
struct OptApplyReq {
    run_id: String,
}

async fn api_opt_apply(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Json(body): Json<OptApplyReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let db = state.db.clone();
    let paths = state.paths.clone();
    let res = tokio::task::spawn_blocking(move || {
        let run = db
            .get_optimizer_run(&body.run_id)
            .ok_or_else(|| "Sesión no encontrada.".to_string())?;
        let games = library::scan_all_games(&db, &paths);
        let game = games
            .into_iter()
            .find(|g| g.id == run.game_id)
            .ok_or_else(|| "Juego no encontrado.".to_string())?;
        optimizer::apply_real_optimization(&db, &game, run)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;

    match res {
        Ok(run) => Ok(Json(json!({ "ok": true, "run": run }))),
        Err(e) => Err((StatusCode::BAD_REQUEST, Json(json!({ "error": e })))),
    }
}

async fn api_opt_revert(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let db = state.db.clone();
    let res = tokio::task::spawn_blocking(move || optimizer::revert_optimization(&db, &run_id))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;
    match res {
        Ok(run) => Ok(Json(json!({ "ok": true, "run": run }))),
        Err(e) => Err((StatusCode::BAD_REQUEST, Json(json!({ "error": e })))),
    }
}

async fn api_opt_runs(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let runs = state.db.list_optimizer_runs();
    Ok(Json(json!({ "runs": runs })))
}

// ---------------- QUARANTINE ----------------

#[derive(Deserialize)]
struct QuarantineReq {
    source: String,
    source_type: String,
}

async fn api_q_start(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Json(body): Json<QuarantineReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let id = uuid::Uuid::new_v4().to_string()[..10].to_string();
    let job = QuarantineJob {
        id: id.clone(),
        source: body.source.clone(),
        source_type: body.source_type.clone(),
        status: "running".to_string(),
        stage: "Iniciando cuarentena".to_string(),
        progress: 5,
        logs: vec![format!("[{}] Trabajo {} creado", Utc::now().format("%H:%M:%S"), id)],
        sha256: None,
        av_engine: if cfg!(windows) {
            "Windows Defender".to_string()
        } else {
            "ClamAV".to_string()
        },
        av_result: None,
        ioc_hits: vec![],
        sandbox_path: None,
        launcher_cmd: None,
        created_at: Utc::now().to_rfc3339(),
    };

    state.db.save_quarantine_job(&job);
    if let Ok(mut map) = state.q_jobs.lock() {
        map.insert(id.clone(), job.clone());
    }

    let db = state.db.clone();
    let paths = state.paths.clone();
    let jobs = state.q_jobs.clone();
    tokio::spawn(async move {
        quarantine::run_quarantine_pipeline(db, paths, jobs, id, body.source, body.source_type).await;
    });

    Ok(Json(json!({ "ok": true, "job": job })))
}

async fn api_q_job(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    if let Ok(map) = state.q_jobs.lock() {
        if let Some(j) = map.get(&id) {
            return Ok(Json(json!({ "job": j })));
        }
    }
    let found = state
        .db
        .list_quarantine_jobs()
        .into_iter()
        .find(|j| j.id == id);
    match found {
        Some(j) => Ok(Json(json!({ "job": j }))),
        None => Err((StatusCode::NOT_FOUND, Json(json!({ "error": "Trabajo no encontrado" })))),
    }
}

async fn api_q_jobs(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let jobs = state.db.list_quarantine_jobs();
    Ok(Json(json!({ "jobs": jobs })))
}

// ---------------- OS SWITCH / WINDOWS MODE ----------------

#[derive(Deserialize)]
struct OsSwitchReq {
    game_id: Option<String>,
    game_title: Option<String>,
    platform: Option<String>,
    store_id: Option<String>,
}

async fn api_os_switch(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    Json(body): Json<OsSwitchReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    match windows_mode::switch_os(
        &state.paths,
        body.game_id,
        body.game_title,
        body.platform,
        body.store_id,
    ) {
        Ok(msg) => Ok(Json(json!({ "ok": true, "message": msg }))),
        Err(e) => Err((StatusCode::BAD_REQUEST, Json(json!({ "error": e })))),
    }
}

async fn api_handoff_clear(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    windows_mode::clear_handoff(&state.paths);
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize, Default)]
struct GtaConsoleReq {
    game: Option<String>,
}

async fn api_gta_console(
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
    body: Option<Json<GtaConsoleReq>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    check_auth(&headers, &state)?;
    let game = body
        .and_then(|Json(b)| b.game)
        .filter(|g| g == "nightreign" || g == "gtav")
        .unwrap_or_else(|| "gtav".to_string());
    let label = if game == "nightreign" {
        "Elden Ring Nightreign"
    } else {
        "GTA V Online"
    };
    #[cfg(target_os = "linux")]
    {
        let g_clone = game.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1200));
            let _ = std::process::Command::new("/home/snow/.local/bin/jugar-gtav-online")
                .args(["-y", "--game", &g_clone])
                .status();
        });
        Ok(Json(json!({
            "ok": true,
            "message": format!("Activando Modo Consola Puro ({label} + Steam + Discord)... Reiniciando Snow.")
        })))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = label;
        Err((StatusCode::BAD_REQUEST, Json(json!({ "error": "Disponible desde Linux Mint." }))))
    }
}

fn generate_token() -> String {
    let mut bytes = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn spawn_desktop_window(url: &str, data_dir: &Path) -> Option<std::process::Child> {
    #[cfg(target_os = "linux")]
    {
        let _ = data_dir;
        let py_window = r#"
import os, sys, gi
gi.require_version('Gtk', '3.0')
gi.require_version('WebKit2', '4.1')
from gi.repository import Gtk, WebKit2, Gdk

# Force native dark theme for titlebar & GTK popups (<select> dropdowns)
gtk_settings = Gtk.Settings.get_default()
if gtk_settings:
    gtk_settings.set_property('gtk-application-prefer-dark-theme', True)

url = sys.argv[1]
win = Gtk.Window(title='Hermes')
win.set_default_size(1360, 860)
win.set_position(Gtk.WindowPosition.CENTER)
icon_path = os.path.expanduser('~/.local/share/icons/hicolor/scalable/apps/hermes.svg')
if os.path.exists(icon_path):
    try:
        win.set_icon_from_file(icon_path)
    except Exception:
        pass

settings = WebKit2.Settings()
settings.set_enable_javascript(True)
settings.set_enable_developer_extras(False)
settings.set_enable_smooth_scrolling(True)
settings.set_enable_webgl(False)
settings.set_hardware_acceleration_policy(WebKit2.HardwareAccelerationPolicy.ON_DEMAND)

webview = WebKit2.WebView.new_with_settings(settings)
webview.set_background_color(Gdk.RGBA(0.031, 0.043, 0.067, 1.0))
webview.load_uri(url)
win.add(webview)

def _on_close(*_args):
    try:
        webview.terminate_web_process()
    except Exception:
        pass
    try:
        webview.destroy()
    except Exception:
        pass
    Gtk.main_quit()

win.connect('destroy', _on_close)
win.show_all()
Gtk.main()
"#;
        std::process::Command::new("python3")
            .args(["-c", py_window, url])
            .spawn()
            .ok()
    }

    #[cfg(target_os = "windows")]
    {
        let profile = data_dir.join("webview-profile");
        let _ = std::fs::create_dir_all(&profile);
        let edge_candidates = [
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        ];
        for browser in edge_candidates {
            if Path::new(browser).exists() {
                if let Ok(child) = hardware::cmd_quiet(browser)
                    .args([
                        &format!("--app={}", url),
                        &format!("--user-data-dir={}", profile.display()),
                        "--new-window",
                        "--window-size=1360,860",
                        "--no-first-run",
                        "--no-default-browser-check",
                        "--disable-background-mode",
                        "--disable-background-networking",
                        "--disable-features=msEdgeSidebarV2",
                    ])
                    .spawn()
                {
                    return Some(child);
                }
            }
        }
        // Fallback: open default browser
        let _ = hardware::cmd_quiet("cmd").args(["/C", "start", "", url]).spawn();
        None
    }
}

#[cfg(target_os = "windows")]
fn wait_for_windows_ui_close(
    child: Option<std::process::Child>,
    last_hb: Arc<std::sync::atomic::AtomicU64>,
    shutdown_flag: Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::Ordering;
    let boot_ms = now_ms();

    if let Some(mut c) = child {
        // Wait for direct process exit, OR early shutdown beacon from UI
        loop {
            if shutdown_flag.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(250));
                return;
            }
            match c.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(200)),
                Err(_) => break,
            }
        }
        // If Edge ran for >4 seconds and we already saw a heartbeat or it was a real window close, check if UI is still alive
        let elapsed = now_ms().saturating_sub(boot_ms);
        if elapsed > 4000 && shutdown_flag.load(Ordering::SeqCst) {
            return;
        }
    }

    // Edge often hands off the --app window to an existing/boosted process and exits the initial PID in <1s!
    // Stay alive while the UI heartbeat is active (with 15s initial grace period for slow PCs).
    loop {
        if shutdown_flag.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(250));
            return;
        }
        let now = now_ms();
        let hb = last_hb.load(Ordering::SeqCst);
        if hb == 0 {
            // No heartbeat yet: give browser up to 20s to load Hermes UI
            if now.saturating_sub(boot_ms) > 20_000 {
                return;
            }
        } else {
            // Heartbeat was active: if silent for >9s, the window was closed
            if now.saturating_sub(hb) > 9_000 {
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
}

fn cleanup_hermes_only_processes(data_dir: &Path) {
    #[cfg(target_os = "windows")]
    {
        // Close ONLY Edge helper processes belonging to Hermes's isolated webview-profile (never games or user's Edge)
        let profile = data_dir.join("webview-profile").to_string_lossy().replace('\'', "''");
        let ps = format!(
            "Get-CimInstance Win32_Process -Filter \"Name='msedge.exe'\" | Where-Object {{ $_.CommandLine -like '*{}*' }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}",
            profile
        );
        let _ = hardware::cmd_quiet("powershell")
            .args(["-NoProfile", "-Command", &ps])
            .status();
        let _ = hardware::cmd_quiet("taskkill")
            .args(["/F", "/IM", "PresentMon.exe"])
            .status();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = data_dir;
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let headless = args.iter().any(|a| a == "--headless");
    let check_handoff = args.iter().any(|a| a == "--check-handoff");
    let fixed_port: u16 = args
        .windows(2)
        .find(|w| w[0] == "--port")
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(0);

    let paths = Arc::new(HermesPaths::resolve());

    if check_handoff && windows_mode::read_pending_handoff(&paths).is_none() {
        return;
    }

    let db = Arc::new(Database::open(&paths.db_path).expect("Error abriendo base de datos Hermes"));
    let token = generate_token();

    // Background sync of AreWeAntiCheatYet (cached 7 days) + top Steam names without blocking startup
    let bg_db = db.clone();
    let bg_paths = paths.clone();
    tokio::spawn(async move {
        let _ = compat::ensure_anticheat_db(bg_db.clone(), false).await;
        let games = library::scan_all_games(&bg_db, &bg_paths);
        let unknown: Vec<String> = games
            .iter()
            .filter(|g| g.platform == "steam" && g.title.starts_with("Steam #"))
            .map(|g| g.store_id.clone())
            .collect();
        if !unknown.is_empty() {
            let _ = library::resolve_unknown_steam_names(bg_db.clone(), unknown).await;
        }
        let installed_steam: Vec<(String, String, bool)> = games
            .iter()
            .filter(|g| g.platform == "steam" && g.installed)
            .map(|g| (g.store_id.clone(), g.title.clone(), false))
            .collect();
        if !installed_steam.is_empty() {
            let _ = compat::refresh_protondb_for_steam(bg_db.clone(), installed_steam).await;
        }
        let missing_covers: Vec<String> = games
            .iter()
            .filter(|g| g.cover_url.is_none())
            .map(|g| g.title.clone())
            .collect();
        if !missing_covers.is_empty() {
            let _ = library::resolve_missing_covers(bg_db, missing_covers).await;
        }
    });

    let last_heartbeat_ms = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let shutdown_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let state = Arc::new(AppState {
        token: token.clone(),
        db,
        paths: paths.clone(),
        bench_state: Arc::new(Mutex::new(None)),
        opt_control: Arc::new(OptimizerControl::default()),
        q_jobs: Arc::new(Mutex::new(HashMap::new())),
        last_heartbeat_ms: last_heartbeat_ms.clone(),
        shutdown_flag: shutdown_flag.clone(),
    });

    let app = Router::new()
        .route("/", get(serve_index))
        .route("/styles.css", get(serve_css))
        .route("/app.js", get(serve_js))
        .route("/hermes-icon.svg", get(serve_icon))
        .route("/api/hardware", get(api_hardware))
        .route("/api/system", get(api_system))
        .route("/api/games", get(api_games))
        .route("/api/games/:id/settings", post(api_save_game_settings))
        .route("/api/games/:id/launch", post(api_launch_game))
        .route("/api/compat/sync", post(api_sync_compat))
        .route("/api/epic/accounts", get(api_list_epic).post(api_add_epic))
        .route("/api/epic/accounts/:id/sync", post(api_sync_epic))
        .route("/api/epic/accounts/:id", delete(api_delete_epic))
        .route("/api/ubisoft/launch", post(api_launch_ubisoft))
        .route("/api/optimizer/probe", post(api_opt_probe))
        .route("/api/optimizer/auto", post(api_opt_auto))
        .route("/api/optimizer/trigger", post(api_opt_trigger))
        .route("/api/optimizer/cancel", post(api_opt_cancel))
        .route("/api/optimizer/measure", post(api_opt_measure))
        .route("/api/optimizer/status/:id", get(api_opt_status))
        .route("/api/optimizer/apply", post(api_opt_apply))
        .route("/api/optimizer/revert/:id", post(api_opt_revert))
        .route("/api/optimizer/runs", get(api_opt_runs))
        .route("/api/quarantine/start", post(api_q_start))
        .route("/api/quarantine/job/:id", get(api_q_job))
        .route("/api/quarantine/jobs", get(api_q_jobs))
        .route("/api/os/switch", post(api_os_switch))
        .route("/api/os/gta-console", post(api_gta_console))
        .route("/api/os/handoff/clear", post(api_handoff_clear))
        .route("/api/update/check", get(api_update_check))
        .route("/api/update/apply", post(api_update_apply))
        .route("/api/heartbeat", post(api_heartbeat))
        .route("/api/shutdown", post(api_shutdown))
        .with_state(state.clone());

    let addr = SocketAddr::from(([127, 0, 0, 1], fixed_port));
    let listener = TcpListener::bind(addr).await.expect("No se pudo enlazar 127.0.0.1");
    let local_addr = listener.local_addr().unwrap();
    let url = format!("http://{}/?token={}", local_addr, token);

    if headless {
        println!("HERMES_READY {}", url);
        let _ = axum::serve(listener, app).await;
    } else {
        let server_handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let data_dir_clone = paths.data_dir.clone();
        let url_clone = url.clone();
        let opt_ctrl_shutdown = state.opt_control.clone();
        let hb_clone = last_heartbeat_ms.clone();
        let sd_clone = shutdown_flag.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let child = spawn_desktop_window(&url_clone, &data_dir_clone);
            #[cfg(target_os = "windows")]
            {
                wait_for_windows_ui_close(child, hb_clone, sd_clone);
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = (hb_clone, sd_clone);
                if let Some(mut c) = child {
                    let _ = c.wait();
                    let _ = c.kill();
                } else {
                    std::thread::sleep(std::time::Duration::from_secs(3600));
                }
            }
        })
        .await;

        // Clean shutdown of ALL Hermes internal tasks/helpers without touching running games
        opt_ctrl_shutdown
            .cancel
            .store(true, std::sync::atomic::Ordering::SeqCst);
        cleanup_hermes_only_processes(&paths.data_dir);
        server_handle.abort();
        std::process::exit(0);
    }
}
