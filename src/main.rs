mod agent;
mod android;
mod backup;
mod browser;
mod config;
mod dashboard;
mod doctor;
mod learning;
mod log;
mod mcp;
mod memory;
mod provider;
mod scheduler;
mod setup;
mod skills;
mod store;
mod telegram;
mod tools;
mod types;
mod ui;
mod util;
#[cfg(test)]
mod v141_tests;
#[cfg(test)]
mod v14_tests;

use serde_json::{json, Value};
use std::io::{BufRead, IsTerminal, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use config::{Config, Paths, Secrets};
use log::{LogFilter, LogRecord};

const VERSION: &str = env!("CARGO_PKG_VERSION");

struct App {
    cfg: Config,
    secrets: Secrets,
    db: store::Db,
    paths: Paths,
}

// ---------- helper tampilan manusiawi ----------

fn has_json(args: &[String]) -> bool {
    args.iter().any(|a| a == "--json")
}
fn print_json(v: &Value) {
    crate::outln!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}
/// Potong per karakter (aman UTF-8) dengan elipsis, untuk layar sempit.
fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}
/// Kunci singleton gateway (flock eksklusif non-blocking).
/// File yang dikembalikan harus dipegang selama gateway jalan;
/// drop melepas kunci. Gateway kedua gagal jujur, tidak menimpa pid/socket.
pub fn try_gateway_lock(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    let rc = unsafe {
        libc::flock(
            std::os::unix::io::AsRawFd::as_raw_fd(&file),
            libc::LOCK_EX | libc::LOCK_NB,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(file)
}
/// Baris dashboard jujur: URL hanya berarti jalan bila gateway jalan
/// dan token diatur.
pub fn dashboard_status_line(gateway_running: bool, token_ok: bool, url: &str) -> String {
    if !token_ok {
        return "aktif, token belum diatur — belum jalan".to_string();
    }
    if !gateway_running {
        return format!(
            "{} (gateway mati — belum bisa dibuka; neko gateway start)",
            url
        );
    }
    url.to_string()
}
/// Probe flock gateway nyata: true bila gateway.lock dipegang proses
/// lain (gateway jalan), bukan sekadar pid file basi.
pub fn gateway_flock_held(paths: &Paths) -> bool {
    match try_gateway_lock(&paths.home.join("gateway.lock")) {
        Ok(_file) => false, // berhasil mengambil = tidak ada gateway
        Err(_) => true,
    }
}
/// Status line dashboard dengan bind nyata: gateway jalan + token ada
/// tapi port tidak terikat = dashboard belum jalan, bukan URL polos.
pub fn dashboard_status_line_bound(
    gateway_running: bool,
    token_ok: bool,
    url: &str,
    bound: bool,
) -> String {
    if token_ok && gateway_running && !bound {
        return format!(
            "{} (port belum terikat — dashboard belum jalan; cek log gateway)",
            url
        );
    }
    dashboard_status_line(gateway_running, token_ok, url)
}
/// Pisahkan model tersimpan dari terbukti jalan.
/// (saved, proven, pesan)
pub fn model_save_report(tool_calling_status: &str) -> (bool, bool, String) {
    if tool_calling_status == "supported" {
        (
            true,
            true,
            "Model tersimpan dan terbukti jalan: tool-calling didukung.".to_string(),
        )
    } else {
        (
            true,
            false,
            format!(
                "Model tersimpan, belum terbukti jalan: tool-calling {}.",
                tool_calling_status
            ),
        )
    }
}
fn session_tokens(db: &store::Db, session: &str) -> Option<u64> {
    let conn = db.lock().unwrap();
    let total: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(tokens_in+tokens_out),0) FROM tasks WHERE session_id=?1",
            rusqlite::params![session],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if total > 0 {
        Some(total as u64)
    } else {
        None
    }
}
fn queue_learn_now(app: &App, session: &str) -> String {
    let Some(task_id) = store::last_task_id(&app.db, session) else {
        return "Belum ada tugas terakhir di sesi ini untuk dipelajari.".to_string();
    };
    let queued = learning::queue_reflection_forced(
        &app.cfg,
        &app.db,
        &task_id,
        "chat /learn atau frasa pelajari",
    );
    if queued["queued"].as_bool().unwrap_or(false) {
        let cfg = app.cfg.clone();
        let db = app.db.clone();
        let paths = Paths {
            home: app.paths.home.clone(),
        };
        std::thread::spawn(move || {
            let secrets = Secrets::load(&paths);
            let _ = learning::process_queued_reflections(&cfg, &secrets, &db, &paths, 3);
        });
        "📚 Refleksi tugas terakhir diantrekan sekarang. Promosi hanya bila eval lulus; hasilnya diberitahukan.".to_string()
    } else {
        format!(
            "Tidak bisa antre belajar: {}",
            queued["reason"].as_str().unwrap_or("tidak diketahui")
        )
    }
}
fn narrow() -> bool {
    ui::term_width() < 56
}
/// Satu baris daftar adaptif: layar lebar satu baris, sempit dua baris
/// (judul, lalu meta terindentasi terbungkus) supaya tidak meluber.
fn list_row(icon: &str, title: &str, meta: &str) {
    let w = ui::term_width();
    let head = if icon.is_empty() {
        title.to_string()
    } else {
        format!("{} {}", icon, title)
    };
    if meta.is_empty() {
        crate::outln!("{}", clip(&head, w));
    } else if narrow() || head.chars().count() + 2 + meta.chars().count() > w {
        crate::outln!("{}", clip(&head, w));
        crate::outln!("{}", ui::wrap(meta, w, "    "));
    } else {
        crate::outln!("{}  {}", head, ui::gray(meta));
    }
}
fn empty_state(msg: &str, hint: &str) {
    crate::outln!("{}", ui::gray(msg));
    if !hint.is_empty() {
        crate::outln!("  {}", ui::cyan(hint));
    }
}
/// Status teknis -> bahasa manusiawi.
fn status_label(status: &str) -> &str {
    match status {
        "completed" | "done" | "success" => "selesai",
        "running" | "executing_tools" | "calling_model" => "jalan",
        "queued" | "pending" => "antre",
        "failed" | "error" => "gagal",
        "paused" => "dijeda",
        "scheduled" => "terjadwal",
        "active" => "aktif",
        "review" => "ditinjau",
        "draft" => "draf",
        "siap" => "siap",
        "belum_diatur" => "belum diatur",
        "tidak_didukung" => "tidak didukung",
        "rusak" => "rusak",
        "degradasi" => "sebagian siap",
        "promoted" => "dipromosikan",
        "rejected" => "ditolak",
        "rollback" => "di-rollback",
        "verified_not_promoted" => "terverifikasi, belum dipromosikan",
        other => other,
    }
}
fn human_bytes(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1} MB", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1} KB", n as f64 / 1_000.0)
    } else {
        format!("{} B", n)
    }
}

/// Selama tugas/cek berjalan, log warn/error tidak boleh bocor ke terminal
/// chat (merusak stream + spinner) atau mengotori output --json. Log tetap
/// tertulis ke file; yang dimatikan hanya cermin stderr-nya (log.rs).
/// Guard RAII: keadaan semula dipulihkan di semua jalur.
struct StderrGuard {
    was_enabled: bool,
}
impl StderrGuard {
    fn new() -> Self {
        let was_enabled = log::stderr_enabled();
        log::set_stderr_enabled(false);
        StderrGuard { was_enabled }
    }
}
impl Drop for StderrGuard {
    fn drop(&mut self) {
        log::set_stderr_enabled(self.was_enabled);
    }
}

fn boot() -> App {
    let paths = Paths::new();
    let cfg = config::load_config(&paths);
    ui::set_theme(&cfg.agent.theme);
    paths.ensure_all(&cfg);
    log::init(
        paths.logs(),
        cfg.logging.max_file_bytes,
        cfg.logging.keep_files,
        cfg.logging.retention_days,
        cfg.logging.debug,
    );
    log::install_panic_hook();
    let secrets = Secrets::load(&paths);
    let db = match store::open(&paths.db()) {
        Ok(db) => db,
        Err(e) => {
            eprintln!(
                "{}",
                ui::error_box(
                    "SQLITE_OPEN_FAILED",
                    &log::current_trace(),
                    None,
                    &format!("Database tidak dapat dibuka: {}", e)
                )
            );
            std::process::exit(2);
        }
    };
    App {
        cfg,
        secrets,
        db,
        paths,
    }
}

static CTRL_C_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SignalAction {
    InterruptTask,
    ForceExit(i32),
}
/// Ctrl-C pertama saat tugas jalan = interupsi tugas; Ctrl-C kedua =
/// paksa keluar (tugas yang menggantung di provider/tool tidak bisa
/// menahan user selamanya). Idle Ctrl-C dan SIGTERM langsung keluar.
fn signal_action(sig: i32, task_running: bool, ctrl_c_before: usize) -> SignalAction {
    if sig == libc::SIGINT && task_running && ctrl_c_before == 0 {
        SignalAction::InterruptTask
    } else if sig == libc::SIGINT {
        SignalAction::ForceExit(130)
    } else {
        SignalAction::ForceExit(143)
    }
}
fn reset_ctrl_c_count() {
    CTRL_C_COUNT.store(0, Ordering::SeqCst);
}
extern "C" fn on_signal(sig: i32) {
    // Async-signal-safe operations only.
    if sig == libc::SIGWINCH {
        ui::note_resize();
        return;
    }
    let before = if sig == libc::SIGINT {
        CTRL_C_COUNT.fetch_add(1, Ordering::SeqCst)
    } else {
        0
    };
    match signal_action(sig, agent::TASK_RUNNING.load(Ordering::SeqCst), before) {
        SignalAction::InterruptTask => {
            agent::INTERRUPT.store(true, Ordering::SeqCst);
        }
        SignalAction::ForceExit(code) => {
            // Pulihkan echo/canonical/bracketed-paste sebelum keluar:
            // terminal tidak boleh tertinggal raw/rusak.
            ui::restore_terminal();
            unsafe { libc::_exit(code) }
        }
    }
}

fn install_signal_handlers() {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        // Cast via a fn pointer, not the fn item directly.
        let handler: extern "C" fn(i32) = on_signal;
        sa.sa_sigaction = handler as usize;
        sa.sa_flags = 0; // no SA_RESTART: idle read_line returns EINTR/exits
        libc::sigemptyset(&mut sa.sa_mask);
        libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
        libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
        // SIGWINCH tanpa SA_RESTART: read editor terputus (EINTR),
        // editor menggambar ulang pada geometri baru.
        libc::sigaction(libc::SIGWINCH, &sa, std::ptr::null_mut());
    }
}

fn main() {
    // CLI yang di-pipe (mis. `neko logs | head`) mati diam, bukan panic.
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    install_signal_handlers();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = real_main(&args);
    std::process::exit(code);
}

fn real_main(args: &[String]) -> i32 {
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("");
    match cmd {
        "version" | "--version" | "-V" => {
            crate::outln!("neko {} (NekoAgent, Termux ARM64)", VERSION);
            0
        }
        "help" | "--help" | "-h" => {
            print_help();
            0
        }
        _ => {
            let mut app = boot();
            LogRecord::new(
                "info",
                "system",
                "STARTUP",
                format!(
                    "neko {} mulai: {}",
                    VERSION,
                    if cmd.is_empty() { "chat" } else { cmd }
                ),
            )
            .emit();
            let code = dispatch(&mut app, args);
            LogRecord::new(
                "info",
                "system",
                "SHUTDOWN",
                format!("neko keluar kode {}", code),
            )
            .emit();
            store::checkpoint(&app.db);
            code
        }
    }
}

fn print_help() {
    crate::outln!(
        "NekoAgent v{} — agent AI Termux/ARM, custom provider saja\n",
        VERSION
    );
    crate::outln!("Pemakaian:");
    let rows: [(&str, &str); 25] = [
        (
            "neko / neko chat",
            "chat interaktif (pertama kali membuka setup)",
        ),
        (
            "neko run \"perintah\" [--json] [--yes]",
            "headless satu tugas; stdin pipe juga bisa",
        ),
        (
            "neko setup [--skip-all] [--redo]",
            "setup satu-satu, Enter = skip/default",
        ),
        ("neko config [show|path]", "lihat konfigurasi"),
        (
            "neko provider list|add|test [--deep] [--json]",
            "kelola custom provider",
        ),
        ("neko model [MODEL]", "lihat/ganti model aktif"),
        (
            "neko gateway start|stop|restart|status",
            "gateway Telegram+cron+heartbeat+dashboard",
        ),
        (
            "neko dashboard [--open]",
            "URL dashboard lokal (bila aktif)",
        ),
        ("neko status", "status aktivasi, provider, gateway, antrean"),
        (
            "neko doctor [--active] [--deep] [--json]",
            "diagnosis bertingkat",
        ),
        (
            "neko logs [--errors] [--follow] [--json] [--limit N]",
            "log terstruktur [--component X] [--task X] [--session X]",
        ),
        ("neko sessions | tasks [--json]", "daftar sesi/tugas"),
        ("neko cron list|add|remove [--json]", "jadwal"),
        ("neko skills list|show|test [--json]", "skills"),
        ("neko memory search|show|forget", "memori"),
        ("neko mcp list|add|test [--json]", "MCP server"),
        (
            "neko browser [status|doctor] [--json]",
            "browser Obscura/Chromium (tanpa argumen: doctor)",
        ),
        (
            "neko backup [--out FILE] [--include-secrets] [--json]",
            "backup konsisten + manifest [--passphrase X]",
        ),
        (
            "neko restore FILE [--dry-run] [--passphrase X] [--json]",
            "restore teruji",
        ),
        (
            "neko update [--check] [--json]",
            "update bertanda tangan + rollback",
        ),
        ("neko eval [SUITE] [--json]", "eval learning (default: all)"),
        ("neko learn [--json]", "ledger learning terakhir"),
        ("neko version | help", "versi / bantuan ini"),
        (
            "di chat: /permissions [revoke N|all]",
            "daftar & cabut izin selamanya",
        ),
        (
            "di chat: /settings gateway hemat",
            "ubah pengaturan langsung (juga nama/dashboard/heartbeat/learning/notifikasi)",
        ),
    ];
    let w = ui::term_width();
    for (c, d) in rows {
        if narrow() {
            crate::outln!("  {}", clip(c, w.saturating_sub(2)));
            crate::outln!("{}", ui::wrap(d, w, "      "));
        } else {
            crate::outln!("  {:55} {}", clip(c, 55), clip(d, w.saturating_sub(59)));
        }
    }
    crate::outln!(
        "\nTanpa --json semua perintah menampilkan ringkasan manusiawi; --json untuk mesin."
    );
    crate::outln!("Exit code run: 0 sukses, 2 error user/config, 3 provider/tool, 4 approval ditolak, 5 interupsi, 6 hasil tidak diketahui");
}

