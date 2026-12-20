# YTM-Lite: Rencana Implementasi Klien YouTube Music Hemat Memori (Rust)

> Dokumen ini ditulis untuk **dieksekusi oleh agent lain**. Kerjakan fase demi fase secara berurutan. Jangan lanjut ke fase berikutnya sebelum **Kriteria Selesai** fase saat ini terpenuhi.

## Tujuan
Aplikasi desktop **Windows** berbasis Rust untuk YouTube Music yang:
1. Memakai **memori seminimal mungkin** (diukur, bukan diasumsikan).
2. **Tidak menghilangkan fungsi utama YT Music**: login, putar/pause/next, search, library, playlist, queue, lirik, putar di background, media key keyboard.
3. Memblokir iklan dan tracker.

## Asumsi (konfirmasi ke user bila ragu)
- Target **hanya Windows 10/11 x64** (engine: WebView2 bawaan OS, tidak perlu dibundel).
- Tombol close (X) = **sembunyikan ke tray**, keluar lewat menu tray.
- Lokasi proyek: `e:\ASUS\Gravity\Ngide\YTMRust`
- Tanpa Tauri (terlalu berat untuk kebutuhan ini). Pakai **wry + tao** langsung.

---

## Strategi Hemat Memori (prinsip yang wajib diikuti)

| # | Teknik | Alasan |
|---|---|---|
| M1 | WebView2 milik OS (bukan CEF) | Runtime dipakai bersama sistem, binary app hanya beberapa MB |
| M2 | **Tanpa async runtime** (tanpa tokio), tanpa serde jika tidak perlu | Rust side tetap < 10 MB |
| M3 | Andalkan **Media Session API** milik Chromium untuk media key & Windows SMTC | Tidak perlu crate `souvlaki`; YT Music sudah set `navigator.mediaSession` |
| M4 | **Blocklist kecil yang dikurasi** (bukan EasyList penuh + `adblock-rust`) | `adblock-rust` + EasyList penuh makan puluhan MB; kita cuma butuh domain iklan YouTube/Google |
| M5 | Filter `WebResourceRequested` **hanya pada pola spesifik**, bukan `*` | Filter `*` memaksa setiap request lewat IPC, jadi boros CPU & memori |
| M6 | Flag Chromium hemat memori via `AdditionalBrowserArguments` | Mengurangi jumlah proses & fitur latar belakang |
| M7 | `MemoryUsageTargetLevel = Low` saat jendela di-tray/minimize | API resmi WebView2 (`ICoreWebView2_19`) untuk menekan memori saat tidak terlihat |
| M8 | Iklan dihapus sebelum di-load (pruning JSON player) | Iklan yang tidak pernah dimuat tidak memakan memori |
| M9 | CSS: matikan animasi/elemen dekoratif yang berat | Mengurangi beban renderer & GPU |

---

## Arsitektur

```mermaid
flowchart LR
    A["main.rs (tao event loop)"] --> B["webview.rs (wry + flags)"]
    A --> C["tray.rs (tray-icon)"]
    A --> D["single_instance.rs"]
    B --> E["blocker.rs (WebResourceRequested)"]
    B --> F["inject/adblock.js + style.css"]
    B --> G["memory.rs (MemoryUsageTargetLevel)"]
    B --> H["nav.rs (allowlist domain)"]
```

### Struktur file
```
ytm-lite/
├─ Cargo.toml
├─ build.rs                 # embed icon + manifest (winres/embed-resource)
├─ assets/icon.ico
├─ src/
│  ├─ main.rs               # entry, event loop, wiring
│  ├─ webview.rs            # builder wry, flags, user data folder
│  ├─ blocker.rs            # pola blokir + handler WebResourceRequested
│  ├─ memory.rs             # set MemoryUsageTargetLevel
│  ├─ nav.rs                # allowlist navigasi, link eksternal -> browser default
│  ├─ tray.rs               # ikon tray + menu (Show/Hide, Play/Pause, Next, Quit)
│  ├─ single_instance.rs    # named mutex Win32
│  └─ config.rs             # simpan posisi/ukuran jendela (format key=value sederhana)
├─ inject/
│  ├─ adblock.js            # pruning iklan + fallback auto-skip
│  └─ style.css             # sembunyikan elemen iklan & animasi berat
├─ scripts/
│  └─ measure-mem.ps1       # ukur total memori app + semua proses msedgewebview2 anaknya
└─ MEMORY.md                # log hasil pengukuran per fase
```

