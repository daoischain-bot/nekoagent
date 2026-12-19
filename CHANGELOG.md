# Changelog

Semua perubahan penting NekoAgent dicatat di sini. Format mengikuti
Keep a Changelog; versi mengikuti SemVer.

## [1.4.4] - 2026-12-19

### Diperbaiki

- Prompt tidak lagi loncat ke blank hitam di bawah statusline sesudah
  tugas selesai. Lebar emoji seperti ✅ dan ❌ sekarang dihitung dua
  sel, baris tabel di-wrap di dalam layar, autowrap mati selama TUI,
  frame tidak menulis kolom terakhir, sisa frame lama dibersihkan saat
  ukuran terminal berubah, dan editor selalu menggambar ulang ketikan.
- Mode gateway (Campuran dan kawan-kawannya) tidak lagi ditampilkan
  di statusline.

## [1.4.3] - 2026-12-19

### Diperbaiki

- TUI menggambar frame utuh dari transkrip di memori. Header dan
  statusline tidak lagi tercetak berulang menumpuk di transkrip tiap
  turn, garis NEKO AGENT tidak muncul di tengah jawaban, prompt dan
  statusline tetap di bawah termasuk sesudah resize dan keyboard
  berubah ukuran.

### Ditambah

- Ketik `/` di chat menampilkan list perintah di atas prompt.
  Panah atas/bawah memilih, Tab atau Enter melengkapi pilihan.

## [1.4.2] - 2026-12-19

### Diperbaiki

- Editor TUI tidak lagi menghapus statusline: redraw prompt satu baris
  tetap menggambar ulang statusline, Enter tidak menggeser kursor ke
  area status, ketikan lama tidak nempel setelah chat terkirim, dan
  kursor kembali ke kotak chat sesudah tugas selesai.
- Kotak approval memecah path panjang di dalam bingkai, tidak meluber.
- Satu kartu per tool: baris berjalan tampil di spinner, kartu final
  tercetak sekali.
- Kotak error memakai baris pesan pertama yang tidak kosong.

## [1.4.1] - 2026-12-19

### Diperbaiki

- Skill status review tidak lagi aktif sendiri pada discover kedua
  atau saat hash kembali ke pin; hanya `neko skills approve`
  eksplisit yang mengaktifkan.
- `/over` Telegram per user (bukan per chat) dan `/session`
  Telegram hanya menampilkan/memindah sesi chat itu.
- TUI menangani SIGWINCH: editor, picker, dan frame alternate
  screen/statusline digambar ulang pada geometri baru.
- Hasil learning diberitahukan di chat (CLI dan Telegram), bukan
  hanya lewat notifikasi daemon.
- candidate_code mengecualikan id_rsa/.ssh/token.json/auth.json
  dan artifacts; repo_path kosong tidak menyalin dirinya rekursif.
- Restore gagal dan rollback bila netralisasi DB arsip gagal, dan
  restore mengambil gateway flock (gateway harus berhenti dulu).
- Bash jq/diff/sort file di luar workspace, sort -o, dan awk
  ENVIRON wajib prompt kecuali /over.
- Browser status owner-gated; owner stabil per manusia/chat
  sehingga pemilik asli sesudah /new tetap bisa human resume.
- Interrupt diwarisi subagent termasuk thread lain; pesan /stop
  Telegram jujur soal batas interupsi.
- Setup provider hanya Done bila probe terbukti jalan; probe gagal
  bukan Done walau key tersimpan dan fetch model berhasil.
- Redaksi passphrase ber-spasi sampai akhir baris dan secret polos
  pada goal dashboard/log.
- Memory search scope precedence eksplisit; file core yang hashnya
  berubah tidak dimuat sampai `neko memory approve-core`.
- Goal dedup hanya node turn yang sama; goal sama di kemudian hari
  tetap masuk riwayat.
- MCP discover saat frozen tidak memberi approved=1, unfreeze
  wajib menyebut hash definisi yang sudah ditinjau
  (`neko mcp unfreeze <server> <hash>`), row tool yang hilang
  dibersihkan.
- Scheduler queue memakai lease renewer, cron run-late runs>1 satu
  renewer untuk semua run, finish cron/queue memeriksa pemilik
  claim.
- Doctor/status memeriksa bind dashboard nyata dan gateway flock;
  error tugas di dashboard diredaksi.
- Forget menghitung rantai supersedes untuk konfirmasi massal dan
  meng-escape LIKE `_`/`%`.

## [1.4.0] - 2026-12-19

### Ditambah

- `/over` di chat dan Telegram: tanpa minta izin selama aktif,
  `/over off` mematikan, penanda di statusline dan `/status`.
  Keadaan sesi saja di memori, tidak permanen.
- TUI full-screen alternate screen Header D: garis atas NEKO AGENT,
  area chat scroll, prompt di atas statusline dipisah garis,
  berwarna, NO_COLOR dihormati, keluar riwayat shell kembali.
- `/session` daftar sesi dan `/session <awalan-id>` pindah sesi.
- Learning aktif dari chat: "pelajari itu", "pahami itu", "ingat
  cara ini", "jadikan skill" dan sejenisnya, plus `/learn`.
  Refleksi diantre saat itu juga, promosi hanya bila eval lulus
  dan skill baru tetap masuk review manusia.

### Diperbaiki

- candidate_code tidak lagi mengeksekusi patch, cargo, atau binary
  otomatis; salinan mengecualikan secret dan database, hasilnya
  proposal menunggu persetujuan manusia.
- Memory forget kosong ditolak dan hapus massal butuh konfirmasi;
  memory core terkunci dari tulisan model dan search berscope owner.
- Restore lewat staging dengan rollback, menghapus always-approval
  dan WAL/SHM lama. Backup membawa SOUL.md, USER.md, MEMORY.md.
- Bash expansion, sweep, glob, dan git diff wajib prompt kecuali
  /over; allowlist bash membatasi argumen.
- Browser handoff hanya dilanjutkan manusia (`/browser resume`),
  snapshot tidak memuat password, sesi browser per owner, Obscura
  mengirim token dan mem-pin host CDP.
- Interrupt per task memutus streaming provider per chunk dan bash;
  /stop Telegram tidak lagi global. Cron add skema dan dispatch sama.
- Setup satu jalur input sehingga paste tidak menggantung; model
  tersimpan dipisahkan dari terbukti jalan di setup dan /model.
- Wrap kata utuh, clip sadar ANSI, escape teks eksternal dan nama
  model disaring, redaksi passphrase dan goal, prompt patch hasil
  learning dimuat, goal tidak dobel, compaction ber-watermark.
- Skill baru masuk review, MCP revocation dan unfreeze manual,
  scheduler lease renewal, gateway flock singleton, doctor/status/
  logs jujur, dashboard settings bisa mematikan heartbeat/learning
  dan metrics menghitung tugas completed.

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
