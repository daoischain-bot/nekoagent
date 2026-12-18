# NekoAgent

Agent AI orisinal yang dioptimalkan untuk berjalan di Termux Android ARM64.
Satu binary Rust, otak custom provider, Telegram dan TUI full-screen, memori
persisten, skill yang memperbaiki dirinya, dan mode daya sadar HP. Tanpa
Python, tanpa Node, tanpa runtime berat.

[English](README.md) · [Bahasa Indonesia](README.id.md)

[![Build](https://github.com/daoischain-bot/nekoagent/actions/workflows/build.yml/badge.svg)](https://github.com/daoischain-bot/nekoagent/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/daoischain-bot/nekoagent)](https://github.com/daoischain-bot/nekoagent/releases/latest)

NekoAgent adalah agent AI orisinal untuk **Termux di Android ARM64**. Program
utamanya satu binary Rust bernama `neko`, dengan state lokal SQLite,
antarmuka terminal, gateway Telegram, dan otak yang sepenuhnya memakai
**custom provider** pilihan pengguna.

Tidak ada provider bawaan yang dipaksakan. Pengguna menentukan base URL,
API key, protokol, dan modelnya sendiri. NekoAgent tidak terikat pada
NekoRoute atau layanan gateway tertentu.

Versi yang didokumentasikan di sini: **v1.4.1**.

## Instalasi di Termux

Rilis resmi ditujukan untuk perangkat `aarch64`/`arm64`:

```sh
curl -fsSL https://raw.githubusercontent.com/daoischain-bot/nekoagent/main/install.sh | sh
```

Installer memastikan arsitektur ARM64, mengunduh binary rilis terbaru,
memverifikasi checksum secara wajib, memasang binary sebagai
`$PREFIX/bin/neko`, membuat folder data tanpa menghapus data lama di
`~/.nekoagent`, lalu menjalankan setup interaktif bila terminal tersedia
atau `neko setup --skip-all` bila tidak interaktif.

Sumber unduhan dapat diganti melalui `NEKO_RELEASE_URL` dan
`NEKO_CHECKSUM_URL`. Folder data dapat diganti melalui `NEKO_HOME`.

## Setup dua langkah

```sh
neko setup
```

Setup hanya menanyakan hal yang memang harus berasal dari pengguna.

### 1. Provider

```text
[1/2] Provider
Base URL (Enter = skip): https://...
API key: ...
Mengambil daftar model...
Pilih model utama: ...
```

- API key ditampilkan apa adanya saat diketik, sesuai desain NekoAgent.
- Daftar model diambil dari provider dan dipilih dengan pencarian ketik.
  Bila daftar gagal diambil atau kosong, nama model dapat diketik manual.
- Model tersimpan dibedakan dari model yang terbukti jalan. Langkah provider
  hanya selesai setelah probe provider berhasil.
- Enter pada base URL melewati provider. Agent belum dapat berpikir sampai
  provider diatur, tetapi setup dan doctor tetap dapat dibuka.

### 2. Telegram

```text
[2/2] Telegram
Token bot (Enter = skip): ...
User ID kamu: ...
```

- Token dan user ID hanya diperlukan untuk bot Telegram.
- Enter melewati Telegram; CLI tetap dapat dipakai.
- Telegram tidak diaktifkan bila token atau allowlist belum lengkap.

Pengaturan lain memakai default otomatis: workspace dibuat sendiri, tools
dan fitur diaktifkan sesuai kemampuan provider/perangkat, gateway memakai
mode Campuran, serta heartbeat, cron, memory, learning, dan logging memakai
nilai bawaan. Pengaturan lanjutan dapat diubah melalui `/settings`, perintah
CLI terkait, atau `config.toml`.

## Mulai memakai

```sh
neko                 # masuk TUI chat
neko chat            # sama seperti di atas
neko doctor          # diagnosis pasif
neko doctor --deep   # diagnosis aktif dan mendalam
neko status          # ringkasan keadaan agent
neko gateway start   # Telegram, heartbeat, cron, dashboard bila aktif
```

Tugas satu kali tanpa membuka chat:

```sh
neko run "ringkas file README.md"
printf '%s\n' "cek status proyek ini" | neko run
neko run --json "buat daftar file di workspace"
```

## TUI Header D

Pada terminal interaktif, `neko` masuk ke TUI full-screen memakai alternate
screen. Riwayat shell tidak dicampur ke area chat dan kembali seperti semula
setelah keluar.

```text
────────────────────────────────
NEKO AGENT  v1.4.1 · sesi utama
────────────────────────────────
Area chat yang dapat di-scroll

────────────────────────────────
neko › ketik pesan...
────────────────────────────────
model · Campuran · baterai · token
```

- Garis atas dan judul menjadi penanda sudah masuk NekoAgent.
- Prompt berada di atas statusline dan dipisahkan garis.
- Statusline menampilkan model, mode gateway, baterai, token, dan penanda
  `/over` bila aktif, menyesuaikan lebar layar.
- Tampilan berwarna, mendukung resize, editor kursor tengah, riwayat input,
  autocomplete slash command, paste multi-baris, streaming jawaban, kartu
  tool ringkas, dan notifikasi rapi satu gaya.
- `NO_COLOR` dihormati. Mode non-TTY memakai keluaran teks biasa.
- Sesi terakhir dilanjutkan otomatis; `/new` memulai sesi baru.

## Perintah chat

| Perintah | Fungsi |
|---|---|
| `/new` | Memulai sesi baru |
| `/session` | Menampilkan daftar sesi |
| `/session <awalan-id>` | Pindah sesi berdasarkan awalan ID unik |
| `/model` | Mengambil daftar model dan memilih model utama |
| `/model <nama>` | Mengganti model langsung tanpa menghapus sesi |
| `/over` | Mematikan permintaan izin selama aktif |
| `/over off` | Menyalakan kembali permintaan izin |
| `/permissions` | Melihat dan mencabut izin selamanya |
| `/learn` | Meminta agent mempelajari tugas terakhir |
| `/status` | Menampilkan status agent |
| `/stop` | Menghentikan tugas yang sedang berjalan |
| `/retry` | Mengulang tugas terakhir |
| `/settings` | Melihat dan mengubah pengaturan |
| `/skills` | Melihat skill |
| `/memory` | Melihat atau mencari memori |
| `/cron` | Melihat jadwal |
| `/logs` | Melihat log |
| `/doctor` | Menjalankan diagnosis |
| `/browser resume` | Melanjutkan browser setelah serah terima manusia |
| `/exit` | Keluar dari TUI dan kembali ke shell |

### `/over`

Secara bawaan aksi berisiko meminta izin di chat: izinkan sekali, izinkan
selamanya untuk perintah persis tersebut, atau tolak.

`/over` melewati permintaan izin selama aktif. Penandanya tampil di
statusline. Keadaan ini hanya hidup di sesi/proses berjalan dan tidak
disimpan permanen. `/over off` mengembalikan mode izin normal. Di Telegram,
`/over` berlaku per pengguna yang diizinkan.

### Learning dari chat

Learning dapat dipicu dengan menulis `pelajari itu`, `pahami itu`,
`ingat cara ini`, `jadikan skill`, atau menjalankan `/learn`. Refleksi tugas
terakhir langsung diantrekan dan hasilnya diberitahukan di chat. Proposal
hanya dipromosikan bila eval terhadap proposal nyata lulus. Skill baru tetap
masuk review manusia dan hanya aktif setelah persetujuan eksplisit.

## Fitur

### Custom provider

- Empat protokol: OpenAI Chat Completions, OpenAI Responses, Anthropic
  Messages, dan Gemini GenerateContent.
- Lebih dari satu provider dengan peran `brain`, `judge`, `vision`,
  `transcription`, `tts`, `embedding`, dan `fallback`.
- Kemampuan streaming, tool-calling, vision, transkripsi, TTS, dan embedding
  sebagai `auto`, `true`, atau `false`.
- Daftar model diambil dari provider; model dapat diganti dari setup, CLI,
  atau `/model` tanpa menghapus sesi.
- Probe membedakan konfigurasi tersimpan dari model yang terbukti jalan.
- Fallback hanya pada batas aman, bukan di tengah tool-call yang belum
  selesai.

### Agent dan tools

- Loop agent dengan streaming, intent log, interrupt per tugas, dan state
  yang dapat dilanjutkan setelah proses berhenti atau dibunuh Android.
- Tools shell, file, git, web fetch, web search, browser, MCP, LSP,
  subagent, dan Termux:API.
- Workspace otomatis di `~/.nekoagent/workspace` bila tidak diatur lain.
- Approval terikat aksi yang ditampilkan. Izin selamanya berlaku untuk
  perintah persis dan dapat dicabut melalui `/permissions`.
- Argumen tool diredaksi sebelum ditampilkan di CLI atau Telegram.
- Subagent hanya menerima irisan tools dari parent.
- Recipe YAML dan impor TOML untuk alur kerja yang dapat dipakai ulang.

### Memory, skill, dan learning

- Memori core, recall, dan archival dalam Markdown serta SQLite FTS5, dengan
  embedding provider opsional.
- File core yang hash-nya berubah tidak dimuat sampai ditinjau dan
  disetujui melalui `neko memory approve-core`.
- Pencarian memori dibatasi scope pemilik. Penghapusan kosong ditolak dan
  penghapusan massal memerlukan konfirmasi.
- Skill berupa folder `SKILL.md`, dipin hash, dan masuk review bila berubah.
  Skill baru hanya aktif setelah `neko skills approve <nama>`.
- Learning di luar jalur jawaban untuk tugas kompleks, gagal, dikoreksi,
  atau diminta eksplisit. Refleksi latar memperhatikan idle, charging,
  baterai, dan anggaran token.
- `candidate_code` tidak mengeksekusi patch, Cargo, atau binary otomatis;
  hasilnya proposal yang menunggu persetujuan manusia.

### Telegram dan gateway

- Long polling, inbox persisten, allowlist, kebijakan grup, streaming
  status, approval, `/model`, `/session`, `/over`, `/learn`, dan `/stop`.
- Mode gateway **Andal**, **Hemat**, dan **Campuran**; Campuran adalah
  default.
- Heartbeat dan cron memperhatikan baterai, quiet hours, lease scheduler,
  antrean offline, dan batas proses Android.
- Gateway memakai flock agar tidak berjalan ganda.
- Dashboard web lokal opsional, hanya loopback, dengan token/sesi dan
  perlindungan CSRF.

### Browser

Urutan browsing yang dirancang:

1. Fetch internal untuk halaman statis.
2. Obscura sebagai browser utama untuk JavaScript dan interaksi umum.
3. Chromium headless melalui CDP sebagai browser kedua.
4. Firefox atau browser eksternal sebagai cadangan bila dikonfigurasi.

Browser memiliki sesi per pemilik, idle-close, batas tab, profil ephemeral
secara bawaan, snapshot aksesibilitas, screenshot terkunci ke workspace, dan
serah terima manusia untuk CAPTCHA, 2FA, pembayaran, atau login sensitif.
Hanya manusia yang dapat melanjutkan melalui `/browser resume`.

### Operasional

- `neko doctor` memeriksa konfigurasi, provider, Telegram, SQLite, storage,
  browser, Android/Termux, baterai, phantom process, update, dan bagian
  belum diatur. Bagian yang dilewati dilaporkan `belum_diatur`, bukan
  disamarkan sebagai berhasil.
- Logging JSONL mencatat error sistem sampai chat dengan komponen, kode
  stabil, trace, task, dan session. Log mentah tidak dicetak ke chat;
  detail tersedia melalui `neko logs`.
- Backup `tar.gz` dengan manifest dan hash, secret hanya bila diminta
  eksplisit, serta enkripsi passphrase opsional.
- Restore memakai staging dan rollback, menolak file di luar manifest,
  menghapus izin selamanya dari arsip, membersihkan WAL lama, mem-pause
  cron, dan tidak menimpa secret aktif diam-diam.
- Update terverifikasi memakai manifest Ed25519, signer terpin, checksum,
  anti-downgrade, pemasangan atomik, health check, dan rollback. Channel
  serta public key signer harus diatur pengguna.
- Deteksi Termux/Android, baterai, wake-lock, phantom process, process
  budget, notifikasi, dan membuka URL melalui Termux:API.

## Perintah CLI

```text
neko                         Chat/TUI interaktif
neko run "perintah"          Satu tugas headless
neko setup                   Setup provider dan Telegram
neko config [show|path]      Konfigurasi aktif atau path config
neko provider list|add|test  Kelola dan uji custom provider
neko model                   Lihat atau ganti model aktif
neko gateway start|stop|restart|status
neko doctor [--active|--deep]
neko status
neko logs [--errors] [--follow] [--component X] [--task ID] [--session ID]
neko sessions
neko tasks
neko cron list|add|remove
neko skills list|show|test|approve <nama>
neko memory search|show|forget <kata> [--yes]|approve-core
neko mcp list|add|test|unfreeze <server> <hash>
neko browser status|doctor
neko eval [suite]
neko backup [--out path] [--include-secrets] [--passphrase PASSPHRASE]
neko restore <arsip> [--dry-run] [--passphrase PASSPHRASE]
neko update [--check] [--channel URL] [--allow-downgrade]
neko version
```

Detail ada di [docs/CLI.md](docs/CLI.md).

Setup non-interaktif:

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

Secret dibaca dari environment yang disebutkan lalu disimpan ke
`secrets.toml`. Jangan menaruh API key atau token di `config.toml`.

## Data dan keamanan

State bawaan berada di `~/.nekoagent`:

```text
~/.nekoagent/
├── config.toml          Pengaturan non-rahasia
├── secrets.toml         Secret, mode 0600
├── state.sqlite         Sesi, tugas, intent, memori, state runtime
├── workspace/           Workspace kerja otomatis
├── memory/              Memori Markdown
├── skills/              Skill terpasang dan menunggu review
├── recipes/             Recipe
├── artifacts/           Artefak tugas
├── snapshots/           Snapshot pemulihan
└── logs/                Log terstruktur
```

- Secret terpisah dari konfigurasi dan diredaksi sebelum log/notifikasi,
  termasuk kata sandi dan passphrase.
- Aksi berisiko meminta izin kecuali `/over` aktif atau izin selamanya
  diberikan untuk perintah persis tersebut.
- Pembacaan secret melalui shell, ekspansi, sweep file, dan git diff yang
  berpotensi membocorkan secret wajib meminta izin kecuali `/over`.
- MCP dipin hash definisi tool; perubahan dibekukan sampai dicairkan manual
  dengan hash yang sudah ditinjau.
- Skill berubah masuk review dan tidak aktif sendiri.
- Browser per pemilik, handoff hanya dilanjutkan manusia, snapshot tidak
  memuat nilai password.
- Restore tidak menghidupkan izin selamanya, cron aktif, antrean lama, atau
  secret arsip diam-diam.
- Dashboard hanya loopback dan memerlukan autentikasi.

NekoAgent berjalan sebagai pengguna Termux yang sama dengan shell dan tools
yang dipanggilnya. Approval adalah gerbang kebijakan aplikasi, bukan sandbox
sistem operasi atau isolasi container. Gunakan `/over` dan izin selamanya
hanya bila mempercayai tugas serta model yang dipakai.

## Arsitektur singkat

```text
CLI/TUI ───────┐
Telegram ──────┼──> Agent loop ──> Custom provider
Cron/heartbeat ┘        │
                        ├── Tools, browser, MCP, LSP, subagent
                        ├── Memory, skills, learning, eval
                        └── SQLite state, intent log, scheduler

Gateway ──> Telegram polling, heartbeat, cron, dashboard opsional
Doctor ───> Konfigurasi, provider, storage, browser, Android
```

Modul utama di `src/`:

- `agent.rs` — loop agent, approval, interrupt, subagent.
- `provider.rs` — protokol custom provider dan probe kemampuan.
- `tools.rs` — definisi tools, kebijakan izin, eksekusi.
- `ui.rs`, `setup.rs` — TUI, editor, picker, setup dua langkah.
- `telegram.rs`, `scheduler.rs` — gateway, cron, heartbeat, antrean.
- `memory.rs`, `skills.rs`, `learning.rs` — memori, skill, refleksi, eval.
- `browser.rs`, `mcp.rs` — browser CDP, MCP, LSP.
- `store.rs` — SQLite, sesi, tugas, intent.
- `backup.rs`, `doctor.rs`, `dashboard.rs`, `log.rs` — backup/restore/
  update, diagnosis, dashboard lokal, logging.

## Status pengujian dan batas yang diketahui

v1.4.1 melalui test reproduksi, review independen, smoke PTY provider mock,
GitHub Actions, serta verifikasi binary dan checksum rilis. Rincian ada di
[CHECKLIST-v1.4.1.md](CHECKLIST-v1.4.1.md) dan
[CHANGELOG.md](CHANGELOG.md).

- **Telegram nyata belum diuji end-to-end di HP.** Jalur Telegram diuji
  melalui kode, test, dan mock, tetapi belum dibuktikan menyeluruh dengan
  bot dan perangkat nyata.
- **Obscura Android belum diuji end-to-end di HP.** Integrasi serta pipeline
  build/spike tersedia, tetapi binary Obscura Android belum terbukti berjalan
  dan lulus contract test di perangkat. Sampai bukti itu ada, browsing dapat
  jatuh ke Chromium atau fetch internal dan doctor melaporkan keadaannya.
- Android dapat menunda heartbeat/cron, membunuh proses latar, atau membatasi
  proses anak melalui Doze dan phantom process killer. Mode gateway
  menyesuaikan perilaku, tetapi tidak menjanjikan proses selalu hidup seperti
  server.

## Dokumentasi

- [docs/CLI.md](docs/CLI.md) — perintah, slash command, setup
  non-interaktif, doctor, backup/restore/update, kode keluar.
- [docs/CONFIG.md](docs/CONFIG.md) — konfigurasi provider, tools, browser,
  Telegram, gateway, memory, learning, dashboard, update, logging, MCP,
  LSP, dan multi-agent.
- [docs/LOGGING.md](docs/LOGGING.md) — format log, rotasi, redaksi.
- [CHANGELOG.md](CHANGELOG.md) — riwayat perubahan.
- [CHECKLIST-v1.4.1.md](CHECKLIST-v1.4.1.md) — bukti perbaikan dan sisa
  pengujian v1.4.1.

## Build dari sumber

```sh
cargo build --release
cargo test --release
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

Binary host berada di `target/release/neko`.

Rilis Android target `aarch64-linux-android` API 24 dengan Android NDK r28
dan alignment halaman 16 KB. Konfigurasi persis ada di
[`.github/workflows/build.yml`](.github/workflows/build.yml). Workflow sama
menjalankan build/test x86_64, cross-build ARM64, checksum, SBOM sederhana,
dan GitHub Release untuk tag `v*`.

Pipeline Obscura Android terpisah tersedia melalui
`scripts/build-obscura-android.sh` dan `scripts/spike-obscura.sh`. Keduanya
gerbang bukti sidecar, bukan bukti Obscura Android sudah lulus di perangkat.

## Lisensi

Metadata paket di `Cargo.toml` menyatakan lisensi **MIT**.
