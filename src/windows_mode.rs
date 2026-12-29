use crate::hardware::cmd_quiet;
use crate::models::HandoffPayload;
use crate::paths::HermesPaths;
use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use std::fs;
use std::path::PathBuf;

pub fn detect_windows_efi_id() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(out) = cmd_quiet("efibootmgr").output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                let re = Regex::new(r"(?i)^Boot([0-9A-Fa-f]{4})\*?\s+.*Windows").ok()?;
                for line in text.lines() {
                    if let Some(cap) = re.captures(line) {
                        return Some(cap[1].to_string());
                    }
                }
            }
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        Some("0001".to_string())
    }
}

fn handoff_paths(paths: &HermesPaths) -> Vec<PathBuf> {
    let mut list = Vec::new();
    if let Some(bridge) = &paths.shared_bridge_dir {
        list.push(bridge.join("handoff.json"));
    }
    #[cfg(target_os = "linux")]
    {
        for base in [
            "/media/snow/Windows-GTA/Hermes",
            "/media/snow/JuegosWin/Hermes",
            "/media/snow/Windows-11/Hermes",
            "/media/snow/246A1B576A1B2558/Hermes",
        ] {
            let p = PathBuf::from(base);
            if p.parent().map(|x| x.exists()).unwrap_or(false) {
                let _ = fs::create_dir_all(&p);
                let f = p.join("handoff.json");
                if !list.contains(&f) {
                    list.push(f);
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        for f in [
            PathBuf::from(r"D:\Hermes\handoff.json"),
            PathBuf::from(r"E:\Hermes\handoff.json"),
            PathBuf::from(r"C:\Hermes\handoff.json"),
        ] {
            if !list.contains(&f) {
                list.push(f);
            }
        }
    }
    list
}

pub fn write_handoff(paths: &HermesPaths, payload: &HandoffPayload) -> Result<(), String> {
    // On Linux, try mounting JuegosWin or Windows C: if not yet mounted via udisksctl (non-blocking best-effort)
    #[cfg(target_os = "linux")]
    {
        if !PathBuf::from("/media/snow/Windows-GTA").exists() && !PathBuf::from("/media/snow/JuegosWin").exists() {
            let _ = cmd_quiet("udisksctl").args(["mount", "-b", "/dev/sda2"]).output();
        }
        if !PathBuf::from("/media/snow/Windows-11").exists() && !PathBuf::from("/media/snow/246A1B576A1B2558").exists() {
            let _ = cmd_quiet("udisksctl").args(["mount", "-b", "/dev/sdc3"]).output();
        }
    }

    let json = serde_json::to_string_pretty(payload).map_err(|e| e.to_string())?;
    for p in handoff_paths(paths) {
        if let Some(parent) = p.parent() {
            if parent.exists() {
                let _ = fs::write(&p, &json);
            }
        }
    }
    Ok(())
}

pub fn read_pending_handoff(paths: &HermesPaths) -> Option<HandoffPayload> {
    let expected_os = if cfg!(windows) { "windows" } else { "linux" };
    for p in handoff_paths(paths) {
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(payload) = serde_json::from_str::<HandoffPayload>(&raw) {
                if payload.target_os == expected_os {
                    if let Ok(dt) = DateTime::parse_from_rfc3339(&payload.created_at) {
                        // Valid within 30 minutes of reboot
                        if Utc::now().signed_duration_since(dt.with_timezone(&Utc))
                            < Duration::minutes(30)
                        {
                            return Some(payload);
                        }
                    }
                }
            }
        }
    }
    None
}

pub fn clear_handoff(paths: &HermesPaths) {
    for p in handoff_paths(paths) {
        let _ = fs::remove_file(&p);
    }
}

pub fn switch_os(
    paths: &HermesPaths,
    game_id: Option<String>,
    game_title: Option<String>,
    platform: Option<String>,
    store_id: Option<String>,
) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        let win_id = detect_windows_efi_id()
            .ok_or("No se encontró la entrada UEFI de Windows 11 en efibootmgr.")?;

        if game_id.is_some() || game_title.is_some() {
            let payload = HandoffPayload {
                target_os: "windows".to_string(),
                game_id,
                game_title: game_title.clone(),
                platform,
                store_id,
                created_at: Utc::now().to_rfc3339(),
            };
            let _ = write_handoff(paths, &payload);
        }

        let boot_out = cmd_quiet("sudo")
            .args(["-n", "/usr/bin/efibootmgr", "--bootnext", &win_id])
            .output()
            .map_err(|e| format!("Error ejecutando efibootmgr: {e}"))?;

        if !boot_out.status.success() {
            return Err(format!(
                "No se pudo fijar UEFI BootNext {}: {}",
                win_id,
                String::from_utf8_lossy(&boot_out.stderr)
            ));
        }

        // Trigger reboot asynchronously after 1.5s so the UI receives the confirmation cleanly
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let _ = cmd_quiet("sudo")
                .args(["-n", "/usr/bin/systemctl", "reboot"])
                .status();
        });

        Ok(format!(
            "UEFI BootNext fijado en Windows 11 ({}). Reiniciando Snow ahora{}...",
            win_id,
            game_title
                .map(|t| format!(" con '{}' en cola", t))
                .unwrap_or_default()
        ))
    }

    #[cfg(target_os = "windows")]
    {
        if game_id.is_some() || game_title.is_some() {
            let payload = HandoffPayload {
                target_os: "linux".to_string(),
                game_id,
                game_title,
                platform,
                store_id,
                created_at: Utc::now().to_rfc3339(),
            };
            let _ = write_handoff(paths, &payload);
        }

        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let _ = cmd_quiet("shutdown").args(["/r", "/t", "0"]).status();
        });

        Ok("Reiniciando equipo de vuelta a Linux Mint (Snow, prioridad UEFI #1)...".to_string())
    }
}
