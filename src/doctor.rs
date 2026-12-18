//! `neko doctor`: diagnosis pasif (tanpa jaringan), aktif ringan
//! (list_models + probe murah, telegram getMe, web fetch), dan mendalam
//! (contract probe, browser doctor, backup/restore dry-run, simulasi
//! kill/resume intent). Setiap cek: name, status
//! (siap|belum_diatur|tidak_didukung|rusak), dampak, perbaikan.
//! Hasil rusak dilog error komponen "doctor"; belum-diatur/tidak-didukung
//! (terutama opsional) cukup info di file log, bukan WARN ke terminal.
use serde_json::{json, Value};
use std::io::Read;
use std::path::Path;

use crate::config::{Config, Paths, Secrets};
use crate::log::LogRecord;
use crate::store::Db;
use crate::{android, util};

/// Cek opsional: belum diatur = fitur nonaktif, bukan kerusakan dan bukan
/// WARN. Sisanya (config/provider/secrets/db/storage) penting untuk jalan.
const OPTIONAL_CHECKS: &[&str] = &[
    "telegram",
    "telegram_getme",
    "browser",
    "browser_deep",
    "browser_obscura",
    "browser_chromium",
    "update",
    "battery",
    "wake_lock",
    "android_termux",
    "phantom_process",
    "setup_skipped",
    "dashboard_bind",
    "gateway_flock",
    "logging",
    "workspace",
    "db_fts5",
];

/// Label manusiawi per cek untuk tampilan CLI (nama teknis tetap di JSON).
pub fn check_label(name: &str) -> &str {
    match name {
        "config" => "Konfigurasi",
        "secrets_permission" => "Izin file rahasia",
        "provider" => "Provider AI",
        "provider_list_models" => "Daftar model provider",
        "provider_probe" => "Tes chat provider",
        "provider_contract" => "Kontrak respons provider",
        "telegram" => "Telegram",
        "telegram_getme" => "Token bot Telegram",
        "db_integrity" => "Database",
        "db_fts5" => "Pencarian teks (FTS5)",
        "db_wal" => "Mode WAL database",
        "db_schema" => "Versi skema database",
        "unknown_intents" => "Aksi hasil tidak diketahui",
        "storage" => "Folder data",
        "storage_free" => "Ruang storage",
        "workspace" => "Workspace",
        "permission_mode" => "Mode izin",
        "browser" => "Browser",
        "browser_deep" | "browser_obscura" | "browser_chromium" => "Binary browser",
        "setup_skipped" => "Bagian setup dilewati",
        "dashboard_bind" => "Bind dashboard",
        "gateway_flock" => "Gateway (flock)",
        "update" => "Update terverifikasi",
        "android_termux" => "Android/Termux",
        "battery" => "Baterai",
        "phantom_process" => "Risiko phantom process",
        "wake_lock" => "Wake-lock",
        "logging" => "Folder log",
        "web_fetch" => "Fetch web",
        "backup_restore_dry_run" => "Backup + restore uji",
        "kill_resume_simulation" => "Simulasi kill/resume",
        other => other,
    }
}

struct Checks {
    list: Vec<Value>,
}
impl Checks {
    fn new() -> Self {
        Checks { list: vec![] }
    }
    fn add(&mut self, name: &str, status: &str, dampak: &str, perbaikan: &str, detail: Value) {
        let optional = OPTIONAL_CHECKS.contains(&name);
        // Detail lengkap masuk log (diredaksi log::emit), bukan banjir WARN
        // ke terminal: hanya "rusak" yang error; belum-diatur/tidak-didukung
        // cukup info di file log.
        let detail_text = crate::util::truncate(&detail.to_string(), 500);
        if status == "rusak" {
            LogRecord::new(
                "error",
                "doctor",
                &format!("DOCTOR_{}", name.to_uppercase()),
                format!("cek {} rusak: {}", name, dampak),
            )
            .hint(perbaikan)
            .field("detail", detail_text)
            .emit();
        } else if status != "siap" {
            LogRecord::new(
                "info",
                "doctor",
                &format!("DOCTOR_{}", name.to_uppercase()),
                format!(
                    "cek {} {}{}: {}",
                    name,
                    status,
                    if optional { " (opsional)" } else { "" },
                    dampak
                ),
            )
            .hint(perbaikan)
            .field("detail", detail_text)
            .emit();
        }
        let entry = json!({
            "name": name, "label": check_label(name), "status": status,
            "opsional": optional, "dampak": dampak,
            "perbaikan": perbaikan, "detail": detail,
        });
        // Satu baris per cek: hasil terakhir menggantikan yang lama.
        if let Some(slot) = self.list.iter_mut().find(|x| x["name"] == name) {
            *slot = entry;
        } else {
            self.list.push(entry);
        }
    }
    fn ok(&mut self, name: &str, dampak: &str, detail: Value) {
        self.add(name, "siap", dampak, "-", detail);
    }
}

