# Changelog

Semua perubahan penting NekoAgent dicatat di sini. Format mengikuti
Keep a Changelog; versi mengikuti SemVer.

## [1.3.0] - 2026-12-19

### Diperbaiki

- Paket P0 review: learning keluar jalur jawaban (antre latar hanya
  tugas kompleks/gagal/dikoreksi, gerbang idle/charging, anggaran
  token nyata, eval menguji proposal, create_tool tidak eksekusi
  otomatis, outcome konsisten).
- Bash policy token persis, read-only tanpa interpreter, secret
  terlindungi, screenshot terkunci workspace, browser idle-close
  per pemilik, Obscura jujur belum tersedia.
- Ctrl-C pulih dan kedua paksa keluar, paste redraw sekali, lebar
  sempit dihormati, resume sesi terakhir.
- Telegram poll tidak memblokir, /stop dan /model nyata, scheduler
  claim transaksional.
- Picker tanpa klaim tool palsu, setup jujur, /permissions cabut
  izin selamanya, MCP recheck hash, delegate irisan subset,
  restore tolak file luar manifest dan pause cron.

## [1.2.1] - 2026-12-19

### Diperbaiki

- Kotak error tidak lagi berikon dobel dan bingkainya rata di layar
  sempit.
- Sisa ketikan saat menunggu tidak menimpa pemberitahuan: echo stdin
  mati selama turn chat dan fetch/tes model, antrean input dibuang,
  baris dibersihkan sebelum hasil dicetak. `/model` di chat memakai
  pemilih pencarian yang sama dengan setup.
- Streaming menyusun token jadi kalimat utuh: kata lengkap tampil
  progresif dengan wrap, tidak memecah per chunk.
- Nama model ditampilkan tanpa prefix profil (`lokal/…`) di daftar
  model, status, dan pemberitahuan; id asli tetap dipakai ke provider.

## [1.2.0] - 2026-12-18

### Diperbaiki

- TUI sesuai preview: banner NEKO/AGENT, status satu baris prioritas,
  transkrip gutter titik, tool satu baris dengan durasi, approval
  sekali/selamanya/tolak, error satu kotak, notifikasi ikon + satu
  kalimat + satu baris tindakan.
- `neko setup` hanya 2 langkah: provider (base URL, API key tampil,
  fetch model, pilih dengan pencarian ketik) dan Telegram (token, user
  ID, Enter skip). Sisanya default otomatis. Ringkasan maksimal 3 baris.
- Spinner berhenti di semua jalur, log mentah tidak mencetak ke
  chat/setup, editor prompt tanpa blank line membengkak, kursor tengah,
  paste multi-baris, riwayat persisten.
- Argumen tool teredaksi di CLI/Telegram, izin selamanya per perintah
  persis, penolakan terminal, error provider tampil satu kali.
- Doctor rapi satu kali dengan kesimpulan, notifikasi daemon satu jalur
  dedup, gateway start terverifikasi, JSON hanya dengan `--json`,
  `/settings` benar-benar mengubah, jam lokal, layar sempit adaptif.

## [1.1.0] - 2026-12-18

### Diubah

- UI CLI modern: banner gradasi, versi kecil rata kanan, pill status,
  kotak membulat, markdown + syntax highlight, spinner + timer, kartu
  tool dengan durasi, diff berwarna, riwayat panah atas-bawah,
  autocomplete slash, tema warna di config (`agent.theme`).
- `neko setup` tanpa menu mode awal: langsung satu-satu identitas sampai
  gateway, Enter = skip/default. Provider fetch daftar model lalu pilih
  model utama; `/model` di chat fetch dan pilih, `/model nama` langsung
  ganti, model baru dites tool-calling.
- API key ditampilkan apa adanya saat diisi. Workspace dibuat otomatis.
- Tanpa menu mode permission: agent langsung read-write, aksi berisiko
  minta izin di chat (sekali / selamanya / tolak), pilihan selamanya
  tersimpan di `permissions.allow`.

## [1.0.0] - 2026-12-18

Rilis lengkap pertama: semua fitur dibangun terintegrasi dalam satu versi
(bukan satu per satu) agar kontrak antarfitur tidak rusak di kemudian hari.

### Ditambahkan

