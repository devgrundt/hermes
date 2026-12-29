# Hermes

Aplicación de escritorio multiplataforma (Linux y Windows) escrita en Rust con interfaz **Valkyrie HUD**.

## Características
- **Biblioteca unificada:** Steam (auto-detección de discos), Epic Games Multi-Cuenta sin cerrar sesión (`legendary`) y Ubisoft Connect.
- **Atajos de Más jugados:** acceso rápido no invasivo en 1 clic.
- **Optimizador gráfico:** detección real de GPU (NVIDIA, AMD e Intel), telemetría de FPS/VRAM (`MangoHud` en Linux / `PresentMon` en Windows), edición segura de archivos de motor con respaldo automático `.hermes.bak`.
- **Cuarentena y análisis:** escaneo antivirus (`ClamAV` en Linux / `Windows Defender` en Windows), análisis PE/IOC y aislamiento en sandbox.
- **Actualizaciones automáticas:** verificación en segundo plano contra GitHub Releases con comprobación criptográfica `SHA-256`.

## Descarga
Ve a la sección **[Releases](https://github.com/devgrundt/hermes/releases/latest)** y descarga:
- **Windows:** `Hermes-Setup-Windows.exe` (instalador todo-en-uno, no requiere permisos de Administrador).
- **Linux:** `hermes-linux-x86_64`.