### Dependensi (versi terbaru yang kompatibel; jangan tambah selain ini tanpa alasan kuat)
| Crate | Kegunaan |
|---|---|
| `wry` | WebView2 wrapper (`WebViewBuilderExtWindows`, `WebViewExtWindows`) |
| `tao` | Window & event loop |
| `tray-icon` (+ `muda` bawaannya) | Tray & menu |
| `webview2-com` | Akses `ICoreWebView2*` untuk request filter & memory level |
| `windows` (fitur minimal) | Named mutex, `ShellExecuteW` |
| `embed-resource` (build-dep) | Ikon & manifest exe |

---

## Fase Implementasi

### Fase 0: Cek Prasyarat
- Cek `rustc --version`, `cargo --version` (stable, target `x86_64-pc-windows-msvc`).
- Cek MSVC Build Tools tersedia (link.exe).
- Cek WebView2 Runtime terpasang: registry `HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}` (nilai `pv`).
- **Kalau ada yang kurang, berhenti dan laporkan ke user. Jangan install diam-diam.**

**Selesai bila:** ketiganya terverifikasi.

### Fase 1: Kerangka Minimal
- `cargo init` di `e:\ASUS\Gravity\Ngide\YTMRust` (nama package `ytm-lite`), isi `Cargo.toml` dengan release profile:
  ```toml
  [profile.release]
  opt-level = 3
  lto = "fat"
  codegen-units = 1
  panic = "abort"
  strip = true
  ```
- `#![windows_subsystem = "windows"]` di `main.rs` (tanpa jendela konsol).
- Jendela tao 1100×750, judul "YTM Lite", load `https://music.youtube.com`.
- User data folder persisten: `%LOCALAPPDATA%\ytm-lite\webview` (lewat `WebContext::new(Some(path))`), jadi login tersimpan.
- Jalankan `scripts/measure-mem.ps1` lalu catat **baseline** di `MEMORY.md`.

`measure-mem.ps1` harus: cari PID `ytm-lite.exe`, telusuri semua proses turunan (`Win32_Process.ParentProcessId`, rekursif, termasuk `msedgewebview2.exe`), lalu jumlahkan **Private Bytes** dan **Working Set** dan cetak per proses + total.

**Selesai bila:** `cargo build --release` sukses, app terbuka dan memuat YT Music, baseline tercatat.

### Fase 2: Flag Chromium Hemat Memori
Set via `WebViewBuilderExtWindows::with_additional_browser_args`. Set awal:
```
--disable-features=msSmartScreenProtection,msWebOOUI,msPdfOOUI,Translate,OptimizationHints,MediaRouter,AutofillServerCommunication,SpareRendererForSitePerProcess
--disable-background-networking
--disable-component-update
--disable-sync
--disable-default-apps
--no-first-run
--renderer-process-limit=1
--disable-site-isolation-trials
```
Lalu **uji A/B satu per satu** (catat tiap hasil di `MEMORY.md`):
- `--enable-low-end-device-mode`
- `--disable-gpu` (menghemat proses GPU, tapi bisa menaikkan CPU. Pakai hanya bila total memori turun **dan** pemutaran tetap mulus)
- `--js-flags=--max-old-space-size=256`

Aturan: flag hanya dipertahankan kalau **menurunkan total memori ≥ 5%** dan **tidak merusak fungsi** (cek: login, play, search, lirik).

> **Peringatan:** `--disable-site-isolation-trials` menurunkan isolasi keamanan. Ini bisa diterima karena navigasi dikunci ke domain Google/YouTube saja (Fase 5). Catat trade-off ini di README.

**Selesai bila:** set flag final ditetapkan beserta datanya di `MEMORY.md`.

### Fase 3: Network Blocker
- Ambil `ICoreWebView2` dari `WebViewExtWindows::controller()` lalu `CoreWebView2()`.
- `AddWebResourceRequestedFilter` **per pola** (jangan pakai `*`):
  ```
  *://*.doubleclick.net/*
  *://*.googlesyndication.com/*
  *://*.googleadservices.com/*
  *://*.google-analytics.com/*
  *://*.googletagmanager.com/*
  *://*.googletagservices.com/*
  *://*.youtube.com/pagead/*
  *://*.youtube.com/api/stats/ads*
  *://*.youtube.com/ptracking*
  *://*.youtube.com/get_midroll_*
  *://music.youtube.com/youtubei/v1/log_event*
  ```
