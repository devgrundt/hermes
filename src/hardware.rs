use crate::models::{DiskSpaceInfo, HardwareSnapshot};
use std::process::Command;
use sysinfo::{Disks, System};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

pub fn cmd_quiet(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[derive(Debug, Clone, Default)]
pub struct NvidiaSample {
    pub name: String,
    pub driver: String,
    pub temp_c: Option<i32>,
    pub util_pct: Option<i32>,
    pub vram_used_mib: Option<u64>,
    pub vram_total_mib: Option<u64>,
    pub clock_mhz: Option<u32>,
    pub power_w: Option<f32>,
}

pub fn query_nvidia() -> NvidiaSample {
    let mut sample = NvidiaSample::default();
    #[allow(unused_mut)]
    let mut candidates = vec!["nvidia-smi"];
    #[cfg(target_os = "windows")]
    {
        candidates.push(r"C:\Windows\System32\nvidia-smi.exe");
        candidates.push(r"C:\Program Files\NVIDIA Corporation\NVSMI\nvidia-smi.exe");
    }

    for bin in candidates {
        let out = cmd_quiet(bin)
            .args([
                "--query-gpu=name,driver_version,temperature.gpu,utilization.gpu,memory.used,memory.total,clocks.gr,power.draw",
                "--format=csv,noheader,nounits",
            ])
            .output();

        if let Ok(o) = out {
            if o.status.success() {
                let text = String::from_utf8_lossy(&o.stdout);
                if let Some(line) = text.lines().next() {
                    let parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
                    if parts.len() >= 6 {
                        sample.name = parts[0].to_string();
                        sample.driver = parts[1].to_string();
                        sample.temp_c = parts[2].parse::<i32>().ok();
                        sample.util_pct = parts[3].parse::<i32>().ok();
                        sample.vram_used_mib = parts[4].parse::<u64>().ok();
                        sample.vram_total_mib = parts[5].parse::<u64>().ok();
                        if parts.len() >= 7 {
                            sample.clock_mhz = parts[6].parse::<u32>().ok();
                        }
                        if parts.len() >= 8 {
                            sample.power_w = parts[7].parse::<f32>().ok();
                        }
                        return sample;
                    }
                }
            }
        }
    }
    // Fallback for AMD / Intel GPUs when nvidia-smi is not present
    #[cfg(target_os = "linux")]
    {
        if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
            let mut best_vram: u64 = 0;
            for entry in entries.flatten() {
                let fname = entry.file_name().to_string_lossy().to_string();
                if !fname.starts_with("card") || fname.contains('-') {
                    continue;
                }
                let dev = entry.path().join("device");
                if !dev.exists() {
                    continue;
                }
                let vram_total_b = std::fs::read_to_string(dev.join("mem_info_vram_total"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(0);
                let vram_used_b = std::fs::read_to_string(dev.join("mem_info_vram_used"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok());
                let busy = std::fs::read_to_string(dev.join("gpu_busy_percent"))
                    .ok()
                    .and_then(|s| s.trim().parse::<i32>().ok());
                let mut temp_c = None;
                if let Ok(hwmons) = std::fs::read_dir(dev.join("hwmon")) {
                    for hw in hwmons.flatten() {
                        if let Ok(t) = std::fs::read_to_string(hw.path().join("temp1_input")) {
                            if let Ok(mc) = t.trim().parse::<i32>() {
                                temp_c = Some(mc / 1000);
                                break;
                            }
                        }
                    }
                }
                if vram_total_b >= best_vram {
                    best_vram = vram_total_b;
                    if vram_total_b > 0 {
                        sample.vram_total_mib = Some(vram_total_b / (1024 * 1024));
                    }
                    if let Some(u) = vram_used_b {
                        sample.vram_used_mib = Some(u / (1024 * 1024));
                    }
                    sample.util_pct = busy;
                    sample.temp_c = temp_c;
                }
            }
        }
        if let Ok(out) = cmd_quiet("lspci").output() {
            if out.status.success() {
                let txt = String::from_utf8_lossy(&out.stdout);
                for line in txt.lines() {
                    if line.contains("VGA compatible controller") || line.contains("3D controller") {
                        if let Some((_, rhs)) = line.split_once(": ") {
                            let clean = rhs.split(" (rev ").next().unwrap_or(rhs).trim();
                            if !clean.is_empty() {
                                sample.name = clean.to_string();
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        let ps_cmd = r#"
$gpu = Get-CimInstance Win32_VideoController | Where-Object { $_.Name -notmatch 'Microsoft Basic|Parsec|Virtual' } | Sort-Object AdapterRAM -Descending | Select-Object -First 1
$qw = (Get-ItemProperty 'HKLM:\SYSTEM\ControlSet001\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\00*' -ErrorAction SilentlyContinue | Where-Object { $_.'HardwareInformation.qwMemorySize' -gt 0 } | Sort-Object 'HardwareInformation.qwMemorySize' -Descending | Select-Object -First 1).'HardwareInformation.qwMemorySize'
$vram = if ($qw -gt 0) { [math]::Round($qw / 1MB) } elseif ($gpu.AdapterRAM -gt 0) { [math]::Round($gpu.AdapterRAM / 1MB) } else { 0 }
if ($gpu) { Write-Output "$($gpu.Name)|$($gpu.DriverVersion)|$vram" }
"#;
        if let Ok(o) = cmd_quiet("powershell").args(["-NoProfile", "-Command", ps_cmd]).output() {
            if o.status.success() {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                let parts: Vec<&str> = s.split('|').collect();
                if !parts.is_empty() && !parts[0].trim().is_empty() {
                    sample.name = parts[0].trim().to_string();
                    if parts.len() >= 2 {
                        sample.driver = parts[1].trim().to_string();
                    }
                    if parts.len() >= 3 {
                        if let Ok(v) = parts[2].trim().parse::<u64>() {
                            if v > 0 {
                                sample.vram_total_mib = Some(v);
                            }
                        }
                    }
                }
            }
        }
    }

    sample
}

pub fn detect_display_mode() -> (String, u32) {
    #[cfg(target_os = "linux")]
    {
        if let Ok(out) = cmd_quiet("xrandr").arg("--current").output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                let mut in_primary = false;
                let mut primary_mode: Option<(String, u32)> = None;
                let mut best_mode: Option<(String, u32)> = None;

                for line in text.lines() {
                    if !line.starts_with(' ') && !line.starts_with('\t') {
                        in_primary = line.contains(" connected primary");
                        continue;
                    }
                    if line.contains('*') {
                        let tokens: Vec<&str> = line.split_whitespace().collect();
                        if let Some(res) = tokens.first() {
                            for tok in tokens.iter().skip(1) {
                                if tok.contains('*') {
                                    let clean = tok.replace('*', "").replace('+', "");
                                    if let Ok(hz_f) = clean.parse::<f64>() {
                                        let hz = hz_f.round() as u32;
                                        if in_primary {
                                            primary_mode = Some((res.to_string(), hz));
                                        }
                                        if best_mode.as_ref().map(|b| hz > b.1).unwrap_or(true) {
                                            best_mode = Some((res.to_string(), hz));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(pm) = primary_mode {
                    return pm;
                }
                if let Some(bm) = best_mode {
                    return bm;
                }
            }
        }
        ("1920x1080".to_string(), 60)
    }

    #[cfg(target_os = "windows")]
    {
        let out = cmd_quiet("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "$v = Get-CimInstance Win32_VideoController | Where-Object { $_.CurrentHorizontalResolution -gt 0 } | Sort-Object CurrentRefreshRate -Descending | Select-Object -First 1; Write-Output \"$($v.CurrentHorizontalResolution)x$($v.CurrentVerticalResolution) $($v.CurrentRefreshRate)\"",
            ])
            .output();
        if let Ok(o) = out {
            if o.status.success() {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                let parts: Vec<&str> = s.split_whitespace().collect();
                if parts.len() >= 2 {
                    let hz = parts[1].parse::<u32>().unwrap_or(60);
                    return (parts[0].to_string(), if hz > 0 { hz } else { 60 });
                }
            }
        }
        ("1920x1080".to_string(), 60)
    }
}

pub fn collect_snapshot() -> HardwareSnapshot {
    let mut sys = System::new_all();
    sys.refresh_cpu_usage();
    std::thread::sleep(std::time::Duration::from_millis(120));
    sys.refresh_cpu_usage();
    sys.refresh_memory();

    let cpu_model = sys
        .cpus()
        .first()
        .map(|c| c.brand().trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "CPU".to_string());
    let cpu_cores = sys.cpus().len();
    let cpu_usage_pct = sys.global_cpu_usage();

    let ram_total_gb = (sys.total_memory() as f64) / (1024.0 * 1024.0 * 1024.0);
    let ram_used_gb = (sys.used_memory() as f64) / (1024.0 * 1024.0 * 1024.0);

    let nv = query_nvidia();
    let (display_mode, display_hz) = detect_display_mode();

    let vram_warning = match (nv.vram_used_mib, nv.vram_total_mib) {
        (Some(used), Some(total)) if total > 0 => (used as f64 / total as f64) >= 0.85,
        _ => false,
    };

    let os_name = System::long_os_version().unwrap_or_else(|| {
        if cfg!(windows) {
            "Windows".to_string()
        } else {
            "Linux".to_string()
        }
    });

    let mut disks_free = Vec::new();
    let disks = Disks::new_with_refreshed_list();
    let mut seen_mounts = std::collections::HashSet::new();
    for d in disks.list() {
        let mount = d.mount_point().to_string_lossy().to_string();
        let total_b = d.total_space();
        if total_b < 5 * 1024 * 1024 * 1024 {
            continue;
        }
        #[cfg(target_os = "linux")]
        let keep = mount == "/"
            || mount.starts_with("/mnt/")
            || mount.starts_with("/media/");
        #[cfg(target_os = "windows")]
        let keep = true;

        if keep && seen_mounts.insert(mount.clone()) {
            let label = if mount == "/" {
                "SSD".to_string()
            } else {
                std::path::Path::new(&mount)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&mount)
                    .to_string()
            };
            disks_free.push(DiskSpaceInfo {
                label,
                mount,
                free_gb: ((d.available_space() as f64) / (1024.0 * 1024.0 * 1024.0) * 10.0).round() / 10.0,
                total_gb: ((total_b as f64) / (1024.0 * 1024.0 * 1024.0) * 10.0).round() / 10.0,
            });
        }
    }

    HardwareSnapshot {
        os_name,
        is_windows: cfg!(windows),
        cpu_model,
        cpu_cores,
        cpu_usage_pct: (cpu_usage_pct * 10.0).round() / 10.0,
        ram_used_gb: (ram_used_gb * 10.0).round() / 10.0,
        ram_total_gb: (ram_total_gb * 10.0).round() / 10.0,
        gpu_name: if nv.name.is_empty() {
            "GPU no detectada".to_string()
        } else {
            nv.name
        },
        gpu_driver: nv.driver,
        gpu_temp_c: nv.temp_c,
        gpu_util_pct: nv.util_pct,
        vram_used_mib: nv.vram_used_mib,
        vram_total_mib: nv.vram_total_mib,
        gpu_clock_mhz: nv.clock_mhz,
        gpu_power_w: nv.power_w,
        display_mode,
        display_hz,
        vram_warning,
        disks_free,
    }
}