#[cfg(unix)]
fn mode_of(p: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p)
        .ok()
        .map(|m| m.permissions().mode() & 0o777)
}
#[cfg(not(unix))]
fn mode_of(_p: &Path) -> Option<u32> {
    None
}

fn binary_status(name: &str, configured: &str) -> (bool, Option<String>) {
    if !configured.is_empty() {
        let p = Path::new(configured);
        return (p.exists(), Some(configured.to_string()));
    }
    match android::which(name) {
        Some(p) => (true, Some(p.to_string_lossy().to_string())),
        None => (false, None),
    }
}

fn passive(cfg: &Config, secrets: &Secrets, db: &Db, paths: &Paths, c: &mut Checks) {
    // config
    if paths.config().exists() {
        match std::fs::read_to_string(paths.config()) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(_) => c.ok(
                    "config",
                    "config.toml valid",
                    json!(paths.config().to_string_lossy()),
                ),
                Err(e) => c.add(
                    "config",
                    "rusak",
                    "config.toml tidak valid; default aman dipakai",
                    "perbaiki config.toml atau jalankan `neko setup`",
                    json!(e.to_string()),
                ),
            },
            Err(e) => c.add(
                "config",
                "rusak",
                "config.toml tidak dapat dibaca",
                "periksa izin folder ~/.nekoagent",
                json!(e.to_string()),
            ),
        }
    } else {
        c.add(
            "config",
            "belum_diatur",
            "belum ada config.toml; default aman dipakai",
            "jalankan `neko setup`",
            Value::Null,
        );
    }
    // izin file rahasia
    if paths.secrets().exists() {
        match mode_of(&paths.secrets()) {
            Some(0o600) => c.ok("secrets_permission", "secrets.toml 0600", json!("0600")),
            Some(m) => c.add(
                "secrets_permission",
                "rusak",
                "secrets.toml dapat dibaca pihak lain",
                "chmod 600 ~/.nekoagent/secrets.toml",
                json!(format!("{:o}", m)),
            ),
            None => c.add(
                "secrets_permission",
                "tidak_didukung",
                "mode file tidak dapat diperiksa di platform ini",
                "-",
                Value::Null,
            ),
        }
    } else {
        c.add(
            "secrets_permission",
            "belum_diatur",
            "secrets.toml belum ada",
            "jalankan `neko setup` atau buat file 0600",
            Value::Null,
        );
    }
    // provider
    match cfg.provider_for_role("brain") {
        Some(p) => {
            if secrets.get(&p.api_key_env).is_some() {
                c.ok(
                    "provider",
                    "provider brain terkonfigurasi dan API key ada (belum terbukti jalan; tes: neko doctor --active / neko provider test)",
                    json!({"name": p.name, "protocol": p.protocol, "model": p.model}),
                );
            } else {
                c.add(
                    "provider",
                    "belum_diatur",
                    "API key provider belum ada; chat tidak jalan",
                    "isi secrets.toml atau jalankan `neko setup` langkah provider",
                    json!({"name": p.name, "model": p.model, "api_key_env": p.api_key_env}),
                );
            }
        }
        None => c.add(
            "provider",
            "belum_diatur",
            "provider brain belum diatur; agent belum bisa berpikir",
            "jalankan `neko setup` langkah provider (base URL + model + API key)",
            Value::Null,
        ),
    }
    // telegram
    if !cfg.telegram.enabled {
        c.add(
            "telegram",
            "belum_diatur",
            "Telegram nonaktif; hanya CLI/dashboard",
            "jalankan `neko setup` langkah telegram bila ingin chat dari HP",
            Value::Null,
        );
    } else if secrets.get(&cfg.telegram.token_env).is_none() {
        c.add(
            "telegram",
            "belum_diatur",
            "token bot Telegram belum ada",
            "isi token dari @BotFather ke secrets.toml",
            Value::Null,
        );
    } else if cfg.telegram.allowlist.is_empty() {
        c.add(
            "telegram",
            "belum_diatur",
            "allowlist kosong; bot menolak semua orang",
            "isi allowlist user ID kamu di config [telegram]",
            Value::Null,
        );
    } else {
        c.ok("telegram", "Telegram terkonfigurasi dengan allowlist (polling belum tentu jalan; cek gateway status)",
            json!({"allowlist": cfg.telegram.allowlist.len(), "group_policy": cfg.telegram.group_policy}));
    }
    // db: integrity, FTS5, WAL, skema
    match crate::store::integrity_check(db) {
        Ok(ref s) if s == "ok" => c.ok("db_integrity", "SQLite integrity_check ok", json!(s)),
        Ok(s) => c.add(
            "db_integrity",
            "rusak",
            "database korup",
            "restore dari backup terakhir: `neko restore <arsip>`",
            json!(s),
        ),
        Err(e) => c.add(
            "db_integrity",
            "rusak",
            "integrity_check gagal",
            "periksa storage; restore dari backup bila perlu",
            json!(e),
        ),
    }
    if crate::store::fts5_available(db) {
        c.ok(
            "db_fts5",
            "FTS5 tersedia untuk pencarian memori",
            Value::Null,
        );
    } else {
        c.add(
            "db_fts5",
            "tidak_didukung",
            "FTS5 tidak tersedia; pencarian memori degradasi",
            "gunakan binary resmi (SQLite bundled dengan FTS5)",
            Value::Null,
        );
    }
    {
        let conn = db.lock().unwrap();
        let journal: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap_or_else(|_| "unknown".into());
        let sync: i64 = conn
            .query_row("PRAGMA synchronous", [], |r| r.get(0))
            .unwrap_or(-1);
        if journal.eq_ignore_ascii_case("wal") {
            c.ok(
                "db_wal",
                "WAL aktif",
                json!({"journal_mode": journal, "synchronous": sync}),
            );
        } else {
            c.add(
                "db_wal",
                "rusak",
                "WAL tidak aktif; risiko korup saat proses dibunuh Android",
                "pastikan DB di storage internal Termux, bukan shared storage",
                json!({"journal_mode": journal, "synchronous": sync}),
            );
        }
        let schema: String = conn
            .query_row("SELECT v FROM meta WHERE k='schema_version'", [], |r| {
                r.get(0)
            })
            .unwrap_or_else(|_| "?".into());
        c.ok("db_schema", "versi skema terbaca", json!(schema));
        let unknown: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM intents WHERE status='needs_reconciliation'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if unknown > 0 {
            c.add(
                "unknown_intents",
                "rusak",
                "ada aksi berstatus tidak diketahui setelah restart; tidak diulang otomatis",
                "periksa `neko status`, rekonsiliasi manual sebelum mengulang aksi",
                json!(unknown),
            );
        } else {
            c.ok(
                "unknown_intents",
                "tidak ada aksi tidak diketahui",
                json!(0),
            );
        }
    }
    // storage
    let probe = paths.home.join(".doctor-write-probe");
    match std::fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            c.ok(
                "storage",
                "folder data dapat ditulis",
                json!(paths.home.to_string_lossy()),
            );
        }
        Err(e) => c.add(
            "storage",
            "rusak",
            "folder data tidak dapat ditulis",
            "periksa izin dan ruang storage Termux",
            json!(e.to_string()),
        ),
    }
    let det = android::detect();
    if let Some(avail) = det["storage"]["available_bytes"].as_u64() {
        if avail < 100_000_000 {
            c.add(
                "storage_free",
                "rusak",
                "ruang storage hampir habis",
                "hapus artefak/log lama atau pindahkan backup",
                json!(avail),
            );
        } else {
            c.ok("storage_free", "ruang storage cukup", json!(avail));
        }
    }
    // workspace
    let ws = paths.workspace(cfg);
    if ws.exists() {
        c.ok("workspace", "workspace ada", json!(ws.to_string_lossy()));
    } else {
        c.add(
            "workspace",
            "belum_diatur",
            "workspace belum dibuat",
            "jalankan `neko setup` atau buat folder workspace",
            json!(ws.to_string_lossy()),
        );
    }
    // permission mode
    match cfg.agent.permission_mode.as_str() {
        "read-only" | "workspace" | "full" => c.ok(
            "permission_mode",
            "mode permission valid",
            json!(cfg.agent.permission_mode),
        ),
        other => c.add(
            "permission_mode",
            "rusak",
            "mode permission tidak dikenal",
            "isi read-only|workspace|full di config [agent]",
            json!(other),
        ),
    }
    // sidecar browser
    if cfg.tools.browsing == "off" {
        c.add(
            "browser",
            "belum_diatur",
            "browsing mati; halaman JS tidak dapat dibuka",
            "aktifkan [tools] browsing = \"auto\" bila perlu",
            Value::Null,
        );
    } else {
        let (obscura_ok, obscura_path) = binary_status("obscura", &cfg.browser.obscura_path);
        let (chromium_ok, chromium_path) = binary_status("chromium", &cfg.browser.chromium_path);
        let detail = json!({"primary": cfg.browser.primary_engine, "fallback": cfg.browser.fallback_engine,
            "obscura": obscura_path, "chromium": chromium_path});
        if obscura_ok {
            c.ok("browser", "Obscura (browser utama) ditemukan (belum terbukti jalan; tes mendalam: neko doctor --deep)", detail);
        } else if chromium_ok {
            c.add("browser", "belum_diatur",
                "Obscura belum ada; browsing jatuh ke Chromium (lebih berat)",
                "build/pasang Obscura: scripts/build-obscura-android.sh, atau set [browser] obscura_path",
                detail);
        } else {
            c.add(
                "browser",
                "belum_diatur",
                "tidak ada binary browser; hanya web fetch statis",
                "pasang Obscura/Chromium atau set path di config [browser]",
                detail,
            );
        }
    }
    // bagian yang dilewati setup
    let skipped = crate::setup::activation_report(cfg, secrets)["skipped"].clone();
    if skipped.as_array().map(|a| a.is_empty()).unwrap_or(true) {
        c.ok(
            "setup_skipped",
            "tidak ada bagian setup yang dilewati",
            skipped,
        );
    } else {
        c.add(
            "setup_skipped",
            "belum_diatur",
            "sebagian fitur belum diatur dan nonaktif (bukan error)",
            "jalankan `neko setup` untuk melengkapi",
            skipped,
        );
    }
    // update
    if cfg.update.channel_url.is_empty() {
        c.add(
            "update",
            "belum_diatur",
            "channel update belum diatur; update manual",
            "isi [update] channel_url + pinned_signer_pubkey bila ingin update terverifikasi",
            Value::Null,
        );
    } else if cfg.update.pinned_signer_pubkey.is_empty() {
        c.add(
            "update",
            "rusak",
            "channel update ada tetapi signer belum dipin; update akan ditolak",
            "isi [update] pinned_signer_pubkey",
            Value::Null,
        );
    } else {
        c.ok(
            "update",
            "channel update + signer terpin",
            json!(cfg.update.channel_url),
        );
    }
    // Android/Termux + baterai/phantom
    if det["termux"].as_bool().unwrap_or(false) {
        c.ok("android_termux", "berjalan di Termux", det.clone());
    } else if det["android_version"].is_string() {
        c.add(
            "android_termux",
            "tidak_didukung",
            "Android terdeteksi tetapi bukan Termux",
            "jalankan di Termux agar wake-lock/Termux:API tersedia",
            det.clone(),
        );
    } else {
        c.add(
            "android_termux",
            "tidak_didukung",
            "bukan Android/Termux (mode pengembangan)",
            "fitur Android nonaktif di sini; ini normal di desktop/CI",
            det.clone(),
        );
    }
    match android::battery_percent() {
        Some(p) => c.ok(
            "battery",
            "baterai terbaca",
            json!({"percent": p, "charging": android::is_charging()}),
        ),
        None => c.add(
            "battery",
            "tidak_didukung",
            "baterai tidak terbaca; heartbeat memakai jadwal tetap",
            "pkg install termux-api + pasang aplikasi Termux:API",
            Value::Null,
        ),
    }
    if det["phantom"]["berisiko"].as_bool().unwrap_or(false) {
        c.add(
            "phantom_process",
            "belum_diatur",
            "Android 12+ dapat membunuh proses anak (phantom killer)",
            det["phantom"]["petunjuk"].as_str().unwrap_or("lihat docs"),
            det["phantom"].clone(),
        );
    } else {
        c.ok(
            "phantom_process",
            "tidak terdeteksi risiko phantom process",
            det["phantom"].clone(),
        );
    }
    if det["wake_lock_tersedia"].as_bool().unwrap_or(false) {
        c.ok("wake_lock", "termux-wake-lock tersedia", Value::Null);
    } else if det["termux"].as_bool().unwrap_or(false) {
        c.add(
            "wake_lock",
            "belum_diatur",
            "wake-lock tidak tersedia; gateway dapat ditidurkan",
            "pkg install termux-api",
            Value::Null,
        );
    } else {
        c.add(
            "wake_lock",
            "tidak_didukung",
            "wake-lock hanya di Termux",
            "-",
            Value::Null,
        );
    }
    // dashboard bind nyata + gateway flock probe: bukan tebakan dari
    // config/pid file.
    {
        let flock_held = crate::gateway_flock_held(paths);
        if flock_held {
            c.ok(
                "gateway_flock",
                "gateway jalan (flock gateway.lock dipegang)",
                json!({"flock_held": true}),
            );
        } else {
            c.add(
                "gateway_flock",
                "belum_diatur",
                "gateway tidak jalan (flock bebas); cron/Telegram/dashboard tidak aktif",
                "jalankan `neko gateway start`",
                json!({"flock_held": false}),
            );
        }
        let bind = crate::dashboard::bind_state(cfg.dashboard.port);
        let dash_on = cfg.features.dashboard && cfg.dashboard.enabled;
        let token_ok = secrets
            .get(&cfg.dashboard.token_env)
            .map(|t| t.len() >= 12)
            .unwrap_or(false);
        if dash_on && token_ok && flock_held && bind != "bound" {
            c.add(
                "dashboard_bind",
                "rusak",
                "dashboard aktif + gateway jalan tetapi port tidak terikat; dashboard belum jalan",
                "periksa log gateway (bind gagal/port dipakai proses lain)",
                json!({"bind": bind, "port": cfg.dashboard.port}),
            );
        } else if bind == "bound" {
            c.ok(
                "dashboard_bind",
                "port dashboard terikat (dashboard mendengarkan)",
                json!({"bind": bind, "port": cfg.dashboard.port}),
            );
        } else {
            c.add(
                "dashboard_bind",
                "belum_diatur",
                "port dashboard belum terikat (dashboard tidak jalan)",
                "aktifkan dashboard + token, lalu `neko gateway restart`",
                json!({"bind": bind, "port": cfg.dashboard.port, "enabled": dash_on}),
            );
        }
    }
    // logging
    if paths.logs().exists() {
        c.ok(
            "logging",
            "folder log ada",
            json!({"debug": cfg.logging.debug,
            "retention_days": cfg.logging.retention_days}),
        );
    } else {
        c.add(
            "logging",
            "belum_diatur",
            "folder log belum dibuat",
            "akan dibuat otomatis saat gateway jalan",
            Value::Null,
        );
    }
}

