# Checklist v1.4.0 — per temuan (anti klaim palsu)

Metode: (1) daftar ini ditulis sebelum edit kode; (2) test reproduksi
ditambah dulu dan dijalankan di kode lama (hasil dicatat di kolom Repro);
(3) patch; (4) test hijau; (5) uji nyata binary provider mock PTY
80/24/20 kolom; (6) fmt/clippy/test; (7) bump 1.4.0, commit, push,
release ARM64 + checksum, Actions hijau, trio publik terverifikasi.
Status akhir hanya: beres terbukti / sebagian / belum, dengan bukti test.

## Revisi Jack
- [x] R1 /over chat+Telegram: tanpa minta izin selama aktif, /over off
  mematikan, penanda statusline, sesi saja tidak permanen.
- [x] R2 Header D statusline, TUI full-screen alternate screen, garis
  atas penanda masuk NEKO AGENT, area chat scroll, prompt di atas
  statusline dipisah garis, berwarna, NO_COLOR dihormati, keluar
  riwayat shell kembali. Acuan design/header-D-statusline.png.
- [x] R3 /session daftar sesi, /session <id> pindah awalan unik, /new tetap.
- [x] R4 Learning aktif bila user ngechat "pelajari itu"/"pahami itu"/
  "ingat cara ini"/"jadikan skill" sejenisnya + /learn tugas terakhir.
  Antre refleksi saat itu juga, promosi hanya eval lulus, user diberi tahu.

## Paket 1
- [x] P1.1 candidate_code: matikan eksekusi otomatis (patch/cargo/binary),
  exclude secret/DB dari salinan.
- [x] P1.2 memory forget kosong ditolak; hapus massal konfirmasi.
- [x] P1.3 restore hapus always-approval, WAL, staging rollback.
- [x] P1.4 bash expansion/sweep/git-diff wajib prompt kecuali /over.
- [x] P1.5 browser handoff hanya manusia resume; snapshot tanpa password.
- [x] P1.6 sesi browser per owner.
- [x] P1.7 interrupt per task memutus provider/bash; /stop tidak global.
- [x] P1.8 samakan cron_add skema dispatch.

## Paket 2
- [x] P2.1 Ctrl-C memutus streaming per chunk.
- [x] P2.2 input setup satu jalur paste tidak menggantung.
- [x] P2.3 setup//model pisahkan tersimpan dari terbukti jalan.
- [x] P2.4 wrap kata utuh, clip sadar ANSI.
- [x] P2.5 saring escape teks eksternal termasuk nama model.
- [x] P2.6 redaksi passphrase dan goal.
- [x] P2.7 kunci memory core dan scope search.
- [x] P2.8 prompt_patch dimuat atau dihapus.
- [x] P2.9 goal tidak dobel.
- [x] P2.10 compaction watermark.

## Paket 3
- [x] P3.1 skill baru masuk review.
- [x] P3.2 backup membawa SOUL/USER/MEMORY.
- [x] P3.3 allowlist bash batasi argumen.
- [x] P3.4 Obscura kirim token, pin host.
- [x] P3.5 MCP unfreeze revocation.
- [x] P3.6 scheduler lease renewal.
- [x] P3.7 gateway flock singleton.
- [x] P3.8 doctor/status/logs jujur.
- [x] P3.9 dashboard settings metrics nyata.

## Repro di kode lama (diisi saat test merah dijalankan)
- `cargo test v14_tests` di kode v1.3.0: GAGAL compile 60 error
  (API/fitur belum ada: OverState, statusline/alt-screen,
  resolve_session_prefix, learn_trigger/queue_reflection_forced,
  forget_guarded, needs_prompt, sanitize_snapshot/owner_allowed,
  register_interrupt/interrupt_task, clip_ansi/sanitize_external,
  search_scoped, learned_prompt, should_compact, approve_review,
  pin_cdp_ws_url, mcp unfreeze/revocation, renew_claim,
  try_gateway_lock, dashboard_status_line, read_line_from,
  model_save_report; metrics/tasks_value private).
- Probe binary lama: skill folder baru langsung "baru v1 aktif"
  (P3.1 terbukti); backup hanya 2 file, SOUL.md tidak ikut (P3.2).
