# NekoAgent

**Native Intelligence. Built for Android.**

Runtime agent AI Rust native yang dirancang untuk Termux dan Android ARM64.

[English](README.md) · [Bahasa Indonesia](README.id.md)

[![Build](https://github.com/daoischain-bot/nekoagent/actions/workflows/build.yml/badge.svg)](https://github.com/daoischain-bot/nekoagent/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/daoischain-bot/nekoagent)](https://github.com/daoischain-bot/nekoagent/releases/latest)
![Rust](https://img.shields.io/badge/Rust-stable-orange?logo=rust)
![Android ARM64](https://img.shields.io/badge/Android-ARM64%20%2F%20Termux-green?logo=android)

NekoAgent adalah runtime agent AI yang mengutamakan terminal dan dirancang
mengikuti batas serta kemampuan HP Android yang menjalankan Termux.
Programnya satu binary Rust native bernama `neko`, dengan provider model
yang dapat diatur sendiri, eksekusi tools, state dan memori persisten,
skill yang ditinjau sebelum aktif, antarmuka terminal full-screen, serta
operasi Telegram dan gateway opsional. Agent intinya tidak memerlukan
runtime Python atau Node.

Tidak ada provider bawaan yang dipaksakan. Pengguna mengatur endpoint, API
key, protokol, dan modelnya sendiri. NekoAgent bekerja independen dari
NekoRouter dan layanan gateway lain mana pun; tidak ada server atau akun
NekoRouter yang wajib dimiliki.

Versi yang didokumentasikan: **v1.4.1**.

> **Baca ini sebelum mengandalkannya**
>
> - **Telegram belum diuji end-to-end di HP fisik.** Jalurnya tercakup
>   kode, test, dan mock, bukan bot nyata yang terbukti jalan di perangkat
>   sungguhan.
> - **Obscura di Android belum terbukti di perangkat.** Integrasi dan
>   pipeline build-nya ada, tetapi binary Android-nya belum lulus contract
>   test di hardware. Browsing dapat jatuh ke Chromium atau fetch internal,
>   dan `neko doctor` melaporkan keadaannya.
> - **Batas latar Android berlaku.** Doze, pembunuhan proses, dan batas
>   phantom process dapat menunda heartbeat/cron atau menghentikan kerja
>   latar. Mode gateway menyesuaikan perilaku; tidak ada yang menjanjikan
>   proses selalu hidup seperti server.
> - **Approval bukan sandbox.** NekoAgent berjalan dengan hak pengguna
>   Termux yang sama seperti shell dan tools yang dipanggilnya. Prompt
>   izinnya adalah gerbang kebijakan aplikasi, bukan isolasi tingkat
>   sistem operasi.

## Kemampuan utama

- **Runtime native** — satu binary Rust untuk Termux di Android ARM64
  (`aarch64`), state SQLite lokal, data di `~/.nekoagent` secara bawaan.
- **Provider dan model pilihan sendiri** — protokol OpenAI Chat
  Completions, OpenAI Responses, Anthropic Messages, dan Gemini
  GenerateContent, dengan streaming, tool calling, vision, transkripsi,
  TTS, dan embedding yang sadar kemampuan provider.
- **Tools agent** — shell, file, git, web fetch dan search, browser, MCP,
  LSP, subagent, dan Termux:API, di belakang approval yang terikat aksi.
- **Memori dan skill** — memori core, recall, dan archival; skill
  `SKILL.md` yang dipin hash dan ditinjau sebelum aktif; learning yang
  mengajukan proposal perubahan, bukan menerapkannya diam-diam.
- **Antarmuka terminal** — TUI full-screen dengan jawaban streaming,
  slash command, lanjut sesi, dan kartu tool ringkas.
- **Operasi sadar HP** — gateway Telegram mode Andal, Hemat, dan Campuran,
  heartbeat dan cron yang memperhitungkan baterai serta batas proses
  Android, logging terstruktur, backup/restore, dan diagnosis melalui
  `neko doctor`.

## Gambaran arsitektur

```text
CLI/TUI ───────┐
Telegram ──────┼──> Agent loop ──> Custom provider (endpoint pengguna)
Cron/heartbeat ┘        │
                        ├── Tools, browser, MCP, LSP, subagent
                        ├── Memory, skills, learning, eval
                        └── SQLite state, intent log, scheduler

Gateway ──> Telegram polling, heartbeat, cron, dashboard opsional
Doctor ───> Konfigurasi, provider, storage, browser, Android
```

Gateway adalah proses jangka panjang untuk Telegram, heartbeat, dan cron,
dan memegang lock agar tidak pernah berjalan ganda. State berada di SQLite
dengan intent log, sehingga tugas dapat dilanjutkan setelah proses berhenti
atau dibunuh Android. Modul utama di `src/`:

- `agent.rs` — loop agent, approval, interrupt, subagent.
- `provider.rs` — protokol custom provider dan probe kemampuan.
- `tools.rs` — definisi tools, kebijakan izin, eksekusi.
- `ui.rs`, `setup.rs` — TUI, editor, picker, setup dua langkah.
- `telegram.rs`, `scheduler.rs` — gateway, cron, heartbeat, antrean.
- `memory.rs`, `skills.rs`, `learning.rs` — memori, skill, refleksi,
  eval.
- `browser.rs`, `mcp.rs` — browser CDP, MCP, LSP.
- `store.rs` — SQLite, sesi, tugas, intent.
- `backup.rs`, `doctor.rs`, `dashboard.rs`, `log.rs` — backup/restore/
  update, diagnosis, dashboard lokal, logging.

## Instalasi di Termux

Rilis resmi ditujukan untuk perangkat `aarch64`/`arm64`:

```sh
curl -fsSL https://raw.githubusercontent.com/daoischain-bot/nekoagent/main/install.sh | sh
```

Installer memastikan arsitektur ARM64, mengunduh binary rilis terbaru,
memverifikasi checksum secara wajib sebelum memasang, menaruh binary di
`$PREFIX/bin/neko`, membuat folder data di `~/.nekoagent` tanpa menghapus
data lama, lalu menjalankan setup interaktif bila terminal tersedia atau
`neko setup --skip-all` bila tidak interaktif.

Sumber unduhan dapat diganti melalui `NEKO_RELEASE_URL` dan
`NEKO_CHECKSUM_URL`. Folder data dapat diganti melalui `NEKO_HOME`.
Obscura bersifat opsional saat instalasi (`NEKO_OBSCURA_URL` beserta
checksum-nya); tanpa itu browsing jatuh ke Chromium atau fetch internal.

## Setup awal

```sh
neko setup
```

Setup hanya menanyakan hal yang memang harus berasal dari pengguna, dalam
dua langkah. Setiap langkah dapat dilewati dan diselesaikan nanti.

### 1. Provider

```text
[1/2] Provider
Base URL (Enter = skip): https://...
API key: ...
Mengambil daftar model...
Pilih model utama: ...
```

- API key ditampilkan apa adanya saat diketik, sesuai desain. Ketik di
  tempat yang tidak terlihat orang lain.
- Daftar model diambil dari provider pengguna dan dipilih dengan pencarian
  ketik. Bila daftar gagal diambil atau kosong, nama model dapat diketik
  manual.
- Model tersimpan dibedakan dari model yang terbukti jalan. Langkah
  provider hanya selesai setelah probe provider berhasil.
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
- Seperti dicatat di atas, pemakaian Telegram nyata di HP belum
  tervalidasi end-to-end.

Pengaturan lain memakai default otomatis: workspace dibuat sendiri, tools
dan fitur mengikuti kemampuan provider/perangkat, gateway memakai mode
Campuran, serta heartbeat, cron, memory, learning, dan logging memakai
nilai bawaan. Pengaturan lanjutan dapat diubah melalui `/settings`,
perintah CLI terkait, atau `config.toml`.

Setup non-interaktif membaca secret dari environment yang disebutkan lalu
menyimpannya ke `secrets.toml`. Jangan menaruh API key atau token di
`config.toml`.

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

## Antarmuka terminal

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
- Tampilan berwarna, mendukung resize, editor kursor tengah, riwayat
  input, autocomplete slash command, paste multi-baris, streaming jawaban,
  kartu tool ringkas, dan notifikasi rapi satu gaya.
- `NO_COLOR` dihormati. Mode non-TTY memakai keluaran teks biasa.
- Sesi terakhir dilanjutkan otomatis; `/new` memulai sesi baru.

## Dukungan provider dan model

NekoAgent tidak punya provider bawaan dan tidak punya gateway pilihan.
Endpoint mana pun yang berbicara salah satu protokol yang didukung dapat
diatur dengan base URL, API key, dan model milik pengguna:

- Empat protokol: OpenAI Chat Completions, OpenAI Responses, Anthropic
  Messages, dan Gemini GenerateContent.
- Lebih dari satu provider dengan peran `brain`, `judge`, `vision`,
  `transcription`, `tts`, `embedding`, dan `fallback`.
- Kemampuan streaming, tool-calling, vision, transkripsi, TTS, dan
  embedding bersifat sadar kemampuan, masing-masing dapat diatur `auto`,
  `true`, atau `false`. Fitur yang bergantung provider hanya bekerja bila
  provider benar-benar mendukungnya.
- Daftar model diambil dari provider; model dapat diganti dari setup, CLI,
  atau `/model` tanpa menghapus sesi.
- Probe membedakan konfigurasi tersimpan dari model yang terbukti jalan.
- Fallback hanya pada batas aman, bukan di tengah tool-call yang belum
  selesai.

## Tools, memori, skill, learning, dan browser

### Tools agent

- Loop agent dengan streaming, intent log, interrupt per tugas, dan state
  yang dapat dilanjutkan setelah proses berhenti atau dibunuh Android.
- Tools shell, file, git, web fetch, web search, browser, MCP, LSP,
  subagent, dan Termux:API.
- Workspace otomatis di `~/.nekoagent/workspace` bila tidak diatur lain.
- Approval terikat aksi yang ditampilkan. Izin selamanya berlaku untuk
  perintah persis dan dapat dicabut melalui `/permissions`.
- Argumen tool diredaksi sebelum ditampilkan di CLI atau Telegram.
- Subagent hanya menerima irisan terbatas tools dari parent.
- Recipe YAML dan impor TOML untuk alur kerja yang dapat dipakai ulang.

### Memori, skill, dan learning

- Memori core, recall, dan archival dalam Markdown serta SQLite FTS5,
  dengan embedding provider opsional.
- File core yang hash-nya berubah tidak dimuat sampai ditinjau dan
  disetujui melalui `neko memory approve-core`.
- Pencarian memori dibatasi scope pemilik. Penghapusan kosong ditolak dan
  penghapusan massal memerlukan konfirmasi.
- Skill berupa folder `SKILL.md`, dipin hash, dan masuk review bila
  berubah. Skill baru hanya aktif setelah persetujuan eksplisit melalui
  `neko skills approve <nama>`.
- Learning berjalan di luar jalur jawaban langsung untuk tugas kompleks,
  gagal, dikoreksi, atau diminta eksplisit. Refleksi latar memperhatikan
  idle, charging, baterai, dan anggaran token.
- Kode kandidat adalah proposal yang menunggu persetujuan manusia; patch,
  Cargo, dan binary tidak pernah dieksekusi otomatis.
- Learning juga dapat dipicu dari chat dengan `/learn` atau frasa seperti
  `pelajari itu`. Proposal hanya dipromosikan bila eval terhadap proposal
  nyata lulus, dan skill baru tetap memerlukan review manusia.

### Browser

Urutan browsing yang dirancang:

1. Fetch internal untuk halaman statis.
2. Obscura sebagai browser utama yang dituju untuk JavaScript dan
   interaksi umum.
3. Chromium headless melalui CDP sebagai browser kedua.
4. Firefox atau browser eksternal sebagai cadangan bila dikonfigurasi.

Browser memiliki sesi per pemilik, idle-close, batas tab, profil ephemeral
secara bawaan, snapshot halaman, screenshot terkunci ke workspace, dan
serah terima manusia untuk CAPTCHA, 2FA, pembayaran, atau login sensitif.
Hanya manusia yang dapat melanjutkan melalui `/browser resume`.

Binary Obscura Android belum terbukti berjalan dan lulus contract test di
perangkat, jadi perlakukan jalur itu sebagai belum terverifikasi sampai ada
bukti perangkat. Sampai saat itu, browsing dapat jatuh ke Chromium atau
fetch internal dan `neko doctor` melaporkan keadaannya.

## Operasi Telegram dan gateway

- Long polling Telegram, inbox persisten, allowlist, kebijakan grup,
  streaming status, approval, dan perintah chat pilihan (`/model`,
  `/session`, `/over`, `/learn`, `/stop`).
- Mode gateway **Andal**, **Hemat**, dan **Campuran**; Campuran adalah
  default.
- Heartbeat dan cron memperhatikan baterai, quiet hours, lease scheduler,
  antrean offline, dan batas proses Android.
- Gateway memakai lock (flock) agar tidak berjalan ganda.
- Dashboard web lokal opsional, hanya loopback, dengan token/sesi dan
  perlindungan CSRF.

Dukungan Telegram sudah diimplementasikan dan diuji dengan mock, tetapi
belum tervalidasi end-to-end dengan bot nyata di HP fisik. Perlakukan
operasi Telegram langsung sebagai belum terverifikasi sampai pengujian itu
ada.

## Referensi CLI dan slash command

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

Slash command chat: `/new`, `/session [awalan-id]`, `/model [nama]`,
`/over [off]`, `/permissions`, `/learn`, `/status`, `/stop`, `/retry`,
`/settings`, `/skills`, `/memory`, `/cron`, `/logs`, `/doctor`,
`/browser resume`, `/exit`.

Secara bawaan aksi berisiko meminta izin di chat: izinkan sekali, izinkan
selamanya untuk perintah persis tersebut, atau tolak. `/over` melewati
permintaan izin selama aktif; penandanya tampil di statusline, keadaannya
hanya hidup di sesi/proses berjalan dan tidak disimpan permanen, dan
`/over off` mengembalikan mode izin normal. Di Telegram, `/over` berlaku
per pengguna yang diizinkan.

Detail lengkap ada di [docs/CLI.md](docs/CLI.md).

## Tata letak data dan model keamanan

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

- Secret terpisah dari konfigurasi biasa di `secrets.toml` dan diredaksi
  sebelum log/notifikasi, termasuk kata sandi dan passphrase.
- Aksi berisiko meminta izin kecuali `/over` aktif atau izin selamanya
  diberikan untuk perintah persis tersebut.
- Pembacaan secret melalui ekspansi shell, sweep file, dan git diff yang
  berpotensi membocorkan secret wajib meminta izin kecuali `/over` aktif.
- Definisi tool MCP dipin hash; perubahan dibekukan sampai dicairkan
  manual dengan hash yang sudah ditinjau.
- Skill berubah masuk review dan tidak aktif sendiri.
- Browser per pemilik, handoff hanya dilanjutkan manusia, snapshot tidak
  memuat nilai password.
- Backup berupa arsip `tar.gz` dengan manifest dan hash; secret hanya ikut
  bila diminta eksplisit, dengan enkripsi passphrase opsional. Restore
  memakai staging dan rollback, menolak file di luar manifest, menghapus
  izin selamanya dari arsip, membersihkan WAL lama, mem-pause cron, dan
  tidak menimpa secret aktif diam-diam atau menghidupkan secret arsip,
  cron aktif, dan antrean lama.
- Dashboard hanya loopback dan memerlukan autentikasi.
- Logging JSONL terstruktur mencatat error sistem sampai chat dengan
  komponen, kode stabil, trace, task, dan session. Log mentah tidak
  dicetak ke chat; detail tersedia melalui `neko logs`.

**Ini bukan sandbox.** NekoAgent berjalan dengan hak pengguna Termux yang
sama seperti shell dan tools yang dipanggilnya. Approval adalah gerbang
kebijakan aplikasi, bukan sandbox sistem operasi atau isolasi container.
Gunakan `/over` dan izin selamanya hanya bila mempercayai tugas serta model
yang dipakai.

## Perilaku Android dan batas operasional

- Deteksi Termux/Android, keadaan baterai, wake-lock, kesadaran phantom
  process, process budget, notifikasi, dan membuka URL melalui Termux:API.
- `neko doctor` memeriksa konfigurasi, provider, Telegram, SQLite,
  storage, browser, Android/Termux, baterai, phantom process, update, dan
  bagian belum diatur. Bagian yang dilewati dilaporkan belum diatur, bukan
  disamarkan sebagai berhasil.
- Desain update terverifikasi memakai manifest Ed25519, signer terpin,
  checksum, anti-downgrade, pemasangan atomik, health check, dan rollback.
  Channel serta public key signer harus diatur pengguna sebelum dapat
  dipakai.
- Android dapat menunda heartbeat/cron, membunuh proses latar, atau
  membatasi proses anak melalui Doze dan phantom process killer. Mode
  gateway menyesuaikan perilaku terhadap baterai dan batas proses, tetapi
  tidak ada mode yang menjanjikan proses selalu hidup seperti server di HP.

## Status pengujian dan batas yang diketahui

v1.4.1 melalui test reproduksi, review independen, smoke PTY provider mock,
GitHub Actions, serta verifikasi binary dan checksum rilis. Rincian ada di
[CHECKLIST-v1.4.1.md](CHECKLIST-v1.4.1.md) dan
[CHANGELOG.md](CHANGELOG.md).

- **Telegram nyata belum diuji end-to-end di HP.** Jalur Telegram diuji
  melalui kode, test, dan mock, tetapi belum dibuktikan menyeluruh dengan
  bot dan perangkat nyata.
- **Obscura Android belum diuji end-to-end di HP.** Integrasi serta
  pipeline build/spike tersedia, tetapi binary Obscura Android belum
  terbukti berjalan dan lulus contract test di perangkat. Sampai bukti itu
  ada, browsing dapat jatuh ke Chromium atau fetch internal dan doctor
  melaporkan keadaannya.
- **Eksekusi latar Android bersifat best-effort.** Doze, pembunuhan proses,
  dan batas phantom process dapat menunda atau menghentikan heartbeat,
  cron, dan kerja latar lain.
- **Approval bukan sandbox sistem operasi**, seperti dijelaskan di model
  keamanan di atas.
- Fitur yang bergantung provider (vision, transkripsi, TTS, embedding,
  tool calling) hanya bekerja bila provider dan model yang diatur
  benar-benar mendukungnya; probe melaporkan yang terbukti, bukan yang
  tersimpan.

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
- [README.md](README.md) — dokumen ini dalam bahasa Inggris.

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
[`.github/workflows/build.yml`](.github/workflows/build.yml). Workflow yang
sama menjalankan build/test x86_64, cross-build ARM64, checksum, SBOM
sederhana, dan GitHub Release untuk tag `v*`.

Pipeline Obscura Android terpisah tersedia melalui
`scripts/build-obscura-android.sh` dan `scripts/spike-obscura.sh`. Keduanya
gerbang bukti sidecar, bukan bukti Obscura Android sudah lulus di perangkat.

## Lisensi

Metadata paket di `Cargo.toml` menyatakan lisensi **MIT**. Repositori ini
belum memuat file `LICENSE` dengan teks lisensi lengkap, jadi perlakukan
ketentuan persisnya sebagai belum terdokumentasi penuh di sini.
