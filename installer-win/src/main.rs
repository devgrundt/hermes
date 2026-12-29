#![windows_subsystem = "windows"]

use std::env;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

const PAYLOAD_ZIP: &[u8] = include_bytes!("../payload.zip");
const CREATE_NO_WINDOW: u32 = 0x08000000;
const MB_YESNO: u32 = 0x00000004;
const MB_ICONINFORMATION: u32 = 0x00000040;
const MB_ICONERROR: u32 = 0x00000010;
const IDYES: i32 = 6;

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(hwnd: *const core::ffi::c_void, text: *const u16, caption: *const u16, utype: u32) -> i32;
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn msg_box(title: &str, text: &str, flags: u32) -> i32 {
    let t = to_wide(title);
    let m = to_wide(text);
    unsafe { MessageBoxW(core::ptr::null(), m.as_ptr(), t.as_ptr(), flags) }
}

fn run_ps(script: &str) -> bool {
    Command::new("powershell")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", script])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn main() {
    let silent = env::args().any(|a| a.eq_ignore_ascii_case("--silent") || a.eq_ignore_ascii_case("/S"));
    let local_app = env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(r"C:\Hermes"));
    let install_dir = local_app.join("Hermes");

    if !silent {
        let ask = format!(
            "¿Deseas instalar Hermes en este equipo?\n\nDestino:\n{}\n\nIncluye todo listo para usar:\n• Hermes (con icono y acceso directo)\n• Epic Games Multi-Cuenta (legendary)\n• Telemetría de FPS (PresentMon)\n• Desinstalador en Aplicaciones de Windows\n\nNo requiere permisos de Administrador.",
            install_dir.display()
        );
        if msg_box("Instalador de Hermes", &ask, MB_YESNO | MB_ICONINFORMATION) != IDYES {
            return;
        }
    }

    // Close running Hermes if upgrading
    let _ = Command::new("taskkill")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["/F", "/IM", "Hermes.exe"])
        .status();
    if silent {
        std::thread::sleep(std::time::Duration::from_millis(600));
    }

    if let Err(e) = fs::create_dir_all(&install_dir) {
        msg_box("Error de instalación", &format!("No se pudo crear la carpeta de instalación:\n{}", e), MB_ICONERROR);
        return;
    }

    let tmp_zip = env::temp_dir().join("hermes_setup_payload.zip");
    if let Err(e) = fs::write(&tmp_zip, PAYLOAD_ZIP) {
        msg_box("Error de instalación", &format!("No se pudo preparar el paquete:\n{}", e), MB_ICONERROR);
        return;
    }

    // Extract with Windows built-in tar.exe (fast) or fallback to Expand-Archive
    let tar_ok = Command::new("tar.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-xf",
            &tmp_zip.to_string_lossy(),
            "-C",
            &install_dir.to_string_lossy(),
        ])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    let extracted = if tar_ok {
        true
    } else {
        let ps_extract = format!(
            "Expand-Archive -Path '{}' -DestinationPath '{}' -Force",
            tmp_zip.display(),
            install_dir.display()
        );
        run_ps(&ps_extract)
    };
    let _ = fs::remove_file(&tmp_zip);

    if !extracted {
        msg_box("Error de instalación", "No se pudieron extraer los archivos de Hermes.", MB_ICONERROR);
        return;
    }

    // Create Desktop & Start Menu shortcuts with Winged Helmet icon + Add/Remove Programs entry
    let inst_str = install_dir.to_string_lossy().replace('\'', "''");
    let post_ps = format!(r#"
$inst = '{inst}'
$exe = Join-Path $inst 'Hermes.exe'
$ico = Join-Path $inst 'hermes.ico'
$uninst = Join-Path $inst 'Uninstall-Hermes.ps1'

$ws = New-Object -ComObject WScript.Shell
$desktop = [Environment]::GetFolderPath('Desktop')
$sc1 = $ws.CreateShortcut((Join-Path $desktop 'Hermes.lnk'))
$sc1.TargetPath = $exe
$sc1.WorkingDirectory = $inst
$sc1.IconLocation = "$ico,0"
$sc1.Description = 'Hermes'
$sc1.Save()

$startMenu = [Environment]::GetFolderPath('Programs')
$sc2 = $ws.CreateShortcut((Join-Path $startMenu 'Hermes.lnk'))
$sc2.TargetPath = $exe
$sc2.WorkingDirectory = $inst
$sc2.IconLocation = "$ico,0"
$sc2.Description = 'Hermes'
$sc2.Save()

$reg = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Hermes'
New-Item -Path $reg -Force | Out-Null
Set-ItemProperty -Path $reg -Name 'DisplayName' -Value 'Hermes'
Set-ItemProperty -Path $reg -Name 'DisplayVersion' -Value '2.0.0'
Set-ItemProperty -Path $reg -Name 'Publisher' -Value 'Hermes'
Set-ItemProperty -Path $reg -Name 'InstallLocation' -Value $inst
Set-ItemProperty -Path $reg -Name 'DisplayIcon' -Value $ico
Set-ItemProperty -Path $reg -Name 'UninstallString' -Value "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$uninst`""
Set-ItemProperty -Path $reg -Name 'NoModify' -Value 1 -Type DWord
Set-ItemProperty -Path $reg -Name 'NoRepair' -Value 1 -Type DWord
"#, inst = inst_str);

    let _ = run_ps(&post_ps);

    if silent
        || msg_box(
            "Hermes instalado",
            "Hermes se instaló correctamente con accesos directos en el Escritorio y Menú Inicio.\n\n¿Deseas abrir Hermes ahora?",
            MB_YESNO | MB_ICONINFORMATION,
        ) == IDYES
    {
        let _ = Command::new(install_dir.join("Hermes.exe"))
            .current_dir(&install_dir)
            .spawn();
    }
}