- Inti agent satu binary Rust untuk Termux/ARM64: CLI + gateway Telegram
  private chat, state SQLite WAL `synchronous=FULL` yang bisa resume,
  intent log (aksi `running` saat restart menjadi `needs_reconciliation`,
  tidak diulang otomatis), compaction sebagai batas keamanan.
- Custom provider saja dengan 4 protokol (OpenAI Chat Completions, OpenAI
  Responses, Anthropic Messages, Gemini GenerateContent), peran model,
  kemampuan `auto`/`true`/`false`, contract probe per provider, fallback
  hanya pada batas aman, state opaque provider dipertahankan.
- Wizard `neko setup`: setiap langkah ada "Lewati dulu", di awal ada
  "Lewati semua", "Mulai cepat", dan "Mulai dengan Telegram"; progres
  tersimpan dan bisa dilanjutkan; config + secrets disimpan 0600; mode
  non-interaktif `--skip-all` dan flag provider/Telegram untuk otomasi.
- `neko doctor`: cek pasif (config, izin, integrity/FTS5/WAL, storage,
  sidecar, bagian dilewati, Android/Termux, phantom/baterai, secret 0600),
  aktif ringan (list_models + probe murah, Telegram getMe, web fetch), dan
  mendalam (contract probe, browser doctor, backup/restore dry-run,
  simulasi kill/resume intent). Setiap cek berstatus
  siap/belum_diatur/tidak_didukung/rusak dengan dampak + perbaikan.
- Backup tar.gz konsisten (VACUUM INTO + manifest hash + integrity_check),
  enkripsi passphrase terautentikasi (NEKOENC1), restore dengan snapshot
  pra-restore dan penetralan approval/antrean/intent lama; secret arsip
  tidak menimpa diam-diam. Profil browser tidak pernah ikut backup.
- Update terverifikasi tanda tangan ed25519 terhadap signer terpin,
  anti-downgrade, checksum, backup pra-migrasi, pasang atomik, health check
  `neko version`, rollback binary lama.
- Tools shell/file/git/web/MCP/LSP/Termux:API, permission per tool,
  browsing bertingkat fetch -> Obscura (utama) -> Chromium CDP (kedua) ->
  Firefox/eksternal, snapshot accessibility, profil ephemeral/persistent,
  serah terima manusia untuk CAPTCHA/2FA/pembayaran.
- Memori Markdown + FTS5, learning dengan eval gate dan promosi otomatis
  setelah lulus, skill/MCP hash pinning, recipe YAML + impor TOML,
  subagent/multi-agent, cron + heartbeat sadar baterai/quiet hours,
  mode gateway Andal/Hemat/Campuran, dashboard lokal opsional.
- Logging terstruktur JSONL untuk setiap error dari tingkat sistem sampai
  chat, dengan trace/task/session, dapat difilter lewat CLI/Telegram/
  dashboard, secret diredaksi sebelum ditulis (termasuk mode debug).
- Deteksi Android/Termux, baterai, wake-lock, petunjuk phantom process,
  notifikasi dan buka URL lewat Termux:API.
- `install.sh` satu baris Termux, pipeline build Obscura Android
  (render tanpa stealth, V8 dari sumber) + spike contract test fixture
  lokal, CI build/test x86_64 dan cross aarch64-linux-android API 24
  NDK r28 dengan cek alignment 16KB, artifact + checksum + SBOM.
- Verifikasi 2026-12-18: `cargo fmt --check` bersih, `cargo clippy --all-targets -- -D warnings` bersih (109 temuan awal diperbaiki, fitur yang sebelumnya mati dihubungkan: provider media/embedding, memori semantik, learning tool/candidate-code, skill trigger/rollback/curator, boot watchdog, dashboard task detail), test release hijau, cross-build `aarch64-linux-android` API 24 NDK r28 berhasil dengan alignment LOAD 0x4000, smoke setup --skip-all/doctor/status/run tanpa provider (error terstruktur tercatat)/logs --errors/backup/restore lulus. Installer kini mewajibkan checksum; workflow CI menjalankan fmt+clippy dan menerbitkan GitHub Release dari tag `v*`. Obscura Android belum terbukti di perangkat: build V8 dari sumber + spike di HP tetap gerbang bukti, doctor melaporkannya jujur dan browsing jatuh ke Chromium/fetch.