fn dispatch(app: &mut App, args: &[String]) -> i32 {
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("");
    let rest: Vec<String> = args.iter().skip(1).cloned().collect();
    match cmd {
        "" | "chat" => cmd_chat(app, &rest),
        "run" => cmd_run(app, &rest),
        "setup" => setup::run_setup(&mut app.cfg, &mut app.secrets, &app.paths, &rest),
        "config" => cmd_config(app, &rest),
        "provider" => cmd_provider(app, &rest),
        "model" => cmd_model(app, &rest),
        "gateway" => cmd_gateway(app, &rest),
        "dashboard" => cmd_dashboard(app, &rest),
        "status" => cmd_status(app),
        "doctor" => {
            let deep = rest.iter().any(|a| a == "--deep");
            let active = deep || rest.iter().any(|a| a == "--active");
            let report = {
                let _guard = StderrGuard::new();
                doctor::doctor_with_active(
                    &app.cfg,
                    &app.secrets,
                    &app.db,
                    &app.paths,
                    active,
                    deep,
                )
            };
            if has_json(&rest) {
                print_json(&report);
            } else {
                print_doctor(&report);
            }
            if report.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                0
            } else {
                2
            }
        }
        "logs" => cmd_logs(app, &rest),
        "sessions" => {
            let sessions = store::list_sessions(&app.db, 30);
            if has_json(&rest) {
                print_json(&Value::Array(sessions));
                return 0;
            }
            if sessions.is_empty() {
                empty_state("Belum ada sesi.", "Mulai chat dengan `neko`.");
            }
            for s in &sessions {
                let updated = s["updated_ms"].as_i64().unwrap_or(0);
                list_row(
                    "•",
                    s["title"].as_str().unwrap_or("(tanpa judul)"),
                    &format!(
                        "{} · {} · {}",
                        status_label(s["status"].as_str().unwrap_or("")),
                        app.cfg.fmt_local(updated),
                        s["id"].as_str().unwrap_or("")
                    ),
                );
            }
            0
        }
        "tasks" => cmd_tasks(app, &rest),
        "cron" => cmd_cron(app, &rest),
        "skills" => cmd_skills(app, &rest),
        "memory" => cmd_memory(app, &rest),
        "mcp" => cmd_mcp(app, &rest),
        "browser" => cmd_browser(app, &rest),
        "backup" => cmd_backup(app, &rest),
        "restore" => cmd_restore(app, &rest),
        "update" => {
            let result = {
                let _guard = StderrGuard::new();
                backup::update(&app.cfg, &app.secrets, &app.db, &app.paths, &rest)
            };
            match result {
                Ok(v) => {
                    if has_json(&rest) {
                        print_json(&v);
                    } else {
                        print_update(&v);
                    }
                    0
                }
                Err(e) => {
                    eprintln!(
                        "{}",
                        ui::error_box("UPDATE_FAILED", &log::current_trace(), None, &e)
                    );
                    3
                }
            }
        }
        "eval" => {
            let suite = rest
                .iter()
                .find(|a| !a.starts_with("--"))
                .map(|s| s.as_str())
                .unwrap_or("all");
            let v = {
                let _guard = StderrGuard::new();
                learning::run_eval(&app.cfg, &app.secrets, &app.db, &app.paths, suite)
            };
            if has_json(&rest) {
                print_json(&v);
            } else {
                print_eval("Eval learning", &v);
            }
            if v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
                0
            } else {
                3
            }
        }
        "learn" => {
            let rows = learning::ledger(&app.db, 30);
            if has_json(&rest) {
                print_json(&Value::Array(rows));
                return 0;
            }
            if rows.is_empty() {
                empty_state(
                    "Belum ada catatan learning.",
                    "Learning berjalan otomatis setelah tugas selesai.",
                );
            }
            for row in &rows {
                let decision = row["decision"].as_str().unwrap_or("");
                let icon = match decision {
                    "promoted" => ui::green("✓"),
                    "rejected" | "rollback" => ui::red("✗"),
                    _ => ui::amber("○"),
                };
                list_row(
                    &icon,
                    &format!(
                        "{} {} — {}",
                        row["kind"].as_str().unwrap_or(""),
                        row["target"].as_str().unwrap_or(""),
                        status_label(decision)
                    ),
                    &format!(
                        "{} · {}",
                        app.cfg.fmt_local(row["ts_ms"].as_i64().unwrap_or(0)),
                        clip(row["detail"].as_str().unwrap_or(""), 80)
                    ),
                );
            }
            0
        }
        other => {
            LogRecord::new(
                "error",
                "cli",
                "CLI_UNKNOWN_COMMAND",
                format!("perintah tidak dikenal: {}", other),
            )
            .hint("jalankan `neko help`")
            .emit();
            eprintln!("Perintah tidak dikenal: {}\nJalankan `neko help`.", other);
            2
        }
    }
}

fn print_doctor(report: &Value) {
    crate::outln!("{}", ui::green("Doctor NekoAgent"));
    let checks = report
        .get("checks")
        .and_then(|c| c.as_array())
        .cloned()
        .unwrap_or_default();
    for c in &checks {
        let status = c.get("status").and_then(|v| v.as_str()).unwrap_or("?");
        let optional = c.get("opsional").and_then(|v| v.as_bool()).unwrap_or(false);
        let icon = match status {
            "siap" => ui::green("✓"),
            "belum_diatur" if optional => ui::gray("○"),
            "belum_diatur" => ui::amber("○"),
            "tidak_didukung" => ui::gray("–"),
            _ => ui::red("✗"),
        };
        let label = c
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| c.get("name").and_then(|v| v.as_str()).unwrap_or(""));
        list_row(
            &icon,
            label,
            c.get("dampak").and_then(|v| v.as_str()).unwrap_or(""),
        );
        // Perbaikan hanya untuk yang rusak / penting belum diatur;
        // opsional yang belum diatur tidak membanjiri layar.
        if status == "rusak" || (status == "belum_diatur" && !optional) {
            if let Some(fix) = c.get("perbaikan").and_then(|v| v.as_str()) {
                if fix != "-" {
                    crate::outln!(
                        "{}",
                        ui::wrap(&format!("→ {}", fix), ui::term_width(), "    ")
                    );
                }
            }
        }
    }
    if let Some(r) = report.get("ringkasan") {
        crate::outln!(
            "{}",
            ui::gray(&format!(
                "{} cek: {} siap · {} rusak · {} belum diatur · {} tidak didukung",
                r["total"], r["siap"], r["rusak"], r["belum_diatur"], r["tidak_didukung"]
            ))
        );
    }
    if let Some(k) = report.get("kesimpulan").and_then(|v| v.as_str()) {
        let rusak = report["ringkasan"]["rusak"].as_u64().unwrap_or(0);
        crate::outln!(
            "{} {}",
            if rusak > 0 {
                ui::red("✗")
            } else {
                ui::green("✓")
            },
            k
        );
    }
    crate::outln!(
        "{}",
        ui::gray("Detail tiap cek: `neko logs --component doctor`")
    );
}

fn print_eval(title: &str, v: &Value) {
    let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
    crate::outln!(
        "{} {} — {}/{} lulus (suite {})",
        if ok { ui::green("✓") } else { ui::red("✗") },
        title,
        v["passed"],
        v["total"],
        v["suite"].as_str().unwrap_or("all")
    );
    if let Some(cases) = v.get("cases").and_then(|c| c.as_array()) {
        for case in cases {
            let passed = case["passed"].as_bool().unwrap_or(false);
            if passed && !narrow() {
                continue; // layar lebar pun cukup ringkasan; gagal selalu tampil
            }
            if passed {
                continue;
            }
            list_row(
                &ui::red("✗"),
                case["id"].as_str().unwrap_or(""),
                &format!(
                    "{} · {}",
                    case["category"].as_str().unwrap_or(""),
                    clip(case["input"].as_str().unwrap_or(""), 70)
                ),
            );
        }
    }
    if v["judge_used"].as_bool().unwrap_or(false) {
        crate::outln!(
            "{}",
            ui::gray("Judge provider ikut menilai (sinyal kedua).")
        );
    }
}

fn print_update(v: &Value) {
    match v["status"].as_str().unwrap_or("") {
        "terbaru" => crate::outln!(
            "{} Sudah versi terbaru ({})",
            ui::green("✓"),
            v["current"].as_str().unwrap_or("?")
        ),
        "tersedia" => {
            crate::outln!(
                "{} Update tersedia: {} → {}",
                ui::amber("○"),
                v["current"].as_str().unwrap_or("?"),
                v["version"].as_str().unwrap_or("?")
            );
            if let Some(notes) = v["notes"].as_str() {
                if !notes.is_empty() {
                    crate::outln!("{}", ui::wrap(notes, ui::term_width(), "  "));
                }
            }
            crate::outln!("  Pasang dengan `neko update`.");
        }
        "terpasang" => {
            crate::outln!(
                "{} Update terpasang: {} → {}",
                ui::green("✓"),
                v["current"].as_str().unwrap_or("?"),
                v["version"].as_str().unwrap_or("?")
            );
            if v["restart_required"].as_bool().unwrap_or(false) {
                crate::outln!("  Restart gateway agar versi baru jalan: `neko gateway restart`");
            }
        }
        other => crate::outln!("Update: {}", status_label(other)),
    }
}

fn cmd_browser(app: &App, args: &[String]) -> i32 {
    match args
        .iter()
        .find(|a| !a.starts_with("--"))
        .map(|s| s.as_str())
    {
        Some("status") => {
            let r = browser::browser_tool(
                &app.cfg,
                &app.paths,
                &json!({"action": "status"}),
                &mut |_, _, _| false,
            );
            if has_json(args) {
                crate::outln!("{}", r.output);
            } else if let Ok(v) = serde_json::from_str::<Value>(&r.output) {
                if v["open"].as_bool().unwrap_or(false) {
                    list_row(
                        &ui::green("●"),
                        &format!("Browser terbuka ({})", v["engine"].as_str().unwrap_or("?")),
                        v["url"].as_str().unwrap_or(""),
                    );
                } else {
                    empty_state(
                        "Browser belum terbuka.",
                        v["hint"]
                            .as_str()
                            .unwrap_or("Aksi navigate akan membukanya."),
                    );
                }
            } else {
                crate::outln!("{}", r.output);
            }
            if r.ok {
                0
            } else {
                3
            }
        }
        Some("doctor") | None => {
            let report = {
                let _guard = StderrGuard::new();
                browser::doctor(&app.cfg, &app.paths)
            };
            if has_json(args) {
                print_json(&report);
                return 0;
            }
            crate::outln!("{}", ui::green("Doctor browser"));
            list_row(
                "•",
                "Mesin utama",
                &format!(
                    "{} (cadangan {})",
                    report["primary_engine"].as_str().unwrap_or("?"),
                    report["fallback_engine"].as_str().unwrap_or("?")
                ),
            );
            let mut any_found = false;
            if let Some(engines) = report["engines"].as_array() {
                for e in engines {
                    let found = e["found"].as_bool().unwrap_or(false);
                    any_found |= found;
                    list_row(
                        &if found {
                            ui::green("✓")
                        } else {
                            ui::gray("○")
                        },
                        e["engine"].as_str().unwrap_or("?"),
                        if found {
                            e["version"].as_str().unwrap_or("")
                        } else {
                            e["hint"].as_str().unwrap_or("tidak ditemukan")
                        },
                    );
                }
            }
            let fixture = &report["cdp_contract_fixture"];
            if fixture["ok"].as_bool().unwrap_or(false) {
                crate::outln!("{} Tes CDP lokal lulus", ui::green("✓"));
            } else if any_found {
                crate::outln!(
                    "{} Tes CDP lokal gagal: {}",
                    ui::red("✗"),
                    clip(fixture["error"].as_str().unwrap_or("lihat log"), 100)
                );
            } else {
                empty_state(
                    "Tidak ada binary browser; hanya web fetch statis yang jalan.",
                    "Pasang Obscura/Chromium atau set path di config [browser].",
                );
            }
            0
        }
        Some(other) => {
            LogRecord::new(
                "error",
                "cli",
                "CLI_UNKNOWN_SUBCOMMAND",
                format!("subperintah browser tidak dikenal: {}", other),
            )
            .hint("pakai: neko browser [status|doctor]")
            .emit();
            eprintln!("Pakai: neko browser [status|doctor] [--json]");
            2
        }
    }
}

