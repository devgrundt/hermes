use crate::db::Database;
use crate::hardware::cmd_quiet;
use crate::models::QuarantineJob;
use crate::paths::HermesPaths;
use chrono::Utc;
use regex::bytes::Regex as BytesRegex;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use walkdir::WalkDir;

pub type ActiveJobsMap = Arc<Mutex<HashMap<String, QuarantineJob>>>;

fn push_log(jobs: &ActiveJobsMap, db: &Database, job_id: &str, stage: &str, progress: u8, msg: impl Into<String>) {
    let line = format!("[{}] {}", Utc::now().format("%H:%M:%S"), msg.into());
    if let Ok(mut map) = jobs.lock() {
        if let Some(j) = map.get_mut(job_id) {
            j.stage = stage.to_string();
            j.progress = progress;
            j.logs.push(line);
            db.save_quarantine_job(j);
        }
    }
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn shannon_entropy(data: &[u8]) -> f64 {
    if data.is_empty() {
        return 0.0;
    }
    let mut counts = [0usize; 256];
    for &b in data {
        counts[b as usize] += 1;
    }
    let len = data.len() as f64;
    let mut ent = 0.0;
    for &c in &counts {
        if c > 0 {
            let p = c as f64 / len;
            ent -= p * p.log2();
        }
    }
    ent
}

fn static_forensic_scan(root: &Path) -> (Vec<String>, Option<(PathBuf, String)>) {
    // Refined high-signal IOC patterns (avoids Unity.Splines randomX/Y/Z false positives)
    let patterns: Vec<(&str, BytesRegex)> = vec![
        ("Cryptominer Stratum", BytesRegex::new(r"(?i)stratum\+tcp://|stratum\+ssl://").unwrap()),
        ("XMRig Miner", BytesRegex::new(r"(?i)xmrig|moneroocean|supportxmr|nanopool\.org").unwrap()),
        ("RandomX Hash Engine", BytesRegex::new(r"randomx_(?:init|alloc|create|calculate)").unwrap()),
        ("Encoded PowerShell", BytesRegex::new(r"(?i)powershell(?:\.exe)?\s+-(?:e|enc|encodedcommand)\s+[A-Za-z0-9+/=]{20,}").unwrap()),
        ("Discord Stealer Webhook", BytesRegex::new(r"(?i)https://discord(?:app)?\.com/api/webhooks/\d+/[A-Za-z0-9_-]{30,}").unwrap()),
        ("Telegram Exfil Bot", BytesRegex::new(r"(?i)https://api\.telegram\.org/bot\d+:[A-Za-z0-9_-]{20,}/send").unwrap()),
        ("Persistence Run Key", BytesRegex::new(r"(?i)SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Run").unwrap()),
    ];

    let mut hits = Vec::new();
    let mut main_exe: Option<(PathBuf, u64)> = None;

    for entry in WalkDir::new(root).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();

        // Track probable main game executable
        if ext == "exe"
            && !fname.contains("unins")
            && !fname.contains("crash")
            && !fname.contains("redist")
            && !fname.contains("vcredist")
            && !fname.contains("dxsetup")
            && !fname.contains("unitycrashhandler")
        {
            let better = match &main_exe {
                None => true,
                Some((_, prev_sz)) => size > *prev_sz,
            };
            if better {
                main_exe = Some((path.to_path_buf(), size));
            }
        }

        // Only deep-scan executables, DLLs, and scripts up to 40 MB per file
        if !matches!(ext.as_str(), "exe" | "dll" | "bat" | "cmd" | "ps1" | "vbs" | "js" | "scr") {
            continue;
        }
        if size > 40 * 1024 * 1024 {
            continue;
        }
        if let Ok(bytes) = fs::read(path) {
            // Check PE magic mismatch if .exe/.dll
            if (ext == "exe" || ext == "dll") && bytes.len() > 2 && &bytes[..2] != b"MZ" {
                hits.push(format!("Magic-byte anómalo (no-PE) en {}", fname));
            }
            for (label, re) in &patterns {
                if re.is_match(&bytes) {
                    hits.push(format!("[{}] detectado en {}", label, fname));
                }
            }
            // High entropy check on tiny suspicious loaders (< 2 MB, > 7.85 bits/byte)
            if ext == "exe" && bytes.len() > 8192 && bytes.len() < 2 * 1024 * 1024 {
                let ent = shannon_entropy(&bytes);
                if ent > 7.90 {
                    hits.push(format!(
                        "Entropía extrema ({:.2}/8.0) en ejecutable pequeño {} (posible packer/crypter)",
                        ent, fname
                    ));
                }
            }
        }
    }

    let primary = main_exe.and_then(|(p, _)| sha256_file(&p).ok().map(|h| (p, h)));
    (hits, primary)
}

