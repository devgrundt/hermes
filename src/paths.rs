use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct HermesPaths {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub tools_dir: PathBuf,
    pub epic_accounts_dir: PathBuf,
    pub ubisoft_prefix_dir: PathBuf,
    pub quarantine_dir: PathBuf,
    pub sandboxes_dir: PathBuf,
    pub optimizer_dir: PathBuf,
    pub shared_bridge_dir: Option<PathBuf>,
}

impl HermesPaths {
    pub fn resolve() -> Self {
        let data_dir = Self::pick_data_dir();
        let _ = std::fs::create_dir_all(&data_dir);

        let tools_dir = Self::resolve_tools_dir(&data_dir);
        let epic_accounts_dir = data_dir.join("epic-accounts");
        let ubisoft_prefix_dir = data_dir.join("ubisoft-prefix");
        let quarantine_dir = data_dir.join("quarantine");
        let sandboxes_dir = Self::resolve_sandboxes_dir(&data_dir);
        let optimizer_dir = data_dir.join("optimizer-runs");

        for d in [
            &epic_accounts_dir,
            &ubisoft_prefix_dir,
            &quarantine_dir,
            &sandboxes_dir,
            &optimizer_dir,
        ] {
            let _ = std::fs::create_dir_all(d);
        }

        let db_path = data_dir.join("hermes.db");
        let shared_bridge_dir = Self::find_shared_bridge();

        Self {
            data_dir,
            db_path,
            tools_dir,
            epic_accounts_dir,
            ubisoft_prefix_dir,
            quarantine_dir,
            sandboxes_dir,
            optimizer_dir,
            shared_bridge_dir,
        }
    }

    fn pick_data_dir() -> PathBuf {
        if let Ok(env_dir) = std::env::var("HERMES_DATA_DIR") {
            if !env_dir.trim().is_empty() {
                return PathBuf::from(env_dir);
            }
        }

        #[cfg(target_os = "linux")]
        {
            for base in ["/mnt/almacen-hdd", "/mnt/juegos-hdd"] {
                if Path::new(base).exists() {
                    return PathBuf::from(base).join("hermes");
                }
            }
            dirs::data_local_dir()
                .unwrap_or_else(|| PathBuf::from("/tmp"))
                .join("hermes")
        }

        #[cfg(target_os = "windows")]
        {
            // Keep existing Hermes data folder if already configured on another drive or C:\Hermes
            for letter in ["D", "E", "F"] {
                let drive = PathBuf::from(format!("{}:\\", letter));
                if drive.exists() {
                    let marker_hermes = drive.join("Hermes");
                    if marker_hermes.exists() {
                        return marker_hermes;
                    }
                }
            }
            let legacy_c = PathBuf::from(r"C:\Hermes");
            if legacy_c.join("hermes.db").exists() {
                return legacy_c;
            }
            // Standard user-writable location on any Windows PC (no Admin/UAC required)
            dirs::data_local_dir()
                .unwrap_or_else(|| PathBuf::from(r"C:\Hermes"))
                .join("Hermes")
        }
    }

    fn resolve_tools_dir(data_dir: &Path) -> PathBuf {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                let candidate = parent.join("tools");
                if candidate.exists() {
                    return candidate;
                }
            }
        }
        let d = data_dir.join("tools");
        let _ = std::fs::create_dir_all(&d);
        d
    }

    fn resolve_sandboxes_dir(data_dir: &Path) -> PathBuf {
        #[cfg(target_os = "linux")]
        {
            for p in ["/mnt/almacen-hdd/juegos", "/mnt/juegos-hdd/juegos"] {
                let existing = PathBuf::from(p);
                if existing.exists() {
                    return existing;
                }
            }
            data_dir.join("sandboxes")
        }
        #[cfg(target_os = "windows")]
        {
            data_dir.join("Sandboxes")
        }
    }

    pub fn find_shared_bridge() -> Option<PathBuf> {
        #[cfg(target_os = "linux")]
        {
            let candidates = [
                PathBuf::from("/media/snow/Windows-GTA/Hermes"),
                PathBuf::from("/media/snow/JuegosWin/Hermes"),
                PathBuf::from("/media/snow/Windows-11/Hermes"),
                PathBuf::from("/media/snow/246A1B576A1B2558/Hermes"),
                PathBuf::from("/mnt/almacen-hdd/hermes/bridge"),
                PathBuf::from("/mnt/juegos-hdd/hermes/bridge"),
            ];
            for c in candidates {
                if let Some(parent) = c.parent() {
                    if parent.exists() {
                        let _ = std::fs::create_dir_all(&c);
                        return Some(c);
                    }
                }
            }
            None
        }

        #[cfg(target_os = "windows")]
        {
            for letter in ["D", "E", "F"] {
                let drive = PathBuf::from(format!("{}:\\", letter));
                if drive.exists() {
                    let bridge = drive.join("Hermes");
                    if bridge.exists() || drive.join("Epic").exists() {
                        let _ = std::fs::create_dir_all(&bridge);
                        return Some(bridge);
                    }
                }
            }
            let c_hermes = PathBuf::from(r"C:\Hermes");
            let _ = std::fs::create_dir_all(&c_hermes);
            Some(c_hermes)
        }
    }

    pub fn legendary_bin(&self) -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        let names = ["legendary.exe", "legendary_windows_x64.exe"];
        #[cfg(not(target_os = "windows"))]
        let names = ["legendary", "legendary_linux_x64"];

        for name in names {
            let p = self.tools_dir.join(name);
            if p.exists() {
                return Some(p);
            }
            #[cfg(target_os = "windows")]
            {
                let c = PathBuf::from(r"C:\Hermes\tools").join(name);
                if c.exists() {
                    return Some(c);
                }
            }
        }

        if let Ok(path_env) = std::env::var("PATH") {
            let sep = if cfg!(windows) { ';' } else { ':' };
            for dir in path_env.split(sep) {
                for name in names {
                    let candidate = Path::new(dir).join(name);
                    if candidate.exists() {
                        return Some(candidate);
                    }
                }
            }
        }
        None
    }

    pub fn presentmon_bin(&self) -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        {
            let candidates = [
                self.tools_dir.join("PresentMon.exe"),
                PathBuf::from(r"C:\Hermes\tools\PresentMon.exe"),
            ];
            for c in candidates {
                if c.exists() {
                    return Some(c);
                }
            }
        }
        None
    }
}