fn cmd_dashboard(app: &App, args: &[String]) -> i32 {
    match app.cfg.dashboard_url() {
        Some(url) => {
            if !dashboard_token_ok(app) {
                empty_state(
                    "Dashboard aktif tapi token belum diatur, jadi belum jalan.",
                    "Isi token acak min. 12 karakter di secrets.toml (NEKO_DASHBOARD_TOKEN) atau `neko setup` bagian dashboard.",
                );
                return 2;
            }
            crate::outln!("Dashboard: {}", ui::cyan(&url));
            if gateway_running(&app.paths)
                && dashboard::bind_state(app.cfg.dashboard.port) != "bound"
            {
                crate::outln!(
                    "{}",
                    ui::amber(
                        "Port dashboard belum terikat — dashboard belum jalan; cek log gateway."
                    )
                );
            }
            if !gateway_running(&app.paths) {
                crate::outln!(
                    "{}",
                    ui::amber("Gateway mati — jalankan `neko gateway start` dulu.")
                );
            }
            if args.iter().any(|a| a == "--open") {
                if android::open_url(&url) {
                    crate::outln!("Membuka di browser…");
                } else {
                    crate::outln!("Tidak bisa membuka otomatis; salin URL di atas.");
                }
            }
            0
        }
        None => {
            empty_state(
                "Dashboard belum aktif.",
                "Aktifkan di chat dengan `/settings dashboard on`, lalu `neko gateway restart`.",
            );
            2
        }
    }
}

fn cmd_status(app: &App) -> i32 {
    let report = setup::activation_report(&app.cfg, &app.secrets);
    let model = app
        .cfg
        .provider_for_role("brain")
        .map(|p| ui::display_model(&p.name, &p.model))
        .unwrap_or_else(|| "belum diatur".into());
    if narrow() {
        crate::outln!("{} NekoAgent v{}", ui::green("◆"), VERSION);
        list_row("•", "Model", &model);
    } else {
        crate::outln!(
            "{}",
            ui::header(
                VERSION,
                &model,
                &app.cfg.power.gateway_mode,
                android::battery_percent(),
                "utama",
                None
            )
        );
    }
    list_row(
        "•",
        "Aktivasi",
        status_label(report.get("state").and_then(|s| s.as_str()).unwrap_or("?")),
    );
    let skipped = app.cfg.skipped_sections();
    if !skipped.is_empty() {
        list_row("•", "Belum diatur", &skipped.join(", "));
    }
    let running = gateway_running(&app.paths);
    list_row(
        &if running {
            ui::green("●")
        } else {
            ui::gray("○")
        },
        "Gateway",
        &format!(
            "{} · mode {}{}",
            if running { "jalan" } else { "mati" },
            app.cfg.gateway_mode_label(),
            gateway_pid(&app.paths)
                .filter(|_| running)
                .map(|pid| format!(" · pid {}", pid))
                .unwrap_or_default()
        ),
    );
    if let Some(url) = app.cfg.dashboard_url() {
        list_row(
            "•",
            "Dashboard",
            &dashboard_status_line_bound(
                running,
                dashboard_token_ok(app),
                &url,
                dashboard::bind_state(app.cfg.dashboard.port) == "bound",
            ),
        );
    }
    let unknown = store::unknown_intents(&app.db);
    if !unknown.is_empty() {
        crate::outln!(
            "{}",
            ui::red(&ui::wrap(
                &format!(
                    "⚠ {} aksi hasil tidak diketahui — periksa sebelum mengulang aksi itu",
                    unknown.len()
                ),
                ui::term_width(),
                "",
            ))
        );
    }
    let errors = log::read_logs(
        &app.paths.logs(),
        &LogFilter {
            errors_only: true,
            limit: 5,
            ..Default::default()
        },
    );
    if !errors.is_empty() {
        crate::outln!("\n{}", ui::red("Error terakhir:"));
        for e in &errors {
            crate::outln!("{}", human_log_line(app, e));
        }
        crate::outln!(
            "{}",
            ui::gray(&ui::wrap(
                "Detail: `neko logs --errors`",
                ui::term_width(),
                ""
            ))
        );
    }
    0
}

/// Baris log manusiawi: jam lokal, ikon level, komponen, kode, pesan.
fn human_log_line(app: &App, rec: &LogRecord) -> String {
    let icon = match rec.level.as_str() {
        "error" | "fatal" => ui::red("✗"),
        "warn" => ui::amber("⚠"),
        "info" => ui::cyan("•"),
        _ => ui::gray("·"),
    };
    let head = format!(
        "{} {} {} {}",
        icon,
        app.cfg.fmt_local_time(rec.ts_ms),
        rec.component,
        rec.code
    );
    let w = ui::term_width();
    if narrow() || head.chars().count() + 3 + rec.message.chars().count() > w {
        format!("{}\n{}", clip(&head, w), ui::wrap(&rec.message, w, "    "))
    } else {
        format!("{} — {}", head, rec.message)
    }
}

fn cmd_config(app: &App, args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("path") => {
            crate::outln!("{}", app.paths.config().display());
            0
        }
        Some("show") | None => match toml::to_string_pretty(&app.cfg) {
            Ok(t) => {
                crate::out!("{}", t);
                0
            }
            Err(e) => {
                LogRecord::new(
                    "error",
                    "cli",
                    "CONFIG_SHOW_FAILED",
                    "gagal menampilkan config",
                )
                .cause(e.to_string())
                .emit();
                2
            }
        },
        Some(other) => {
            LogRecord::new(
                "error",
                "cli",
                "CLI_UNKNOWN_SUBCOMMAND",
                format!("subperintah config tidak dikenal: {}", other),
            )
            .hint("pakai: neko config [show|path]")
            .emit();
            eprintln!("Pakai: neko config [show|path]");
            2
        }
    }
}

fn print_provider_test(p: &config::ProviderCfg, v: &Value) {
    crate::outln!(
        "{} {} · {}",
        ui::green("◆"),
        ui::green(&p.name),
        ui::display_model(&p.name, &p.model)
    );
    let cap_label = |k: &str| -> String {
        match k {
            "tool_calling" => "tool calling".into(),
            "models_list" => "daftar model".into(),
            "model_listed" => "model terdaftar".into(),
            "streaming" => "streaming".into(),
            "vision" => "vision".into(),
            "transcription" => "transkripsi".into(),
            "text_to_speech" => "text-to-speech".into(),
            "embedding" => "embedding".into(),
            other => other.replace('_', " "),
        }
    };
    if let Some(caps) = v["capabilities"].as_object() {
        if caps.is_empty() {
            empty_state(
                "  Belum ada hasil kemampuan.",
                "Periksa koneksi dan API key.",
            );
        }
        for (name, cap) in caps {
            let status = cap["status"].as_str().unwrap_or("unknown");
            let icon = match status {
                "supported" => ui::green("✓"),
                "unsupported" => ui::red("✗"),
                _ => ui::amber("○"),
            };
            let status_id = match status {
                "supported" => "didukung",
                "unsupported" => "tidak didukung",
                _ => "belum diketahui",
            };
            list_row(
                &icon,
                &cap_label(name),
                &format!(
                    "{} · {}",
                    status_id,
                    clip(cap["detail"].as_str().unwrap_or(""), 80)
                ),
            );
        }
    }
    if let Some(errors) = v["errors"].as_array() {
        for e in errors {
            crate::outln!(
                "{}",
                ui::wrap(
                    &format!(
                        "✗ {}: {}",
                        e["step"].as_str().unwrap_or("tes"),
                        clip(e["message"].as_str().unwrap_or("gagal"), 120)
                    ),
                    ui::term_width(),
                    "  "
                )
            );
        }
    }
    if v["cached"].as_bool().unwrap_or(false) {
        crate::outln!(
            "{}",
            ui::gray("  (hasil cache; --deep untuk tes ulang penuh)")
        );
    }
}

fn cmd_provider(app: &mut App, args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("list") | None => {
            if app.cfg.providers.is_empty() {
                empty_state(
                    "Belum ada custom provider.",
                    "Jalankan `neko setup` untuk menambah provider.",
                );
            }
            for p in &app.cfg.providers {
                list_row(
                    &ui::green("●"),
                    &format!("{} · {}", p.name, ui::display_model(&p.name, &p.model)),
                    &format!(
                        "{} · {} · peran {}",
                        p.protocol,
                        p.base_url,
                        p.roles.join(",")
                    ),
                );
            }
            0
        }
        Some("add") => {
            // neko provider add <name> <protocol> <base_url> <model> [roles]
            if args.len() < 5 {
                eprintln!("Pakai: neko provider add <nama> <protokol> <base_url> <model> [roles]");
                return 2;
            }
            let roles = args
                .get(5)
                .map(|r| r.split(',').map(|s| s.trim().to_string()).collect())
                .unwrap_or_else(|| config::ProviderCfg::default().roles);
            let p = config::ProviderCfg {
                api_key_env: format!(
                    "NEKO_PROVIDER_{}_KEY",
                    args[1].to_uppercase().replace('-', "_")
                ),
                name: args[1].clone(),
                protocol: args[2].clone(),
                base_url: args[3].clone(),
                model: args[4].clone(),
                roles,
                ..Default::default()
            };
            app.cfg.providers.retain(|x| x.name != p.name);
            app.cfg.providers.push(p);
            match config::save_config(&app.paths, &app.cfg) {
                Ok(()) => {
                    crate::outln!("Provider ditambah. Simpan API key di secrets.toml sebagai kunci yang ditunjuk api_key_env, lalu `neko provider test`.");
                    0
                }
                Err(e) => {
                    eprintln!("{}", e);
                    2
                }
            }
        }
        Some("test") => {
            if app.cfg.providers.is_empty() {
                empty_state(
                    "Belum ada provider untuk dites.",
                    "Jalankan `neko setup` dulu.",
                );
                return 2;
            }
            let deep = args.iter().any(|a| a == "--deep");
            let mut all_ok = true;
            let mut reports = vec![];
            for p in &app.cfg.providers {
                let key = app.secrets.get(&p.api_key_env);
                let sh: Vec<(String, String)> = p
                    .secret_headers
                    .iter()
                    .filter_map(|h| {
                        app.secrets
                            .get(&format!("{}:{}", p.name, h))
                            .map(|v| (h.clone(), v))
                    })
                    .collect();
                let v = {
                    let _guard = StderrGuard::new();
                    provider::probe(p, key.as_deref(), &sh, &app.db, deep)
                };
                let tc = v["capabilities"]["tool_calling"]["status"]
                    .as_str()
                    .or_else(|| v["tool_calling"]["status"].as_str())
                    .unwrap_or("unknown");
                if tc != "supported" {
                    all_ok = false;
                }
                if has_json(args) {
                    reports.push(json!({"name": p.name, "model": p.model, "report": v}));
                } else {
                    print_provider_test(p, &v);
                }
            }
            if has_json(args) {
                print_json(&Value::Array(reports));
            }
            if all_ok {
                0
            } else {
                3
            }
        }
        _ => {
            eprintln!("Pakai: neko provider list|add|test");
            2
        }
    }
}

fn set_model_tested(app: &mut App, model: &str) -> i32 {
    let Some(p) = app.cfg.provider_for_role("brain").cloned() else {
        eprintln!("Belum ada provider.");
        return 2;
    };
    let mut test_cfg = p.clone();
    test_cfg.model = model.to_string();
    let key = app.secrets.get(&p.api_key_env);
    let report = {
        let _quiet = ui::NoEchoGuard::enter_keep_queue();
        let spinner = ui::Spinner::start("mengetes model");
        let r = provider::probe(&test_cfg, key.as_deref(), &[], &app.db, false);
        drop(spinner);
        r
    };
    ui::clear_line();
    let tc = report["capabilities"]["tool_calling"]["status"]
        .as_str()
        .unwrap_or("unknown");
    if let Some(pr) = app.cfg.providers.iter_mut().find(|x| x.name == p.name) {
        pr.model = model.to_string();
    }
    if let Err(e) = config::save_config(&app.paths, &app.cfg) {
        eprintln!("Model TIDAK tersimpan: {}", e);
        return 3;
    }
    let (_saved, proven, msg) = model_save_report(tc);
    crate::outln!("{} {}", msg, ui::cyan(&ui::display_model(&p.name, model)));
    if proven {
        0
    } else {
        3
    }
}

fn parse_manual_model(input: &str) -> Option<String> {
    let v = input.trim();
    if v.is_empty() || v.chars().any(|c| c.is_whitespace()) {
        None
    } else {
        Some(v.to_string())
    }
}
fn prompt_manual_model(current: &str) -> Option<String> {
    crate::out!(
        "Ketik model manual (Enter = tetap {}): ",
        if current.is_empty() { "-" } else { current }
    );
    let _ = std::io::stdout().flush();
    let line = ui::read_line_unbuffered()?;
    parse_manual_model(&line)
}