- Di handler: balas dengan `CreateWebResourceResponse(null, 204, "No Content", "")`.
- Simpan daftar pola sebagai `const &[&str]` di `blocker.rs`.
- Unit test: fungsi `fn is_blocked(url: &str) -> bool` (pola yang sama, untuk dokumentasi/tes) dengan ≥ 10 kasus positif & negatif. **Wajib negatif:** `*.googlevideo.com/videoplayback`, `music.youtube.com/youtubei/v1/player`, `/next`, `/browse`, `/search`, `accounts.google.com`.

> **Penting:** **Jangan pernah** memblokir `googlevideo.com`, `ytimg.com`, `ggpht.com`, `youtubei/v1/player|next|browse|search|music/get_queue`, karena semuanya dibutuhkan untuk pemutaran.

**Selesai bila:** `cargo test` lulus, app tetap bisa memutar lagu.

### Fase 4: Injeksi JS/CSS Anti-Iklan
Pakai `with_initialization_script` (jalan sebelum script halaman). Isi `inject/adblock.js` (di-embed via `include_str!`):

1. **Pruning respons player**: hapus key `adPlacements`, `playerAds`, `adSlots`, `adBreakHeartbeatParams` dari:
   - hook `JSON.parse` (bungkus aslinya, bersihkan objek hasil bila key ada),
   - hook `window.fetch` dan `XMLHttpRequest` untuk URL yang mengandung `/youtubei/v1/player` atau `/youtubei/v1/next` (clone response, parse, prune, buat `Response` baru),
   - `Object.defineProperty(window, 'ytInitialPlayerResponse', { set(v){ prune(v); ... } })`.
2. **Fallback auto-skip** (kalau ada iklan yang lolos): `MutationObserver` ringan pada elemen player. Bila ada class `ad-showing` atau `.ytp-ad-player-overlay`: set `video.currentTime = video.duration`, klik `.ytp-ad-skip-button, .ytp-ad-skip-button-modern, .ytp-skip-ad-button`.
3. Bungkus semua dalam `try/catch`. Script **tidak boleh** melempar error yang merusak halaman.
4. Jangan pakai `setInterval` cepat. Observer saja, atau interval ≥ 1 detik bila terpaksa.

`inject/style.css` (disuntik via JS dengan membuat `<style>`):
- Sembunyikan: `ytmusic-mealbar-promo-renderer`, `ytmusic-statement-banner-renderer`, `.ytp-ad-module`, `#player-ads`, banner "Upgrade/Premium".
- Hemat render: `*{animation-duration:0s!important;transition-duration:0s!important}` **kecuali** progress bar player (uji visual).

Validasi: `node --check inject/adblock.js` bila Node tersedia.

**Selesai bila:** halaman berjalan normal, console bersih dari error script kita. Uji iklan nyata butuh akun gratis, jadi masuk daftar **verifikasi manual user**.

### Fase 5: Tray, Background Playback, Memory Level, Navigasi
- **Tray** (`tray.rs`): menu *Show/Hide*, *Play/Pause*, *Next*, *Previous*, *Quit*. Kontrol media lewat `webview.evaluate_script("navigator.mediaSession...")` atau klik tombol `ytmusic-player-bar` (`#play-pause-button`, `.next-button`, `.previous-button`).
- **Close (X)**: `window.set_visible(false)` + `memory::set_low()`. Klik ikon tray atau *Show*: tampilkan + `memory::set_normal()`.
- **memory.rs**: cast ke `ICoreWebView2_19` lalu `SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW / NORMAL)`.
- **WAJIB diverifikasi:** audio **tetap jalan** saat jendela disembunyikan. Kalau audio berhenti/tersendat, ganti strategi: minimize (bukan hide) dan jangan panggil `controller.SetIsVisible(false)`.
- **nav.rs** (`with_navigation_handler` + `with_new_window_req_handler`): izinkan host `music.youtube.com`, `*.youtube.com`, `accounts.google.com`, `*.google.com`, `consent.youtube.com`, `consent.google.com`. Selain itu buka di browser default via `ShellExecuteW` lalu tolak navigasi.
- **single_instance.rs**: `CreateMutexW("Local\\ytm-lite")`. Bila sudah ada, keluar (opsional: kirim sinyal untuk memunculkan jendela yang sudah berjalan).
- **config.rs**: simpan/muat ukuran & posisi jendela ke `%LOCALAPPDATA%\ytm-lite\window.cfg`.

