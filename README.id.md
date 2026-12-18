# NekoAgent

**Native Intelligence. Built for Android.**

Runtime agent AI Rust native yang direkayasa untuk Termux dan perangkat ARM64.

[English](README.md) · [Bahasa Indonesia](README.id.md)

[![Build](https://github.com/daoischain-bot/nekoagent/actions/workflows/build.yml/badge.svg)](https://github.com/daoischain-bot/nekoagent/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/daoischain-bot/nekoagent)](https://github.com/daoischain-bot/nekoagent/releases/latest)
![Rust](https://img.shields.io/badge/Rust-stable-orange?logo=rust)
![Android ARM64](https://img.shields.io/badge/Android-ARM64%20%2F%20Termux-green?logo=android)

NekoAgent jalan di Termux Android ARM64 sebagai satu binary Rust, `neko`. Inti agent tidak butuh Python atau Node. Data di `~/.nekoagent`.

Provider bawa sendiri: base URL, API key, protokol, model. Tidak ada provider bawaan, dan NekoRouter tidak wajib. NekoAgent jalan sendiri tanpa layanan gateway apa pun.

Versi yang didokumentasikan di sini: v1.4.1.

## Kemampuan utama

- Custom provider dengan peran brain, judge, vision, transcription, TTS, embedding, dan fallback.
- Eksekusi tool: shell, file, git, web fetch dan search, browser, MCP, LSP, subagent, Termux:API.
- State persisten di SQLite dengan intent log, tugas yang terputus dilanjutkan bukan diulang.
- Memory tiga lapis, skill di-hash-pin yang menunggu review, learning di luar jalur jawaban.
- TUI full-screen, plus Telegram dan gateway dengan heartbeat dan cron.
- Prompt izin terikat aksi persis, argumen tool diredaksi sebelum tampil.

## Arsitektur

```text
CLI/TUI ───────┐
Telegram ──────┼──> Agent loop ──> Custom provider (endpoint kamu)
Cron/heartbeat ┘        │
                        ├── Tools, browser, MCP, LSP, subagent
                        ├── Memory, skills, learning, eval
                        └── SQLite state, intent log, scheduler

Gateway ──> Telegram polling, heartbeat, cron, dashboard opsional
Doctor ───> Konfigurasi, provider, storage, browser, Android
```

Modul di `src/`: `agent.rs` loop, approval, interrupt, subagent. `provider.rs` protokol dan probing. `tools.rs` definisi tool dan kebijakan izin. `ui.rs` dan `setup.rs` TUI dan setup. `telegram.rs` dan `scheduler.rs` gateway, cron, heartbeat. `memory.rs`, `skills.rs`, `learning.rs`. `browser.rs` dan `mcp.rs` browser CDP, MCP, LSP. `store.rs` SQLite. `backup.rs`, `doctor.rs`, `dashboard.rs`, `log.rs`.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/daoischain-bot/nekoagent/main/install.sh | sh
```

Installer mengecek ARM64, mengunduh rilis terbaru, memverifikasi checksum, lalu memasang binary di `$PREFIX/bin/neko`. Data lama di `~/.nekoagent` tidak dihapus. Kalau ada terminal, setup interaktif jalan. Kalau tidak, `neko setup --skip-all`.

`NEKO_RELEASE_URL` dan `NEKO_CHECKSUM_URL` mengganti sumber unduhan. `NEKO_HOME` mengganti folder data. Obscura opsional saat install (`NEKO_OBSCURA_URL` plus checksum-nya). Tanpa itu, browsing memakai Chromium atau fetch biasa.

## Setup

```sh
neko setup
```

Dua langkah. Keduanya bisa dilewati dan dilanjutkan nanti.

Provider dulu. Isi base URL dan API key, pilih model dari daftar yang diambil dari provider kamu, atau ketik nama model kalau fetch gagal. API key tampil apa adanya saat diketik, jadi lakukan di tempat yang tidak terlihat orang. Setup mengetes provider sebelum menyebut model siap. Model yang tersimpan tapi gagal tes dilaporkan tersimpan, bukan jalan. Enter di base URL untuk skip. Tanpa provider agent tidak bisa menjawab, tapi setup dan `neko doctor` tetap terbuka.

Telegram kedua. Token bot dan user ID kamu, atau Enter untuk skip. Telegram mati sampai keduanya terisi.

Sisanya default: workspace dibuatkan, mode gateway Mixed, heartbeat, cron, memory, learning, dan logging memakai nilai bawaan. Ubah belakangan lewat `/settings`, perintah CLI, atau `config.toml`.

Setup non-interaktif mengambil secret dari environment variable dan menyimpannya di `secrets.toml`. Jangan taruh key dan token di `config.toml`.

```sh
neko setup --skip-all

NEKO_PROVIDER_KEY=... NEKO_TELEGRAM_TOKEN=... \
neko setup \
  --provider-url https://api.example.com/v1 \
  --provider-model MODEL \
  --provider-key-env NEKO_PROVIDER_KEY \
  --telegram-token-env NEKO_TELEGRAM_TOKEN \
  --allowlist 123456789
```

## Mulai cepat

```sh
neko                 # chat
neko doctor          # cek config, provider, storage, browser, Android
neko doctor --deep   # cek aktif
neko status
neko gateway start   # Telegram, heartbeat, cron, dashboard bila aktif
neko run "ringkas README.md"
printf '%s\n' "cek status project ini" | neko run
neko run --json "daftar file di workspace"
```

## TUI

Chat membuka TUI full-screen di alternate screen. Riwayat shell tidak tercampur dan kembali utuh saat keluar.

```text
────────────────────────────────
NEKO AGENT  v1.4.1 · sesi utama
────────────────────────────────
Area chat, bisa scroll

────────────────────────────────
neko › ketik pesan...
────────────────────────────────
model · Mixed · baterai · token
```

Sesi terakhir dilanjutkan sendiri. `/new` memulai sesi baru. Editor mendukung kursor di tengah baris, riwayat input, autocomplete slash command, dan paste multi-baris. Jawaban tampil streaming. Tool call tampil satu baris dengan durasinya. `NO_COLOR` mematikan warna. Output non-TTY teks polos.

Aksi berisiko minta izin dulu: izinkan sekali, izinkan selamanya untuk perintah persis itu, atau tolak. `/over` menghentikan prompt izin sampai kamu menjalankan `/over off` atau keluar. Statusline menunjukkan saat aktif. Tidak pernah tersimpan ke config. `/permissions` menampilkan izin selamanya dan mencabutnya.

## Provider dan model

Empat protokol: OpenAI Chat Completions, OpenAI Responses, Anthropic Messages, Gemini GenerateContent. Beberapa provider bisa didaftarkan dengan peran brain, judge, vision, transcription, tts, embedding, fallback.

Streaming, tool calling, vision, transcription, TTS, dan embedding tergantung provider dan model pilihanmu. Tiap kemampuan bisa diatur `auto`, `true`, atau `false`. Probe melaporkan yang terbukti, terpisah dari yang tersimpan. `/model` mengganti model tanpa menghapus sesi. Fallback ke provider lain terjadi antar turn, tidak di tengah tool call.

## Tools, memory, skill, learning, browser

Shell, file, git, web fetch, web search, browser, MCP, LSP, subagent, Termux:API. Workspace di `~/.nekoagent/workspace` kecuali kamu mengatur path lain.

Izin terikat aksi persis yang ditampilkan. Argumen tool diredaksi sebelum tampil di CLI atau Telegram. Subagent hanya menerima sebagian tool parent, tidak pernah lebih. Recipe format YAML, impor TOML.

State di SQLite dengan intent log. Kalau Android membunuh proses di tengah tugas, tugas dilanjutkan dari state tercatat, bukan mengulang aksi yang hasilnya tidak diketahui. `/stop` menghentikan tugas yang jalan.

Memory tiga lapis: core, recall, archival. File Markdown plus SQLite FTS5. Embedding provider opsional. Pencarian hanya mengembalikan scope pemiliknya. Hapus dengan query kosong ditolak. Hapus massal minta konfirmasi. File core memory yang berubah di disk tidak dimuat lagi sampai kamu menyetujuinya dengan `neko memory approve-core`.

Skill adalah folder berisi `SKILL.md`, di-hash-pin. Skill baru atau berubah menunggu review dan hanya aktif setelah `neko skills approve <name>`.

Learning tidak jalan saat kamu menunggu jawaban. Tugas kompleks, gagal, atau dikoreksi mengantrekan refleksi. Refleksi jalan belakangan saat agent idle, HP charging atau baterai cukup, dan anggaran token mengizinkan. Bisa juga diminta langsung: `/learn`, atau bilang `pelajari itu` di chat. Proposal hanya dipromosikan kalau eval terhadap proposal nyata lulus. Skill baru tetap butuh persetujuanmu. Candidate code adalah proposal untuk kamu baca. Tidak pernah dikompilasi atau dijalankan otomatis.

Urutan browser: fetch internal untuk halaman statis, Obscura untuk halaman JavaScript, Chromium headless lewat CDP, lalu Firefox atau browser eksternal bila diatur. Sesi per pemilik. Browser menutup saat idle. Profil ephemeral secara default. Screenshot hanya bisa ditulis di dalam workspace. CAPTCHA, 2FA, pembayaran, dan login sensitif diserahkan ke kamu, dan hanya kamu yang bisa melanjutkan dengan `/browser resume`. Snapshot tidak memuat nilai password.

## Telegram dan gateway

Long polling dengan inbox persisten, allowlist, kebijakan grup, status streaming, approval, dan perintah chat (`/model`, `/session`, `/over`, `/learn`, `/stop`). `/over` di Telegram berlaku per user yang diizinkan.

Mode gateway: Reliable, Battery saver, Mixed. Default-nya Mixed. Heartbeat dan cron memperhitungkan baterai, quiet hours, lease scheduler, antrean offline, dan batas proses Android. Flock menjaga gateway tidak jalan dobel. Dashboard opsional hanya bind loopback dan butuh auth dengan proteksi CSRF.

## Perintah

Slash command: `/new`, `/session [id-prefix]`, `/model [name]`, `/over [off]`, `/permissions`, `/learn`, `/status`, `/stop`, `/retry`, `/settings`, `/skills`, `/memory`, `/cron`, `/logs`, `/doctor`, `/browser resume`, `/exit`.

```text
neko                         Chat/TUI interaktif
neko run "command"           Satu tugas headless
neko setup                   Setup provider dan Telegram
neko config [show|path]      Konfigurasi aktif atau path config
neko provider list|add|test  Kelola dan tes custom provider
neko model                   Lihat atau ganti model aktif
neko gateway start|stop|restart|status
neko doctor [--active|--deep]
neko status
neko logs [--errors] [--follow] [--component X] [--task ID] [--session ID]
neko sessions
neko tasks
neko cron list|add|remove
neko skills list|show|test|approve <name>
neko memory search|show|forget <word> [--yes]|approve-core
neko mcp list|add|test|unfreeze <server> <hash>
neko browser status|doctor
neko eval [suite]
neko backup [--out path] [--include-secrets] [--passphrase PASSPHRASE]
neko restore <archive> [--dry-run] [--passphrase PASSPHRASE]
neko update [--check] [--channel URL] [--allow-downgrade]
neko version
```

Detail: [docs/CLI.md](docs/CLI.md).

## Data dan keamanan

```text
~/.nekoagent/
├── config.toml          Pengaturan non-secret
├── secrets.toml         Secret, mode 0600
├── state.sqlite         Sesi, tugas, intent, memory, state runtime
├── workspace/           Workspace kerja
├── memory/              Memory Markdown
├── skills/              Skill, termasuk yang menunggu review
├── recipes/             Recipe
├── artifacts/           Artefak tugas
├── snapshots/           Snapshot pemulihan
└── logs/                Log terstruktur
```

Secret tetap di `secrets.toml` dan diredaksi dari log dan notifikasi, termasuk passphrase. Membaca secret lewat expansion shell, sweep file, atau git diff minta izin kecuali `/over` aktif. Definisi tool MCP di-hash-pin. Kalau definisi berubah, tool membeku sampai kamu mencairkannya dengan hash yang sudah kamu review.

Backup berupa `tar.gz` dengan manifest dan hash. Secret hanya ikut kalau kamu minta, dengan enkripsi passphrase opsional. Restore men-stage file dulu dan rollback bila gagal. File di luar manifest ditolak, izin selamanya dari arsip dibuang, WAL lama dibersihkan, cron di-pause, dan secret arsip, cron aktif, serta antrean lama tidak dihidupkan lagi.

Log JSONL terstruktur dengan komponen, kode error, trace, task, dan session. Baris log mentah tidak dicetak ke chat. Baca dengan `neko logs`.

Ini bukan sandbox. NekoAgent jalan sebagai user Termux kamu, sama seperti shell dan tool yang dipanggilnya. Prompt izin adalah cek kebijakan di dalam aplikasi, bukan isolasi OS. Pakai `/over` hanya kalau kamu percaya tugas dan modelnya.

## Perilaku Android

`neko doctor` mengecek konfigurasi, provider, Telegram, SQLite, storage, browser, Android dan Termux, baterai, phantom process, update, dan bagian yang kamu skip. Bagian yang di-skip dilaporkan belum diatur.

Update memakai manifest bertanda tangan Ed25519 dengan signer ter-pin, checksum, anti-downgrade, install atomik, health check, dan rollback. Channel dan public key signer harus kamu atur dulu sebelum bisa dipakai.

Doze, pembunuhan proses, dan phantom process killer bisa menunda heartbeat dan cron atau menghentikan kerja latar sama sekali. Mode gateway menyesuaikan baterai dan batas proses. Tidak ada mode yang membuat HP berperilaku seperti server.

## Status pengujian dan keterbatasan

v1.4.1 melewati test reproduksi, review independen, smoke PTY provider mock, GitHub Actions, dan verifikasi checksum rilis. Buktinya: [CHECKLIST-v1.4.1.md](CHECKLIST-v1.4.1.md), [CHANGELOG.md](CHANGELOG.md).

- Telegram nyata belum diuji end-to-end di HP fisik. Jalur kodenya tercakup test dan mock. Itu tidak sama dengan bot hidup di perangkat.
- Obscura di Android belum terbukti di perangkat. Integrasi dan pipeline build-nya ada. Binary Android-nya belum lulus contract test di hardware. Browsing bisa jatuh ke Chromium atau fetch, dan `neko doctor` menyebutkan yang mana.
- Kerja latar bisa ditunda atau dihentikan Android. Mode gateway tidak mengubah itu.
- Vision, transcription, TTS, embedding, dan tool calling hanya jalan kalau provider dan model kamu mendukungnya.

## Dokumen

- [docs/CLI.md](docs/CLI.md): perintah, slash command, setup non-interaktif, doctor, backup, restore, update, exit code.
- [docs/CONFIG.md](docs/CONFIG.md): provider, tools, browser, Telegram, gateway, memory, learning, dashboard, update, logging, MCP, LSP, multi-agent.
- [docs/LOGGING.md](docs/LOGGING.md): format log, rotasi, redaksi.
- [CHANGELOG.md](CHANGELOG.md)
- [CHECKLIST-v1.4.1.md](CHECKLIST-v1.4.1.md)
- [README.md](README.md): dokumen ini dalam bahasa Inggris.

## Build dari source

```sh
cargo build --release
cargo test --release
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

Binary host: `target/release/neko`. Rilis Android target `aarch64-linux-android` API 24, NDK r28, alignment halaman 16 KB. Workflow di [`.github/workflows/build.yml`](.github/workflows/build.yml) menjalankan build dan test x86_64, cross-build ARM64, checksum, daftar crate dari `Cargo.lock` (`dist/sbom.json`), dan GitHub Releases untuk tag `v*`.

`scripts/build-obscura-android.sh` membangun Obscura untuk Android. `scripts/spike-obscura.sh` menjalankan contract check di perangkat. Keduanya belum lulus di hardware.

## Lisensi

`Cargo.toml` menyatakan MIT. Belum ada file `LICENSE` di repo, jadi teks lengkap ketentuannya belum terdokumentasi di sini.