fn cmd_model(app: &mut App, args: &[String]) -> i32 {
    if let Some(m) = args.first() {
        return set_model_tested(app, m);
    }
    let Some(p) = app.cfg.provider_for_role("brain").cloned() else {
        crate::outln!("Model belum diatur. Jalankan `neko setup`.");
        return 2;
    };
    if !std::io::stdin().is_terminal() {
        crate::outln!("{} ({})", ui::display_model(&p.name, &p.model), p.protocol);
        return 0;
    }
    let key = app.secrets.get(&p.api_key_env);
    // Fetch timeout pendek + spinner; gagal/kosong -> ketik manual.
    match ui::fetch_models(&p, key.as_deref()) {
        Ok(models) if !models.is_empty() => match ui::pick_model(&models, &p.model, &p.name) {
            Some(model) if model != p.model => set_model_tested(app, &model),
            Some(_) => {
                crate::outln!(
                    "Model aktif: {}",
                    ui::cyan(&ui::display_model(&p.name, &p.model))
                );
                0
            }
            None => {
                crate::outln!(
                    "Dibatalkan. Model aktif: {}",
                    ui::cyan(&ui::display_model(&p.name, &p.model))
                );
                0
            }
        },
        Ok(_) => {
            crate::outln!("Daftar model kosong dari provider.");
            match prompt_manual_model(&p.model) {
                Some(m) if m != p.model => set_model_tested(app, &m),
                _ => {
                    crate::outln!(
                        "Model aktif: {}",
                        ui::cyan(&ui::display_model(&p.name, &p.model))
                    );
                    0
                }
            }
        }
        Err(e) => {
            eprintln!("Gagal mengambil daftar model: {}", e.message);
            match prompt_manual_model(&p.model) {
                Some(m) if m != p.model => set_model_tested(app, &m),
                _ => {
                    crate::outln!(
                        "Model aktif: {}",
                        ui::cyan(&ui::display_model(&p.name, &p.model))
                    );
                    3
                }
            }
        }
    }
}

fn gateway_pid_path(paths: &Paths) -> std::path::PathBuf {
    paths.home.join("gateway.pid")
}
fn gateway_pid(paths: &Paths) -> Option<i32> {
    std::fs::read_to_string(gateway_pid_path(paths))
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .filter(|pid| *pid > 0)
}
/// Proses benar-benar hidup DAN memang gateway neko (bukan pid daur ulang).
fn gateway_alive(pid: i32) -> bool {
    #[cfg(unix)]
    {
        if unsafe { libc::kill(pid, 0) } != 0 {
            return false;
        }
        // Bila cmdline terbaca, pastikan ini `neko gateway run`.
        if let Ok(cmd) = std::fs::read(format!("/proc/{}/cmdline", pid)) {
            if !cmd.is_empty() {
                let text = String::from_utf8_lossy(&cmd).replace('\0', " ");
                return text.contains("gateway");
            }
        }
        true
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}
fn gateway_running(paths: &Paths) -> bool {
    // Flock adalah kebenaran singleton; pid file bisa basi/daur ulang.
    gateway_flock_held(paths)
}
fn dashboard_token_ok(app: &App) -> bool {
    app.secrets
        .get(&app.cfg.dashboard.token_env)
        .map(|t| t.len() >= 12)
        .unwrap_or(false)
}
fn print_gateway_where(app: &App) {
    if let Some(url) = app.cfg.dashboard_url() {
        if dashboard_token_ok(app) {
            crate::outln!("Dashboard: {}", ui::cyan(&url));
        } else {
            crate::outln!(
                "{}",
                ui::amber(
                    "Dashboard aktif tapi token belum diatur (min. 12 karakter di secrets.toml) — dashboard tidak dimulai."
                )
            );
        }
    }
    if app.cfg.telegram.enabled {
        crate::outln!("Telegram: aktif");
    }
}

fn cmd_gateway_start(app: &mut App) -> i32 {
    if gateway_running(&app.paths) {
        crate::outln!(
            "{} Gateway sudah jalan (pid {}, mode {}).",
            ui::green("●"),
            gateway_pid(&app.paths).unwrap_or(0),
            app.cfg.gateway_mode_label()
        );
        print_gateway_where(app);
        return 0;
    }
    // Pid file basi (proses mati) dibersihkan supaya tidak menipu status.
    let _ = std::fs::remove_file(gateway_pid_path(&app.paths));
    let _ = std::fs::remove_file(app.paths.home.join("gateway.sock"));
    let exe = std::env::current_exe().unwrap_or_else(|_| "neko".into());
    let mut child = match std::process::Command::new(exe)
        .arg("gateway")
        .arg("run")
        .env("NEKO_HOME", &app.paths.home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            LogRecord::new(
                "error",
                "gateway",
                "GATEWAY_START_FAILED",
                "gagal memulai gateway",
            )
            .cause(e.to_string())
            .emit();
            eprintln!("Gagal memulai gateway: {}", e);
            return 3;
        }
    };
    let pid = child.id() as i32;
    // Verifikasi benar-benar hidup: socket menjawab, atau proses bertahan
    // melewati masa tenggang awal dengan pid file yang cocok. Proses yang
    // langsung mati = gagal, bukan "jalan".
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let grace = std::time::Instant::now() + std::time::Duration::from_millis(1500);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                LogRecord::new(
                    "error",
                    "gateway",
                    "GATEWAY_START_DIED",
                    format!("gateway langsung mati (exit {:?})", status.code()),
                )
                .hint("periksa `neko logs --errors --component gateway`")
                .emit();
                if gateway_pid(&app.paths) == Some(pid) {
                    let _ = std::fs::remove_file(gateway_pid_path(&app.paths));
                }
                eprintln!(
                    "{}",
                    ui::error_box(
                        "GATEWAY_START_DIED",
                        &log::current_trace(),
                        None,
                        "Gateway langsung mati saat start. Periksa `neko logs --errors --component gateway`."
                    )
                );
                return 3;
            }
            Ok(None) => {}
            Err(e) => {
                LogRecord::new(
                    "error",
                    "gateway",
                    "GATEWAY_START_FAILED",
                    "gagal memeriksa proses gateway",
                )
                .cause(e.to_string())
                .emit();
                return 3;
            }
        }
        if gateway_socket_req(app, &json!({"op": "status"})).is_some() {
            break;
        }
        if std::time::Instant::now() > grace
            && gateway_alive(pid)
            && gateway_pid(&app.paths) == Some(pid)
        {
            break;
        }
        if std::time::Instant::now() > deadline {
            LogRecord::new(
                "error",
                "gateway",
                "GATEWAY_START_TIMEOUT",
                "gateway tidak menjawab socket dalam 5 detik",
            )
            .hint("periksa `neko logs --errors --component gateway`")
            .emit();
            eprintln!(
                "{}",
                ui::error_box(
                    "GATEWAY_START_TIMEOUT",
                    &log::current_trace(),
                    None,
                    "Gateway tidak kunjung hidup. Periksa `neko logs --errors --component gateway`."
                )
            );
            return 3;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    crate::outln!(
        "{} Gateway jalan (pid {}, mode {}).",
        ui::green("●"),
        pid,
        app.cfg.gateway_mode_label()
    );
    print_gateway_where(app);
    0
}

fn cmd_gateway_stop(app: &mut App) -> i32 {
    let Some(pid) = gateway_pid(&app.paths).filter(|p| gateway_alive(*p)) else {
        let _ = std::fs::remove_file(gateway_pid_path(&app.paths));
        crate::outln!("{} Gateway tidak jalan.", ui::gray("○"));
        return 0;
    };
    #[cfg(unix)]
    unsafe {
        libc::kill(pid, libc::SIGTERM);
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while gateway_alive(pid) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if gateway_alive(pid) {
        #[cfg(unix)]
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while gateway_alive(pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    let _ = std::fs::remove_file(gateway_pid_path(&app.paths));
    let _ = std::fs::remove_file(app.paths.home.join("gateway.sock"));
    if gateway_alive(pid) {
        eprintln!("Gateway (pid {}) tidak mau berhenti.", pid);
        return 3;
    }
    crate::outln!("Gateway dihentikan (pid {}).", pid);
    0
}

fn cmd_gateway(app: &mut App, args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("start") => cmd_gateway_start(app),
        Some("run") => run_gateway(app),
        Some("stop") => cmd_gateway_stop(app),
        Some("restart") => {
            let code = cmd_gateway_stop(app);
            if code != 0 {
                return code;
            }
            cmd_gateway_start(app)
        }
        Some("status") | None => {
            let running = gateway_running(&app.paths);
            list_row(
                &if running {
                    ui::green("●")
                } else {
                    ui::gray("○")
                },
                "Gateway",
                &format!(
                    "{} · mode {}{}",
                    if running { "jalan" } else { "mati" },
                    app.cfg.gateway_mode_label(),
                    gateway_pid(&app.paths)
                        .filter(|_| running)
                        .map(|pid| format!(" · pid {}", pid))
                        .unwrap_or_default()
                ),
            );
            if let Some(url) = app.cfg.dashboard_url() {
                if dashboard_token_ok(app) {
                    list_row(
                        "•",
                        "Dashboard",
                        &dashboard_status_line_bound(
                            running,
                            true,
                            &url,
                            dashboard::bind_state(app.cfg.dashboard.port) == "bound",
                        ),
                    );
                } else {
                    list_row("•", "Dashboard", "aktif, token belum diatur — belum jalan");
                }
            } else {
                list_row("•", "Dashboard", "mati (aktifkan: /settings dashboard on)");
            }
            list_row(
                "•",
                "Telegram",
                &if app.cfg.telegram.enabled {
                    match crate::telegram::gateway_state(&app.db).as_deref() {
                        Some("running") => "aktif, polling jalan".to_string(),
                        Some(st) if st.starts_with("stopped") => {
                            "aktif, polling berhenti".to_string()
                        }
                        Some(st) => format!("aktif, {}", st.replace('_', " ")),
                        None => "aktif".to_string(),
                    }
                } else {
                    "mati".to_string()
                },
            );
            if !running {
                crate::outln!("  Jalankan dengan `neko gateway start`.");
            }
            0
        }
        _ => {
            eprintln!("Pakai: neko gateway start|stop|restart|status");
            2
        }
    }
}

fn run_gateway(app: &mut App) -> i32 {
    let _gateway_lock = match try_gateway_lock(&app.paths.home.join("gateway.lock")) {
        Ok(f) => f,
        Err(e) => {
            eprintln!(
                "Gateway sudah jalan (flock gateway.lock dipegang proses lain): {}",
                e
            );
            LogRecord::new(
                "error",
                "gateway",
                "GATEWAY_ALREADY_RUNNING",
                "gateway kedua ditolak flock singleton",
            )
            .emit();
            return 3;
        }
    };
    let stop = AtomicBool::new(false);
    let _ = std::fs::write(gateway_pid_path(&app.paths), std::process::id().to_string());
    scheduler::power_lease_acquire(&app.cfg, "gateway");
    LogRecord::new(
        "info",
        "gateway",
        "GATEWAY_START",
        format!("gateway mulai mode {}", app.cfg.power.gateway_mode),
    )
    .emit();
    crate::outln!("Gateway jalan (mode {}).", app.cfg.gateway_mode_label());
    print_gateway_where(app);
    // dashboard thread
    if app.cfg.features.dashboard && app.cfg.dashboard.enabled {
        let cfg = app.cfg.clone();
        let paths = Paths {
            home: app.paths.home.clone(),
        };
        let db = app.db.clone();
        std::thread::spawn(move || {
            let secrets = Secrets::load(&paths);
            let stop2 = AtomicBool::new(false);
            dashboard::run_dashboard(&cfg, &secrets, &db, &paths, &stop2);
        });
    }
    // scheduler thread: cron/heartbeat/queue tick
    {
        let paths = Paths {
            home: app.paths.home.clone(),
        };
        let db = app.db.clone();
        std::thread::spawn(move || loop {
            // Config dimuat ulang tiap tick: perubahan /settings (mis. mode
            // Hemat) berlaku tanpa restart gateway.
            let cfg = config::load_config(&paths);
            let secrets = Secrets::load(&paths);
            let _ = scheduler::tick(&cfg, &secrets, &db, &paths);
            let secs = match cfg.power.gateway_mode.as_str() {
                "reliable" => 20,
                "battery_saver" => 900,
                _ => 120,
            };
            std::thread::sleep(std::time::Duration::from_secs(secs));
        });
    }
    // local socket for CLI (unix)
    #[cfg(unix)]
    {
        let sock = app.paths.home.join("gateway.sock");
        let _ = std::fs::remove_file(&sock);
        if let Ok(listener) = std::os::unix::net::UnixListener::bind(&sock) {
            let db = app.db.clone();
            let cfg = app.cfg.clone();
            let paths = Paths {
                home: app.paths.home.clone(),
            };
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    match stream {
                        Ok(mut s) => {
                            // One JSON request per line; do not wait for EOF.
                            let mut buf = String::new();
                            {
                                let mut reader =
                                    std::io::BufReader::new(s.try_clone().unwrap_or_else(|_| {
                                        std::os::unix::net::UnixStream::pair().unwrap().0
                                    }));
                                let _ = reader.read_line(&mut buf);
                            }
                            let req: Value = serde_json::from_str(&buf).unwrap_or(json!({}));
                            let resp = handle_socket_req(&cfg, &db, &paths, &req);
                            let _ = s.write_all(resp.to_string().as_bytes());
                        }
                        Err(e) => LogRecord::new(
                            "error",
                            "gateway",
                            "CLI_SOCKET_ACCEPT_FAILED",
                            "gagal menerima koneksi socket CLI",
                        )
                        .cause(e.to_string())
                        .emit(),
                    }
                }
            });
        } else {
            LogRecord::new(
                "error",
                "gateway",
                "CLI_SOCKET_BIND_FAILED",
                "gagal bind socket lokal gateway",
            )
            .hint("CLI akan memakai database langsung (recovery)")
            .emit();
        }
    }
    if app.cfg.telegram.enabled {
        telegram::run_gateway(&app.cfg, &app.secrets, &app.db, &app.paths, &stop);
    } else {
        LogRecord::new(
            "warn",
            "gateway",
            "TELEGRAM_DISABLED",
            "Telegram belum diaktifkan; gateway hanya cron/heartbeat/dashboard",
        )
        .hint("aktifkan lewat `neko setup`")
        .emit();
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
    }
    scheduler::power_lease_release(&app.cfg, "gateway");
    LogRecord::new("info", "gateway", "GATEWAY_STOP", "gateway berhenti").emit();
    0
}