**Selesai bila:** semua fitur jalan, dan pengukuran mode tray tercatat di `MEMORY.md`.

### Fase 6: Finalisasi & Pengukuran Akhir
- `cargo clippy --release -- -D warnings` bersih.
- **Frameless Window & Overlay Controls (Windows 10 & 11):** hilangkan title bar hitam bawaan (`with_decorations(false)` + `with_undecorated_shadow(true)`), pasang tombol `—`, `□`, `✕` transparan di atas header `ytmusic-nav-bar` lewat `inject/titlebar.js` + `wry` IPC, lengkap dengan area *drag* header dan 8 arah *edge resize*.
- **Ikon Aplikasi & Resource Win32:** buat `scripts/gen-icons.ps1` untuk menghasilkan `assets/icon.ico` (16/32/48/256) dan logo PNG MSIX, embed ke `.exe` lewat `build.rs` + `app.rc` + `assets/ytm-lite.manifest`, serta gunakan ikon anti-aliased di jendela, taskbar, dan tray via `src/icon.rs`.
- **MSIX Package Identity (Pengelompokan di Task Manager):** buat `AppxManifest.xml` (Sparse Package / registrasi Developer Mode), aset ikon aplikasi, dan skrip `scripts/register-msix.ps1` (`Add-AppxPackage -Register`) agar Windows Task Manager mengelompokkan seluruh proses anak `msedgewebview2.exe` di bawah grup `YTM Lite` lengkap dengan total RAM gabungan (seperti WhatsApp Desktop).
- Ukur 3 skenario (masing-masing setelah stabil), catat di `MEMORY.md`:
  1. Jendela tampil, lagu diputar
  2. Di tray, lagu diputar
  3. Idle (pause) di tray
- Pembanding: tab YT Music di Edge/Chrome biasa (bila bisa diukur).
- Tulis `README.md`: cara build, daftar flag & trade-off, cara update blocklist, troubleshooting login.

---

## Target Memori (acuan, total app + semua proses WebView2, Private Bytes)
| Skenario | Target |
|---|---|
| Tampil + memutar | ≤ 300 MB |
| Tray + memutar | ≤ 200 MB |
| Binary `ytm-lite.exe` | ≤ 5 MB |

Jika target tidak tercapai, **laporkan angka aktual dan flag yang sudah dicoba**. Jangan mengorbankan fungsi utama demi angka.

---

## Rencana Verifikasi

### Otomatis (oleh agent)
- `cargo build --release`, `cargo test`, `cargo clippy`
- `node --check inject/adblock.js` (bila Node tersedia)
- `scripts/measure-mem.ps1` di tiap fase, hasil ke `MEMORY.md`

### Manual (oleh user, perlu login Google)
- [ ] Login berhasil & tetap login setelah app ditutup lalu dibuka lagi
- [ ] Play/pause/next/prev, seek, volume
- [ ] Search, library, playlist, queue, lirik
- [ ] Media key keyboard & overlay media Windows berfungsi
- [ ] Musik tetap jalan saat di tray
- [ ] Tidak ada iklan audio/video/banner setelah ±20 lagu (akun gratis)
- [ ] Link eksternal terbuka di browser default

## Risiko yang Diketahui
| Risiko | Mitigasi |
|---|---|
| YouTube mengubah struktur iklan | Logika iklan terisolasi di `adblock.js` & `blocker.rs`, jadi mudah di-update |
| Google menolak login di webview | WebView2 memakai UA Edge asli, risikonya kecil. Bila terjadi, laporkan ke user dan **jangan** melakukan bypass |
| Hide window menghentikan audio | Fallback ke minimize (lihat Fase 5) |
| Flag Chromium dihapus di versi baru | Semua flag bersifat opsional dan diuji A/B |