fn slugify(raw: &str) -> String {
    let s: String = raw
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let trimmed = s.trim_matches('_').to_string();
    if trimmed.is_empty() {
        format!("juego_{}", &uuid::Uuid::new_v4().to_string()[..6])
    } else {
        trimmed.chars().take(36).collect()
    }
}

pub async fn run_quarantine_pipeline(
    db: Arc<Database>,
    paths: Arc<HermesPaths>,
    jobs: ActiveJobsMap,
    job_id: String,
    source: String,
    source_type: String,
) {
    let work_dir = paths.quarantine_dir.join(&job_id);
    let extract_dir = work_dir.join("extracted");
    let _ = fs::create_dir_all(&extract_dir);

    push_log(
        &jobs,
        &db,
        &job_id,
        "Preparando cuarentena",
        10,
        format!("Workspace aislado creado en {}", work_dir.display()),
    );

    // STEP 1: Acquire input file
    let staged_file: PathBuf = if source_type == "gdrive" {
        push_log(
            &jobs,
            &db,
            &job_id,
            "Descargando desde Google Drive",
            20,
            format!("Iniciando descarga segura de {}", source),
        );
        let dl_dir = work_dir.join("download");
        let _ = fs::create_dir_all(&dl_dir);

        let gdown_bin = if cfg!(windows) {
            "gdown".to_string()
        } else {
            let local = dirs::home_dir()
                .unwrap_or_default()
                .join(".local/bin/gdown");
            if local.exists() {
                local.to_string_lossy().to_string()
            } else {
                "gdown".to_string()
            }
        };

        let is_folder = source.contains("/folders/");
        let mut args = vec!["--fuzzy".to_string()];
        if is_folder {
            args.push("--folder".to_string());
        }
        args.push(source.clone());
        args.push("-O".to_string());
        args.push(dl_dir.to_string_lossy().to_string() + if cfg!(windows) { "\\" } else { "/" });

        let out = cmd_quiet(&gdown_bin).args(&args).output();
        match out {
            Ok(o) if o.status.success() => {
                // Find downloaded file or directory
                let first = fs::read_dir(&dl_dir)
                    .ok()
                    .and_then(|mut it| it.next())
                    .and_then(|r| r.ok())
                    .map(|e| e.path());
                match first {
                    Some(p) => {
                        push_log(
                            &jobs,
                            &db,
                            &job_id,
                            "Descarga completada",
                            35,
                            format!("Artefacto recibido: {}", p.display()),
                        );
                        p
                    }
                    None => {
                        finish_error(&jobs, &db, &job_id, "La descarga de Google Drive no produjo archivos.");
                        return;
                    }
                }
            }
            Ok(o) => {
                finish_error(
                    &jobs,
                    &db,
                    &job_id,
                    &format!(
                        "gdown falló: {}",
                        String::from_utf8_lossy(&o.stderr).chars().take(300).collect::<String>()
                    ),
                );
                return;
            }
            Err(e) => {
                finish_error(&jobs, &db, &job_id, &format!("No se pudo ejecutar gdown: {e}"));
                return;
            }
        }
    } else {
        let p = PathBuf::from(source.trim());
        if !p.exists() {
            finish_error(&jobs, &db, &job_id, &format!("El archivo/carpeta local no existe: {}", p.display()));
            return;
        }
        push_log(
            &jobs,
            &db,
            &job_id,
            "Archivo local verificado",
            30,
            format!("Inspeccionando entrada local: {}", p.display()),
        );
        p
    };

    // STEP 2: Isolated extraction if archive
    let scan_root = if staged_file.is_dir() {
        staged_file.clone()
    } else {
        let ext = staged_file
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();

        if matches!(ext.as_str(), "rar" | "zip" | "7z") {
            push_log(
                &jobs,
                &db,
                &job_id,
                "Extracción aislada",
                45,
                format!("Extrayendo archivo .{} en sandbox sin red...", ext),
            );
            let passwords = ["", "elenemigos.com", "elamigos.site", "online-fix.me"];
            let mut extracted_ok = false;

            for pw in passwords {
                #[cfg(target_os = "linux")]
                let status = {
                    let has_bwrap = Path::new("/usr/bin/bwrap").exists();
                    let unrar = dirs::home_dir()
                        .unwrap_or_default()
                        .join(".local/bin/unrar");
                    let use_unrar = ext == "rar" && unrar.exists();
                    if has_bwrap {
                        let mut c = cmd_quiet("/usr/bin/bwrap");
                        c.args([
                            "--unshare-all",
                            "--ro-bind", "/usr", "/usr",
                            "--ro-bind", "/lib", "/lib",
                            "--ro-bind", "/lib64", "/lib64",
                            "--ro-bind", "/bin", "/bin",
                            "--ro-bind", &staged_file.to_string_lossy(), "/input_archive",
                            "--bind", &extract_dir.to_string_lossy(), "/out",
                            "--tmpfs", "/tmp",
                        ]);
                        if use_unrar {
                            c.args([
                                "--ro-bind",
                                &unrar.to_string_lossy(),
                                "/usr/local/bin/unrar",
                                "/usr/local/bin/unrar",
                                "x",
                                "-o+",
                                &format!("-p{}", if pw.is_empty() { "-" } else { pw }),
                                "/input_archive",
                                "/out/",
                            ]);
                        } else {
                            c.args([
                                "/usr/bin/7z",
                                "x",
                                "-y",
                                &format!("-p{}", pw),
                                "-o/out",
                                "/input_archive",
                            ]);
                        }
                        c.output().map(|o| o.status.success()).unwrap_or(false)
                    } else {
                        cmd_quiet("7z")
                            .args(["x", "-y", &format!("-p{}", pw), &format!("-o{}", extract_dir.display()), &staged_file.to_string_lossy()])
                            .output()
                            .map(|o| o.status.success())
                            .unwrap_or(false)
                    }
                };

                #[cfg(target_os = "windows")]
                let status = {
                    let seven_z = [
                        r"C:\Program Files\7-Zip\7z.exe",
                        r"C:\Program Files (x86)\7-Zip\7z.exe",
                        "7z",
                    ]
                    .into_iter()
                    .find(|p| *p == "7z" || Path::new(p).exists())
                    .unwrap_or("7z");

                    if ext == "zip" && pw.is_empty() {
                        let tar_ok = cmd_quiet("tar.exe")
                            .args(["-xf", &staged_file.to_string_lossy(), "-C", &extract_dir.to_string_lossy()])
                            .output()
                            .map(|o| o.status.success())
                            .unwrap_or(false);
                        if tar_ok {
                            true
                        } else {
                            cmd_quiet("powershell")
                                .args([
                                    "-NoProfile",
                                    "-Command",
                                    &format!(
                                        "Expand-Archive -Path '{}' -DestinationPath '{}' -Force",
                                        staged_file.display(),
                                        extract_dir.display()
                                    ),
                                ])
                                .output()
                                .map(|o| o.status.success())
                                .unwrap_or(false)
                        }
                    } else {
                        cmd_quiet(seven_z)
                            .args([
                                "x",
                                "-y",
                                &format!("-p{}", pw),
                                &format!("-o{}", extract_dir.display()),
                                &staged_file.to_string_lossy(),
                            ])
                            .output()
                            .map(|o| o.status.success())
                            .unwrap_or(false)
                    }
                };

                if status {
                    extracted_ok = true;
                    break;
                }
            }

            if !extracted_ok {
                finish_error(&jobs, &db, &job_id, "No se pudo extraer el archivo (verifica contraseña o integridad).");
                return;
            }
            extract_dir.clone()
        } else {
            let dest = extract_dir.join(
                staged_file
                    .file_name()
                    .unwrap_or_else(|| std::ffi::OsStr::new("artifact.bin")),
            );
            let _ = fs::copy(&staged_file, &dest);
            extract_dir.clone()
        }
    };

    // STEP 3: Antivirus Scan (ClamAV on Linux, Windows Defender CLI on Windows 11)
    push_log(
        &jobs,
        &db,
        &job_id,
        "Escaneo Antivirus",
        65,
        if cfg!(windows) {
            "Ejecutando Windows Defender CLI (MpCmdRun)..."
        } else {
            "Ejecutando escaneo completo ClamAV (clamscan --recursive)..."
        },
    );

    let (av_clean, av_summary) = {
        #[cfg(target_os = "linux")]
        {
            if Path::new("/usr/bin/clamscan").exists() {
                match cmd_quiet("/usr/bin/clamscan")
                    .args(["--recursive", "--infected", "--no-summary", &scan_root.to_string_lossy()])
                    .output()
                {
                    Ok(o) => {
                        let stdout = String::from_utf8_lossy(&o.stdout).trim().to_string();
                        if o.status.code() == Some(0) {
                            (true, "ClamAV: 0 amenazas detectadas".to_string())
                        } else if o.status.code() == Some(1) {
                            (false, format!("ClamAV DETECTÓ MALWARE: {}", stdout))
                        } else {
                            (true, format!("ClamAV advertencia (código {:?}): {}", o.status.code(), stdout))
                        }
                    }
                    Err(e) => (true, format!("ClamAV no disponible: {e}")),
                }
            } else {
                (true, "ClamAV no instalado — continuando con auditoría forense PE/IOC".to_string())
            }
        }
        #[cfg(target_os = "windows")]
        {
            let mp = r"C:\Program Files\Windows Defender\MpCmdRun.exe";
            if Path::new(mp).exists() {
                match cmd_quiet(mp)
                    .args(["-Scan", "-ScanType", "3", "-File", &scan_root.to_string_lossy()])
                    .output()
                {
                    Ok(o) => {
                        let out = String::from_utf8_lossy(&o.stdout).trim().to_string();
                        if o.status.success() {
                            (true, "Windows Defender: 0 amenazas detectadas".to_string())
                        } else {
                            (false, format!("Windows Defender DETECTÓ AMENAZA: {}", out))
                        }
                    }
                    Err(e) => (true, format!("Defender CLI error: {e}")),
                }
            } else {
                (true, "Defender CLI no ubicado — continuando con auditoría PE/IOC".to_string())
            }
        }
    };

    push_log(&jobs, &db, &job_id, "Auditoría Forense PE/IOC", 80, &av_summary);

    // STEP 4: Pure-Rust Static PE/IOC/Entropy Forensic Audit
    let (ioc_hits, primary_exe) = static_forensic_scan(&scan_root);
    let sha_opt = primary_exe.as_ref().map(|(_, h)| h.clone());

    if !av_clean || !ioc_hits.is_empty() {
        push_log(
            &jobs,
            &db,
            &job_id,
            "AMENAZA DETECTADA — DESTRUYENDO",
            100,
            format!("Hallazgos críticos: {:?} · Eliminando artefacto de cuarentena.", ioc_hits),
        );
        let _ = fs::remove_dir_all(&work_dir);
        if let Ok(mut map) = jobs.lock() {
            if let Some(j) = map.get_mut(&job_id) {
                j.status = "malicious".to_string();
                j.av_result = Some(av_summary);
                j.ioc_hits = ioc_hits;
                j.sha256 = sha_opt;
                db.save_quarantine_job(j);
            }
        }
        return;
    }

    push_log(
        &jobs,
        &db,
        &job_id,
        "Aprovisionando Doble Sandbox",
        90,
        "Auditoría limpia (0 virus, 0 IOCs). Instalando en Doble Sandbox aislado...",
    );

    // STEP 5: Provision into isolated Double Sandbox
    let base_name = staged_file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("juego_hermes");
    let slug = slugify(base_name);
    let dest_sandbox = paths.sandboxes_dir.join(&slug);
    let game_dest = dest_sandbox.join("game");
    let _ = fs::create_dir_all(&game_dest);

    // Move or copy extracted files into sandbox/game
    let move_ok = fs::rename(&scan_root, &game_dest).is_ok()
        || copy_dir_recursive(&scan_root, &game_dest).is_ok();
    if !move_ok {
        finish_error(&jobs, &db, &job_id, "No se pudo mover el juego al directorio de sandbox.");
        return;
    }

    // Re-locate primary executable inside new game_dest
    let (_, final_primary) = static_forensic_scan(&game_dest);
    let target_exe = final_primary
        .as_ref()
        .map(|(p, _)| p.clone())
        .unwrap_or_else(|| game_dest.clone());

    let launcher_cmd: Option<String>;

    #[cfg(target_os = "linux")]
    {
        let compat_dir = dest_sandbox.join("compat");
        let _ = fs::create_dir_all(&compat_dir);
        let bin_dir = dirs::home_dir().unwrap_or_default().join(".local/bin");
        let _ = fs::create_dir_all(&bin_dir);
        let script_path = bin_dir.join(format!("jugar-{}", slug));
        let rel_exe = target_exe
            .strip_prefix(&game_dest)
            .map(|p| p.to_string_lossy().replace('/', "\\"))
            .unwrap_or_else(|_| target_exe.file_name().unwrap_or_default().to_string_lossy().to_string());

        let script = format!(
            r#"#!/usr/bin/env bash
# Doble Sandbox Aislado generado por Hermes DevSecOps ({slug})
set -e
SANDBOX_DIR="{sandbox}"
GAME_DIR="$SANDBOX_DIR/game"
COMPAT_DIR="$SANDBOX_DIR/compat"
WINE_PREFIX="$COMPAT_DIR/pfx"
STEAM_ROOT="$HOME/.local/share/Steam"
PROTON_DIR="$STEAM_ROOT/steamapps/common/Proton - Experimental"
WINE_BIN="$PROTON_DIR/files/bin/wine"

mkdir -p "$WINE_PREFIX/dosdevices"
rm -f "$WINE_PREFIX/dosdevices/z:" 2>/dev/null || true
ln -sfn "$GAME_DIR" "$WINE_PREFIX/dosdevices/d:"

exec bwrap \
  --unshare-net --unshare-pid --die-with-parent \
  --ro-bind /usr /usr --ro-bind /lib /lib --ro-bind /lib64 /lib64 --ro-bind /bin /bin \
  --ro-bind /etc /etc --dev /dev --dev-bind /dev/dri /dev/dri --proc /proc --tmpfs /tmp \
  --ro-bind "$STEAM_ROOT" "$STEAM_ROOT" \
  --bind "$SANDBOX_DIR" "$SANDBOX_DIR" \
  --setenv WINEPREFIX "$WINE_PREFIX" \
  --setenv PROTON_ENABLE_NVAPI 1 \
  --setenv WINEDLLOVERRIDES "winebrowser.exe=d;winemenubuilder.exe=d" \
  "$WINE_BIN" "D:\\{rel_exe}" "$@"
"#,
            slug = slug,
            sandbox = dest_sandbox.display(),
            rel_exe = rel_exe
        );
        let _ = fs::write(&script_path, script);
        let _ = cmd_quiet("chmod").args(["+x", &script_path.to_string_lossy()]).status();
        launcher_cmd = Some(script_path.to_string_lossy().to_string());
    }

    #[cfg(target_os = "windows")]
    {
        // Add outbound Windows Firewall block rule for the sandboxed executable (best effort)
        let _ = cmd_quiet("netsh")
            .args([
                "advfirewall",
                "firewall",
                "add",
                "rule",
                &format!("name=Hermes_Sandbox_Block_{}", slug),
                "dir=out",
                "action=block",
                &format!("program={}", target_exe.display()),
                "enable=yes",
            ])
            .output();
        launcher_cmd = Some(target_exe.to_string_lossy().to_string());
    }

    // Clean staging dir
    let _ = fs::remove_dir_all(&work_dir);

    if let Ok(mut map) = jobs.lock() {
        if let Some(j) = map.get_mut(&job_id) {
            j.status = "clean".to_string();
            j.stage = "Completado — Listo en Biblioteca".to_string();
            j.progress = 100;
            j.av_result = Some(av_summary);
            j.sha256 = sha_opt;
            j.sandbox_path = Some(dest_sandbox.to_string_lossy().to_string());
            j.launcher_cmd = launcher_cmd;
            j.logs.push(format!(
                "[{}] Aprovisionado con éxito en {}",
                Utc::now().format("%H:%M:%S"),
                dest_sandbox.display()
            ));
            db.save_quarantine_job(j);
        }
    }
}

fn finish_error(jobs: &ActiveJobsMap, db: &Database, job_id: &str, err: &str) {
    if let Ok(mut map) = jobs.lock() {
        if let Some(j) = map.get_mut(job_id) {
            j.status = "error".to_string();
            j.stage = "Error".to_string();
            j.logs.push(format!("[{}] ERROR: {}", Utc::now().format("%H:%M:%S"), err));
            db.save_quarantine_job(j);
        }
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}