fn handle_socket_req(cfg: &Config, db: &store::Db, paths: &Paths, req: &Value) -> Value {
    match req.get("op").and_then(|o| o.as_str()).unwrap_or("") {
        "status" => {
            json!({"ok": true, "state": cfg.activation_state(), "mode": cfg.power.gateway_mode})
        }
        "logs" => {
            let f = LogFilter {
                errors_only: req.get("errors").and_then(|v| v.as_bool()).unwrap_or(false),
                limit: 50,
                ..Default::default()
            };
            json!({"ok": true, "logs": log::read_logs(&paths.logs(), &f).iter()
                .map(|r| serde_json::to_value(r).unwrap_or(json!({}))).collect::<Vec<_>>()})
        }
        "tasks" => json!({"ok": true, "unknown": store::unknown_intents(db)}),
        other => {
            LogRecord::new(
                "warn",
                "gateway",
                "CLI_SOCKET_UNKNOWN_OP",
                format!("op socket tidak dikenal: {}", other),
            )
            .emit();
            json!({"ok": false, "error": "op tidak dikenal"})
        }
    }
}

/// Ask the running gateway over its local Unix socket (one JSON line).
fn gateway_socket_req(app: &App, req: &Value) -> Option<Value> {
    use std::os::unix::net::UnixStream;
    let sock = app.paths.home.join("gateway.sock");
    let mut stream = UnixStream::connect(&sock).ok()?;
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(3)));
    stream.write_all(format!("{}\n", req).as_bytes()).ok()?;
    let mut line = String::new();
    std::io::BufReader::new(stream).read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}

/// Auto-start gateway according to mode: Andal always, Campuran when Telegram
/// is enabled, Hemat never (periodic wake only). Failure is logged, CLI
/// continues with direct DB access (recovery path).
fn ensure_gateway(app: &App) {
    let mode = app.cfg.power.gateway_mode.as_str();
    let want = mode == "reliable" || (mode == "mixed" && app.cfg.telegram.enabled);
    if !want {
        return;
    }
    if gateway_socket_req(app, &json!({"op": "status"})).is_some() {
        return;
    }
    match std::env::current_exe() {
        Ok(exe) => {
            match std::process::Command::new(exe)
                .args(["gateway", "start"])
                .env("NEKO_HOME", &app.paths.home)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                Ok(_) => LogRecord::new(
                    "info",
                    "gateway",
                    "GATEWAY_AUTOSTART",
                    format!("gateway auto-start mode {}", mode),
                )
                .emit(),
                Err(e) => LogRecord::new(
                    "error",
                    "gateway",
                    "GATEWAY_AUTOSTART_FAILED",
                    "gagal auto-start gateway; CLI memakai database langsung",
                )
                .cause(e.to_string())
                .emit(),
            }
        }
        Err(e) => LogRecord::new(
            "error",
            "gateway",
            "GATEWAY_AUTOSTART_FAILED",
            "path executable tidak diketahui",
        )
        .cause(e.to_string())
        .emit(),
    }
}

fn cmd_logs(app: &App, args: &[String]) -> i32 {
    let mut filter = LogFilter {
        limit: 100,
        ..Default::default()
    };
    let mut follow = false;
    let mut json_out = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--errors" => filter.errors_only = true,
            "--follow" | "-f" => follow = true,
            "--json" => json_out = true,
            "--component" => {
                i += 1;
                filter.component = args.get(i).cloned();
            }
            "--task" => {
                i += 1;
                filter.task = args.get(i).cloned();
            }
            "--session" => {
                i += 1;
                filter.session = args.get(i).cloned();
            }
            "--limit" => {
                i += 1;
                filter.limit = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(100);
            }
            other => {
                eprintln!("Opsi logs tidak dikenal: {}", other);
                return 2;
            }
        }
        i += 1;
    }
    let mut seen = 0i64;
    let mut cursor: Option<log::LogCursor> = None;
    loop {
        let records = if follow {
            match &mut cursor {
                None => {
                    let recs = log::read_logs(&app.paths.logs(), &filter);
                    cursor = Some(log::LogCursor::at_end(&app.paths.logs()));
                    recs
                }
                Some(c) => log::read_logs_after(&app.paths.logs(), &filter, c),
            }
        } else {
            log::read_logs(&app.paths.logs(), &filter)
        };
        let mut printed = 0usize;
        for r in &records {
            if json_out {
                crate::outln!("{}", serde_json::to_string(r).unwrap_or_default());
            } else {
                crate::outln!("{}", human_log_line(app, r));
                if let Some(h) = &r.hint {
                    if !h.is_empty() && h != "-" {
                        crate::outln!(
                            "{}",
                            ui::wrap(&format!("→ {}", h), ui::term_width(), "    ")
                        );
                    }
                }
            }
            printed += 1;
            seen = seen.max(r.ts_ms);
        }
        if printed == 0 && !follow && !json_out {
            empty_state(
                if filter.errors_only {
                    "Tidak ada error tercatat. Bagus."
                } else {
                    "Belum ada log yang cocok."
                },
                "Log lengkap ada di folder logs; coba longgarkan filter.",
            );
        }
        if !follow {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    0
}

fn cmd_tasks(app: &App, args: &[String]) -> i32 {
    let rows: Vec<(String, String, String, i64, i64, i64)> = {
        let conn = app.db.lock().unwrap();
        let mut stmt = match conn.prepare(
            "SELECT id,status,goal,tokens_in,tokens_out,created_ms FROM tasks ORDER BY created_ms DESC LIMIT 30",
        ) {
            Ok(s) => s,
            Err(e) => {
                LogRecord::new("error", "cli", "TASKS_READ_FAILED", "gagal membaca tugas")
                    .cause(e.to_string())
                    .emit();
                return 3;
            }
        };
        let rows = match stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
            ))
        }) {
            Ok(it) => it.flatten().collect(),
            Err(_) => vec![],
        };
        rows
    };
    if has_json(args) {
        print_json(&Value::Array(
            rows.iter()
                .map(|r| {
                    json!({"id": r.0, "status": r.1, "goal": r.2,
                           "tokens_in": r.3, "tokens_out": r.4, "created_ms": r.5})
                })
                .collect(),
        ));
        return 0;
    }
    if rows.is_empty() {
        empty_state(
            "Belum ada tugas.",
            "Jalankan tugas dengan `neko run \"…\"` atau chat.",
        );
    }
    for row in &rows {
        let icon = match row.1.as_str() {
            "completed" => ui::green("✓"),
            "failed" => ui::red("✗"),
            "paused" => ui::amber("○"),
            _ => ui::cyan("●"),
        };
        list_row(
            &icon,
            &clip(&row.2, 70),
            &format!(
                "{} · {} · {} token · {}",
                status_label(&row.1),
                app.cfg.fmt_local(row.5),
                row.3 + row.4,
                row.0
            ),
        );
    }
    0
}

fn cmd_cron(app: &App, args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("list") | None => {
            let jobs = scheduler::list_cron(&app.db);
            if has_json(args) {
                print_json(&Value::Array(jobs));
                return 0;
            }
            if jobs.is_empty() {
                empty_state(
                    "Belum ada jadwal cron.",
                    "Tambah: `neko cron add pagi \"daily 08:00\" -- ringkas hari ini`",
                );
            }
            for j in &jobs {
                let next = j["next_run_ms"].as_i64();
                list_row(
                    &if j["enabled"].as_bool().unwrap_or(false) {
                        ui::green("●")
                    } else {
                        ui::gray("○")
                    },
                    &format!(
                        "{} · {}",
                        j["name"].as_str().unwrap_or(""),
                        j["schedule"].as_str().unwrap_or("")
                    ),
                    &format!(
                        "{} · berikutnya {} · {}",
                        status_label(j["status"].as_str().unwrap_or("")),
                        next.map(|n| app.cfg.fmt_local(n))
                            .unwrap_or_else(|| "-".into()),
                        clip(j["payload"]["goal"].as_str().unwrap_or(""), 60)
                    ),
                );
            }
            0
        }
        Some("add") => {
            // neko cron add <name> <schedule...> -- <goal>
            if args.len() < 4 {
                eprintln!(
                    "Pakai: neko cron add <nama> \"@every 30m|daily 08:00|cron ...\" -- <tujuan>"
                );
                return 2;
            }
            let sep = args.iter().position(|a| a == "--").unwrap_or(args.len());
            let schedule = args[2..sep].join(" ");
            let goal = if sep < args.len() {
                args[sep + 1..].join(" ")
            } else {
                String::new()
            };
            match scheduler::add_cron_tz(
                &app.db,
                &args[1],
                &schedule,
                "task",
                &json!({"goal": goal}),
                "coalesce",
                app.cfg.timezone_offset_ms(),
            ) {
                Ok(id) => {
                    crate::outln!(
                        "{} Jadwal '{}' ditambah ({})",
                        ui::green("✓"),
                        args[1],
                        schedule
                    );
                    crate::outln!("  id {}", ui::gray(&id));
                    if !gateway_running(&app.paths) {
                        crate::outln!(
                            "{}",
                            ui::amber("Gateway mati — jadwal jalan setelah `neko gateway start`.")
                        );
                    }
                    0
                }
                Err(e) => {
                    eprintln!(
                        "{}",
                        ui::error_box("CRON_ADD_FAILED", &log::current_trace(), None, &e)
                    );
                    2
                }
            }
        }
        Some("remove") => {
            if let Some(id) = args.get(1) {
                if scheduler::remove_cron(&app.db, id) {
                    crate::outln!("Cron dihapus.");
                    0
                } else {
                    eprintln!("Cron tidak ditemukan.");
                    2
                }
            } else {
                eprintln!("Pakai: neko cron remove <id>");
                2
            }
        }
        _ => {
            eprintln!("Pakai: neko cron list|add|remove");
            2
        }
    }
}

fn cmd_skills(app: &App, args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("list") | None => {
            let found = skills::discover(&app.paths, &app.db);
            if has_json(args) {
                print_json(&Value::Array(found));
                return 0;
            }
            if found.is_empty() {
                empty_state(
                    "Belum ada skill.",
                    "Skill dibuat lewat learning otomatis atau folder skills.",
                );
            }
            for s in &found {
                list_row(
                    "•",
                    &format!("{} v{}", s["name"].as_str().unwrap_or(""), s["version"]),
                    &format!(
                        "{} · {}",
                        status_label(s["status"].as_str().unwrap_or("")),
                        clip(s["description"].as_str().unwrap_or(""), 80)
                    ),
                );
            }
            0
        }
        Some("approve") => match args.get(1) {
            Some(name) => match skills::approve_review(&app.paths, &app.db, name) {
                Ok(_) => {
                    crate::outln!(
                        "{} Skill '{}' disetujui manusia dan aktif.",
                        ui::green("✓"),
                        name
                    );
                    0
                }
                Err(e) => {
                    eprintln!("{}", e);
                    2
                }
            },
            None => {
                eprintln!("Pakai: neko skills approve <nama>");
                2
            }
        },
        Some("show") => match args.get(1) {
            Some(name) => match skills::load(&app.paths, name) {
                Ok(body) => {
                    crate::outln!("{}", body);
                    0
                }
                Err(e) => {
                    eprintln!("{}", e);
                    2
                }
            },
            None => {
                eprintln!("Pakai: neko skills show <nama>");
                2
            }
        },
        Some("test") => {
            let v = {
                let _guard = StderrGuard::new();
                learning::run_eval(&app.cfg, &app.secrets, &app.db, &app.paths, "regression")
            };
            if has_json(args) {
                print_json(&v);
            } else {
                print_eval("Tes skills (regresi)", &v);
            }
            if v["ok"].as_bool().unwrap_or(false) {
                0
            } else {
                3
            }
        }
        _ => {
            eprintln!("Pakai: neko skills list|show|test|approve <nama>");
            2
        }
    }
}