// ---------- aktif ringan ----------
fn agent(timeout_s: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(timeout_s))
        .build()
}

fn provider_models_url(base: &str, protocol: &str) -> String {
    let b = base.trim_end_matches('/');
    match protocol {
        "anthropic-messages" if !b.ends_with("/v1") => format!("{}/v1/models", b),
        "gemini-generate-content" if !b.contains("/v1") => format!("{}/v1beta/models", b),
        _ => format!("{}/models", b),
    }
}

fn active_light(cfg: &Config, secrets: &Secrets, c: &mut Checks) -> Option<Value> {
    let mut probe_result = None;
    // provider: list_models + probe murah (1 token)
    match cfg.provider_for_role("brain") {
        Some(p) => {
            let key = secrets.get(&p.api_key_env).unwrap_or_default();
            let url = provider_models_url(&p.base_url, &p.protocol);
            let mut req = agent(20).get(&url);
            req = match p.protocol.as_str() {
                "anthropic-messages" => req
                    .set("x-api-key", &key)
                    .set("anthropic-version", "2023-06-01"),
                "gemini-generate-content" => req.set("x-goog-api-key", &key),
                _ => req.set("Authorization", &format!("Bearer {}", key)),
            };
            match req.call() {
                Ok(resp) => {
                    let status = resp.status();
                    let mut body = String::new();
                    let _ = resp.into_reader().take(200_000).read_to_string(&mut body);
                    let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                    let has_model = body.contains(&p.model);
                    c.ok(
                        "provider_list_models",
                        "provider menjawab list_models",
                        json!({"http": status, "model_terdaftar": has_model,
                               "jumlah_model": parsed["data"].as_array().map(|a| a.len())}),
                    );
                    probe_result = Some(parsed);
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let body = resp.into_string().unwrap_or_default();
                    c.add(
                        "provider_list_models",
                        "rusak",
                        "provider menolak list_models (auth/model/base URL?)",
                        "periksa API key, base URL, dan protokol di config",
                        json!({"http": code, "body": util::truncate(&body, 300)}),
                    );
                }
                Err(e) => c.add(
                    "provider_list_models",
                    "rusak",
                    "provider tidak terjangkau (jaringan/DNS/TLS)",
                    "periksa koneksi dan base URL provider",
                    json!(e.to_string()),
                ),
            }
            // probe murah hanya untuk protokol chat-completions agar tidak
            // menebak bentuk request protokol lain di doctor ringan.
            if p.protocol == "openai-chat-completions" {
                let url = format!("{}/chat/completions", p.base_url.trim_end_matches('/'));
                let payload = json!({"model": p.model, "max_tokens": 1,
                    "messages": [{"role": "user", "content": "ping"}]});
                match agent(30)
                    .post(&url)
                    .set("Authorization", &format!("Bearer {}", key))
                    .send_json(payload)
                {
                    Ok(resp) => {
                        let body = resp.into_string().unwrap_or_default();
                        let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                        if parsed["choices"].is_array() {
                            c.ok(
                                "provider_probe",
                                "probe chat 1 token berhasil",
                                json!({"model": parsed["model"]}),
                            );
                        } else {
                            c.add(
                                "provider_probe",
                                "rusak",
                                "respons probe tidak berbentuk chat completion",
                                "provider mungkin tidak kompatibel; cek contract probe mendalam",
                                json!(util::truncate(&body, 300)),
                            );
                        }
                    }
                    Err(ureq::Error::Status(code, resp)) => {
                        let body = resp.into_string().unwrap_or_default();
                        c.add(
                            "provider_probe",
                            "rusak",
                            "probe chat ditolak provider",
                            "periksa model, kuota, dan API key",
                            json!({"http": code, "body": util::truncate(&body, 300)}),
                        );
                    }
                    Err(e) => c.add(
                        "provider_probe",
                        "rusak",
                        "probe chat gagal jaringan",
                        "periksa koneksi",
                        json!(e.to_string()),
                    ),
                }
            }
        }
        None => c.add(
            "provider_list_models",
            "belum_diatur",
            "provider belum diatur; cek aktif dilewati",
            "jalankan `neko setup`",
            Value::Null,
        ),
    }
    // telegram getMe
    if cfg.telegram.enabled {
        match secrets.get(&cfg.telegram.token_env) {
            Some(token) => {
                let url = format!("https://api.telegram.org/bot{}/getMe", token);
                match agent(20).get(&url).call() {
                    Ok(resp) => {
                        let body = resp.into_string().unwrap_or_default();
                        let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                        if parsed["ok"] == true {
                            c.ok(
                                "telegram_getme",
                                "token bot valid",
                                json!({"username": parsed["result"]["username"]}),
                            );
                        } else {
                            c.add(
                                "telegram_getme",
                                "rusak",
                                "getMe tidak ok",
                                "periksa token bot di secrets.toml",
                                json!(util::truncate(&body, 300)),
                            );
                        }
                    }
                    Err(e) => c.add(
                        "telegram_getme",
                        "rusak",
                        "Telegram tidak terjangkau atau token ditolak",
                        "periksa koneksi dan token bot",
                        json!(e.to_string()),
                    ),
                }
            }
            None => c.add(
                "telegram_getme",
                "belum_diatur",
                "token Telegram belum ada",
                "isi secrets.toml",
                Value::Null,
            ),
        }
    }
    // web fetch
    if cfg.tools.web_fetch {
        match agent(15).get("https://example.com/").call() {
            Ok(resp) => c.ok(
                "web_fetch",
                "fetch HTTPS keluar berhasil",
                json!({"http": resp.status()}),
            ),
            Err(e) => c.add(
                "web_fetch",
                "rusak",
                "fetch HTTPS gagal (jaringan/DNS/TLS)",
                "periksa koneksi internet HP",
                json!(e.to_string()),
            ),
        }
    }
    probe_result
}

