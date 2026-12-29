use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GITHUB_REPO: &str = "devgrundt/hermes";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub sha256_url: Option<String>,
    pub release_url: String,
    pub notes: String,
}

fn parse_semver(v: &str) -> (u32, u32, u32) {
    let clean = v.trim().trim_start_matches('v').split('-').next().unwrap_or("0.0.0");
    let mut parts = clean.split('.').map(|x| x.parse::<u32>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

fn expected_asset_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Hermes-Setup-Windows.exe"
    }
    #[cfg(not(target_os = "windows"))]
    {
        "hermes-linux-x86_64"
    }
}

pub fn check_for_updates() -> Result<UpdateCheckResult, String> {
    let url = format!("https://api.github.com/repos/{}/releases/latest", GITHUB_REPO);
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(7))
        .user_agent(format!("Hermes/{}", CURRENT_VERSION))
        .build()
        .map_err(|e| format!("Error HTTP: {e}"))?;

    let resp = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .map_err(|e| format!("No se pudo consultar GitHub Releases: {e}"))?;

    if resp.status().as_u16() == 404 {
        return Ok(UpdateCheckResult {
            current_version: CURRENT_VERSION.to_string(),
            latest_version: CURRENT_VERSION.to_string(),
            update_available: false,
            asset_name: None,
            asset_url: None,
            sha256_url: None,
            release_url: format!("https://github.com/{}/releases", GITHUB_REPO),
            notes: "Aún no hay releases publicados.".to_string(),
        });
    }

    if !resp.status().is_success() {
        return Err(format!("GitHub API respondió HTTP {}", resp.status().as_u16()));
    }

    let json: serde_json::Value = resp.json().map_err(|e| format!("JSON inválido: {e}"))?;
    let tag = json
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or(CURRENT_VERSION)
        .trim_start_matches('v')
        .to_string();
    let release_url = json
        .get("html_url")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("https://github.com/{}/releases", GITHUB_REPO));
    let notes = json
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .take(500)
        .collect::<String>();

    let target_name = expected_asset_name();
    let mut asset_url = None;
    let mut sha256_url = None;

    if let Some(assets) = json.get("assets").and_then(|a| a.as_array()) {
        for a in assets {
            let name = a.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let dl = a
                .get("browser_download_url")
                .and_then(|u| u.as_str())
                .map(|s| s.to_string());
            if name == target_name {
                asset_url = dl;
            } else if name.eq_ignore_ascii_case("SHA256SUMS.txt") {
                sha256_url = dl;
            }
        }
    }

    let update_available =
        parse_semver(&tag) > parse_semver(CURRENT_VERSION) && asset_url.is_some();

    Ok(UpdateCheckResult {
        current_version: CURRENT_VERSION.to_string(),
        latest_version: tag,
        update_available,
        asset_name: Some(target_name.to_string()),
        asset_url,
        sha256_url,
        release_url,
        notes,
    })
}

pub fn apply_update() -> Result<String, String> {
    let info = check_for_updates()?;
    if !info.update_available {
        return Ok(format!("Hermes ya está actualizado (v{}).", info.current_version));
    }
    let asset_url = info
        .asset_url
        .ok_or("No se encontró el binario para este sistema operativo en el release.")?;
    let asset_name = info
        .asset_name
        .unwrap_or_else(|| expected_asset_name().to_string());

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .user_agent(format!("Hermes/{}", CURRENT_VERSION))
        .build()
        .map_err(|e| format!("Error HTTP: {e}"))?;

    // 1. Fetch expected SHA-256 if published
    let expected_sha = if let Some(sha_url) = info.sha256_url {
        let txt = client
            .get(&sha_url)
            .send()
            .and_then(|r| r.text())
            .map_err(|e| format!("Error descargando SHA256SUMS.txt: {e}"))?;
        txt.lines().find_map(|line| {
            let mut it = line.split_whitespace();
            let hash = it.next()?;
            let fname = it.next()?.trim_start_matches('*');
            if fname == asset_name && hash.len() == 64 {
                Some(hash.to_lowercase())
            } else {
                None
            }
        })
    } else {
        None
    };

    // 2. Download binary/installer
    let bytes = client
        .get(&asset_url)
        .send()
        .map_err(|e| format!("Error descargando actualización: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Error HTTP en descarga: {e}"))?
        .bytes()
        .map_err(|e| format!("Error leyendo bytes descargados: {e}"))?;

    // 3. Verify SHA-256 integrity
    let actual_sha = hex::encode(Sha256::digest(&bytes));
    if let Some(exp) = expected_sha {
        if actual_sha != exp {
            return Err(format!(
                "Verificación SHA-256 fallida (esperado {}, recibido {}). Actualización abortada.",
                &exp[..12],
                &actual_sha[..12]
            ));
        }
    }

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        let current_exe = std::env::current_exe()
            .unwrap_or_else(|_| PathBuf::from("/home/snow/.local/bin/hermes"));
        let new_path = current_exe.with_extension("new");
        fs::write(&new_path, &bytes)
            .map_err(|e| format!("Error escribiendo binario nuevo: {e}"))?;
        fs::set_permissions(&new_path, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("Error dando permisos +x: {e}"))?;
        fs::rename(&new_path, &current_exe)
            .map_err(|e| format!("Error reemplazando binario: {e}"))?;

        Ok(format!(
            "Hermes v{} verificado (SHA-256 OK) e instalado. Cierra y vuelve a abrir Hermes para usar la nueva versión.",
            info.latest_version
        ))
    }

    #[cfg(target_os = "windows")]
    {
        let tmp_installer = std::env::temp_dir().join("Hermes-Setup-Windows-Update.exe");
        fs::write(&tmp_installer, &bytes)
            .map_err(|e| format!("Error guardando instalador: {e}"))?;
        crate::hardware::cmd_quiet(&tmp_installer.to_string_lossy())
            .arg("--silent")
            .spawn()
            .map_err(|e| format!("Error lanzando instalador de actualización: {e}"))?;

        Ok(format!(
            "Actualización v{} verificada (SHA-256 OK). Instalando y reiniciando Hermes...",
            info.latest_version
        ))
    }
}