fn cmd_memory(app: &App, args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("search") => {
            let q = args[1..].join(" ");
            if q.trim().is_empty() {
                eprintln!("Pakai: neko memory search <kata kunci>");
                return 2;
            }
            let found = memory::search(&app.db, &q, 20);
            if found.is_empty() {
                empty_state(
                    &format!("Tidak ada memori cocok dengan \"{}\".", q),
                    "Coba kata kunci lain, atau lihat `neko memory show`.",
                );
            }
            for m in &found {
                list_row(
                    "•",
                    &clip(m["content"].as_str().unwrap_or(""), 90),
                    &format!(
                        "{}/{}",
                        m["layer"].as_str().unwrap_or(""),
                        m["trust"].as_str().unwrap_or("")
                    ),
                );
            }
            0
        }
        Some("show") | None => {
            let core = memory::core_blocks(&app.db, &app.paths, &app.cfg);
            if core.trim().is_empty() {
                empty_state(
                    "Memori inti masih kosong.",
                    "Isi SOUL.md / USER.md / MEMORY.md di folder data, atau chat saja — learning mencatat otomatis.",
                );
            } else {
                crate::outln!("{}", core);
            }
            0
        }
        Some("approve-core") => match memory::approve_core(&app.db, &app.paths) {
            Ok(n) => {
                crate::outln!(
                    "{} {} file memori inti disetujui (hash ter-pin).",
                    ui::green("✓"),
                    n
                );
                0
            }
            Err(e) => {
                eprintln!("Gagal menyetujui memori inti: {}", e);
                2
            }
        },
        Some("forget") => {
            let yes = args.iter().any(|a| a == "--yes" || a == "-y");
            let q = args[1..]
                .iter()
                .filter(|a| *a != "--yes" && *a != "-y")
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            if q.trim().is_empty() {
                eprintln!("Pakai: neko memory forget <kata> [--yes] (query kosong ditolak)");
                return 2;
            }
            let r = memory::forget_guarded(&app.db, &q, yes);
            if r["needs_confirmation"].as_bool().unwrap_or(false) {
                eprintln!("{} memori cocok dengan \"{}\". Hapus massal butuh konfirmasi: ulangi dengan --yes.", r["matches"], q);
                return 2;
            }
            let n = r["deleted"].as_i64().unwrap_or(0);
            if n == 0 {
                empty_state(
                    &format!("Tidak ada memori cocok dengan \"{}\" untuk dilupakan.", q),
                    "",
                );
            } else {
                crate::outln!("{} {} memori dilupakan.", ui::green("✓"), n);
            }
            0
        }
        _ => {
            eprintln!("Pakai: neko memory search|show|forget|approve-core");
            2
        }
    }
}

#[allow(clippy::blocks_in_conditions)]
fn cmd_mcp(app: &mut App, args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("list") | None => {
            let v = mcp::list_servers(&app.cfg, &app.db);
            if has_json(args) {
                print_json(&v);
                return 0;
            }
            let servers = v["servers"].as_array().cloned().unwrap_or_default();
            if servers.is_empty() {
                empty_state(
                    "Belum ada server MCP.",
                    "Tambah: `neko mcp add <nama> <command…>` atau `--url <url>`.",
                );
            }
            for srv in &servers {
                let frozen = srv["frozen"].as_bool().unwrap_or(false);
                list_row(
                    &if frozen {
                        ui::red("✗")
                    } else if srv["enabled"].as_bool().unwrap_or(false) {
                        ui::green("●")
                    } else {
                        ui::gray("○")
                    },
                    &format!(
                        "{} · {}",
                        srv["name"].as_str().unwrap_or(""),
                        srv["transport"].as_str().unwrap_or("")
                    ),
                    &format!(
                        "{}{} · tool disetujui {}/{}",
                        if frozen {
                            "DIBEKUKAN (definisi berubah) · "
                        } else {
                            ""
                        },
                        clip(
                            srv["url"]
                                .as_str()
                                .filter(|u| !u.is_empty())
                                .unwrap_or_else(|| srv["command"].as_str().unwrap_or("")),
                            50
                        ),
                        srv["tools_approved"],
                        srv["tools_discovered"]
                    ),
                );
            }
            0
        }
        Some("unfreeze") => match (args.get(1), args.get(2)) {
            (Some(name), Some(hash)) => match mcp::unfreeze_reviewed(&app.db, name, hash) {
                Ok(()) => {
                    crate::outln!("{} Server MCP '{}' dicairkan; hash yang ditinjau ter-pin. Jalankan discover untuk menyetujui tool lagi.", ui::green("✓"), name);
                    0
                }
                Err(e) => {
                    eprintln!("{}", e);
                    2
                }
            },
            _ => {
                eprintln!("Pakai: neko mcp unfreeze <server> <hash-definisi-yang-sudah-ditinjau>");
                2
            }
        },
        Some("test") => match args.get(1) {
            Some(name) => {
                let discovered = {
                    let _guard = StderrGuard::new();
                    mcp::discover(&app.cfg, &app.secrets, &app.db, name)
                };
                match discovered {
                    Ok(v) => {
                        if has_json(args) {
                            print_json(&v);
                            return 0;
                        }
                        if v["frozen"].as_bool().unwrap_or(false) {
                            crate::outln!(
                                "{} Server '{}' DIBEKUKAN: {}",
                                ui::red("✗"),
                                name,
                                v["message"].as_str().unwrap_or("definisi tool berubah")
                            );
                            crate::outln!("  Tinjau perubahan, lalu perbarui pinned_tools_hash untuk mencairkan.");
                            return 3;
                        }
                        let tools = v["tools"].as_array().cloned().unwrap_or_default();
                        crate::outln!(
                            "{} Server '{}' jalan — {} tool ditemukan",
                            ui::green("✓"),
                            name,
                            tools.len()
                        );
                        if tools.is_empty() {
                            empty_state("  Server tidak menawarkan tool apa pun.", "");
                        }
                        for t in &tools {
                            let approved = t["approved"].as_bool().unwrap_or(false);
                            list_row(
                                &if approved {
                                    ui::green("✓")
                                } else {
                                    ui::gray("○")
                                },
                                t["name"].as_str().unwrap_or(""),
                                &format!(
                                    "{} · {}",
                                    if approved {
                                        "disetujui"
                                    } else {
                                        "belum disetujui"
                                    },
                                    clip(t["description"].as_str().unwrap_or(""), 70)
                                ),
                            );
                        }
                        0
                    }
                    Err(e) => {
                        eprintln!(
                            "{}",
                            ui::error_box("MCP_DISCOVER_FAILED", &log::current_trace(), None, &e)
                        );
                        3
                    }
                }
            }
            None => {
                eprintln!("Pakai: neko mcp test <server>");
                2
            }
        },
        Some("add") => {
            // neko mcp add <nama> <command...>  |  neko mcp add <nama> --url https://...
            let name = match args.get(1) {
                Some(n) => n.clone(),
                None => {
                    eprintln!(
                        "Pakai: neko mcp add <nama> <command...> | neko mcp add <nama> --url <url>"
                    );
                    return 2;
                }
            };
            if app.cfg.mcp_servers.iter().any(|m| m.name == name) {
                eprintln!(
                    "{}",
                    ui::error_box(
                        "MCP_ALREADY_EXISTS",
                        &log::current_trace(),
                        None,
                        &format!("MCP server '{}' sudah ada", name)
                    )
                );
                return 2;
            }
            let mut srv = config::McpServerCfg {
                name: name.clone(),
                ..Default::default()
            };
            if args.get(2).map(|a| a.as_str()) == Some("--url") {
                srv.transport = "http".into();
                srv.url = args.get(3).cloned().unwrap_or_default();
                if srv.url.is_empty() {
                    eprintln!("Pakai: neko mcp add <nama> --url <url>");
                    return 2;
                }
            } else if args.len() > 2 {
                srv.command = args[2].clone();
                srv.args = args[3..].to_vec();
            } else {
                eprintln!("Pakai: neko mcp add <nama> <command...>");
                return 2;
            }
            app.cfg.mcp_servers.push(srv);
            app.cfg.tools.mcp = true;
            match config::save_config(&app.paths, &app.cfg) {
                Ok(()) => {
                    crate::outln!(
                        "MCP server '{}' ditambah. Pinning hash tool: `neko mcp test {}`",
                        name,
                        name
                    );
                    0
                }
                Err(e) => {
                    eprintln!(
                        "{}",
                        ui::error_box("MCP_ADD_FAILED", &log::current_trace(), None, &e)
                    );
                    3
                }
            }
        }
        _ => {
            eprintln!("Pakai: neko mcp list|add|test");
            2
        }
    }
}

#[allow(clippy::blocks_in_conditions)]
fn cmd_backup(app: &App, args: &[String]) -> i32 {
    let mut out: Option<std::path::PathBuf> = None;
    let mut include_secrets = false;
    let mut passphrase: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                i += 1;
                out = args.get(i).map(std::path::PathBuf::from);
            }
            "--include-secrets" => include_secrets = true,
            "--passphrase" => {
                i += 1;
                passphrase = args.get(i).cloned();
            }
            _ => {}
        }
        i += 1;
    }
    let res = {
        let _guard = StderrGuard::new();
        backup::backup(
            &app.cfg,
            &app.secrets,
            &app.db,
            &app.paths,
            out.as_deref(),
            include_secrets,
            passphrase.as_deref(),
        )
    };
    match res {
        Ok(v) => {
            if has_json(args) {
                print_json(&v);
                return 0;
            }
            let files = v["manifest"]["files"]
                .as_array()
                .map(|a| a.len())
                .unwrap_or(0);
            crate::outln!("{} Backup selesai", ui::green("✓"));
            list_row("•", "File", v["path"].as_str().unwrap_or(""));
            list_row(
                "•",
                "Ukuran",
                &format!(
                    "{} · {} file{} {}",
                    human_bytes(v["size"].as_u64().unwrap_or(0)),
                    files,
                    if v["manifest"]["encrypted"].as_bool().unwrap_or(false) {
                        " · terenkripsi"
                    } else {
                        ""
                    },
                    if v["manifest"]["include_secrets"].as_bool().unwrap_or(false) {
                        "· termasuk secrets — simpan aman!"
                    } else {
                        "· tanpa secrets"
                    }
                ),
            );
            0
        }
        Err(e) => {
            eprintln!(
                "{}",
                ui::error_box("BACKUP_FAILED", &log::current_trace(), None, &e)
            );
            3
        }
    }
}
#[allow(clippy::blocks_in_conditions)]
fn cmd_restore(app: &App, args: &[String]) -> i32 {
    let file = args
        .iter()
        .enumerate()
        .find(|(i, a)| !a.starts_with("--") && (*i == 0 || args[i - 1] != "--passphrase"))
        .map(|(_, a)| a);
    let dry = args.iter().any(|a| a == "--dry-run");
    let passphrase = args
        .iter()
        .position(|a| a == "--passphrase")
        .and_then(|i| args.get(i + 1))
        .cloned();
    match file {
        Some(f) => match {
            let _guard = StderrGuard::new();
            backup::restore(
                &app.cfg,
                &app.secrets,
                &app.db,
                &app.paths,
                std::path::Path::new(f),
                dry,
                passphrase.as_deref(),
            )
        } {
            Ok(v) => {
                if has_json(args) {
                    print_json(&v);
                    return 0;
                }
                if dry {
                    crate::outln!(
                        "{} Dry-run lulus: {} file terverifikasi, tidak ada yang diubah.",
                        ui::green("✓"),
                        v["files_verified"]
                    );
                    crate::outln!("  Restore sungguhan: `neko restore {}`", f);
                } else {
                    crate::outln!(
                        "{} Restore selesai: {} file terverifikasi dan dipulihkan.",
                        ui::green("✓"),
                        v["files_verified"]
                    );
                    crate::outln!(
                        "  Restart gateway agar state baru dipakai: `neko gateway restart`"
                    );
                }
                0
            }
            Err(e) => {
                eprintln!(
                    "{}",
                    ui::error_box("RESTORE_FAILED", &log::current_trace(), None, &e)
                );
                3
            }
        },
        None => {
            eprintln!("Pakai: neko restore <file> [--dry-run]");
            2
        }
    }
}

fn approval_choice(line: &str) -> i32 {
    match line.trim().to_lowercase().as_str() {
        "1" | "y" | "yes" | "ya" => 1,
        "2" | "selamanya" | "always" => 2,
        _ => 0,
    }
}
fn approval_prompt(summary: &str, risk: &str, _hash: &str) -> i32 {
    // 1 = sekali, 2 = selamanya, 0 = tolak
    if !std::io::stdin().is_terminal() {
        LogRecord::new(
            "warn",
            "cli",
            "APPROVAL_NON_TTY_DENIED",
            "approval diminta di non-TTY; ditolak aman",
        )
        .field("action", summary.to_string())
        .emit();
        return 0;
    }
    crate::outln!("\n{}", ui::approval_box(summary, risk));
    let line = if ui::tui_active() {
        let mut editor = ui::LineEditor::new();
        editor.alt_screen = true;
        editor.status = ui::tui_status();
        match editor.read_line(&format!("{} ", ui::amber("Pilih [1/2/3]:"))) {
            Some(l) => l,
            None => return 0,
        }
    } else {
        let _echo = ui::EchoGuard::enter();
        crate::out!("{} ", ui::amber("Pilih [1/2/3]:"));
        let _ = std::io::stdout().flush();
        let Some(line) = ui::read_line_unbuffered() else {
            return 0;
        };
        line
    };
    let choice = approval_choice(&line);
    LogRecord::new(
        "info",
        "cli",
        if choice > 0 {
            "APPROVAL_GRANTED"
        } else {
            "APPROVAL_DENIED"
        },
        format!("approval CLI: {}", summary),
    )
    .emit();
    choice
}

