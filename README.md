# YTM Lite

Klien desktop **YouTube Music** berbasis Rust (`wry` + `tao` + WebView2) untuk **Windows 10/11 x64** yang dirancang agar:
- Hemat memori (binary `< 1 MB`, tanpa `tokio` / `serde`, flag Chromium hemat RAM, `MemoryUsageTargetLevel::Low` saat di tray).
- **Frameless & menyatu dengan tema YT Music** — tanpa title bar hitam bawaan; tombol `—`, `□`, `✕` transparan langsung di pojok kanan atas header YT Music (kompatibel Windows 10 & 11).
- Memblokir iklan dan tracker lewat **network filter WebView2** + **JS/CSS pruning** ringan.
- Mendukung **system tray**, pemutaran di background, *single instance*, navigasi eksternal ke browser default, serta **MSIX Sparse Package** opsional agar semua proses `msedgewebview2.exe` dikelompokkan dalam 1 grup di Task Manager (seperti WhatsApp Desktop).
- **Simpan & lanjutkan lagu terakhir** (`%LOCALAPPDATA%\ytm-lite\last_track.cfg`): saat dibuka kembali setelah *Quit*/shutdown, langsung membuka lagu & detik terakhir dalam posisi **pause**.
- **Indikator pemakaian internet sesi ini** (`↓ ...` di header kanan & tooltip/menu tray): dihitung dari event CDP `Network.loadingFinished` (`encodedDataLength`, tanpa buffer body) dan otomatis **reset ke `0 B`** saat *Quit* atau restart.
- **Pengatur Kualitas Video di Tray** (**Kualitas Video** → `Auto`, `144p (Hemat Kuota)`, `240p`, `360p`, `480p`, `720p`, `1080p`): disimpan di `window.cfg` dan otomatis dikunci saat berpindah video/MV.

---

## Struktur Proyek

```text
YTMRust/
├─ Cargo.toml
├─ build.rs                 # Embed icon.ico + manifest Win32 ke ytm-lite.exe
├─ app.rc
├─ AppxManifest.xml         # MSIX Sparse Package untuk pengelompokan Task Manager
├─ assets/
│  ├─ icon-source.png       # Sumber gambar ikon utama (gear + play transparan)
│  ├─ icon.ico              # Multi-size ICO (16/32/48/256)
│  ├─ icon-32.rgba          # Ikon 32x32 RGBA mentah untuk window/taskbar/tray
│  ├─ Square44x44Logo.png
│  ├─ Square150x150Logo.png
│  ├─ StoreLogo.png
│  └─ ytm-lite.manifest     # Manifest Win32 (PerMonitorV2 DPI + identitas <msix>)
├─ inject/
│  ├─ adblock.js            # Pruning JSON/fetch/XHR + fallback auto-skip
│  ├─ style.css             # Sembunyikan iklan/promo, hemat animasi, style overlay
│  ├─ titlebar.js           # Tombol window transparan, badge data sesi, drag/resize
│  └─ session.js            # Pelacakan & resume lagu terakhir (posisi pause)
├─ scripts/
│  ├─ gen-icons.ps1         # Regenerasi aset ikon & logo MSIX
│  ├─ measure-mem.ps1       # Ukur total memori ytm-lite + semua msedgewebview2 anak
│  └─ register-msix.ps1     # Daftarkan/hapus MSIX Sparse Package
├─ src/
│  ├─ main.rs               # Window frameless, IPC, event loop, integrasi modul
│  ├─ icon.rs               # Generator ikon RGBA anti-aliased (window/taskbar/tray)
│  ├─ blocker.rs            # Filter WebResourceRequested per pola (HTTP 204)
│  ├─ memory.rs             # SetMemoryUsageTargetLevel (Low / Normal)
│  ├─ nav.rs                # Allowlist navigasi + buka link eksternal via ShellExecuteW
│  ├─ tray.rs               # System tray icon + menu kontrol media
│  ├─ single_instance.rs    # Named mutex Local\ytm-lite
│  ├─ state.rs              # Simpan/muat lagu & detik terakhir (last_track.cfg)
│  ├─ net_stats.rs          # Hitung byte jaringan sesi via CDP Network.loadingFinished
│  └─ config.rs             # Simpan posisi/ukuran jendela di %LOCALAPPDATA%\ytm-lite\window.cfg
├─ PLAN.md
└─ MEMORY.md                # Log hasil benchmark memori per fase
```

---

## Cara Build

