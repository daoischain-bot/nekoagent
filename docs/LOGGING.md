# Logging NekoAgent

Aturan keras: **setiap error dicatat**, dari tingkat sistem sampai error
chat. Tidak ada error yang ditelan diam-diam. Satu record yang sama ditulis
sebagai JSONL (mesin) dan dirender berwarna untuk Termux (manusia).

## Lokasi & rotasi

- `~/.nekoagent/logs/neko.jsonl`, rotasi ke `neko.jsonl.1`, `.2`, …
- Diatur di config `[logging]`: `debug`, `max_file_bytes` (default
  5.000.000), `keep_files` (default 5), `retention_days` (default 30).
- Level `warn` ke atas juga tampil di stderr berwarna.

## Format record

```json
{
  "ts_ms": 1766000000000,
  "time": "2026-12-18T02:00:00Z",
  "level": "error",
  "component": "doctor",
  "code": "DOCTOR_PROVIDER",
  "message": "cek provider belum_diatur: API key provider belum ada",
  "causes": ["sebab teknis asli"],
  "trace_id": "trace_...",
  "task_id": "task_...",
  "session_id": "ses_...",
  "fields": {"kunci": "nilai"},
  "http_status": 429,
  "exit_code": 1,
  "signal": 9,
  "retry": 2,
  "outcome": "hasil akhir aksi",
  "hint": "perbaikan yang bisa dilakukan pengguna"
}
```

- `level`: `trace|debug|info|warn|error|fatal`. Record `debug`/`trace`
  hanya ditulis ke file bila `[logging] debug = true`.
- `component`: asal record, mis. `system`, `config`, `setup`, `doctor`,
  `backup`, `android`, `sqlite`, `provider`, `telegram`, `browser`, `tool`.
- `code`: kode stabil huruf besar (mis. `PROVIDER_HTTP_429`,
  `BACKUP_HASH_MISMATCH`, `UPDATE_DOWNGRADE_BLOCKED`, `PANIC`) — aman
  dipakai untuk filter/alert, tidak berubah antar versi tanpa catatan.
- `trace_id` menghubungkan semua record satu alur kerja; `task_id` dan
  `session_id` menghubungkan ke tugas/sesi. Ringkasan error untuk chat
  selalu menyertakan kode + trace id agar bisa ditelusuri di log.

## Redaksi secret

Secret diredaksi **sebelum** record ditulis, dan mode debug tidak pernah
membukanya:

- Semua nilai dari `secrets.toml` terdaftar sebagai secret dan diganti
  `[REDACTED]` di mana pun muncul (pesan, sebab, field, hint).
- Pola tambahan: `sk-...`, `Bearer ...`, token bot Telegram
  (`123456789:AAE...`), `api_key=`, `token=`, `password=`, `secret=`,
  `authorization:`, dan token acak panjang campuran huruf+angka.

## Membaca log

```sh
neko logs --errors                 # hanya error/fatal
neko logs --component doctor       # satu komponen
neko logs --task task_xxx          # satu tugas
neko logs --session ses_xxx --limit 50
```

Filter yang sama tersedia lewat Telegram dan dashboard. File JSONL juga
bisa dibaca langsung dengan `tail -f ~/.nekoagent/logs/neko.jsonl`.

## Panic & proses dibunuh

Panic dicatat sebagai record `fatal` berkode `PANIC` (dengan lokasi file)
sebelum proses keluar. Bila Android membunuh proses, state persisten aman
di SQLite; aksi yang sedang `running` menjadi `needs_reconciliation` saat
startup dan dicatat sebagai `RESUME_UNKNOWN_ACTIONS` — tidak diulang
otomatis. `neko doctor --deep` mensimulasikan jalur kill/resume ini.
