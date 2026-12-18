# CLI NekoAgent

Binary: `neko`. Data di `~/.nekoagent` (override: env `NEKO_HOME`).
Semua error dicatat terstruktur — lihat [LOGGING.md](LOGGING.md).

## Perintah utama

| Perintah | Fungsi |
|---|---|
| `neko` / `neko chat [pesan]` | Chat interaktif streaming; pertama kali membuka setup. Slash: `/new /session [awalan-id] /over [off] /learn /browser resume /model /status /stop /retry /logs /doctor /settings /skills /memory /cron /permissions /exit`. Chat TTY masuk TUI full-screen alternate screen dengan statusline Header D; `/over` tanpa minta izin selama aktif (sesi saja), frasa "pelajari itu" dan sejenisnya mengantre refleksi tugas terakhir. |
| `neko run "perintah" [--json] [--yes]` | Satu tugas headless; stdin pipe juga bisa. |
| `neko setup` | 2 langkah: provider lalu Telegram. Provider fetch daftar model, pilih dengan pencarian ketik; sisanya default otomatis. |
| `neko config [show|path]` | Lihat konfigurasi aktif / path config. |
| `neko provider list|add|test` | Kelola dan contract-test custom provider. |
| `neko model` | Lihat/ganti model dan peran provider aktif. |
| `neko gateway start|stop|restart|status` | Gateway Telegram + heartbeat + cron + dashboard (mode Andal/Hemat/Campuran). |
| `neko doctor [--active] [--deep]` | Diagnosis. Pasif secara bawaan; `--active` cek jaringan ringan; `--deep` aktif + mendalam. |
| `neko status` | Status aktivasi, provider, gateway, baterai, antrean, tugas, intent tidak diketahui. |
| `neko logs [--errors] [--follow] [--component X] [--task ID] [--session ID] [--limit N]` | Baca log terstruktur terfilter. |
| `neko sessions` / `neko tasks` | Daftar sesi (session tree) dan tugas. |
| `neko cron list|add|remove` | Jadwal cron/reminder. |
| `neko skills list|show|test|approve <nama>` | Skill terpasang, isi, tes. Skill baru masuk review; aktif hanya sesudah `approve` manusia. |
| `neko memory search|show|forget <kata> [--yes]|approve-core` | Pencarian memori dan isi memori. Forget kosong ditolak; hapus massal (termasuk rantai supersedes) butuh `--yes`. File core yang hashnya berubah tidak dimuat sampai `approve-core` sesudah ditinjau. |
| `neko mcp list|add|test|unfreeze <server> <hash>` | MCP server terpin hash dan tes koneksi. Freeze hanya cair lewat `unfreeze` manual dengan menyebut hash definisi yang sudah ditinjau. |
| `neko browser status|doctor` | Status browser Obscura utama / Chromium kedua. |
| `neko eval [suite]` | Jalankan eval regresi/safety/held-out. |
| `neko backup [--out path] [--include-secrets] [--passphrase PASSPHRASE]` | Backup tar.gz (+manifest hash). Secret hanya ikut bila diminta eksplisit. |
| `neko restore <arsip> [--dry-run] [--passphrase PASSPHRASE]` | Restore terverifikasi; snapshot pra-restore otomatis; restart setelahnya. |
| `neko update [--check] [--channel URL] [--allow-downgrade]` | Update terverifikasi tanda tangan + anti-downgrade. |
| `neko version` | Versi binary (dipakai health check update). |

## `neko setup` non-interaktif

```sh
neko setup --skip-all
neko setup --provider-url URL --provider-model MODEL \
  [--provider-protocol openai-chat-completions|openai-responses|anthropic-messages|gemini-generate-content] \
  [--provider-key-env NAMA_ENV] \
  [--telegram-token-env NAMA_ENV] [--allowlist 111,222] \
  [--name "Nama"] [--gateway-mode andal|hemat|campuran] [--redo]
```

Nilai `--provider-key-env` / `--telegram-token-env` dibaca dari environment
proses dan disimpan ke `secrets.toml` (0600); tidak pernah dicetak/dilog.
Tanpa tty dan tanpa flag, setup memakai default aman (tidak menggantung).
Langkah wizard: identitas (nama/persona/bahasa/timezone), provider
(protokol, base URL, API key tersembunyi bila tty, model, peran, kemampuan
auto/true/false), tools, web, browser (Obscura utama/Chromium kedua),
Telegram (token + allowlist + grup), permission + workspace, mode gateway,
heartbeat/cron/quiet hours/baterai, memory/learning/dashboard/update,
logging debug/retensi. Di akhir tampil ringkasan aktivasi + doctor ringkas.

## `neko doctor`

Setiap cek menghasilkan `name`, `status`
(`siap` | `belum_diatur` | `tidak_didukung` | `rusak`), `dampak`, `perbaikan`.

- **Pasif**: config valid, izin `secrets.toml` 0600, provider + API key ada,
  Telegram/allowlist/token, SQLite integrity + FTS5 + WAL + skema, intent
  tidak diketahui, storage dapat ditulis + ruang bebas, workspace, mode
  permission, binary sidecar Obscura/Chromium, bagian setup yang dilewati,
  channel update + signer, deteksi Android/Termux, baterai, phantom process,
  wake-lock, folder log.
- **Aktif ringan** (`--active` atau `--deep`): provider `list_models` +
  probe chat murah 1 token (protokol chat-completions), Telegram `getMe`,
  web fetch HTTPS.
- **Mendalam** (`--deep`): contract probe bentuk respons provider, browser
  doctor (`--version` sidecar), backup + restore dry-run, simulasi
  kill/resume intent.

Bagian yang dilewati saat setup berstatus `belum_diatur`, bukan error.

## Backup / restore / update

- Arsip backup: tar.gz berisi `manifest.json` (versi app/skema, waktu, hash
  SHA-256 per file, `include_secrets`, artefak), `config.toml`,
  `state.sqlite` hasil `VACUUM INTO`, serta `memory/`, `skills/`,
  `recipes/`, `artifacts/`. **Profil browser tidak pernah ikut.**
- Enkripsi passphrase (format `NEKOENC1`): salt+nonce acak, KDF SHA-256
  beriterasi 100.000x, keystream HMAC-SHA256, tag HMAC-SHA256
  (encrypt-then-MAC). Passphrase salah terdeteksi sebelum plaintext dipakai.
- Restore memverifikasi manifest + hash + kompatibilitas skema, membuat
  snapshot keadaan saat ini dulu, lalu menetralkan approval pending
  (kedaluwarsa), antrean pending (jeda), intent running
  (`needs_reconciliation`), dan inbox Telegram pending. Secret dari arsip
  disimpan ke `secrets.restored.toml` (0600) dan **tidak** menimpa
  `secrets.toml` aktif diam-diam. Restart proses setelah restore.
- Update membaca manifest JSON dari `[update] channel_url` berisi
  `version`, `url`, `sha256`, `signature` (base64 ed25519 atas payload
  `versi\nurl\nsha256`). Tanda tangan diverifikasi terhadap
  `pinned_signer_pubkey`; downgrade ditolak kecuali `--allow-downgrade`;
  binary diunduh ke temp, checksum diverifikasi, backup pra-update dibuat,
  dipasang atomik, health check `neko version`, rollback bila gagal.
  Channel/signer belum diatur = error jelas dengan petunjuk, bukan pura-pura.

## Kode keluar

`neko run`: `0` sukses, `2` error user/config, `3` provider/tool, `4` approval ditolak, `5` interupsi, `6` hasil tidak diketahui. Perintah lain: `0` sukses, bukan nol = gagal (detail di log: `neko logs --errors`).
