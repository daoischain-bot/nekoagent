# Checklist v1.4.1 — perbaikan review independen v1.4.0

Metode: test reproduksi dulu di kode v1.4.0 (hasil dicatat), patch,
review/debug/optimasi berulang, fmt/clippy/test, PTY smoke, bump 1.4.1,
push, Actions hijau, trio publik terverifikasi. Status akhir per temuan:
beres terbukti / sebagian / belum, dengan bukti. Telegram nyata dan
Obscura Android belum diuji end-to-end (dinyatakan jujur, bukan diklaim).

## Temuan
- [x] F1 P3.1 gugur: skill baru aktif sendiri pada discover kedua.
  Review tidak boleh aktif tanpa `skills approve` eksplisit.
- [x] F2 /over Telegram per user bukan per chat; /session Telegram
  hanya sesi chat itu.
- [x] F3 TUI SIGWINCH resize (editor, picker, alt-screen/statusline).
- [x] F4 Hasil learning diberi tahu di chat, bukan hanya notify.
- [x] F5 candidate_code exclude id_rsa/.ssh/token.json/auth.json dan
  artifacts; repo_path kosong tidak rekursi menyalin diri.
- [x] F6 Restore: netralisasi gagal = restore gagal + rollback;
  restore mengambil gateway flock.
- [x] F7 Bash jq/diff/sort file luar dan awk ENVIRON wajib prompt
  kecuali /over.
- [x] F8 Browser status owner-gated; human_resume pemilik asli
  sesudah /new tetap bisa.
- [x] F9 Interrupt subagent thread lain terputus; pesan /stop
  Telegram jujur.
- [x] F10 Setup provider probe gagal bukan Done.
- [x] F11 Redaksi passphrase ber-spasi dan secret polos goal
  dashboard/log.
- [x] F12 Memory search scope precedence; core file hash berubah
  tidak dimuat.
- [x] F13 Goal dedup hanya turn sama; goal sama di kemudian hari
  tetap masuk.
- [x] F14 MCP discover frozen tidak approved=1; unfreeze tidak pin
  tanpa review; tool hilang row dibersihkan.
- [x] F15 Scheduler queue renewer; cron runs>1 renewal; finish_cron
  cek pemilik claim.
- [x] F16 Doctor/status dashboard bind nyata dan gateway flock probe.
- [x] F17 Dashboard tasks error diredaksi.
- [x] F18 Forget rantai supersedes massal konfirmasi; escape LIKE _.

## Repro di kode v1.4.0
Probe perilaku lama (9 test sementara, API lama): 7 gagal terbukti —
F1 discover kedua status active (bukan review); F5 id_rsa tidak
ter-exclude; F7 `jq . /etc/passwd.json` tanpa prompt; F11
"passphrase: [REDACTED] sandi sangat panjang" bocor; F12 memori
private user bocor ke owner telegram:999; F17 error dashboard
memuat api_key mentah; F18 forget satu seed menghapus rantai 3
tanpa konfirmasi (matches=1, deleted=3). F2/F3/F4/F6/F8/F9/F10/
F13/F14/F15/F16 dibaca dari kode lama: /over key chat_id dan
/session list_sessions global; tidak ada SIGWINCH; hasil
process_queued_reflections dibuang pemanggil; neutralize run()
hanya warn dan restore tanpa flock; status tidak di daftar
owner-gated dan owner per sesi; delegate external_interrupt None;
setup Done bila key ada walau probe gagal; dedup goal per teks
ekor; discover frozen approved dari allowed_tools, unfreeze
mengosongkan hash pin, row tool hilang tidak dibersihkan; queue
tanpa renewer, renewer cron per run claimed awal, finish_cron
tanpa cek pemilik; doctor tanpa cek bind/flock dan status dari
pid file.

## Hasil akhir per temuan
Bukti bersama: test v141 18/18, total `cargo test` 153 unit + 3
cli_contract hijau, `cargo fmt --check` bersih,
`cargo clippy --all-targets -- -D warnings` bersih, PTY smoke
provider mock 10/10 (alt-screen, statusline, SIGWINCH resize
80x24->40x30 redraw frame scroll region baru, chat sesudah
resize, /over, /session, /learn, hasil learning tampil di chat,
keluar alt-screen).
- F1 beres terbukti: v141 f1 (discover berulang tetap review,
  approve eksplisit baru active, hash kembali ke pin tetap review).
- F2 beres terbukti: v141 f2 (UserOver per user; resolve/list
  sesi hanya himpunan chat itu, sesi chat lain dan CLI ditolak).
  Telegram nyata belum diuji.
- F3 beres terbukti: v141 f3 + PTY SIGWINCH.
- F4 beres terbukti: v141 f4 + PTY hasil learning di chat;
  Telegram /learn membalas hasil yang sama (kode, belum Telegram
  nyata).
- F5 beres terbukti: v141 f5 (exclude + repo_path kosong tidak
  rekursi artifacts/diri, secret tidak ikut).
- F6 beres terbukti: v141 f6 (neutralize_db error; restore saat
  flock dipegang ditolak dan keadaan utuh; sesudah bebas jalan).
- F7 beres terbukti: v141 f7 (jq/diff/sort luar, sort -o, awk
  ENVIRON prompt; file workspace biasa tanpa prompt). /over
  melewati gerbang approval yang sama seperti sebelumnya.
- F8 beres terbukti: v141 f8 (status owner-gated; owner_id stabil
  per chat/CLI sesudah /new). Obscura Android nyata belum diuji.
- F9 beres terbukti: v141 f9 (flag parent memutus thread subagent;
  stop_reply jujur berjalan vs antrean saja).
- F10 beres terbukti: v141 f10 (provider_step_done hanya probe).
- F11 beres terbukti: v141 f11 (passphrase ber-spasi akhir baris,
  redact_goal secret polos, dashboard goal teredaksi).
- F12 beres terbukti: v141 f12 (scope_allowed precedence; core
  berubah tidak dimuat berulang sampai approve-core).
- F13 beres terbukti: v141 f13 (goal lama + turn ini = 2; turn
  sama = 1).
- F14 beres terbukti: v141 f14 (frozen approved=0; unfreeze
  wajib hash ditinjau persis dan hash itu ter-pin; prune row
  hilang, juga pada discover berubah).
- F15 beres terbukti: v141 f15 (renewer stop_and_current,
  finish pemilik saja, renew queue); queue renewer dan satu
  renewer cron runs>1 di kode tick.
- F16 beres terbukti: v141 f16 (flock probe, bind connect probe,
  status line bind, doctor dashboard_bind + gateway_flock).
- F17 beres terbukti: v141 f17 (tasks error teredaksi).
- F18 beres terbukti: v141 f18 (rantai 3 butuh konfirmasi
  matches=3; LIKE a_b literal).
Release/Actions/trio publik: commit main 767817c, tag v1.4.1.
Actions main run 50391320266 success, tag run 50391324479
success. Trio publik terverifikasi: install.sh raw/main terbaca,
release latest v1.4.1 binary ARM64 6.166.784 byte, sha256
fdb477451a968e992ae3dec3483be2fbcd718fc5d10158d21a679199f7004e3b
cocok dengan file .sha256 release (sha256sum -c OK), ELF
aarch64 interpreter /system/bin/linker64.
Sisa jujur: Telegram nyata dan Obscura Android belum diuji
end-to-end.
