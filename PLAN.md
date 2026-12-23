# YTM-rust: Rencana Klien YouTube Music Full Rust (Tanpa WebView)

> Proyek terpisah dari `YTM-Lite`. Dokumen ini ditulis untuk **dieksekusi oleh agent lain** fase demi fase. Jangan lanjut ke fase berikutnya sebelum **Kriteria Selesai** terpenuhi. **Fase 0 (desain) wajib disetujui user dulu.**

## Tujuan
- Klien desktop **Windows 10/11 x64** untuk YouTube Music, **100% Rust, tanpa WebView/Chromium**.
- **Target RAM ≤ 100 MB** (Private Bytes) saat memutar lagu dengan beranda termuat. Sebagai pembanding, YTM-Lite saat ini sekitar 270 MB.
- Tampilan **mendekati YouTube Music** (tema gelap, sidebar, kartu carousel, player bar bawah, halaman Now Playing).
- **Audio-only**: tanpa video/MV, demi RAM minimum. Iklan otomatis tidak ada karena hanya stream audio yang diambil.

## Lokasi
`E:\ASUS\Gravity\Ngide\YTM-rust` (toolchain Rust di `E:\Rust`:
`$env:RUSTUP_HOME="E:\Rust\.rustup"; $env:CARGO_HOME="E:\Rust\.cargo"; $env:Path="E:\Rust\.cargo\bin;$env:Path"`)

---

## Arsitektur

```mermaid
flowchart LR
    UI["UI thread (eframe/egui, glow)"] <-->|"crossbeam channel"| CORE["Core thread (tokio current_thread)"]
    CORE --> API["rustypipe (YT Music API)"]
    CORE --> IMG["Thumbnail loader + LRU cache"]
    UI --> AUDIO["Audio thread (symphonia + rodio/cpal)"]
    AUDIO --> STREAM["stream-download (HTTP seekable buffer)"]
    UI --> SYS["tray-icon, souvlaki (SMTC), single instance, config"]
```

- **UI thread**: hanya menggambar. Tidak pernah melakukan request jaringan.
- **Core thread**: semua panggilan `rustypipe` dan unduhan thumbnail, lewat 1 runtime `tokio` *current_thread* (tidak memakai multi-thread pool, supaya RAM kecil).
- **Audio thread**: decode dan output audio. Stream dibaca bertahap lewat buffer kecil, tidak diunduh penuh ke RAM.

### Stack (pakai versi terbaru yang kompatibel; cek dokumentasi masing-masing crate sebelum implementasi)
| Kebutuhan | Crate | Catatan hemat RAM |
|---|---|---|
| Window + UI | `eframe` / `egui` dengan backend **`glow`** | `glow` (OpenGL) lebih ringan daripada `wgpu` |
| Data YT Music | `rustypipe` | search, home, playlist, album, artist, lirik, radio/up next, library (auth) |
| HTTP stream audio | `stream-download` | buffer terbatas (mis. 2–4 MB), mendukung seek |
| Decode audio | `symphonia` (fitur `isomp4`, `aac`) | pilih stream **M4A/AAC** (itag 140/139) agar tidak butuh decoder Opus native |
| Output audio | `rodio` (di atas `cpal`) | |
| Decode thumbnail | `image` (fitur `jpeg`, `webp` saja) | langsung di-*downscale* ke ukuran tampil |
| Media key Windows (SMTC) | `souvlaki` | |
| Tray | `tray-icon` | ikon gear-play dari YTM-Lite dipakai ulang |
| Discord Rich Presence | `discord-rich-presence` | ~1–2 MB RAM, lokal via named pipe Discord |
| Single instance, config | kode dari YTM-Lite (`single_instance.rs`, `config.rs`, `state.rs`) | |

> [!IMPORTANT]
> **Font CJK**: user memutar lagu Jepang (Ado, Yorushika). Jangan embed font CJK (puluhan MB). Muat font sistem **secara lazy** dari `C:\Windows\Fonts` (`YuGothM.ttc` / `msyh.ttc`) sebagai *fallback* egui hanya saat dibutuhkan, lalu catat dampaknya ke RAM.

---

## Tampilan (mengikuti YouTube Music)

### Design tokens
| Token | Nilai |
|---|---|
| Background utama | `#030303` |
| Sidebar | `#000000` |
| Surface/kartu hover | `#1F1F1F` |
| Chip | `rgba(255,255,255,0.10)`, chip aktif `#FFFFFF` dengan teks hitam |
| Teks utama | `#FFFFFF` |
| Teks sekunder | `rgba(255,255,255,0.70)` |
| Aksen / progress | `#FF0033` |
| Radius kartu | 4–8 px |
| Font | Segoe UI Variable / Segoe UI + fallback CJK sistem |

### Layar yang dibuat
1. **Shell**: title bar frameless custom (`— □ ✕`, avatar akun, badge `RAM` & `↓ data sesi`), sidebar kiri (Beranda, Jelajahi, Koleksi, Pengaturan, daftar playlist), search bar di atas, player bar di bawah.
2. **Beranda**: chip mood (Santai, Energi, dst.), shelf carousel horizontal ("Mix untuk Anda", "Putar cepat", "Dengar lagi").
3. **Pencarian**: tab (Lagu, Album, Artis, Playlist) dan daftar hasil.
4. **Album / Playlist**: header besar (cover, judul, tombol Putar/Acak) dan daftar lagu.
5. **Artis**: banner, lagu teratas, album, single.
6. **Now Playing** (layar penuh): cover besar dengan latar gradien warna dominan cover, tab **Berikutnya / Lirik / Terkait**.
7. **Koleksi** (butuh login): playlist, album, lagu yang disukai.
8. **Pengaturan**: akun (login/logout/ganti akun), kualitas audio (Low/Normal/High), cache & memori, integrasi (Discord Rich Presence, toggle Listen Group), tray & resume.

