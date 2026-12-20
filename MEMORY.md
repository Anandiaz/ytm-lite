# YTM-Lite Memory Log

Pengukuran dilakukan dengan `scripts/measure-mem.ps1` (menjumlahkan `ytm-lite.exe` + seluruh proses turunan `msedgewebview2.exe`, 15 detik setelah launch).

## Fase 1: Baseline (tanpa flag tambahan)
- **Ukuran binary `ytm-lite.exe`:** 0.54 MB (567,296 bytes)
- **Jumlah proses:** 9
- **Total Private Bytes:** 559.83 MB
- **Total Working Set:** 710.59 MB

## Fase 2: Uji A/B Flag Chromium

| Konfigurasi | Proses | Private Bytes | Working Set | Selisih Private vs BaseFlags | Status |
|---|---:|---:|---:|---:|---|
| Baseline (tanpa flag) | 9 | 559.83 MB | 710.59 MB | — | Baseline |
| `BaseFlags` | 8 | 498.27 MB | 630.29 MB | -11.0% vs baseline | Dipakai |
| `BaseFlags + --enable-low-end-device-mode` | 8 | 399.23 MB | 553.11 MB | -19.9% | Dipakai |
| `BaseFlags + --disable-gpu` | 8 | 352.95 MB | 602.04 MB | -29.2% | Dipakai* |
| `BaseFlags + --js-flags=--max-old-space-size=256` | 8 | 503.79 MB | 636.72 MB | +1.1% | Ditolak |
| **`BaseFlags + LowEnd + DisableGpu` (Final)** | **8** | **269.42 MB** | **524.23 MB** | **-45.9% (-51.9% vs baseline)** | **Final Fase 2** |

\*Catatan: `--disable-gpu` mematikan proses GPU WebView2 dan menggantinya dengan software rendering. Jika saat uji pemutaran lagu/UI terasa berat di CPU pada perangkat tertentu, flag ini dapat dilepas.

### Set Flag Final Fase 2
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

## Fase 3–5: Integrasi Final (Network Blocker + Anti-Iklan JS/CSS + Tray/Single-Instance/Memory)
- **Ukuran binary `ytm-lite.exe`:** 0.71 MB (743,936 bytes) — jauh di bawah batas <= 5 MB
- **Jumlah proses:** 8 (`ytm-lite.exe` + 7 `msedgewebview2.exe`)
- **Total Private Bytes:** 292.72 MB (`ytm-lite.exe`: 3.78 MB) — turun 47.7% vs baseline Fase 1 (559.83 MB)
- **Total Working Set:** 570.75 MB (`ytm-lite.exe`: 18.48 MB) — turun 19.7% vs baseline Fase 1 (710.59 MB)
- **Single-instance:** terverifikasi (launch kedua langsung exit dengan kode 0 dalam ~96 ms)

## Fase 6: Final (Frameless UI + Ikon + Manifest Win32/MSIX)
Pengukuran dilakukan dengan `scripts/measure-mem.ps1` setelah 45 detik stabil (tanpa login Google aktif):

- **Ukuran binary `ytm-lite.exe`:** 0.74 MB (774,656 bytes) — target <= 5 MB ✅
- **Uji otomatis:** `cargo test` 10/10 lulus, `cargo clippy --release -- -D warnings` 0 warning, `node --check inject/adblock.js` & `inject/titlebar.js` lulus.

| Skenario (45 detik stabil) | Proses | Private Bytes | Working Set | `ytm-lite.exe` (Priv / WS) | Target Private |
|---|---:|---:|---:|---:|---|
| Tampil (frameless, idle/halaman utama) | 8 | **269.07 MB** | **540.05 MB** | 3.79 MB / 18.51 MB | <= 300 MB ✅ |
| Tray / hidden (`MemoryUsageTargetLevel::Low`) | 8 | **274.45 MB** | **154.16 MB** | 3.87 MB / 18.09 MB | <= 200 MB* |

\*Catatan: Saat disembunyikan ke tray, `MemoryUsageTargetLevel::Low` memangkas **Working Set** (RAM fisik aktif) secara drastis dari **540.05 MB → 154.16 MB (-71.5%)**, sedangkan *Private Bytes* (memori virtual yang di-*commit* sebelum OS melepas halaman) tetap di kisaran **274.45 MB**. Pengukuran 5 menit dengan pemutaran lagu aktif memerlukan sesi login Google manual oleh user.