/// State tampilan satu turn: spinner, stream markdown, teks yang sudah
/// tampil sejak tool terakhir. Dimiliki bersama callback; spinner berhenti
/// di semua jalur — diambil+distop eksplisit di finish/approval, dan Drop
/// ui::Spinner menutup jalur panic/unwind saat state ini ikut ter-drop.
struct TurnState {
    spinner: Option<ui::Spinner>,
    md: ui::MarkdownStream,
    streamed: String,
    json_mode: bool,
}
impl TurnState {
    fn stop_spinner(&mut self) {
        if let Some(sp) = self.spinner.take() {
            let _ = sp.stop();
        }
    }
    fn start_spinner(&mut self, label: &str) {
        if !self.json_mode && std::io::stdout().is_terminal() && self.spinner.is_none() {
            self.spinner = Some(ui::Spinner::start(label));
        }
    }
    /// Cetak sisa baris terakhir stream (tanpa newline penutup) — tidak hilang.
    fn flush_tail(&mut self) {
        let tail = self.md.finish();
        if !tail.is_empty() {
            crate::out!("{}", tail);
            let _ = std::io::stdout().flush();
        }
    }
    /// Akhir turn sukses/error/interupsi: spinner mati, ekor stream tercetak,
    /// jawaban final hanya dicetak bila belum tampil (tidak dobel).
    fn finish(&mut self, out: &agent::TaskOutcome) {
        self.stop_spinner();
        if self.json_mode {
            return;
        }
        self.flush_tail();
        if out.status != "completed" {
            return;
        }
        let shown = self.streamed.trim_end();
        let full = out.text.trim_end();
        if full.is_empty() {
            if shown.is_empty() {
                crate::outln!("{}", ui::gray("(tidak ada jawaban)"));
            }
        } else if shown.is_empty() {
            // Provider non-streaming: jawaban belum tampil sama sekali.
            crate::outln!("{}", ui::render_markdown(full));
        } else if full.len() > shown.len() && full.starts_with(shown) {
            // Stream terpotong di tengah: cetak kekurangannya saja.
            let rest = full[shown.len()..].trim_start_matches('\n');
            if !rest.is_empty() {
                crate::outln!("{}", ui::render_markdown(rest));
            }
        }
        // Selain itu jawaban sudah tampil penuh lewat stream: jangan dobel.
    }
}

fn make_callbacks(
    db: &store::Db,
    yes: bool,
    json_mode: bool,
) -> (
    agent::AgentCallbacks,
    std::rc::Rc<std::cell::RefCell<TurnState>>,
) {
    make_callbacks_over(db, yes, json_mode, None)
}
fn make_callbacks_over(
    db: &store::Db,
    yes: bool,
    json_mode: bool,
    over: Option<agent::OverState>,
) -> (
    agent::AgentCallbacks,
    std::rc::Rc<std::cell::RefCell<TurnState>>,
) {
    use std::cell::RefCell;
    use std::collections::HashSet;
    use std::rc::Rc;
    let state = Rc::new(RefCell::new(TurnState {
        spinner: None,
        md: ui::MarkdownStream::new(),
        streamed: String::new(),
        json_mode,
    }));
    state.borrow_mut().start_spinner("berpikir");
    let st1 = state.clone();
    let st2 = state.clone();
    let st3 = state.clone();
    let tool_start: Rc<RefCell<Option<std::time::Instant>>> = Rc::new(RefCell::new(None));
    let ts = tool_start.clone();
    let always: Rc<RefCell<HashSet<String>>> = Rc::new(RefCell::new(HashSet::new()));
    let db_approve = db.clone();
    let cb = agent::AgentCallbacks {
        on_delta: Box::new(move |d| {
            let mut st = st1.borrow_mut();
            if st.json_mode {
                return;
            }
            st.stop_spinner();
            st.streamed.push_str(d);
            let out = st.md.push(d);
            if !out.is_empty() {
                crate::out!("{}", out);
                let _ = std::io::stdout().flush();
            }
        }),
        on_tool: Box::new(move |label, status| {
            let mut st = st2.borrow_mut();
            if st.json_mode {
                return;
            }
            st.stop_spinner();
            st.flush_tail();
            match status {
                "running" => {
                    // Satu kartu per tool: baris berjalan tidak dicetak
                    // permanen (dulu dobel dengan kartu selesai), label
                    // tool tampil di spinner sampai kartu final tercetak.
                    st.streamed.clear();
                    *ts.borrow_mut() = Some(std::time::Instant::now());
                    st.start_spinner(label);
                }
                "ok" => {
                    let dur = ts.borrow_mut().take().map(|t| t.elapsed());
                    crate::outln!("{}", ui::tool_card(true, label, dur));
                    st.start_spinner("berpikir");
                }
                _ => {
                    let dur = ts.borrow_mut().take().map(|t| t.elapsed());
                    crate::outln!("{}", ui::tool_card(false, label, dur));
                    st.start_spinner("berpikir");
                }
            }
            let _ = std::io::stdout().flush();
        }),
        approve: Box::new(move |summary, risk, hash| {
            if yes {
                return true;
            }
            if over.as_ref().map(|o| o.active()).unwrap_or(false) {
                return true; // /over aktif: tanpa minta izin (deny list tetap di tools)
            }
            if always.borrow().contains(hash) {
                return true;
            }
            // Spinner berhenti + ekor stream tercetak SEBELUM kotak approval,
            // supaya prompt tidak ditimpa animasi.
            {
                let mut st = st3.borrow_mut();
                st.stop_spinner();
                st.flush_tail();
            }
            let choice = approval_prompt(summary, risk, hash);
            st3.borrow_mut().start_spinner("melanjutkan");
            match choice {
                1 => true,
                2 => {
                    always.borrow_mut().insert(hash.to_string());
                    // DB yang sama (bukan store::open baru yang me-reset
                    // tugas running) + label agar /permissions terbaca.
                    store::record_always_label(&db_approve, hash, summary);
                    crate::agent::record_always_approval(&db_approve, hash);
                    true
                }
                _ => false,
            }
        }),
    };
    (cb, state)
}

fn cmd_run(app: &mut App, args: &[String]) -> i32 {
    ensure_gateway(app);
    let json_mode = has_json(args);
    let yes = args.iter().any(|a| a == "--yes" || a == "-y");
    let mut goal_parts: Vec<String> = vec![];
    for a in args {
        if !a.starts_with("--") && a != "-y" {
            goal_parts.push(a.clone());
        }
    }
    let mut goal = goal_parts.join(" ");
    if goal.is_empty() && !std::io::stdin().is_terminal() {
        let mut buf = String::new();
        let _ = std::io::stdin().read_to_string(&mut buf);
        goal = buf.trim().to_string();
    }
    if goal.is_empty() {
        LogRecord::new("error", "cli", "RUN_EMPTY_GOAL", "neko run tanpa perintah")
            .hint("neko run \"tugas\" atau pipe stdin")
            .emit();
        eprintln!("Pakai: neko run \"perintah\" [--json] [--yes]");
        return 2;
    }
    // Interupsi basi dari turn/proses sebelumnya tidak meracuni tugas ini.
    agent::INTERRUPT.store(false, Ordering::SeqCst);
    reset_ctrl_c_count();
    let session = store::create_session(&app.db, None, &util::truncate(&goal, 60), "main");
    let (mut cb, turn) = make_callbacks(&app.db, yes, json_mode);
    let out = {
        // Log warn/error tidak bocor ke terminal/JSON selama tugas jalan.
        let _guard = StderrGuard::new();
        let _quiet = ui::NoEchoGuard::enter();
        agent::run_task(agent::RunTask {
            cfg: &app.cfg,
            secrets: &app.secrets,
            db: &app.db,
            paths: &app.paths,
            session_id: &session,
            goal: &goal,
            channel: "cli",
            telegram_chat_id: 0,
            cb: &mut cb,
            external_interrupt: None,
        })
    };
    agent::INTERRUPT.store(false, Ordering::SeqCst);
    reset_ctrl_c_count();
    // Spinner mati + jawaban tercetak sekali (stream atau final, bukan dua-duanya).
    turn.borrow_mut().finish(&out);
    drop(cb);
    drop(turn);
    if json_mode {
        crate::outln!(
            "{}",
            json!({"task_id": out.task_id, "session_id": session, "status": out.status,
            "text": out.text, "error_code": out.error_code, "trace_id": out.trace_id, "exit_code": out.exit_code})
        );
    } else if out.status == "paused" {
        crate::outln!("\n{}", ui::amber(&out.text));
    } else if out.status != "completed" {
        ui::clear_line();
        eprintln!(
            "\n{}",
            ui::error_box(
                out.error_code.as_deref().unwrap_or("TASK_FAILED"),
                &out.trace_id,
                None,
                &out.text
            )
        );
    }
    out.exit_code
}

/// /settings: tampilkan dan UBAH pengaturan sungguhan (tersimpan ke
/// config.toml). Contoh: /settings gateway hemat, /settings nama Sari,
/// /settings dashboard on|off, heartbeat|learning|notifikasi on|off.
fn cmd_settings(app: &mut App, arg: Option<&str>) {
    let arg = arg.unwrap_or("").trim();
    if arg.is_empty() {
        crate::outln!("{}", ui::green("Pengaturan"));
        list_row("•", "Nama kamu", app.cfg.user_label());
        list_row("•", "Mode gateway", app.cfg.gateway_mode_label());
        list_row(
            "•",
            "Dashboard",
            &app.cfg.dashboard_url().unwrap_or_else(|| "mati".into()),
        );
        list_row(
            "•",
            "Heartbeat",
            if app.cfg.features.heartbeat {
                "on"
            } else {
                "off"
            },
        );
        list_row(
            "•",
            "Learning",
            if app.cfg.features.learning {
                "on"
            } else {
                "off"
            },
        );
        list_row(
            "•",
            "Notifikasi",
            if app.cfg.notifications.enabled {
                "on"
            } else {
                "off"
            },
        );
        let skipped = app.cfg.skipped_sections();
        if !skipped.is_empty() {
            list_row("•", "Belum diatur", &skipped.join(", "));
        }
        crate::outln!(
            "{}",
            ui::gray(
                "Ubah: /settings gateway hemat|andal|campuran · nama <nama> · dashboard|heartbeat|learning|notifikasi on|off"
            )
        );
        return;
    }
    let (key, value) = match arg.split_once(' ') {
        Some((k, v)) => (k.trim().to_lowercase(), v.trim().to_string()),
        None => (arg.to_lowercase(), String::new()),
    };
    let on_off = |v: &str| -> Option<bool> {
        match v.to_lowercase().as_str() {
            "on" | "aktif" | "ya" | "true" | "1" => Some(true),
            "off" | "mati" | "nonaktif" | "false" | "0" => Some(false),
            _ => None,
        }
    };
    let mut note = String::new();
    let changed: Option<String> = match key.as_str() {
        "gateway" | "mode" => {
            if app.cfg.set_gateway_mode(&value) {
                note = "Berlaku untuk tick gateway berikutnya (tanpa restart).".into();
                Some(format!("Mode gateway: {}", app.cfg.gateway_mode_label()))
            } else {
                None
            }
        }
        "nama" | "name" => {
            if value.is_empty() {
                None
            } else {
                app.cfg.agent.user_name = value.clone();
                Some(format!("Nama kamu: {}", value))
            }
        }
        "dashboard" => on_off(&value).map(|on| {
            app.cfg.features.dashboard = on;
            app.cfg.dashboard.enabled = on;
            note = if on && !dashboard_token_ok(app) {
                "Token dashboard belum diatur (min. 12 karakter di secrets.toml) — dashboard belum jalan sampai token diisi, lalu `neko gateway restart`.".into()
            } else if on {
                format!(
                    "URL {} — restart gateway agar dashboard jalan: `neko gateway restart`",
                    app.cfg.dashboard_url().unwrap_or_default()
                )
            } else {
                "Restart gateway agar dashboard berhenti.".into()
            };
            format!("Dashboard: {}", if on { "on" } else { "off" })
        }),
        "heartbeat" => on_off(&value).map(|on| {
            app.cfg.features.heartbeat = on;
            format!("Heartbeat: {}", if on { "on" } else { "off" })
        }),
        "learning" => on_off(&value).map(|on| {
            app.cfg.features.learning = on;
            format!("Learning: {}", if on { "on" } else { "off" })
        }),
        "notifikasi" | "notify" => on_off(&value).map(|on| {
            app.cfg.notifications.enabled = on;
            format!("Notifikasi: {}", if on { "on" } else { "off" })
        }),
        _ => None,
    };
    match changed {
        Some(msg) => match config::save_config(&app.paths, &app.cfg) {
            Ok(()) => {
                crate::outln!("{} {}", ui::green("✓"), msg);
                if !note.is_empty() {
                    crate::outln!("  {}", ui::gray(&note));
                }
            }
            Err(e) => {
                // Kembalikan ke config tersimpan supaya tampilan tidak bohong.
                app.cfg = config::load_config(&app.paths);
                eprintln!("Gagal menyimpan pengaturan: {}", e);
            }
        },
        None => {
            crate::outln!(
                "Tidak dikenali: /settings {} — contoh: /settings gateway hemat",
                arg
            );
        }
    }
}

