use crate::compat;
use crate::db::Database;
use crate::hardware::cmd_quiet;
use crate::models::{EpicAccount, GameEntry};
use crate::paths::HermesPaths;
use chrono::Utc;
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

fn is_steam_tool_name(name: &str) -> bool {
    let low = name.to_lowercase();
    low.starts_with("proton ")
        || low.starts_with("proton-")
        || low.starts_with("steam linux runtime")
        || low.starts_with("steamworks common")
        || low.contains("steamvr")
        || low == "spacewar"
}

fn is_steam_tool_id(appid: &str) -> bool {
    matches!(
        appid,
        "228980"
            | "1070560"
            | "1391110"
            | "1493710"
            | "1628350"
            | "1826330"
            | "2348590"
            | "2805730"
            | "1887720"
            | "2180100"
            | "1007"
            | "480"
    )
}

fn find_steam_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    #[cfg(target_os = "linux")]
    {
        if let Some(home) = dirs::home_dir() {
            for rel in [
                ".local/share/Steam",
                ".steam/steam",
                ".var/app/com.valvesoftware.Steam/.local/share/Steam",
            ] {
                let p = home.join(rel);
                if p.join("steamapps").exists() {
                    if let Ok(canon) = fs::canonicalize(&p) {
                        if !roots.contains(&canon) {
                            roots.push(canon);
                        }
                    }
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        for p_str in [
            r"C:\Program Files (x86)\Steam",
            r"C:\Program Files\Steam",
            r"D:\Steam",
            r"D:\SteamLibrary",
        ] {
            let p = PathBuf::from(p_str);
            if p.join("steamapps").exists() && !roots.contains(&p) {
                roots.push(p);
            }
        }
    }
    roots
}

fn extract_steam_library_paths(steam_root: &Path) -> Vec<PathBuf> {
    let mut libs = vec![steam_root.to_path_buf()];
    let vdf_path = steam_root.join("steamapps/libraryfolders.vdf");
    if let Ok(content) = fs::read_to_string(&vdf_path) {
        if let Ok(re) = Regex::new(r#""path"\s+"([^"]+)""#) {
            for cap in re.captures_iter(&content) {
                let raw = cap[1].replace("\\\\", "\\");
                let p = PathBuf::from(&raw);
                if p.join("steamapps").exists() && !libs.contains(&p) {
                    libs.push(p);
                }
            }
        }
    }
    libs
}

fn parse_acf_field(content: &str, key: &str) -> Option<String> {
    let pattern = format!(r#"(?i)"{}"\s+"([^"]+)""#, regex::escape(key));
    let re = Regex::new(&pattern).ok()?;
    re.captures(content).map(|c| c[1].to_string())
}

fn scan_steam_localconfig_apps(steam_root: &Path) -> HashMap<String, u64> {
    let mut apps = HashMap::new();
    let userdata = steam_root.join("userdata");
    if let Ok(entries) = fs::read_dir(&userdata) {
        let re_app = Regex::new(r#""(\d{3,8})"\s*\{([^{}]*)\}"#).ok();
        let re_play = Regex::new(r#""Playtime"\s+"(\d+)""#).ok();
        for entry in entries.flatten() {
            let cfg = entry.path().join("config/localconfig.vdf");
            if let Ok(content) = fs::read_to_string(&cfg) {
                // Find the "apps" section inside Software/Valve/Steam
                if let Some(idx) = content.find("\"apps\"") {
                    let slice = &content[idx..];
                    if let (Some(ra), Some(rp)) = (&re_app, &re_play) {
                        for cap in ra.captures_iter(slice) {
                            let appid = cap[1].to_string();
                            if is_steam_tool_id(&appid) {
                                continue;
                            }
                            let body = &cap[2];
                            let playtime = rp
                                .captures(body)
                                .and_then(|c| c[1].parse::<u64>().ok())
                                .unwrap_or(0);
                            apps.entry(appid)
                                .and_modify(|e| {
                                    if playtime > *e {
                                        *e = playtime;
                                    }
                                })
                                .or_insert(playtime);
                        }
                    }
                }
            }
        }
    }
    apps
}

fn scan_steam_games(db: &Database) -> Vec<GameEntry> {
    let mut games_by_id: HashMap<String, GameEntry> = HashMap::new();
    let settings_map = db.get_all_game_settings();
    let roots = find_steam_roots();

    for root in &roots {
        let playtimes = scan_steam_localconfig_apps(root);
        let libs = extract_steam_library_paths(root);

        // 1. Installed Steam games via appmanifest_*.acf
        for lib in libs {
            let steamapps = lib.join("steamapps");
            if let Ok(entries) = fs::read_dir(&steamapps) {
                for entry in entries.flatten() {
                    let fname = entry.file_name().to_string_lossy().to_string();
                    if fname.starts_with("appmanifest_") && fname.ends_with(".acf") {
                        if let Ok(content) = fs::read_to_string(entry.path()) {
                            let appid = match parse_acf_field(&content, "appid") {
                                Some(id) => id,
                                None => continue,
                            };
                            if is_steam_tool_id(&appid) {
                                continue;
                            }
                            let name = parse_acf_field(&content, "name")
                                .unwrap_or_else(|| format!("Steam App {}", appid));
                            if is_steam_tool_name(&name) {
                                continue;
                            }
                            let installdir = parse_acf_field(&content, "installdir")
                                .map(|d| steamapps.join("common").join(d).to_string_lossy().to_string());

                            db.put_steam_name(&appid, &name, false);

                            let game_id = format!("steam:{}", appid);
                            let s = settings_map.get(&game_id);
                            let compat_info =
                                compat::evaluate_local_compat(db, "steam", &appid, &name, false);

                            games_by_id.insert(
                                appid.clone(),
                                GameEntry {
                                    id: game_id,
                                    title: name,
                                    platform: "steam".to_string(),
                                    store_id: appid.clone(),
                                    installed: true,
                                    install_dir: installdir,
                                    launch_cmd: Some(format!("steam://rungameid/{}", appid)),
                                    cover_url: Some(format!(
                                        "https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/{}/library_600x900.jpg",
                                        appid
                                    )),
                                    hero_url: Some(format!(
                                        "https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/{}/library_hero.jpg",
                                        appid
                                    )),
                                    playtime_mins: playtimes.get(&appid).copied().unwrap_or(0),
                                    account_label: Some("Steam".to_string()),
                                    account_id: None,
                                    protondb_tier: Some(compat_info.protondb_tier),
                                    anticheat_status: Some(compat_info.anticheat_status),
                                    anticheat_name: compat_info.anticheat_name,
                                    linux_playable: compat_info.linux_playable,
                                    mangohud: s.map(|x| x.mangohud).unwrap_or(false),
                                    gamemode: s.map(|x| x.gamemode).unwrap_or(true),
                                    custom_env: s.and_then(|x| x.custom_env.clone()),
                                },
                            );
                        }
                    }
                }
            }
        }

        // 2. Non-installed owned Steam games from localconfig.vdf
        for (appid, mins) in playtimes {
            if games_by_id.contains_key(&appid) || is_steam_tool_id(&appid) {
                continue;
            }
            let (name, linux_native) = db
                .get_steam_name(&appid)
                .unwrap_or_else(|| (format!("Steam #{}", appid), false));
            if is_steam_tool_name(&name) {
                continue;
            }
            let game_id = format!("steam:{}", appid);
            let s = settings_map.get(&game_id);
            let compat_info =
                compat::evaluate_local_compat(db, "steam", &appid, &name, linux_native);

            games_by_id.insert(
                appid.clone(),
                GameEntry {
                    id: game_id,
                    title: name,
                    platform: "steam".to_string(),
                    store_id: appid.clone(),
                    installed: false,
                    install_dir: None,
                    launch_cmd: Some(format!("steam://install/{}", appid)),
                    cover_url: Some(format!(
                        "https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/{}/library_600x900.jpg",
                        appid
                    )),
                    hero_url: Some(format!(
                        "https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/{}/library_hero.jpg",
                        appid
                    )),
                    playtime_mins: mins,
                    account_label: Some("Steam".to_string()),
                    account_id: None,
                    protondb_tier: Some(compat_info.protondb_tier),
                    anticheat_status: Some(compat_info.anticheat_status),
                    anticheat_name: compat_info.anticheat_name,
                    linux_playable: compat_info.linux_playable,
                    mangohud: s.map(|x| x.mangohud).unwrap_or(false),
                    gamemode: s.map(|x| x.gamemode).unwrap_or(true),
                    custom_env: s.and_then(|x| x.custom_env.clone()),
                },
            );
        }
    }

    games_by_id.into_values().collect()
}

pub async fn resolve_unknown_steam_names(db: Arc<Database>, appids: Vec<String>) -> usize {
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .user_agent("Hermes-Launcher/1.0")
        .build()
    {
        Ok(c) => c,
        Err(_) => return 0,
    };

    let mut resolved = 0usize;
    for appid in appids.into_iter().take(60) {
        if let Some((existing, _)) = db.get_steam_name(&appid) {
            if !existing.starts_with("Steam #") {
                continue;
            }
        }
        let url = format!(
            "https://store.steampowered.com/api/appdetails?appids={}&filters=basic,platforms",
            appid
        );
        if let Ok(resp) = client.get(&url).send().await {
            if let Ok(val) = resp.json::<Value>().await {
                if let Some(entry) = val.get(&appid) {
                    if entry.get("success").and_then(|v| v.as_bool()) == Some(true) {
                        if let Some(data) = entry.get("data") {
                            if let Some(name) = data.get("name").and_then(|v| v.as_str()) {
                                let linux_native = data
                                    .get("platforms")
                                    .and_then(|p| p.get("linux"))
                                    .and_then(|b| b.as_bool())
                                    .unwrap_or(false);
                                db.put_steam_name(&appid, name, linux_native);
                                resolved += 1;
                            }
                        }
                    }
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    }
    resolved
}

fn is_epic_dlc_or_extra(v: &Value) -> bool {
    if v.get("is_dlc").and_then(|x| x.as_bool()).unwrap_or(false) {
        return true;
    }
    if v.pointer("/metadata/mainGameItem").is_some_and(|x| !x.is_null()) {
        return true;
    }
    if let Some(cats) = v.pointer("/metadata/categories").and_then(|x| x.as_array()) {
        for c in cats {
            if let Some(path) = c.get("path").and_then(|p| p.as_str()) {
                if matches!(
                    path,
                    "addons" | "addons/durable" | "digitalextras" | "dlc" | "hidden" | "spthidden" | "engines"
                ) {
                    return true;
                }
            }
        }
    }
    false
}

fn scan_epic_multi_account(db: &Database, paths: &HermesPaths) -> Vec<GameEntry> {
    let mut out: Vec<GameEntry> = Vec::new();
    let mut seen_idx: HashMap<String, usize> = HashMap::new();
    let mut accounts = db.list_epic_accounts();
    // Prioritize primary accounts first when deduplicating shared Epic games
    accounts.sort_by_key(|a| {
        let l = a.label.to_lowercase();
        if l.contains("principal") || l.contains("primaria") || l.contains("main") {
            0
        } else {
            1
        }
    });
    let settings_map = db.get_all_game_settings();
    let legendary = match paths.legendary_bin() {
        Some(b) => b,
        None => return out,
    };

    for acc in accounts {
        if !acc.authenticated {
            continue;
        }
        // Installed map for this account
        let mut installed_map: HashMap<String, String> = HashMap::new();
        if let Ok(o) = cmd_quiet(&legendary.to_string_lossy())
            .env("LEGENDARY_CONFIG_PATH", &acc.config_dir)
            .args(["list-installed", "--json"])
            .output()
        {
            if o.status.success() {
                if let Ok(arr) = serde_json::from_slice::<Vec<Value>>(&o.stdout) {
                    for item in arr {
                        if let (Some(app_name), Some(path)) = (
                            item.get("app_name").and_then(|v| v.as_str()),
                            item.get("install_path").and_then(|v| v.as_str()),
                        ) {
                            installed_map.insert(app_name.to_string(), path.to_string());
                        }
                    }
                }
            }
        }

        // Full library for this account (offline cache first via metadata dir)
        let meta_dir = Path::new(&acc.config_dir).join("metadata");
        let mut found_any = false;
        if meta_dir.exists() {
            if let Ok(entries) = fs::read_dir(&meta_dir) {
                for entry in entries.flatten() {
                    if entry.path().extension().and_then(|s| s.to_str()) != Some("json") {
                        continue;
                    }
                    if let Ok(raw) = fs::read_to_string(entry.path()) {
                        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                            if is_epic_dlc_or_extra(&v) {
                                continue;
                            }
                            let app_name = match v.get("app_name").and_then(|x| x.as_str()) {
                                Some(a) => a.to_string(),
                                None => continue,
                            };
                            let title = v
                                .get("app_title")
                                .and_then(|x| x.as_str())
                                .unwrap_or(&app_name)
                                .to_string();
                            let imgs_opt = v.pointer("/metadata/keyImages").and_then(|x| x.as_array());
                            let cover = imgs_opt.and_then(|imgs| {
                                imgs.iter()
                                    .find(|i| {
                                        matches!(
                                            i.get("type").and_then(|t| t.as_str()),
                                            Some("DieselGameBoxTall") | Some("OfferImageTall")
                                        )
                                    })
                                    .or_else(|| imgs.first())
                                    .and_then(|i| i.get("url").and_then(|u| u.as_str()))
                                    .map(|s| s.to_string())
                            });
                            let hero = imgs_opt.and_then(|imgs| {
                                imgs.iter()
                                    .find(|i| {
                                        matches!(
                                            i.get("type").and_then(|t| t.as_str()),
                                            Some("DieselGameBox")
                                                | Some("OfferImageWide")
                                                | Some("DieselStoreFrontWide")
                                                | Some("Featured")
                                        )
                                    })
                                    .and_then(|i| i.get("url").and_then(|u| u.as_str()))
                                    .map(|s| s.to_string())
                            });

                            let install_dir = installed_map.get(&app_name).cloned();
                            let installed = install_dir.is_some();
                            let dedup_key = app_name.to_lowercase();

                            if let Some(&existing_idx) = seen_idx.get(&dedup_key) {
                                // Prefer installed instance; otherwise merge account label
                                if installed && !out[existing_idx].installed {
                                    let prev_lbl = out[existing_idx].account_label.clone().unwrap_or_default();
                                    out[existing_idx].id = format!("epic:{}:{}", acc.id, app_name);
                                    out[existing_idx].installed = true;
                                    out[existing_idx].install_dir = install_dir;
                                    out[existing_idx].account_id = Some(acc.id.clone());
                                    out[existing_idx].account_label = if prev_lbl.is_empty() || prev_lbl == acc.label {
                                        Some(acc.label.clone())
                                    } else {
                                        Some(format!("{} · {}", acc.label, prev_lbl))
                                    };
                                } else if let Some(ref mut lbl) = out[existing_idx].account_label {
                                    if !lbl.contains(&acc.label) {
                                        lbl.push_str(" · ");
                                        lbl.push_str(&acc.label);
                                    }
                                }
                                found_any = true;
                                continue;
                            }

                            let game_id = format!("epic:{}:{}", acc.id, app_name);
                            let s = settings_map.get(&game_id);
                            let compat_info = compat::evaluate_local_compat(
                                db, "epic", &app_name, &title, false,
                            );

                            let idx = out.len();
                            seen_idx.insert(dedup_key, idx);
                            out.push(GameEntry {
                                id: game_id,
                                title,
                                platform: "epic".to_string(),
                                store_id: app_name,
                                installed,
                                install_dir,
                                launch_cmd: None,
                                cover_url: cover,
                                hero_url: hero,
                                playtime_mins: 0,
                                account_label: Some(acc.label.clone()),
                                account_id: Some(acc.id.clone()),
                                protondb_tier: Some(compat_info.protondb_tier),
                                anticheat_status: Some(compat_info.anticheat_status),
                                anticheat_name: compat_info.anticheat_name,
                                linux_playable: compat_info.linux_playable,
                                mangohud: s.map(|x| x.mangohud).unwrap_or(false),
                                gamemode: s.map(|x| x.gamemode).unwrap_or(true),
                                custom_env: s.and_then(|x| x.custom_env.clone()),
                            });
                            found_any = true;
                        }
                    }
                }
            }
        }

        // If metadata wasn't cached locally yet, include installed games at minimum
        if !found_any {
            for (app_name, path) in installed_map {
                let game_id = format!("epic:{}:{}", acc.id, app_name);
                let s = settings_map.get(&game_id);
                let compat_info =
                    compat::evaluate_local_compat(db, "epic", &app_name, &app_name, false);
                out.push(GameEntry {
                    id: game_id,
                    title: app_name.clone(),
                    platform: "epic".to_string(),
                    store_id: app_name,
                    installed: true,
                    install_dir: Some(path),
                    launch_cmd: None,
                    cover_url: None,
                    hero_url: None,
                    playtime_mins: 0,
                    account_label: Some(acc.label.clone()),
                    account_id: Some(acc.id.clone()),
                    protondb_tier: Some(compat_info.protondb_tier),
                    anticheat_status: Some(compat_info.anticheat_status),
                    anticheat_name: compat_info.anticheat_name,
                    linux_playable: compat_info.linux_playable,
                    mangohud: s.map(|x| x.mangohud).unwrap_or(false),
                    gamemode: s.map(|x| x.gamemode).unwrap_or(true),
                    custom_env: s.and_then(|x| x.custom_env.clone()),
                });
            }
        }
    }

    // On Windows 11, also detect native Epic Games manifests in C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests
    #[cfg(target_os = "windows")]
    {
        let manifests = PathBuf::from(r"C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests");
        if let Ok(entries) = fs::read_dir(&manifests) {
            for entry in entries.flatten() {
                if entry.path().extension().and_then(|s| s.to_str()) != Some("item") {
                    continue;
                }
                if let Ok(raw) = fs::read_to_string(entry.path()) {
                    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                        let app_name = match v.get("AppName").and_then(|x| x.as_str()) {
                            Some(a) => a.to_string(),
                            None => continue,
                        };
                        if out.iter().any(|g| g.platform == "epic" && g.store_id == app_name) {
                            continue;
                        }
                        let title = v
                            .get("DisplayName")
                            .and_then(|x| x.as_str())
                            .unwrap_or(&app_name)
                            .to_string();
                        let loc = v
                            .get("InstallLocation")
                            .and_then(|x| x.as_str())
                            .map(|s| s.to_string());
                        let game_id = format!("epic:native:{}", app_name);
                        let s = settings_map.get(&game_id);
                        let compat_info =
                            compat::evaluate_local_compat(db, "epic", &app_name, &title, false);
                        out.push(GameEntry {
                            id: game_id,
                            title,
                            platform: "epic".to_string(),
                            store_id: app_name.clone(),
                            installed: true,
                            install_dir: loc,
                            launch_cmd: Some(format!(
                                "com.epicgames.launcher://apps/{}?action=launch&silent=true",
                                app_name
                            )),
                            cover_url: None,
                    hero_url: None,
                            playtime_mins: 0,
                            account_label: Some("Epic Nativo (Win)".to_string()),
                            account_id: None,
                            protondb_tier: Some(compat_info.protondb_tier),
                            anticheat_status: Some(compat_info.anticheat_status),
                            anticheat_name: compat_info.anticheat_name,
                            linux_playable: compat_info.linux_playable,
                            mangohud: s.map(|x| x.mangohud).unwrap_or(false),
                            gamemode: s.map(|x| x.gamemode).unwrap_or(true),
                            custom_env: s.and_then(|x| x.custom_env.clone()),
                        });
                    }
                }
            }
        }
    }

    out
}

fn scan_ubisoft_games(db: &Database, paths: &HermesPaths) -> Vec<GameEntry> {
    let mut out = Vec::new();
    let settings_map = db.get_all_game_settings();

    let mut games_dirs: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "linux")]
    {
        games_dirs.push(
            paths
                .ubisoft_prefix_dir
                .join("pfx/drive_c/Program Files (x86)/Ubisoft/Ubisoft Game Launcher/games"),
        );
    }
    #[cfg(target_os = "windows")]
    {
        let _ = paths;
        games_dirs.push(PathBuf::from(
            r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\games",
        ));
        games_dirs.push(PathBuf::from(r"D:\Ubisoft"));
    }

    for dir in games_dirs {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if !entry.path().is_dir() {
                    continue;
                }
                let title = entry.file_name().to_string_lossy().to_string();
                let slug = title.to_lowercase().replace(' ', "_");
                let game_id = format!("ubisoft:{}", slug);
                let s = settings_map.get(&game_id);
                let compat_info =
                    compat::evaluate_local_compat(db, "ubisoft", &slug, &title, false);
                out.push(GameEntry {
                    id: game_id,
                    title,
                    platform: "ubisoft".to_string(),
                    store_id: slug,
                    installed: true,
                    install_dir: Some(entry.path().to_string_lossy().to_string()),
                    launch_cmd: None,
                    cover_url: None,
                    hero_url: None,
                    playtime_mins: 0,
                    account_label: Some("Ubisoft Connect".to_string()),
                    account_id: None,
                    protondb_tier: Some(compat_info.protondb_tier),
                    anticheat_status: Some(compat_info.anticheat_status),
                    anticheat_name: compat_info.anticheat_name,
                    linux_playable: compat_info.linux_playable,
                    mangohud: s.map(|x| x.mangohud).unwrap_or(false),
                    gamemode: s.map(|x| x.gamemode).unwrap_or(true),
                    custom_env: s.and_then(|x| x.custom_env.clone()),
                });
            }
        }
    }
    out
}

fn beautify_sandbox_name(raw: &str) -> String {
    let low = raw.to_lowercase();
    if low.contains("elden") {
        return "Elden Ring Nightreign (Sandbox)".to_string();
    }
    if low.contains("sims2") || low.contains("sims_2") {
        return "The Sims 2 Legacy Collection".to_string();
    }
    if low.contains("gnomes") || low.contains("burglin") {
        return "Burglin Gnomes".to_string();
    }
    if low.contains("machine") {
        return "Machine Party".to_string();
    }
    raw.trim_start_matches("jugar-")
        .replace(['_', '-'], " ")
        .split_whitespace()
        .map(|w| {
            let mut ch = w.chars();
            match ch.next() {
                Some(first) => first.to_uppercase().collect::<String>() + ch.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn scan_local_sandboxes(db: &Database, paths: &HermesPaths) -> Vec<GameEntry> {
    let mut out = Vec::new();
    let settings_map = db.get_all_game_settings();

    #[cfg(target_os = "linux")]
    {
        let _ = paths;
        if let Some(home) = dirs::home_dir() {
            let bin_dir = home.join(".local/bin");
            let mut seen_targets: HashSet<PathBuf> = HashSet::new();
            let re_dir = Regex::new(r#"(?m)^(?:GAME_DIR|SANDBOX_DIR)="([^"]+)""#).ok();

            if let Ok(entries) = fs::read_dir(&bin_dir) {
                let mut scripts: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        let n = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                        n.starts_with("jugar-") && !n.ends_with(".bak")
                    })
                    .collect();
                scripts.sort();

                for p in scripts {
                    let canon = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
                    if !seen_targets.insert(canon.clone()) {
                        continue;
                    }
                    let fname = canon
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("sandbox")
                        .to_string();
                    let title = beautify_sandbox_name(&fname);
                    let mut content = fs::read_to_string(&canon).unwrap_or_default();
                    // Follow thin `exec ~/.local/bin/...` wrapper scripts (e.g. jugar-elden -> elden_sandbox_launcher.sh)
                    if let Ok(re_exec) = Regex::new(r#"(?m)^\s*exec\s+([^\s"]+\.sh)"#) {
                        if let Some(cap) = re_exec.captures(&content) {
                            let target_raw = cap[1].replace("~", &home.to_string_lossy());
                            if let Ok(inner) = fs::read_to_string(&target_raw) {
                                content.push('\n');
                                content.push_str(&inner);
                            }
                        }
                    }
                    let install_dir = re_dir.as_ref().and_then(|re| {
                        re.captures(&content).map(|c| c[1].to_string())
                    });

                    let game_id = format!("sandbox:{}", fname);
                    let s = settings_map.get(&game_id);
                    out.push(GameEntry {
                        id: game_id,
                        title,
                        platform: "sandbox".to_string(),
                        store_id: fname,
                        installed: true,
                        install_dir,
                        launch_cmd: Some(canon.to_string_lossy().to_string()),
                        cover_url: None,
                    hero_url: None,
                        playtime_mins: 0,
                        account_label: Some("Doble Sandbox".to_string()),
                        account_id: None,
                        protondb_tier: Some("gold".to_string()),
                        anticheat_status: Some("none".to_string()),
                        anticheat_name: None,
                        linux_playable: true,
                        mangohud: s.map(|x| x.mangohud).unwrap_or(false),
                        gamemode: s.map(|x| x.gamemode).unwrap_or(true),
                        custom_env: s.and_then(|x| x.custom_env.clone()),
                    });
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        let roots = [
            paths.sandboxes_dir.clone(),
            PathBuf::from(r"C:\Juegos"),
            PathBuf::from(r"D:\"),
        ];
        let mut seen = HashSet::new();
        for root in roots {
            if let Ok(entries) = fs::read_dir(&root) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if !p.is_dir() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().to_string();
                    let low = name.to_lowercase();
                    if low.starts_with('$')
                        || matches!(
                            low.as_str(),
                            "system volume information"
                                | "epic"
                                | "instaladores"
                                | "hermes"
                                | "steamlibrary"
                        )
                    {
                        continue;
                    }
                    // Find primary .exe inside
                    let mut exe_found = None;
                    for sub in walkdir::WalkDir::new(&p).max_depth(3).into_iter().flatten() {
                        if sub.file_type().is_file() {
                            let fnm = sub.file_name().to_string_lossy().to_lowercase();
                            if fnm.ends_with(".exe")
                                && !fnm.contains("unins")
                                && !fnm.contains("crash")
                                && !fnm.contains("redist")
                                && !fnm.contains("setup")
                            {
                                exe_found = Some(sub.path().to_string_lossy().to_string());
                                break;
                            }
                        }
                    }
                    if let Some(exe) = exe_found {
                        if !seen.insert(p.clone()) {
                            continue;
                        }
                        let game_id = format!("sandbox:{}", low.replace(' ', "_"));
                        let s = settings_map.get(&game_id);
                        out.push(GameEntry {
                            id: game_id,
                            title: beautify_sandbox_name(&name),
                            platform: "sandbox".to_string(),
                            store_id: low,
                            installed: true,
                            install_dir: Some(p.to_string_lossy().to_string()),
                            launch_cmd: Some(exe),
                            cover_url: None,
                    hero_url: None,
                            playtime_mins: 0,
                            account_label: Some("Local / Sandbox".to_string()),
                            account_id: None,
                            protondb_tier: Some("native".to_string()),
                            anticheat_status: Some("none".to_string()),
                            anticheat_name: None,
                            linux_playable: true,
                            mangohud: s.map(|x| x.mangohud).unwrap_or(false),
                            gamemode: s.map(|x| x.gamemode).unwrap_or(true),
                            custom_env: s.and_then(|x| x.custom_env.clone()),
                        });
                    }
                }
            }
        }
    }

    out
}

fn fallback_known_cover(db: &Database, title: &str) -> Option<(String, Option<String>)> {
    let norm = compat::normalize_title(title);
    if let Some(cached) = db.get_cover(&norm) {
        return Some(cached);
    }
    let known_appid = if norm.contains("burglingnomes") {
        Some("3844970")
    } else if norm.contains("machineparty") {
        Some("4108000")
    } else if norm.contains("sims2") {
        Some("3314070")
    } else if norm.contains("eldenring") || norm.contains("nightreign") {
        Some("2622380")
    } else if norm.contains("gtav") || norm.contains("grandtheftautov") {
        Some("3240220")
    } else {
        None
    };
    known_appid.map(|id| {
        (
            format!(
                "https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/{}/library_600x900.jpg",
                id
            ),
            Some(format!(
                "https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/{}/library_hero.jpg",
                id
            )),
        )
    })
}

pub async fn resolve_missing_covers(db: Arc<Database>, titles: Vec<String>) -> usize {
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .user_agent("Hermes-Launcher/1.0")
        .build()
    {
        Ok(c) => c,
        Err(_) => return 0,
    };

    let mut resolved = 0usize;
    for title in titles.into_iter().take(25) {
        let norm = compat::normalize_title(&title);
        if norm.is_empty() || db.get_cover(&norm).is_some() {
            continue;
        }
        let clean_q: String = title
            .replace("(Sandbox)", "")
            .trim()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == ' ' { c } else { ' ' })
            .collect();
        let encoded = clean_q.split_whitespace().collect::<Vec<_>>().join("%20");
        let url = format!(
            "https://store.steampowered.com/api/storesearch/?term={}&l=english&cc=US",
            encoded
        );
        if let Ok(resp) = client.get(&url).send().await {
            if let Ok(v) = resp.json::<Value>().await {
                if let Some(first) = v.get("items").and_then(|i| i.as_array()).and_then(|a| a.first()) {
                    if let Some(appid) = first.get("id").and_then(|x| x.as_u64()) {
                        let cover = format!(
                            "https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/{}/library_600x900.jpg",
                            appid
                        );
                        let hero = format!("https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/{}/library_hero.jpg", appid);
                        db.put_cover(&norm, &cover, Some(&hero));
                        resolved += 1;
                    }
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    }
    resolved
}

pub fn scan_all_games(db: &Database, paths: &HermesPaths) -> Vec<GameEntry> {
    let mut all = Vec::new();
    all.extend(scan_local_sandboxes(db, paths));
    all.extend(scan_steam_games(db));
    all.extend(scan_epic_multi_account(db, paths));
    all.extend(scan_ubisoft_games(db, paths));

    // Prefer exact cached cover & hero URLs (handles Steam 2025+ hashed URLs) and attach known fallbacks
    for g in &mut all {
        let norm = compat::normalize_title(&g.title);
        if let Some((cov, hero)) = db.get_cover(&norm) {
            g.cover_url = Some(cov);
            if hero.is_some() {
                g.hero_url = hero;
            }
        } else if g.cover_url.is_none() {
            if let Some((cov, hero)) = fallback_known_cover(db, &g.title) {
                g.cover_url = Some(cov);
                g.hero_url = hero;
            }
        }
    }

    // Sort: Installed first, then playtime descending, then alphabetical
    all.sort_by(|a, b| {
        b.installed
            .cmp(&a.installed)
            .then_with(|| b.playtime_mins.cmp(&a.playtime_mins))
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });

    all
}

pub fn add_epic_account(
    db: &Database,
    paths: &HermesPaths,
    label: &str,
    auth_code: Option<&str>,
    import_heroic: bool,
) -> Result<EpicAccount, String> {
    let legendary = paths
        .legendary_bin()
        .ok_or_else(|| "No se encontró el binario de legendary.".to_string())?;

    let id = uuid::Uuid::new_v4().to_string()[..8].to_string();
    let cfg_dir = paths.epic_accounts_dir.join(&id);
    fs::create_dir_all(&cfg_dir).map_err(|e| e.to_string())?;

    if import_heroic {
        #[cfg(target_os = "linux")]
        {
            let home = dirs::home_dir().ok_or("No HOME")?;
            let candidates = [
                home.join(".var/app/com.heroicgameslauncher.hgl/config/heroic/legendaryConfig/legendary/user.json"),
                home.join(".config/heroic/legendaryConfig/legendary/user.json"),
            ];
            let src = candidates
                .into_iter()
                .find(|p| p.exists())
                .ok_or("No se encontró una sesión activa de Epic en Heroic (user.json).")?;
            fs::copy(&src, cfg_dir.join("user.json")).map_err(|e| e.to_string())?;
        }
        #[cfg(target_os = "windows")]
        {
            return Err("La importación desde Heroic aplica en Linux Mint.".to_string());
        }
    } else {
        let raw_code = auth_code
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or("Debes pegar el código de autorización (authorizationCode) de Epic.")?;

        // Accept raw code, quoted code, or pasted JSON containing authorizationCode
        let cleaned_code = if let Ok(v) = serde_json::from_str::<Value>(raw_code) {
            v.get("authorizationCode")
                .and_then(|c| c.as_str())
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|| raw_code.trim_matches(|c| c == '"' || c == '\'' || c == ',').to_string())
        } else {
            raw_code
                .trim_matches(|c| c == '"' || c == '\'' || c == ',' || c == ' ')
                .to_string()
        };

        let out = cmd_quiet(&legendary.to_string_lossy())
            .env("LEGENDARY_CONFIG_PATH", &cfg_dir)
            .args(["auth", "--code", &cleaned_code])
            .output()
            .map_err(|e| format!("Error ejecutando legendary auth: {e}"))?;

        if !out.status.success() || !cfg_dir.join("user.json").exists() {
            let _ = fs::remove_dir_all(&cfg_dir);
            let err = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            return Err(format!(
                "El código de Epic expiró o es inválido (abre el login de nuevo y copia un código recién generado). Detalle: {} {}",
                stdout.trim(),
                err.trim()
            ));
        }
    }

    // Sync metadata immediately so library shows right away
    let _ = cmd_quiet(&legendary.to_string_lossy())
        .env("LEGENDARY_CONFIG_PATH", &cfg_dir)
        .args(["list", "--third-party"])
        .output();

    let display_name = fs::read_to_string(cfg_dir.join("user.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("displayName").and_then(|d| d.as_str()).map(|x| x.to_string()));

    let acc = EpicAccount {
        id,
        label: label.trim().to_string(),
        config_dir: cfg_dir.to_string_lossy().to_string(),
        display_name,
        game_count: 0,
        authenticated: cfg_dir.join("user.json").exists(),
        last_sync: Some(Utc::now().to_rfc3339()),
    };
    db.upsert_epic_account(&acc);
    Ok(acc)
}

pub fn sync_epic_account(db: &Database, paths: &HermesPaths, account_id: &str) -> Result<usize, String> {
    let legendary = paths
        .legendary_bin()
        .ok_or_else(|| "No se encontró legendary.".to_string())?;
    let mut acc = db
        .list_epic_accounts()
        .into_iter()
        .find(|a| a.id == account_id)
        .ok_or_else(|| "Cuenta Epic no encontrada.".to_string())?;

    let out = cmd_quiet(&legendary.to_string_lossy())
        .env("LEGENDARY_CONFIG_PATH", &acc.config_dir)
        .args(["list", "--json"])
        .output()
        .map_err(|e| e.to_string())?;

    if !out.status.success() {
        return Err(format!(
            "Error sincronizando Epic: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }

    let count = serde_json::from_slice::<Vec<Value>>(&out.stdout)
        .map(|v| v.len())
        .unwrap_or(0);
    acc.last_sync = Some(Utc::now().to_rfc3339());
    acc.game_count = count;
    db.upsert_epic_account(&acc);
    Ok(count)
}

pub fn find_best_proton_linux() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        if let Some(home) = dirs::home_dir() {
            let compat = home.join(".local/share/Steam/compatibilitytools.d");
            if let Ok(entries) = fs::read_dir(&compat) {
                let mut list: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.join("proton").exists())
                    .collect();
                list.sort();
                if let Some(last) = list.last() {
                    return Some(last.clone());
                }
            }
            let exp = home.join(".local/share/Steam/steamapps/common/Proton - Experimental");
            if exp.join("proton").exists() {
                return Some(exp);
            }
        }
    }
    None
}

fn is_steam_running() -> bool {
    #[cfg(target_os = "linux")]
    {
        cmd_quiet("pgrep")
            .args(["-x", "steam"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(target_os = "windows")]
    {
        cmd_quiet("tasklist")
            .args(["/FI", "IMAGENAME eq steam.exe", "/NH"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains("steam.exe"))
            .unwrap_or(false)
    }
}

fn ensure_steam_running() -> bool {
    if is_steam_running() {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        let _ = cmd_quiet("steam")
            .arg("-silent")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let steam_exe = find_steam_roots()
            .into_iter()
            .map(|r| r.join("steam.exe"))
            .find(|p| p.exists())
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)\Steam\steam.exe"));
        if steam_exe.exists() {
            let _ = cmd_quiet(&steam_exe.to_string_lossy())
                .arg("-silent")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        }
    }
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        if is_steam_running() {
            std::thread::sleep(std::time::Duration::from_millis(1200));
            return true;
        }
    }
    false
}

fn is_ubisoft_running() -> bool {
    #[cfg(target_os = "linux")]
    {
        cmd_quiet("pgrep")
            .args(["-f", "upc.exe"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(target_os = "windows")]
    {
        cmd_quiet("tasklist")
            .args(["/FI", "IMAGENAME eq upc.exe", "/NH"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains("upc.exe"))
            .unwrap_or(false)
    }
}

fn ensure_ubisoft_running(paths: &HermesPaths) {
    if is_ubisoft_running() {
        return;
    }
    if launch_ubisoft_client(paths).is_ok() {
        std::thread::sleep(std::time::Duration::from_millis(2500));
    }
}

fn game_needs_steam_online(game: &GameEntry) -> bool {
    let tl = game.title.to_lowercase();
    if tl.contains("nightreign") || tl.contains("elden ring") || tl.contains("online") {
        return true;
    }
    if let Some(dir) = &game.install_dir {
        for entry in walkdir::WalkDir::new(dir).max_depth(3).into_iter().flatten() {
            let nm = entry.file_name().to_string_lossy().to_lowercase();
            if matches!(
                nm.as_str(),
                "steam_api64.dll"
                    | "steam_api.dll"
                    | "onlinefix64.dll"
                    | "onlinefix.ini"
                    | "steam_appid.txt"
                    | "nrsc_launcher.exe"
            ) {
                return true;
            }
        }
    }
    false
}

fn game_needs_ubisoft(game: &GameEntry) -> bool {
    let tl = game.title.to_lowercase();
    if tl.contains("steep")
        || tl.contains("assassin")
        || tl.contains("far cry")
        || tl.contains("rainbow six")
        || tl.contains("watch dogs")
        || tl.contains("the division")
        || tl.contains("for honor")
        || tl.contains("ghost recon")
    {
        return true;
    }
    if let Some(dir) = &game.install_dir {
        for entry in walkdir::WalkDir::new(dir).max_depth(2).into_iter().flatten() {
            let nm = entry.file_name().to_string_lossy().to_lowercase();
            if nm.starts_with("uplay_r1") || nm.starts_with("upc_r2") || nm.contains("ubiorbitapi") {
                return true;
            }
        }
    }
    false
}

pub fn launch_game(
    db: &Database,
    paths: &HermesPaths,
    game: &GameEntry,
    extra_env: Option<HashMap<String, String>>,
) -> Result<String, String> {
    let mut env_vars: HashMap<String, String> = HashMap::new();
    if let Some(custom) = &game.custom_env {
        for pair in custom.split_whitespace() {
            if let Some((k, v)) = pair.split_once('=') {
                env_vars.insert(k.to_string(), v.to_string());
            }
        }
    }
    if let Some(ex) = extra_env {
        env_vars.extend(ex);
    }

    match game.platform.as_str() {
        "steam" => {
            ensure_steam_running();
            if game.installed && game_needs_ubisoft(game) {
                ensure_ubisoft_running(paths);
            }
            let uri = if game.installed {
                format!("steam://rungameid/{}", game.store_id)
            } else {
                format!("steam://install/{}", game.store_id)
            };
            #[cfg(target_os = "linux")]
            {
                let mut cmd = cmd_quiet("steam");
                if game.mangohud {
                    cmd.env("MANGOHUD", "1");
                    if let Some(home) = dirs::home_dir() {
                        let mh_dir = home.join(".config/MangoHud");
                        let _ = fs::create_dir_all(&mh_dir);
                        let mh_cfg = mh_dir.join("MangoHud.conf");
                        if !mh_cfg.exists() {
                            let _ = fs::write(
                                &mh_cfg,
                                "fps\nframetime\nvram\ngpu_stats\ncpu_stats\nhud_compact\ntoggle_logging=F9\n",
                            );
                        }
                    }
                }
                for (k, v) in &env_vars {
                    cmd.env(k, v);
                }
                cmd.arg(&uri)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|e| format!("No se pudo lanzar Steam: {e}"))?;
            }
            #[cfg(target_os = "windows")]
            {
                cmd_quiet("cmd")
                    .args(["/C", "start", "", &uri])
                    .spawn()
                    .map_err(|e| format!("No se pudo lanzar Steam: {e}"))?;
            }
            #[cfg(target_os = "linux")]
            if game.mangohud {
                return Ok(format!(
                    "Lanzando {} vía Steam (si Steam ya estaba abierto y no ves el overlay, pon 'mangohud %command%' en Propiedades del juego en Steam)",
                    game.title
                ));
            }
            Ok(format!("Lanzando {} vía Steam ({})", game.title, uri))
        }
        "epic" => {
            if let Some(acc_id) = &game.account_id {
                let legendary = paths
                    .legendary_bin()
                    .ok_or("No se encontró legendary para lanzar juego de Epic.")?;
                let acc = db
                    .list_epic_accounts()
                    .into_iter()
                    .find(|a| &a.id == acc_id)
                    .ok_or("Cuenta Epic asociada no encontrada.")?;

                if !game.installed {
                    let install_base = paths.data_dir.join("epic-games");
                    let _ = fs::create_dir_all(&install_base);
                    let mut cmd = cmd_quiet(&legendary.to_string_lossy());
                    cmd.env("LEGENDARY_CONFIG_PATH", &acc.config_dir)
                        .args([
                            "install",
                            &game.store_id,
                            "--base-path",
                            &install_base.to_string_lossy(),
                            "-y",
                        ])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                        .map_err(|e| format!("Error iniciando descarga Epic: {e}"))?;
                    return Ok(format!(
                        "Instalando {} (cuenta {}) en {}",
                        game.title,
                        acc.label,
                        install_base.display()
                    ));
                }

                // Silently verify/refresh isolated Epic OAuth token for THIS specific account (zero multi-account conflict)
                let _ = cmd_quiet(&legendary.to_string_lossy())
                    .env("LEGENDARY_CONFIG_PATH", &acc.config_dir)
                    .arg("status")
                    .output();

                if game.installed && game_needs_ubisoft(game) {
                    ensure_ubisoft_running(paths);
                }

                #[cfg(target_os = "linux")]
                {
                    let proton = find_best_proton_linux()
                        .ok_or("No se encontró GE-Proton ni Proton Experimental en Steam.")?;
                    let prefix = paths.data_dir.join("epic-prefixes").join(&game.store_id);
                    let _ = fs::create_dir_all(&prefix);
                    let mut wrapper_parts = Vec::new();
                    if game.gamemode && Path::new("/usr/games/gamemoderun").exists() {
                        wrapper_parts.push("/usr/games/gamemoderun".to_string());
                    }
                    if game.mangohud && Path::new("/usr/bin/mangohud").exists() {
                        wrapper_parts.push("/usr/bin/mangohud".to_string());
                    }
                    let wine_bin = proton.join("files/bin/wine");
                    let mut cmd = cmd_quiet(&legendary.to_string_lossy());
                    cmd.env("LEGENDARY_CONFIG_PATH", &acc.config_dir)
                        .env("WINEPREFIX", &prefix)
                        .env("PROTON_ENABLE_NVAPI", "1")
                        .env("__GL_SHADER_DISK_CACHE", "1");
                    for (k, v) in &env_vars {
                        cmd.env(k, v);
                    }
                    cmd.arg("launch")
                        .arg(&game.store_id)
                        .arg("--wine")
                        .arg(&wine_bin);
                    if !wrapper_parts.is_empty() {
                        cmd.arg("--wrapper").arg(wrapper_parts.join(" "));
                    }
                    cmd.stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                        .map_err(|e| format!("Error lanzando juego Epic: {e}"))?;
                    return Ok(format!("Lanzando {} ({}) vía legendary + Proton", game.title, acc.label));
                }

                #[cfg(target_os = "windows")]
                {
                    let mut cmd = cmd_quiet(&legendary.to_string_lossy());
                    cmd.env("LEGENDARY_CONFIG_PATH", &acc.config_dir);
                    for (k, v) in &env_vars {
                        cmd.env(k, v);
                    }
                    cmd.args(["launch", &game.store_id])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                        .map_err(|e| format!("Error lanzando Epic: {e}"))?;
                    return Ok(format!("Lanzando {} ({}) vía legendary.exe", game.title, acc.label));
                }
            } else if let Some(_uri) = &game.launch_cmd {
                #[cfg(target_os = "windows")]
                {
                    cmd_quiet("cmd")
                        .args(["/C", "start", "", _uri])
                        .spawn()
                        .map_err(|e| e.to_string())?;
                }
                Ok(format!("Lanzando {} vía Epic nativo", game.title))
            } else {
                Err("No se encontró configuración de cuenta para este juego Epic.".to_string())
            }
        }
        "ubisoft" => {
            launch_ubisoft_client(paths)?;
            Ok(format!("Abriendo Ubisoft Connect para {}", game.title))
        }
        "sandbox" => {
            let launch = game
                .launch_cmd
                .as_ref()
                .ok_or("No se encontró ejecutable/script de lanzamiento.")?;

            // Auto-open Steam first if this sandbox game uses Steamworks / OnlineFix / Nightreign co-op
            let started_steam = if game_needs_steam_online(game) {
                ensure_steam_running()
            } else {
                false
            };
            let _ = started_steam;

            #[cfg(target_os = "linux")]
            {
                let script_text = fs::read_to_string(launch).unwrap_or_default();
                let self_managed = script_text.contains("bwrap")
                    || script_text.contains("gamemoderun")
                    || launch.contains("jugar-elden");

                let mut cmd = if self_managed {
                    let mut c = cmd_quiet(launch);
                    if game.mangohud && launch.contains("jugar-elden") {
                        c.arg("--hud");
                    }
                    c
                } else if game.gamemode && Path::new("/usr/games/gamemoderun").exists() {
                    let mut c = cmd_quiet("/usr/games/gamemoderun");
                    if game.mangohud && Path::new("/usr/bin/mangohud").exists() {
                        c.arg("/usr/bin/mangohud");
                    }
                    c.arg(launch);
                    c
                } else if game.mangohud && Path::new("/usr/bin/mangohud").exists() {
                    let mut c = cmd_quiet("/usr/bin/mangohud");
                    c.arg(launch);
                    c
                } else {
                    cmd_quiet(launch)
                };

                if game.mangohud {
                    cmd.env("MANGOHUD", "1");
                }
                for (k, v) in &env_vars {
                    cmd.env(k, v);
                }

                let log_file = fs::File::create("/tmp/hermes_last_launch.log").ok();
                let stdout_cfg = log_file
                    .as_ref()
                    .and_then(|f| f.try_clone().ok())
                    .map(Stdio::from)
                    .unwrap_or_else(Stdio::null);
                let stderr_cfg = log_file.map(Stdio::from).unwrap_or_else(Stdio::null);

                cmd.stdin(Stdio::null())
                    .stdout(stdout_cfg)
                    .stderr(stderr_cfg)
                    .spawn()
                    .map_err(|e| format!("Error lanzando sandbox: {e}"))?;
            }

            #[cfg(target_os = "windows")]
            {
                let mut cmd = cmd_quiet(launch);
                if let Some(dir) = &game.install_dir {
                    cmd.current_dir(dir);
                }
                for (k, v) in &env_vars {
                    cmd.env(k, v);
                }
                cmd.spawn().map_err(|e| format!("Error lanzando juego: {e}"))?;
            }

            Ok(format!("Lanzando {} en entorno aislado", game.title))
        }
        _ => Err("Plataforma no soportada.".to_string()),
    }
}

pub fn find_ubisoft_exe_windows() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Ok(out) = cmd_quiet("reg")
            .args([
                "query",
                r"HKLM\SOFTWARE\WOW6432Node\Ubisoft\Launcher",
                "/v",
                "InstallDir",
            ])
            .output()
        {
            if out.status.success() {
                let txt = String::from_utf8_lossy(&out.stdout);
                for line in txt.lines() {
                    if let Some((_, rhs)) = line.split_once("REG_SZ") {
                        let base = PathBuf::from(rhs.trim());
                        for name in ["UbisoftConnect.exe", "upc.exe"] {
                            let cand = base.join(name);
                            if cand.exists() {
                                return Some(cand);
                            }
                        }
                    }
                }
            }
        }
        for p in [
            r"C:\Program Files (x86)\Ubisoft\Ubisoft Game Launcher\UbisoftConnect.exe",
            r"C:\Program Files\Ubisoft\Ubisoft Game Launcher\UbisoftConnect.exe",
            r"D:\Ubisoft\Ubisoft Game Launcher\UbisoftConnect.exe",
        ] {
            let cand = PathBuf::from(p);
            if cand.exists() {
                return Some(cand);
            }
        }
    }
    None
}

pub fn launch_ubisoft_client(paths: &HermesPaths) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        let _ = paths;
        if let Some(exe) = find_ubisoft_exe_windows() {
            cmd_quiet(&exe.to_string_lossy())
                .spawn()
                .map_err(|e| e.to_string())?;
            return Ok("Ubisoft Connect iniciado en Windows.".to_string());
        }
        return Err("Ubisoft Connect no está instalado en este equipo.".to_string());
    }

    #[cfg(target_os = "linux")]
    {
        let proton = find_best_proton_linux()
            .ok_or("No se encontró GE-Proton ni Proton Experimental en Steam.")?;
        let steam_root = dirs::home_dir()
            .unwrap_or_default()
            .join(".local/share/Steam");
        let pfx = paths.ubisoft_prefix_dir.join("pfx");
        let upc_exe = pfx.join("drive_c/Program Files (x86)/Ubisoft/Ubisoft Game Launcher/upc.exe");
        let ubi_exe = pfx.join("drive_c/Program Files (x86)/Ubisoft/Ubisoft Game Launcher/UbisoftConnect.exe");

        let target = if upc_exe.exists() {
            upc_exe
        } else if ubi_exe.exists() {
            ubi_exe
        } else {
            // Download official Ubisoft Connect installer into isolated prefix
            let installer = paths.ubisoft_prefix_dir.join("UbisoftConnectInstaller.exe");
            if !installer.exists() {
                let status = cmd_quiet("curl")
                    .args([
                        "-fsSL",
                        "-o",
                        &installer.to_string_lossy(),
                        "https://static3.cdn.ubi.com/orbit/launcher_installer/UbisoftConnectInstaller.exe",
                    ])
                    .status()
                    .map_err(|e| format!("Error descargando Ubisoft Connect: {e}"))?;
                if !status.success() {
                    return Err("No se pudo descargar UbisoftConnectInstaller.exe".to_string());
                }
            }
            installer
        };

        cmd_quiet(&proton.join("proton").to_string_lossy())
            .env("STEAM_COMPAT_CLIENT_INSTALL_PATH", &steam_root)
            .env("STEAM_COMPAT_DATA_PATH", &paths.ubisoft_prefix_dir)
            .env("PROTONFIXES_DISABLE", "1")
            .env("SteamAppId", "0")
            .env("PROTON_ENABLE_NVAPI", "1")
            .args(["run", &target.to_string_lossy()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Error lanzando Ubisoft Connect con GE-Proton: {e}"))?;

        Ok(format!(
            "Ubisoft Connect lanzado en prefijo aislado ({})",
            paths.ubisoft_prefix_dir.display()
        ))
    }
}