// ---------- mendalam ----------
fn deep_checks(
    cfg: &Config,
    secrets: &Secrets,
    db: &Db,
    paths: &Paths,
    c: &mut Checks,
    models: Option<Value>,
) {
    // contract probe: bentuk list_models harus punya data[]/models[]
    match models {
        Some(ref v) if v["data"].is_array() || v["models"].is_array() => c.ok(
            "provider_contract",
            "bentuk respons list_models sesuai kontrak",
            Value::Null,
        ),
        Some(_) => c.add(
            "provider_contract",
            "rusak",
            "respons list_models tidak punya data[]/models[]; adapter mungkin salah protokol",
            "cocokkan protokol provider di config dengan dokumentasi provider",
            Value::Null,
        ),
        None => c.add(
            "provider_contract",
            "belum_diatur",
            "contract probe dilewati (list_models tidak berhasil)",
            "perbaiki cek provider_list_models dulu",
            Value::Null,
        ),
    }
    // browser doctor: jalankan --version binary yang ada
    let mut any_browser = false;
    for (name, configured) in [
        ("obscura", &cfg.browser.obscura_path),
        ("chromium", &cfg.browser.chromium_path),
    ] {
        let (exists, path) = binary_status(name, configured);
        if !exists {
            continue;
        }
        any_browser = true;
        let path = path.unwrap_or_else(|| name.to_string());
        match std::process::Command::new(&path).arg("--version").output() {
            Ok(o) if o.status.success() => c.ok(
                &format!("browser_{}", name),
                "binary browser jalan",
                json!(String::from_utf8_lossy(&o.stdout).trim().to_string()),
            ),
            Ok(o) => c.add(
                &format!("browser_{}", name),
                "rusak",
                "binary browser keluar dengan error",
                "build ulang sidecar; lihat scripts/build-obscura-android.sh",
                json!({"exit": o.status.code(),
                       "stderr": util::truncate(&String::from_utf8_lossy(&o.stderr), 300)}),
            ),
            Err(e) => c.add(
                &format!("browser_{}", name),
                "rusak",
                "binary browser tidak dapat dieksekusi (arsitektur/izin?)",
                "pastikan binary aarch64 dan chmod +x",
                json!(e.to_string()),
            ),
        }
    }
    if !any_browser {
        c.add(
            "browser_deep",
            "belum_diatur",
            "tidak ada binary browser untuk diuji",
            "pasang Obscura/Chromium",
            Value::Null,
        );
    }
    // backup + restore dry-run ke arsip sementara
    let tmp = paths
        .snapshots()
        .join(format!(".doctor-backup-{}.tar.gz", util::random_hex(4)));
    match crate::backup::backup(cfg, secrets, db, paths, Some(&tmp), false, None) {
        Ok(_) => {
            let cfg2 = cfg.clone();
            let secrets2 = Secrets::default();
            match crate::backup::restore(&cfg2, &secrets2, db, paths, &tmp, true, None) {
                Ok(r) => c.ok(
                    "backup_restore_dry_run",
                    "backup dibuat dan restore dry-run lulus verifikasi hash",
                    json!({"files_verified": r["files_verified"]}),
                ),
                Err(e) => c.add(
                    "backup_restore_dry_run",
                    "rusak",
                    "restore dry-run gagal; backup mungkin tidak dapat dipulihkan",
                    "periksa log komponen backup",
                    json!(e),
                ),
            }
            let _ = std::fs::remove_file(&tmp);
        }
        Err(e) => c.add(
            "backup_restore_dry_run",
            "rusak",
            "backup uji gagal dibuat",
            "periksa storage dan log komponen backup",
            json!(e),
        ),
    }
    // simulasi kill/resume intent: intent running -> needs_reconciliation
    {
        let sim_id = util::new_id("intent-doctor-sim");
        let conn = db.lock().unwrap();
        let inserted = conn.execute(
            "INSERT INTO intents(id,task_id,action_hash,tool,args,status,created_ms,updated_ms) \
             VALUES(?1,'doctor-sim','sim','doctor','{}','running',?2,?2)",
            rusqlite::params![sim_id, util::now_ms()],
        );
        match inserted {
            Ok(_) => {
                // jalur pemulihan yang sama seperti startup store::init
                let _ = conn.execute(
                    "UPDATE intents SET status='needs_reconciliation', updated_ms=?1 \
                     WHERE id=?2 AND status='running'",
                    rusqlite::params![util::now_ms(), sim_id],
                );
                let status: String = conn
                    .query_row(
                        "SELECT status FROM intents WHERE id=?1",
                        rusqlite::params![sim_id],
                        |r| r.get(0),
                    )
                    .unwrap_or_default();
                let _ = conn.execute("DELETE FROM intents WHERE id=?1", rusqlite::params![sim_id]);
                if status == "needs_reconciliation" {
                    c.ok(
                        "kill_resume_simulation",
                        "intent running menjadi needs_reconciliation setelah restart simulasi",
                        json!(status),
                    );
                } else {
                    c.add(
                        "kill_resume_simulation",
                        "rusak",
                        "intent simulasi tidak bertransisi dengan benar",
                        "periksa store::init jalur pemulihan",
                        json!(status),
                    );
                }
            }
            Err(e) => c.add(
                "kill_resume_simulation",
                "rusak",
                "gagal menulis intent simulasi",
                "periksa DB",
                json!(e.to_string()),
            ),
        }
    }
}