/// /permissions: daftar izin selamanya (aksi persis) dan cabut dengan
/// nomor/prefix hash/all. Izin config permissions.allow tidak diubah di sini.
fn cmd_permissions(app: &mut App, arg: Option<&str>) {
    let arg = arg.unwrap_or("").trim();
    let list = store::list_always_approvals(&app.db);
    let selector = arg
        .strip_prefix("revoke ")
        .or_else(|| arg.strip_prefix("cabut "))
        .or_else(|| arg.strip_prefix("hapus "))
        .map(|v| v.trim());
    if let Some(sel) = selector {
        match store::resolve_always_selector(&list, sel) {
            Ok(hashes) => {
                let mut revoked = 0;
                for h in &hashes {
                    if store::revoke_always_approval(&app.db, h) {
                        revoked += 1;
                    }
                }
                crate::outln!("{} {} izin selamanya dicabut.", ui::green("✓"), revoked);
            }
            Err(e) => crate::outln!("Tidak bisa mencabut: {}", e),
        }
        return;
    }
    if !arg.is_empty() && arg != "list" && arg != "daftar" {
        crate::outln!("Pakai: /permissions · /permissions revoke <nomor|prefix-hash|all>");
        return;
    }
    if list.is_empty() {
        empty_state(
            "Tidak ada izin selamanya.",
            "Izin selamanya hanya untuk aksi persis yang pernah kamu setujui.",
        );
    }
    for (i, v) in list.iter().enumerate() {
        let label = v["label"].as_str().unwrap_or("");
        let hash = v["hash"].as_str().unwrap_or("");
        list_row(
            &format!("{}.", i + 1),
            if label.is_empty() {
                "(tanpa label)"
            } else {
                label
            },
            &format!(
                "hash {} · {} · cabut: /permissions revoke {}",
                &hash[..hash.len().min(12)],
                app.cfg.fmt_local(v["granted_ms"].as_i64().unwrap_or(0)),
                i + 1
            ),
        );
    }
    if !app.cfg.permissions.allow.is_empty() {
        crate::outln!(
            "{}",
            ui::gray(&format!(
                "Izin config permissions.allow (tidak diubah di sini): {}",
                app.cfg.permissions.allow.join(", ")
            ))
        );
    }
}

fn cmd_chat(app: &mut App, _args: &[String]) -> i32 {
    ensure_gateway(app);
    // first run opens setup
    if !app.paths.config().exists() && std::io::stdin().is_terminal() {
        crate::outln!("{}", ui::green("NekoAgent setup"));
        let _ = setup::run_setup(&mut app.cfg, &mut app.secrets, &app.paths, &[]);
        app.cfg = config::load_config(&app.paths);
        app.secrets = Secrets::load(&app.paths);
    }
    let model = app
        .cfg
        .provider_for_role("brain")
        .map(|p| ui::display_model(&p.name, &p.model))
        .unwrap_or_else(|| "belum diatur — /settings".into());
    // Resume sesi CLI terakhir; sesi baru hanya bila belum ada / /new.
    let resumed = store::cli_session_resume(&app.db);
    let mut session = match &resumed {
        Some(id) => id.clone(),
        None => store::create_session(&app.db, None, "utama", "main"),
    };
    store::cli_session_remember(&app.db, &session);
    let over = agent::OverState::new();
    let alt = ui::AltScreen::enter();
    if alt.active() {
        // TUI full-screen Header D: garis atas NEKO AGENT, area chat
        // scroll, prompt di atas statusline. Keluar: riwayat shell kembali.
    } else if narrow() {
        crate::outln!("{} NekoAgent v{}", ui::green("◆"), VERSION);
        list_row("•", "Model", &model);
        list_row("•", "Gateway", app.cfg.gateway_mode_label());
    } else {
        crate::outln!(
            "{}",
            ui::header(
                VERSION,
                &model,
                &app.cfg.power.gateway_mode,
                android::battery_percent(),
                "utama",
                None
            )
        );
    }
    if !alt.active() {
        crate::outln!("{}", ui::footer());
    }
    if resumed.is_some() && store::session_node_count(&app.db, &session) > 0 {
        crate::outln!(
            "{}",
            ui::gray("Melanjutkan sesi terakhir. /new untuk sesi baru.")
        );
    }
    let mut editor = ui::LineEditor::new();
    editor.alt_screen = alt.active();
    let mut last_goal = String::new();
    loop {
        if alt.active() {
            let model_now = app
                .cfg
                .provider_for_role("brain")
                .map(|p| ui::display_model(&p.name, &p.model))
                .unwrap_or_else(|| "belum diatur".into());
            let (w, _) = ui::term_size();
            let status = ui::statusline(
                VERSION,
                &model_now,
                &app.cfg.power.gateway_mode,
                android::battery_percent(),
                &session[..session.len().min(12)],
                session_tokens(&app.db, &session),
                over.active(),
                w,
            );
            editor.status = status.clone();
            if !alt.redraw_if_resized(&ui::prompt(), &status) {
                alt.draw(&ui::prompt(), &status);
            }
            alt.goto_prompt();
        }
        // Hasil learning latar diberitahukan di chat (bukan hanya
        // notifikasi): antrean notice durable diambil sekali di sini.
        for notice in learning::drain_chat_notices(&app.db) {
            crate::outln!("{}", ui::gray(&notice));
        }
        let line = match editor.read_line(&ui::prompt()) {
            Some(l) => l,
            None => {
                if !alt.active() {
                    crate::outln!();
                }
                return 0;
            }
        };
        alt.goto_scroll_bottom();
        let input = line.trim().to_string();
        if input.is_empty() {
            continue;
        }
        if let Some(slash) = input.strip_prefix('/') {
            let parts: Vec<&str> = slash.splitn(2, ' ').collect();
            match parts[0] {
                "exit" | "quit" => return 0,
                "new" => {
                    session = store::create_session(&app.db, None, "utama", "main");
                    store::cli_session_remember(&app.db, &session);
                    crate::outln!("{}", ui::gray("Sesi baru."));
                }
                "over" => {
                    if parts.get(1).map(|a| a.trim().eq_ignore_ascii_case("off")).unwrap_or(false) {
                        over.set(false);
                        crate::outln!("{}", ui::gray("/over mati: izin diminta lagi seperti biasa."));
                    } else {
                        over.set(true);
                        crate::outln!("{}", ui::amber("⚡ /over AKTIF: tanpa minta izin selama aktif (sesi saja, tidak permanen). Matikan: /over off"));
                    }
                }
                "session" => {
                    match parts.get(1).map(|a| a.trim()).filter(|a| !a.is_empty()) {
                        None => {
                            for row in store::list_sessions(&app.db, 20) {
                                let id = row["id"].as_str().unwrap_or("");
                                crate::outln!("{} {} — {}",
                                    if id == session { "●" } else { "○" },
                                    &id[..id.len().min(24)],
                                    row["title"].as_str().unwrap_or(""));
                            }
                            crate::outln!("{}", ui::gray("Pindah: /session <awalan-id-unik> · Baru: /new"));
                        }
                        Some(prefix) => match store::resolve_session_prefix(&app.db, prefix) {
                            Ok(id) => {
                                session = id;
                                store::cli_session_remember(&app.db, &session);
                                crate::outln!("{}", ui::gray(&format!("Pindah ke sesi {}.", &session[..session.len().min(24)])));
                            }
                            Err(e) => crate::outln!("Tidak bisa pindah sesi: {}", e),
                        },
                    }
                }
                "learn" => crate::outln!("{}", queue_learn_now(app, &session)),
                "browser" => {
                    if parts.get(1).map(|a| a.trim().eq_ignore_ascii_case("resume")).unwrap_or(false) {
                        let r = browser::human_resume(&browser::owner_id("cli", 0, &session));
                        crate::outln!("{}", r.output);
                    } else {
                        crate::outln!("Pakai: /browser resume");
                    }
                }
                "permissions" => cmd_permissions(app, parts.get(1).copied()),
                "status" => {
                    cmd_status(app);
                }
                "model" => {
                    if let Some(m) = parts.get(1) {
                        cmd_model(app, &[m.to_string()]);
                    } else {
                        cmd_model(app, &[]);
                    }
                }
                "stop" => {
                    if agent::TASK_RUNNING.load(Ordering::SeqCst) {
                        agent::interrupt_all_running();
                        crate::outln!("{}", ui::amber("Interupsi diminta."));
                    } else {
                        // Idle: jangan racuni turn berikutnya.
                        agent::INTERRUPT.store(false, Ordering::SeqCst);
                        crate::outln!("{}", ui::gray("Tidak ada tugas yang jalan."));
                    }
                }
                "retry" => {
                    if last_goal.is_empty() {
                        crate::outln!("Belum ada tugas untuk diulang.");
                    } else {
                        run_chat_turn(app, &session, &last_goal.clone(), &over);
                    }
                }
                "logs" => {
                    cmd_logs(app, &["--errors".into(), "--limit".into(), "10".into()]);
                }
                "doctor" => {
                    let r = {
                        let _guard = StderrGuard::new();
                        doctor::doctor(&app.cfg, &app.secrets, &app.db, &app.paths, false)
                    };
                    print_doctor(&r);
                }
                "settings" => cmd_settings(app, parts.get(1).copied()),
                "skills" => {
                    cmd_skills(app, &["list".into()]);
                }
                "memory" => {
                    if let Some(q) = parts.get(1) {
                        cmd_memory(app, &["search".into(), q.to_string()]);
                    } else {
                        cmd_memory(app, &["show".into()]);
                    }
                }
                "cron" => {
                    cmd_cron(app, &["list".into()]);
                }
                other => crate::outln!(
                    "Slash tidak dikenal: /{} — /new /session /over /learn /browser resume /status /model /stop /retry /logs /doctor /settings /skills /memory /cron /permissions /exit",
                    other
                ),
            }
            continue;
        }
        if learning::learn_trigger(&input) && input.split_whitespace().count() <= 6 {
            crate::outln!("{}", queue_learn_now(app, &session));
            continue;
        }
        let learn_after = learning::learn_trigger(&input);
        last_goal = input.clone();
        crate::outln!("{}", ui::user_msg(app.cfg.user_label(), &input));
        run_chat_turn(app, &session, &input, &over);
        if learn_after {
            crate::outln!("{}", queue_learn_now(app, &session));
        }
    }
}

fn run_chat_turn(app: &mut App, session: &str, goal: &str, over: &agent::OverState) {
    crate::outln!("{}", ui::neko_label());
    agent::INTERRUPT.store(false, Ordering::SeqCst);
    reset_ctrl_c_count();
    let (mut cb, turn) = make_callbacks_over(&app.db, false, false, Some(over.clone()));
    let out = {
        // Log tidak bocor ke chat selama turn berjalan; ketikan saat
        // menunggu tidak mengotori output dan tidak bocor ke prompt.
        let _guard = StderrGuard::new();
        let _quiet = ui::NoEchoGuard::enter();
        agent::run_task(agent::RunTask {
            cfg: &app.cfg,
            secrets: &app.secrets,
            db: &app.db,
            paths: &app.paths,
            session_id: session,
            goal,
            channel: "cli",
            telegram_chat_id: 0,
            cb: &mut cb,
            external_interrupt: None,
        })
    };
    agent::INTERRUPT.store(false, Ordering::SeqCst);
    reset_ctrl_c_count();
    // Spinner mati semua jalur; baris terakhir tidak hilang; tidak dobel.
    turn.borrow_mut().finish(&out);
    drop(cb);
    drop(turn);
    if out.status == "paused" {
        crate::outln!("\n{}", ui::amber(&out.text));
    } else if out.status != "completed" {
        ui::clear_line();
        crate::outln!(
            "\n{}",
            ui::error_box(
                out.error_code.as_deref().unwrap_or("TASK_FAILED"),
                &out.trace_id,
                None,
                &out.text
            )
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ctrl_c_kedua_paksa_keluar() {
        assert_eq!(
            signal_action(libc::SIGINT, true, 0),
            SignalAction::InterruptTask
        );
        assert_eq!(
            signal_action(libc::SIGINT, true, 1),
            SignalAction::ForceExit(130),
            "Ctrl-C kedua tidak memaksa keluar"
        );
        assert_eq!(
            signal_action(libc::SIGINT, false, 0),
            SignalAction::ForceExit(130)
        );
        assert_eq!(
            signal_action(libc::SIGTERM, true, 0),
            SignalAction::ForceExit(143)
        );
    }
    #[test]
    fn model_manual_dan_pilihan_approval() {
        assert_eq!(
            parse_manual_model("  model-x  ").as_deref(),
            Some("model-x")
        );
        assert_eq!(parse_manual_model(""), None);
        assert_eq!(parse_manual_model("dua kata"), None);
        assert_eq!(approval_choice("1"), 1);
        assert_eq!(approval_choice("2"), 2);
        assert_eq!(approval_choice("3"), 0);
        assert_eq!(approval_choice(""), 0);
    }
}
