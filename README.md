# NekoAgent

Agent AI orisinal yang dioptimalkan khusus untuk **Termux/ARM (aarch64)**:
satu binary Rust (`neko`), state SQLite yang bisa resume setelah proses
dibunuh Android, gateway Telegram + CLI, dan otak **custom provider saja**
(base URL, API key, dan model diatur sendiri — tidak terikat layanan mana pun).

## Pasang (Termux)

```sh
curl -fsSL https://raw.githubusercontent.com/daoischain-bot/nekoagent/main/install.sh | sh
```

Installer mendeteksi aarch64, mengunduh rilis GitHub, memverifikasi checksum
wajib (gagal = batal), memasang ke `$PREFIX/bin/neko`, membuat folder data, lalu
menjalankan setup (interaktif bila terminal, `--skip-all` bila tidak).
Data lama di `~/.nekoagent` tidak pernah dihapus. Sumber rilis dapat
dioverride dengan `NEKO_RELEASE_URL` / `NEKO_CHECKSUM_URL`.

## Mulai cepat

```sh
neko setup     # wizard; setiap langkah ada "Lewati dulu", ada "Lewati semua"
neko doctor    # cek kesehatan; --active cek jaringan ringan, --deep mendalam
neko chat      # chat dari terminal
neko gateway start  # gateway Telegram + heartbeat + cron
```

Setup non-interaktif (otomasi/test):

```sh
export NEKO_PROVIDER_KEY=... NEKO_TELEGRAM_TOKEN=...
neko setup --provider-url https://api.example.com/v1 --provider-model MODEL \
  --provider-key-env NEKO_PROVIDER_KEY \
  --telegram-token-env NEKO_TELEGRAM_TOKEN --allowlist 123456789
```

Bagian yang dilewati tetap nonaktif dengan default aman dan dilaporkan
`neko doctor` sebagai `belum_diatur` (bukan error). Progres setup tersimpan
dan bisa dilanjutkan kapan saja.

## Fitur

- **Custom provider saja**, 4 protokol: OpenAI Chat Completions, OpenAI
  Responses, Anthropic Messages, Gemini GenerateContent. Peran model
  (brain/judge/vision/transcription/tts/embedding/fallback) dan kemampuan
  `auto`/`true`/`false` per provider.
- **Telegram** private chat + grup (kebijakan mention/command/all/off),
  allowlist, inbox persisten; **CLI** teks; dashboard web lokal opsional.
- **Tools**: shell, file, git, web fetch/search, browsing (Obscura utama,
  Chromium kedua lewat CDP, Firefox/eksternal cadangan), MCP, LSP,
  Termux:API. Permission per tool: `read-only` / `workspace` / `full`.
- **Memori** Markdown + SQLite FTS5, konsolidasi, embedding opsional.
- **Learning/self-improvement**: kandidat wajib lulus eval sebelum promosi;
  promosi otomatis setelah lulus verifikasi (tanpa persetujuan per promosi).
- **Cron + heartbeat** sadar baterai dan quiet hours; mode gateway
  **Andal / Hemat / Campuran** (default Campuran).
- **Subagent & multi-agent**, recipe YAML (impor TOML), skill dengan hash pinning.
- **Logging terstruktur untuk setiap error** — lihat [docs/LOGGING.md](docs/LOGGING.md).
- **Backup/restore** tar.gz terverifikasi hash, enkripsi passphrase opsional;
  **update** terverifikasi tanda tangan ed25519 + anti-downgrade.
- **Android**: deteksi Termux/baterai/wake-lock/phantom process, process
  budget, notifikasi dan buka URL lewat Termux:API.

## Browser: Obscura + Chromium

Fetch internal untuk halaman statis, **Obscura** (sidecar Rust, render
JS/SPA) sebagai browser utama, **Chromium** headless CDP hanya untuk
kegagalan terverifikasi, halaman kompleks, login persisten, rich editor,
upload, serah terima manusia (CAPTCHA/2FA/pembayaran), atau visual akurat.
Build Obscura Android adalah gerbang bukti tersendiri:
`scripts/build-obscura-android.sh` (CI/mesin x86_64, V8 dari sumber, upstream
dipin ke commit `d72fb83`, render tanpa stealth) lalu
`scripts/spike-obscura.sh` wajib lulus di perangkat. Tidak ada prebuilt V8
untuk `aarch64-linux-android` (terbukti 404), jadi V8 memang harus dibangun
dari sumber. Installer dapat memasang Obscura bila `NEKO_OBSCURA_URL` diset
(checksum wajib). Bila Obscura belum ada, `neko doctor` melaporkannya jujur
dan browsing jatuh ke Chromium/fetch.

## Data & keamanan

- Semua state di `~/.nekoagent` (`NEKO_HOME` untuk override): `config.toml`,
  `secrets.toml` (0600), `state.sqlite` (WAL, `synchronous=FULL`), `logs/`,
  `memory/`, `skills/`, `recipes/`, `artifacts/`, `snapshots/`.
- Secret diredaksi sebelum log ditulis, termasuk mode debug.
- Restore tidak menghidupkan approval/antrean/secret lama diam-diam;
  secret dari arsip masuk `secrets.restored.toml` untuk diperiksa dulu.
- Update menolak channel tanpa signer terpin dan menolak downgrade.

## Dokumentasi

- [docs/CLI.md](docs/CLI.md) — semua perintah dan flag.
- [docs/CONFIG.md](docs/CONFIG.md) — `config.toml` + `secrets.toml` lengkap.
- [docs/LOGGING.md](docs/LOGGING.md) — format log, kode error, redaksi.
- [CHANGELOG.md](CHANGELOG.md) — riwayat versi.

## Build dari sumber

```sh
cargo build --release            # host
cargo test --release
# Cross aarch64-linux-android API 24: lihat .github/workflows/build.yml
```

CI membangun + menguji x86_64, cross-compile aarch64-linux-android
(NDK r28, alignment halaman 16KB), menghasilkan artifact + checksum + SBOM
sederhana, dan menyediakan job Obscura Android terpisah (`workflow_dispatch`).

## Lisensi

MIT.