Pastikan Rust (`x86_64-pc-windows-msvc`), MSVC Build Tools, dan WebView2 Runtime terpasang.

```powershell
# Jika Rust terpasang di E:\Rust:
$env:RUSTUP_HOME = "E:\Rust\.rustup"
$env:CARGO_HOME  = "E:\Rust\.cargo"
$env:Path        = "E:\Rust\.cargo\bin;$env:Path"

cargo test
cargo clippy --release -- -D warnings
cargo build --release
```

Output: `target\release\ytm-lite.exe`

---

## Mengelompokkan WebView2 di Task Manager (Opsional, seperti WhatsApp)

Secara default, aplikasi Win32 *unpackaged* menampilkan `msedgewebview2.exe` di grup terpisah di Task Manager. Agar semua proses `msedgewebview2.exe` anak dikelompokkan langsung di bawah **`YTM Lite`** lengkap dengan total RAM gabungannya:

1. Aktifkan **Developer Mode**:
   - Windows 10: **Settings → Update & Security → For developers → Developer Mode**
   - Windows 11: **Settings → System → For developers → Developer Mode**
2. Jalankan:
   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts\register-msix.ps1
   ```
3. Tutup dan buka ulang `target\release\ytm-lite.exe`.

Untuk menghapus registrasi:
```powershell
powershell -ExecutionPolicy Bypass -File scripts\register-msix.ps1 -Uninstall
```

---

## Flag Chromium & Trade-off

Set default di `src/main.rs` (bisa di-*override* saat uji coba lewat env var `YTM_BROWSER_ARGS`):

```text
--disable-features=msSmartScreenProtection,msWebOOUI,msPdfOOUI,Translate,OptimizationHints,MediaRouter,AutofillServerCommunication,SpareRendererForSitePerProcess
--disable-background-networking
--disable-component-update
--disable-sync
--disable-default-apps
--no-first-run
--renderer-process-limit=1
--disable-site-isolation-trials
--enable-low-end-device-mode
--disable-gpu
```

**Trade-off penting:**
- `--disable-site-isolation-trials` menurunkan isolasi proses antar situs. Ini diterima karena navigasi dikunci hanya ke domain YouTube dan Google (`src/nav.rs`); link lain otomatis dibuka di browser default.
- `--disable-gpu` menurunkan *Private Bytes* secara signifikan dengan mematikan proses GPU WebView2 (beralih ke *software rendering*). Jika UI atau animasi terasa berat di CPU pada perangkat tertentu, jalankan tanpa flag ini via `YTM_BROWSER_ARGS` atau hapus dari `DEFAULT_BROWSER_ARGS`.

---

## Cara Update Blocklist & Anti-Iklan

- **Network layer:** edit `BLOCKED_PATTERNS` di `src/blocker.rs` (tambahkan pola spesifik, **jangan pernah** gunakan `*`, dan jangan blokir `googlevideo.com`, `ytimg.com`, `ggpht.com`, `accounts.google.com`, atau `youtubei/v1/player|next|browse|search|music/get_queue`).
- **JS player pruning / auto-skip:** edit `inject/adblock.js`, lalu cek sintaks dengan `node --check inject/adblock.js`.
- **Cosmetic filter & tampilan:** edit `inject/style.css`.
- Setelah mengubah salah satu file di atas, jalankan `cargo test` dan `cargo build --release`.

---

## Mengukur Memori

```powershell
powershell -ExecutionPolicy Bypass -File scripts\measure-mem.ps1
```

Lihat catatan pengukuran lengkap di `MEMORY.md`.

---

## Troubleshooting

- **Login Google bermasalah / ditolak:** hapus cache sesi di `%LOCALAPPDATA%\ytm-lite\webview` lalu coba login ulang. Jika Google tetap memblokir, jangan melakukan bypass — gunakan browser utama.
- **CPU tinggi / UI patah-patah saat menggulir:** kemungkinan akibat `--disable-gpu`. Uji ulang dengan menghapus `--disable-gpu` dari `YTM_BROWSER_ARGS` atau `DEFAULT_BROWSER_ARGS`.
- **Musik berhenti saat ditutup ke tray:** pastikan tidak memanggil `controller.SetIsVisible(false)`. Jika terjadi pada versi WebView2 tertentu, ubah aksi close di `src/main.rs` menjadi *minimize* (`window.set_minimized(true)`).
- **Task Manager masih memisahkan `msedgewebview2.exe`:** pastikan `scripts\register-msix.ps1` sudah dijalankan setelah build terakhir dan aplikasi dibuka ulang.