/// Doctor utama. deep=true menjalankan aktif ringan + mendalam.
pub fn doctor(cfg: &Config, secrets: &Secrets, db: &Db, paths: &Paths, deep: bool) -> Value {
    doctor_with_active(cfg, secrets, db, paths, deep, deep)
}

/// Varian dengan kontrol aktif terpisah (untuk flag --active tanpa --deep).
pub fn doctor_with_active(
    cfg: &Config,
    secrets: &Secrets,
    db: &Db,
    paths: &Paths,
    active: bool,
    deep: bool,
) -> Value {
    let mut c = Checks::new();
    passive(cfg, secrets, db, paths, &mut c);
    let mut models = None;
    if active || deep {
        models = active_light(cfg, secrets, &mut c);
    }
    if deep {
        deep_checks(cfg, secrets, db, paths, &mut c, models);
    }
    let count = |status: &str| c.list.iter().filter(|x| x["status"] == status).count();
    let overall = if count("rusak") > 0 {
        "rusak"
    } else if count("belum_diatur") > 0 {
        "belum_diatur"
    } else {
        "siap"
    };
    // Kesimpulan manusiawi: opsional yang belum diatur bukan berarti rusak.
    let penting_belum = c
        .list
        .iter()
        .filter(|x| x["status"] == "belum_diatur" && x["opsional"] != true)
        .count();
    let kesimpulan = if count("rusak") > 0 {
        format!(
            "Ada {} masalah yang perlu diperbaiki (lihat tanda ✗ di bawah).",
            count("rusak")
        )
    } else if penting_belum > 0 {
        "Belum siap dipakai: bagian penting belum diatur (lihat tanda ○).".to_string()
    } else if count("belum_diatur") + count("tidak_didukung") > 0 {
        "Sehat. Beberapa fitur opsional belum diatur/nonaktif — itu bukan error.".to_string()
    } else {
        "Sehat, semua cek siap.".to_string()
    };
    LogRecord::new(
        if overall == "rusak" { "error" } else { "info" },
        "doctor",
        "DOCTOR_DONE",
        format!(
            "doctor selesai: {} ({} cek, {} rusak, {} belum diatur, {} tidak didukung)",
            overall,
            c.list.len(),
            count("rusak"),
            count("belum_diatur"),
            count("tidak_didukung")
        ),
    )
    .field("deep", deep.to_string())
    .field("active", active.to_string())
    .emit();
    json!({
        "ok": count("rusak") == 0,
        "status": overall,
        "kesimpulan": kesimpulan,
        "deep": deep,
        "active": active || deep,
        "ringkasan": {
            "total": c.list.len(), "siap": count("siap"), "rusak": count("rusak"),
            "belum_diatur": count("belum_diatur"), "tidak_didukung": count("tidak_didukung"),
        },
        "checks": c.list,
        "activation": crate::setup::activation_report(cfg, secrets),
        "android": android::detect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn doctor_pasif_tanpa_jaringan() {
        let paths = Paths {
            home: std::env::temp_dir().join(format!("neko-doctor-test-{}", util::random_hex(6))),
        };
        let cfg = Config::default();
        let secrets = Secrets::default();
        paths.ensure_all(&cfg);
        let db = crate::store::open(&paths.db()).unwrap();
        let report = doctor(&cfg, &secrets, &db, &paths, false);
        let checks = report["checks"].as_array().unwrap();
        let find = |name: &str| checks.iter().find(|x| x["name"] == name).cloned();
        assert_eq!(find("db_integrity").unwrap()["status"], "siap");
        assert_eq!(find("db_fts5").unwrap()["status"], "siap");
        assert_eq!(find("provider").unwrap()["status"], "belum_diatur");
        // satu baris per cek, label + opsional selalu ada, ada kesimpulan
        let mut names: Vec<&str> = checks.iter().filter_map(|x| x["name"].as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), checks.len());
        assert!(report["kesimpulan"]
            .as_str()
            .unwrap()
            .contains("Belum siap"));
        assert_eq!(find("telegram").unwrap()["opsional"], true);
        assert_eq!(find("provider").unwrap()["opsional"], false);
        for check in checks {
            assert!(check["label"].is_string());
            assert!(check["dampak"].is_string());
            assert!(check["perbaikan"].is_string());
            assert!(["siap", "belum_diatur", "tidak_didukung", "rusak"]
                .contains(&check["status"].as_str().unwrap()));
        }
        let _ = std::fs::remove_dir_all(&paths.home);
    }
}
