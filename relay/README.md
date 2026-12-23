# YTM-rust Listen Together Relay (Cloudflare Workers)

Relay super ringan untuk fitur **Listen Together Online** di `YTM-rust`.
Hanya meneruskan metadata sinkronisasi lagu (`video_id`, judul, artis, posisi detik, play/pause) — **tidak pernah** menyimpan audio atau cookie akun YouTube.

## Cara Deploy Gratis (1x saja, ±2 menit)

1. Masuk ke folder `relay/` dan login Cloudflare:
   ```powershell
   cd relay
   npx wrangler login
   ```
2. Deploy worker:
   ```powershell
   npx wrangler deploy
   ```
3. Salin URL yang muncul (contoh: `https://ytm-rust-relay.<akun>.workers.dev`), lalu tempel ke **YTM-rust → Pengaturan → Listen Together → Online (Relay) → URL Relay**.

> Catatan: Gratis di paket Free Cloudflare Workers (SQLite Durable Objects). Teman Anda tidak perlu install VPN atau Tailscale — cukup masukkan URL relay yang sama dan kode room 6 huruf.
