# YTM-rust Memory Log

Pengukuran dilakukan dengan `scripts/measure-mem.ps1` (1 proses `ytm-rust.exe`, tanpa WebView2/Chromium).

## Fase 1: Baseline Shell UI (`eframe 0.38` + `glow`, data dummy, idle 10 detik)
- **Ukuran binary `ytm-rust.exe`:** 5.05 MB (5,294,080 bytes)
- **Jumlah proses:** 1 (vs 8 proses di `YTM-Lite`)
- **Total Private Bytes:** **140.24 MB** *(target Fase 1 ≤ 50 MB — belum tercapai)*
- **Total Working Set:** **112.08 MB**

### Perbandingan Langsung vs `YTM-Lite` (WebView2, mode tampil idle)
| Aplikasi | Proses | Private Bytes | Working Set | Selisih vs YTM-Lite |
|---|---:|---:|---:|---|
| `YTM-Lite` (WebView2) | 8 | 269.07 MB | 540.05 MB | Baseline |
| **`ytm-rust` (Full Rust, `eframe/glow`)** | **1** | **140.24 MB** | **112.08 MB** | **-47.9% Private / -79.2% Working Set** |

### Analisis Penyebab Baseline > 50 MB
- Hampir seluruh overhead di jendela `egui` kosong ini berasal dari **driver OpenGL/WGL Windows** (`nvoglv64` / `igxelpicd` / buffer GPU & shader cache), **bukan** dari kode Rust maupun data aplikasi.
- Di Fase 7 (Optimasi), perlu diuji opsi *software rendering* / backend lain (mis. `egui` tanpa GPU driver berat, atau UI native Win32/Slint/softbuffer) jika ingin menekan *Private Bytes* mendekati ≤ 50 MB.

## Fase 2-6: Full App (`rustypipe` + `rodio` + `thumbs` LRU + `tray-icon` + `souvlaki` SMTC + Discord RPC, idle 15 detik setelah load Beranda nyata)
- **Ukuran binary `ytm-rust.exe`:** 13.09 MB (13,729,280 bytes) *(rilis `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = true`)*
- **Single-instance (`Local\ytm-rust`):** Terverifikasi — launch ke-2 keluar bersih (`ExitCode=0`) dalam **91 ms** tanpa mengganggu instance pertama.
- **Jumlah proses:** 1 (vs 8 proses di `YTM-Lite`)
- **Total Private Bytes:** **157.09 MB** *(+16.85 MB vs Fase 1 dummy shell)*
- **Total Working Set:** **130.17 MB** *(+18.09 MB vs Fase 1 dummy shell)*

### Perbandingan Fase 2-6 vs Fase 1 & `YTM-Lite`
| Aplikasi / Fase | Proses | Binary | Private Bytes | Working Set | Selisih vs `YTM-Lite` (idle 15s Fase 3-5) |
|---|---:|---:|---:|---:|---|
| `YTM-Lite` (WebView2, idle awal) | 8 | 0.71 MB | 269.07 MB | 540.05 MB | - |
| `YTM-Lite` (WebView2, Fase 3-5, 15s) | 8 | 0.71 MB | 292.72 MB | 570.75 MB | Baseline |
| `ytm-rust` Fase 1 (dummy shell, 10s) | 1 | 5.05 MB | 140.24 MB | 112.08 MB | -52.1% Private / -80.4% Working Set |
| **`ytm-rust` Fase 2-6 (full app, 15s)** | **1** | **13.09 MB** | **157.09 MB** | **130.17 MB** | **-46.3% Private / -77.2% Working Set** |

### Catatan Verifikasi Fase 2-6
- Penambahan seluruh engine nyata (`rustypipe` + `tokio current_thread` + `reqwest` + `image` + `rodio` + `tray-icon` + `souvlaki` + `discord-rich-presence` + fetch Beranda & thumbnail) hanya menambah **+16.85 MB Private Bytes** dan **+18.09 MB Working Set** di atas baseline OpenGL/WGL Fase 1.
- Cache thumbnail dibatasi `<= 150` entri (baik `ThumbCache` di core thread maupun `ThumbTextureCache` GPU di UI thread), dan font CJK Windows dimuat secara *lazy* hanya ketika karakter CJK muncul.