- Perilaku lain dibaca dari kode lama: candidate_code menjalankan
  patch+cargo test+binary dan copy_dir tanpa exclude (P1.1);
  forget("") pola LIKE %% (P1.2); restore tanpa hapus
  approval_always/WAL dan tulis langsung (P1.3); prompt bash hanya
  destructive/outward (P1.4); resume tool oleh model + snapshot
  el.value password (P1.5); sesi browser global tunggal (P1.6);
  INTERRUPT global (P1.7); cron_add dispatch baca goal bukan
  prompt (P1.8); dst. sesuai audit per modul.

## Hasil akhir per temuan (diisi setelah patch + test)
Bukti bersama: `cargo test` 135 unit + 3 cli_contract hijau,
`cargo fmt --check` bersih, `cargo clippy --all-targets -- -D warnings`
bersih, uji nyata binary provider mock PTY 80/24/20 kolom 27/27 PASS
(alt-screen enter/exit, garis NEKO AGENT, statusline tidak meluber di
24/20, /over tanpa approval lalu /over off approval muncul, /session,
/learn, frasa pelajari itu, Ctrl-C memutus streaming, NO_COLOR tanpa
escape warna, setup paste tidak menggantung).
- R1 beres terbukti: v14 r1 + PTY chat; Telegram per chat di memori
  (kode + test stop tidak global; tidak diuji ke Telegram nyata).
- R2 beres terbukti: v14 r2 + PTY 80/24/20 + NO_COLOR.
- R3 beres terbukti: v14 r3 + PTY /session.
- R4 beres terbukti: v14 r4 + PTY /learn dan frasa; promosi eval dan
  review manusia di test learning lama yang disesuaikan.
- P1.1 beres terbukti: v14 p11 (tidak eksekusi, exclude secret/DB).
- P1.2 beres terbukti: v14 p12 + CLI forget --yes.
- P1.3 beres terbukti: v14 p13 (staging, always-approval dan WAL
  hilang, SOUL kembali).
- P1.4 beres terbukti: v14 p14 + PTY approval.
- P1.5 beres terbukti: v14 p15 (resume model ditolak, password kosong).
- P1.6 beres terbukti: v14 p15/p16 owner mismatch.
- P1.7 beres terbukti: v14 p17 + PTY Ctrl-C; bash cek interrupt di
  run_capped. Non-streaming provider tidak bisa diputus di tengah
  request ureq, hanya streaming per chunk yang terbukti.
- P1.8 beres terbukti: v14 p18.
- P2.1 beres terbukti: PTY Ctrl-C streaming berhenti sekitar 1 detik.
- P2.2 beres terbukti: v14 p22 + PTY setup paste selesai.
- P2.3 beres terbukti: v14 p23 + pesan setup//model.
- P2.4 beres terbukti: v14 p24. P2.5: v14 p25. P2.6: v14 p26.
- P2.7 beres terbukti: v14 p27. P2.8: v14 p28. P2.9/P2.10: v14 p29.
- P3.1 beres terbukti: v14 p31 + approve draft learning.
- P3.2 beres terbukti: v14 p13/p32.
- P3.3 beres terbukti: v14 p33. P3.4: v14 p34 unit token/pin host;
  Obscura Android nyata belum tersedia untuk diuji end-to-end.
- P3.5 beres terbukti: v14 p35 + CLI unfreeze.
- P3.6 beres terbukti: v14 p36 renew_claim + renewer thread/power.
- P3.7 beres terbukti: v14 p37 flock.
- P3.8 beres terbukti: v14 p38/p39 status line + wording doctor.
- P3.9 beres terbukti: v14 p38/p39 metrics completed, goal teredaksi,
  settings marker bisa mematikan.
Release/Actions/trio publik: main cc50c9f dan tag v1.4.0 terpush;
Actions main 50387872785 dan tag 50387875994 completed success
(build+test x86_64, cross aarch64 API24, GitHub Release; Obscura
skipped). Trio publik terverifikasi: install.sh raw main terbaca,
release binary ARM64 aarch64 6.127.456 byte, sha256sum -c OK
(816aa735...c8477).
