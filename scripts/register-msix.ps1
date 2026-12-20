param(
    [switch]$Uninstall
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$manifest = Join-Path $root "AppxManifest.xml"
$exePath = Join-Path $root "target\release\ytm-lite.exe"

if ($Uninstall) {
    $pkg = Get-AppxPackage -Name "YTMLite.Desktop" -ErrorAction SilentlyContinue
    if ($pkg) {
        $pkg | Remove-AppxPackage
        Write-Output "Package 'YTMLite.Desktop' berhasil dihapus."
    } else {
        Write-Output "Package 'YTMLite.Desktop' belum terdaftar."
    }
    exit 0
}

if (-not (Test-Path $exePath)) {
    Write-Error "Binary belum ada di '$exePath'. Jalankan 'cargo build --release' terlebih dahulu."
    exit 1
}

if (-not (Test-Path $manifest)) {
    Write-Error "AppxManifest.xml tidak ditemukan di '$manifest'."
    exit 1
}

# Check Developer Mode (required for unpacked Add-AppxPackage -Register without signing cert)
$devKey = Get-ItemProperty "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock" -ErrorAction SilentlyContinue
$devEnabled = ($null -ne $devKey) -and ($devKey.AllowDevelopmentWithoutDevLicense -eq 1)

if (-not $devEnabled) {
    Write-Warning "Developer Mode belum aktif di Windows."
    Write-Output ""
    Write-Output "Untuk mendaftarkan MSIX Sparse Package (agar semua proses WebView2 dikelompokkan"
    Write-Output "di bawah 'YTM Lite' di Task Manager seperti WhatsApp Desktop):"
    Write-Output "  1. Buka Settings -> Update & Security -> For developers (Windows 10)"
    Write-Output "     atau Settings -> System -> For developers (Windows 11)"
    Write-Output "  2. Aktifkan 'Developer Mode'."
    Write-Output "  3. Jalankan ulang skrip ini:"
    Write-Output "     powershell -ExecutionPolicy Bypass -File `"$PSCommandPath`""
    exit 1
}

Add-AppxPackage -Register $manifest -ExternalLocation $root
Write-Output "Selesai! 'YTM Lite' sudah terdaftar sebagai MSIX Sparse Package."
Write-Output "Tutup ytm-lite yang masih berjalan lalu jalankan ulang agar semua WebView2 masuk 1 grup di Task Manager."