---

## Fase Implementasi

### Fase 0: Desain (WAJIB disetujui user)
- Buat mockup layar 1–6 (minimal Shell+Beranda, Pencarian, Playlist, Now Playing) di Figma, atau sebagai mockup HTML interaktif bila Figma tidak tersedia.
- Pakai design tokens di atas, ukuran frame 1280×800.
- **Selesai bila:** user menyetujui desain. Simpan link/screenshot di `design/`.

### Fase 1: Kerangka UI + Baseline RAM
- `cargo new ytm-rust`, release profile sama seperti YTM-Lite (`lto="fat"`, `codegen-units=1`, `panic="abort"`, `strip=true`).
- `eframe` (backend `glow`), window frameless + title bar custom (drag, resize tepi, min/max/close ke tray).
- Shell layout sesuai desain memakai **data dummy statis**.
- Salin dan sesuaikan `scripts/measure-mem.ps1` dari YTM-Lite (cukup proses `ytm-rust.exe` saja).
- **Selesai bila:** shell tampil sesuai desain dan baseline RAM dicatat di `MEMORY.md` (target idle ≤ 50 MB).

### Fase 2: Data Layer (`rustypipe`)
- Core thread + `tokio` current_thread + channel `Command`/`Event` ke UI.
- Implementasi: home/beranda, search, detail playlist/album, artis, up next/radio, lirik.
- Unit test untuk mapping model `rustypipe` ke model UI internal (tanpa jaringan, pakai fixture).
- **Selesai bila:** Beranda, Pencarian, dan Playlist menampilkan data asli.

### Fase 3: Mesin Audio
- Pilih stream audio-only M4A/AAC sesuai setelan kualitas.
- `stream-download` (buffer terbatas) → `symphonia` → `rodio`.
- Play/pause/seek/next/prev/queue/volume, auto-next dari queue/radio.
- Hitung byte yang diterima stream + API untuk badge **data sesi** (reset saat Quit).
- **Selesai bila:** lagu bisa diputar penuh, seek dan next lancar, RAM saat memutar dicatat.

### Fase 4: Thumbnail + Layar Lengkap
- Loader thumbnail di core thread: request ukuran kecil dari server (mis. `w120`/`w226`), decode, lalu downscale.
- **LRU cache tekstur dibatasi** (mis. maks 150 tekstur / ±20 MB). Tekstur di luar layar dibebaskan.
- Layar Album, Artis, Now Playing (gradien dari warna dominan cover).
- **Selesai bila:** semua layar sesuai desain dan RAM tetap ≤ 100 MB setelah scroll beranda penuh.

### Fase 5: Login + Koleksi
- Autentikasi lewat mekanisme yang didukung `rustypipe` (cookie / OAuth), disimpan aman di `%LOCALAPPDATA%\ytm-rust\`.
- Koleksi: playlist, album, lagu yang disukai, tombol like.
- **Selesai bila:** user bisa login dan Koleksi tampil.

### Fase 6: Integrasi Sistem & Discord RPC
- Tray (Show/Hide, Play/Pause, Next, Prev, Data sesi, Kualitas Audio, Quit).
- `souvlaki`: media key dan overlay media Windows (judul, artis, cover).
- **Discord Rich Presence** (`discord-rich-presence`): tampilkan judul, artis, cover album, dan sisa durasi di profil Discord (dapat dinyalakan/dimatikan di Pengaturan).
- Single instance, simpan & resume lagu terakhir (posisi pause), simpan posisi/ukuran jendela.
- **Selesai bila:** semua fitur jalan dan tetap berfungsi saat di tray.

### Fase 7: Optimasi + Pengukuran Akhir
- `cargo clippy --release -- -D warnings` bersih, `cargo test` lulus.
- Ukur 3 skenario (5 menit stabil): idle tampil, memutar tampil, memutar di tray. Bandingkan dengan YTM-Lite.
- Tulis `README.md`.

### Fase 8 (Opsional): Listen Group (Dengar Bareng)
- Sinkronisasi *room* berbasis kode/link lewat server relay WebSocket mini (mis. Cloudflare Workers gratis) yang hanya mengirim `{video_id, position_sec, is_playing}` — tiap anggota tetap streaming audio sendiri.
- Dikerjakan terpisah setelah Fase 1–7 stabil.

---

## Target RAM (Private Bytes)
| Skenario | Target |
|---|---|
| Idle, beranda termuat | ≤ 60 MB |
| Memutar lagu, tampil | ≤ 100 MB |
| Memutar lagu, di tray | ≤ 50 MB |

Jika tidak tercapai, laporkan angka aktual beserta penyebabnya (font, tekstur, buffer audio). Jangan mengorbankan fungsi utama.

## Risiko
| Risiko | Mitigasi |
|---|---|
| YouTube mengubah proteksi stream (signature / PO token) | Update `rustypipe` secara rutin; tampilkan pesan error yang jelas, jangan crash |
| Login berubah/rusak | Mode tanpa login tetap bisa search & play |
| Font CJK menaikkan RAM | Muat lazy dari font sistem, ukur dampaknya |
| Driver GPU OpenGL menambah RAM | Uji opsi software rendering, catat di `MEMORY.md` |
| ToS YouTube | Repo sebaiknya Private; hanya untuk pemakaian pribadi |
