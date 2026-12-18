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

extern "C" fn on_signal(sig: i32) {
    // Ctrl-C during a task interrupts the task only (gateway keeps running);
    // Ctrl-C while idle exits the CLI. Async-signal-safe operations only.
    if agent::TASK_RUNNING.load(Ordering::SeqCst) {
        agent::INTERRUPT.store(true, Ordering::SeqCst);
    } else {
        unsafe { libc::_exit(if sig == libc::SIGINT { 130 } else { 143 }) }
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
    }
}

fn main() {
    install_signal_handlers();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = real_main(&args);
    std::process::exit(code);
}

fn real_main(args: &[String]) -> i32 {
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("");
    match cmd {
        "version" | "--version" | "-V" => {
            println!("neko {} (NekoAgent, Termux ARM64)", VERSION);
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
    println!(
        "NekoAgent v{} — agent AI Termux/ARM, custom provider saja\n",
        VERSION
    );
    println!("Pemakaian:");
    for (c, d) in [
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
            "neko provider list|add|test [--deep]",
            "kelola custom provider",
        ),
        ("neko model [MODEL]", "lihat/ganti model aktif"),
        (
            "neko gateway start|stop|restart|status",
            "gateway Telegram+cron+heartbeat+dashboard",
        ),
        ("neko status", "status aktivasi, provider, gateway, antrean"),
        ("neko doctor [--deep]", "diagnosis bertingkat"),
        (
            "neko logs [--errors] [--follow] [--json] [--limit N]",
            "log terstruktur [--component X] [--task X] [--session X]",
        ),
        ("neko sessions | tasks", "daftar sesi/tugas"),
        ("neko cron list|add|remove", "jadwal"),
        ("neko skills list|show|test", "skills"),
        ("neko memory search|show|forget", "memori"),
        ("neko mcp list|add|test", "MCP server"),
        (
            "neko browser [status|doctor]",
            "browser Obscura/Chromium (tanpa argumen: doctor)",
        ),
        (
            "neko backup [--out FILE] [--include-secrets]",
            "backup konsisten + manifest [--passphrase X]",
        ),
        (
            "neko restore FILE [--dry-run] [--passphrase X]",
            "restore teruji",
        ),
        ("neko update", "update bertanda tangan + rollback"),
        ("neko eval [SUITE]", "eval learning (default: all)"),
        ("neko learn", "ledger learning terakhir"),
        ("neko version | help", "versi / bantuan ini"),
    ] {
        println!("  {:55} {}", c, d);
    }
    println!("\nExit code run: 0 sukses, 2 error user/config, 3 provider/tool, 4 approval ditolak, 5 interupsi, 6 hasil tidak diketahui");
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
        "status" => cmd_status(app),
        "doctor" => {
            let deep = rest.iter().any(|a| a == "--deep");
            let report = doctor::doctor(&app.cfg, &app.secrets, &app.db, &app.paths, deep);
            print_doctor(&report);
            if report.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                0
            } else {
                2
            }
        }
        "logs" => cmd_logs(app, &rest),
        "sessions" => {
            for s in store::list_sessions(&app.db, 30) {
                println!(
                    "{}  {}  {}",
                    s["id"].as_str().unwrap_or(""),
                    s["status"].as_str().unwrap_or(""),
                    s["title"].as_str().unwrap_or("")
                );
            }
            0
        }
        "tasks" => cmd_tasks(app),
        "cron" => cmd_cron(app, &rest),
        "skills" => cmd_skills(app, &rest),
        "memory" => cmd_memory(app, &rest),
        "mcp" => cmd_mcp(app, &rest),
        "browser" => match rest.first().map(|s| s.as_str()) {
            Some("status") => {
                let r = browser::browser_tool(
                    &app.cfg,
                    &app.paths,
                    &json!({"action": "status"}),
                    &mut |_, _, _| false,
                );
                println!("{}", r.output);
                if r.ok {
                    0
                } else {
                    3
                }
            }
            Some("doctor") | None => {
                let report = browser::doctor(&app.cfg, &app.paths);
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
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
                eprintln!("Pakai: neko browser [status|doctor]");
                2
            }
        },
        "backup" => cmd_backup(app, &rest),
        "restore" => cmd_restore(app, &rest),
        "update" => match backup::update(&app.cfg, &app.secrets, &app.db, &app.paths, &rest) {
            Ok(v) => {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                0
            }
            Err(e) => {
                eprintln!(
                    "{}",
                    ui::error_box("UPDATE_FAILED", &log::current_trace(), None, &e)
                );
                3
            }
        },
        "eval" => {
            let suite = rest.first().map(|s| s.as_str()).unwrap_or("all");
            let v = learning::run_eval(&app.cfg, &app.secrets, &app.db, &app.paths, suite);
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            if v.get("passed").and_then(|x| x.as_bool()).unwrap_or(false) {
                0
            } else {
                3
            }
        }
        "learn" => {
            let v = learning::ledger(&app.db, 30);
            for row in v {
                println!("{}", row);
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
    println!("{}", ui::green("Doctor NekoAgent"));
    if let Some(checks) = report.get("checks").and_then(|c| c.as_array()) {
        for c in checks {
            let status = c.get("status").and_then(|s| s.as_str()).unwrap_or("?");
            let icon = match status {
                "siap" => ui::green("✓"),
                "belum_diatur" => ui::amber("○"),
                "tidak_didukung" => ui::gray("–"),
                _ => ui::red("✗"),
            };
            println!(
                "{} {:28} {}",
                icon,
                c.get("name").and_then(|n| n.as_str()).unwrap_or(""),
                ui::gray(c.get("dampak").and_then(|d| d.as_str()).unwrap_or(""))
            );
            if status != "siap" {
                if let Some(fix) = c.get("perbaikan").and_then(|f| f.as_str()) {
                    println!("   {}", ui::cyan(&format!("→ {}", fix)));
                }
            }
        }
    }
}

fn cmd_status(app: &App) -> i32 {
    let report = setup::activation_report(&app.cfg, &app.secrets);
    let model = app
        .cfg
        .provider_for_role("brain")
        .map(|p| format!("{}/{}", p.name, p.model))
        .unwrap_or_else(|| "belum diatur".into());
    println!(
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
    println!(
        "aktivasi   {}",
        report.get("state").and_then(|s| s.as_str()).unwrap_or("?")
    );
    let skipped = app.cfg.skipped_sections();
    if !skipped.is_empty() {
        println!("dilewati   {}", ui::amber(&skipped.join(", ")));
    }
    println!(
        "gateway    {}",
        if gateway_running(&app.paths) {
            ui::green("jalan")
        } else {
            ui::gray("mati")
        }
    );
    let unknown = store::unknown_intents(&app.db);
    if !unknown.is_empty() {
        println!(
            "{}",
            ui::red(&format!(
                "⚠ {} aksi hasil tidak diketahui (needs_reconciliation)",
                unknown.len()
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
        println!("\n{}", ui::red("Error terakhir:"));
        for e in &errors {
            println!("  {}", log::render_colored(e));
        }
    }
    0
}

fn cmd_config(app: &App, args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("path") => {
            println!("{}", app.paths.config().display());
            0
        }
        Some("show") | None => match toml::to_string_pretty(&app.cfg) {
            Ok(t) => {
                print!("{}", t);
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

fn cmd_provider(app: &mut App, args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("list") | None => {
            if app.cfg.providers.is_empty() {
                println!("Belum ada custom provider. Jalankan `neko setup`.");
            }
            for p in &app.cfg.providers {
                println!(
                    "{}  {}  {}  model={}  roles={}",
                    ui::green(&p.name),
                    p.protocol,
                    p.base_url,
                    p.model,
                    p.roles.join(",")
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
                    println!("Provider ditambah. Simpan API key di secrets.toml sebagai kunci yang ditunjuk api_key_env, lalu `neko provider test`.");
                    0
                }
                Err(e) => {
                    eprintln!("{}", e);
                    2
                }
            }
        }
        Some("test") => {
            let deep = args.iter().any(|a| a == "--deep");
            let mut all_ok = true;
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
                let v = provider::probe(p, key.as_deref(), &sh, &app.db, deep);
                println!(
                    "{} {}",
                    ui::green(&p.name),
                    serde_json::to_string_pretty(&v).unwrap_or_default()
                );
                if v.get("tool_calling")
                    .and_then(|t| t.get("status"))
                    .and_then(|s| s.as_str())
                    != Some("supported")
                {
                    all_ok = false;
                }
            }
            if app.cfg.providers.is_empty() {
                println!("Belum ada provider.");
                return 2;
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
    let report = provider::probe(&test_cfg, key.as_deref(), &[], &app.db, false);
    let tc = report["capabilities"]["tool_calling"]["status"]
        .as_str()
        .unwrap_or("unknown");
    if tc != "supported" {
        println!("Peringatan: tool-calling model ini: {}", tc);
    }
    if let Some(pr) = app.cfg.providers.iter_mut().find(|x| x.name == p.name) {
        pr.model = model.to_string();
    }
    if let Err(e) = config::save_config(&app.paths, &app.cfg) {
        eprintln!("{}", e);
        return 3;
    }
    println!("Model aktif: {}", ui::cyan(model));
    0
}

fn cmd_model(app: &mut App, args: &[String]) -> i32 {
    if let Some(m) = args.first() {
        return set_model_tested(app, m);
    }
    let Some(p) = app.cfg.provider_for_role("brain").cloned() else {
        println!("Model belum diatur. Jalankan `neko setup`.");
        return 2;
    };
    if !std::io::stdin().is_terminal() {
        println!("{}/{} ({})", p.name, p.model, p.protocol);
        return 0;
    }
    let key = app.secrets.get(&p.api_key_env);
    println!("Mengambil daftar model...");
    match provider::list_models(&p, key.as_deref(), &[]) {
        Ok(models) if !models.is_empty() => {
            for (i, m) in models.iter().enumerate() {
                println!(
                    "  {}. {}{}",
                    i + 1,
                    m,
                    if *m == p.model { " (aktif)" } else { "" }
                );
            }
            print!("Pilih nomor: ");
            let _ = std::io::stdout().flush();
            let mut line = String::new();
            if std::io::stdin().read_line(&mut line).is_err() {
                return 3;
            }
            let v = line.trim();
            if v.is_empty() {
                println!("Model aktif: {}", ui::cyan(&p.model));
                return 0;
            }
            let model = match v.parse::<usize>() {
                Ok(n) if n >= 1 && n <= models.len() => models[n - 1].clone(),
                _ => v.to_string(),
            };
            set_model_tested(app, &model)
        }
        Ok(_) => {
            println!("Daftar model kosong. Model aktif: {}", ui::cyan(&p.model));
            0
        }
        Err(e) => {
            eprintln!("Gagal mengambil daftar model: {}", e.message);
            println!("Model aktif: {}", ui::cyan(&p.model));
            3
        }
    }
}

fn gateway_pid_path(paths: &Paths) -> std::path::PathBuf {
    paths.home.join("gateway.pid")
}
fn gateway_running(paths: &Paths) -> bool {
    if let Ok(s) = std::fs::read_to_string(gateway_pid_path(paths)) {
        if let Ok(pid) = s.trim().parse::<i32>() {
            return std::path::Path::new(&format!("/proc/{}", pid)).exists();
        }
    }
    false
}

fn cmd_gateway(app: &mut App, args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("start") => {
            if gateway_running(&app.paths) {
                println!("Gateway sudah jalan.");
                return 0;
            }
            let exe = std::env::current_exe().unwrap_or_else(|_| "neko".into());
            match std::process::Command::new(exe)
                .arg("gateway")
                .arg("run")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                Ok(child) => {
                    let _ = std::fs::write(gateway_pid_path(&app.paths), child.id().to_string());
                    println!(
                        "Gateway jalan (pid {}, mode {}).",
                        child.id(),
                        app.cfg.power.gateway_mode
                    );
                    0
                }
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
                    3
                }
            }
        }
        Some("run") => run_gateway(app),
        Some("stop") => {
            if let Ok(s) = std::fs::read_to_string(gateway_pid_path(&app.paths)) {
                if let Ok(pid) = s.trim().parse::<i32>() {
                    let _ = std::process::Command::new("kill")
                        .arg(pid.to_string())
                        .status();
                    println!("Gateway dihentikan (pid {}).", pid);
                }
            } else {
                println!("Gateway tidak jalan.");
            }
            let _ = std::fs::remove_file(gateway_pid_path(&app.paths));
            0
        }
        Some("restart") => {
            cmd_gateway(app, &["stop".into()]);
            std::thread::sleep(std::time::Duration::from_millis(500));
            cmd_gateway(app, &["start".into()])
        }
        Some("status") | None => {
            println!(
                "gateway {}  mode {}",
                if gateway_running(&app.paths) {
                    ui::green("jalan")
                } else {
                    ui::gray("mati")
                },
                app.cfg.power.gateway_mode
            );
            0
        }
        _ => {
            eprintln!("Pakai: neko gateway start|stop|restart|status");
            2
        }
    }
}

fn run_gateway(app: &mut App) -> i32 {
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
        let cfg = app.cfg.clone();
        let paths = Paths {
            home: app.paths.home.clone(),
        };
        let db = app.db.clone();
        std::thread::spawn(move || loop {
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
    loop {
        let mut f = filter.clone();
        if follow && seen > 0 {
            f.since_ms = Some(seen);
        }
        let records = log::read_logs(&app.paths.logs(), &f);
        for r in &records {
            if follow && r.ts_ms <= seen && seen > 0 {
                continue;
            }
            if json_out {
                println!("{}", serde_json::to_string(r).unwrap_or_default());
            } else {
                println!("{}", log::render_colored(r));
            }
            seen = seen.max(r.ts_ms);
        }
        if !follow {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    0
}

fn cmd_tasks(app: &App) -> i32 {
    let conn = app.db.lock().unwrap();
    let mut stmt = match conn.prepare(
        "SELECT id,status,goal,tokens_in,tokens_out FROM tasks ORDER BY created_ms DESC LIMIT 30",
    ) {
        Ok(s) => s,
        Err(e) => {
            LogRecord::new("error", "cli", "TASKS_READ_FAILED", "gagal membaca tugas")
                .cause(e.to_string())
                .emit();
            return 3;
        }
    };
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(4)?,
        ))
    });
    if let Ok(rows) = rows {
        for row in rows.flatten() {
            println!(
                "{}  {:22} {}  ({}+{} token)",
                row.0,
                row.1,
                util::truncate(&row.2, 50),
                row.3,
                row.4
            );
        }
    }
    0
}

fn cmd_cron(app: &App, args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("list") | None => {
            for j in scheduler::list_cron(&app.db) {
                println!("{}", j);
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
            match scheduler::add_cron(
                &app.db,
                &args[1],
                &schedule,
                "task",
                &json!({"goal": goal}),
                "coalesce",
            ) {
                Ok(id) => {
                    println!("Cron ditambah: {}", id);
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
                    println!("Cron dihapus.");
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
            for s in skills::discover(&app.paths, &app.db) {
                println!(
                    "{}  v{}  {}  {}",
                    ui::green(s["name"].as_str().unwrap_or("")),
                    s["version"],
                    s["status"].as_str().unwrap_or(""),
                    ui::gray(s["description"].as_str().unwrap_or(""))
                );
            }
            0
        }
        Some("show") => match args.get(1) {
            Some(name) => match skills::load(&app.paths, name) {
                Ok(body) => {
                    println!("{}", body);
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
            let v = learning::run_eval(&app.cfg, &app.secrets, &app.db, &app.paths, "regression");
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            0
        }
        _ => {
            eprintln!("Pakai: neko skills list|show|test");
            2
        }
    }
}

fn cmd_memory(app: &App, args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("search") => {
            let q = args[1..].join(" ");
            for m in memory::search(&app.db, &q, 20) {
                println!(
                    "[{}/{}] {}",
                    m["layer"].as_str().unwrap_or(""),
                    m["trust"].as_str().unwrap_or(""),
                    m["content"].as_str().unwrap_or("")
                );
            }
            0
        }
        Some("show") | None => {
            println!("{}", memory::core_blocks(&app.db, &app.paths, &app.cfg));
            0
        }
        Some("forget") => {
            let q = args[1..].join(" ");
            println!("{} memori ditombstone.", memory::forget(&app.db, &q));
            0
        }
        _ => {
            eprintln!("Pakai: neko memory search|show|forget");
            2
        }
    }
}

fn cmd_mcp(app: &mut App, args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("list") | None => {
            println!(
                "{}",
                serde_json::to_string_pretty(&mcp::list_servers(&app.cfg, &app.db))
                    .unwrap_or_default()
            );
            0
        }
        Some("test") => match args.get(1) {
            Some(name) => match mcp::discover(&app.cfg, &app.secrets, &app.db, name) {
                Ok(v) => {
                    println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                    0
                }
                Err(e) => {
                    eprintln!(
                        "{}",
                        ui::error_box("MCP_DISCOVER_FAILED", &log::current_trace(), None, &e)
                    );
                    3
                }
            },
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
                    println!(
                        "MCP server '{}' ditambah. Pinning hash tool: `neko mcp test {}`",
                        name, name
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
    match backup::backup(
        &app.cfg,
        &app.secrets,
        &app.db,
        &app.paths,
        out.as_deref(),
        include_secrets,
        passphrase.as_deref(),
    ) {
        Ok(v) => {
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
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
fn cmd_restore(app: &App, args: &[String]) -> i32 {
    let file = args.iter().find(|a| !a.starts_with("--"));
    let dry = args.iter().any(|a| a == "--dry-run");
    let passphrase = args
        .iter()
        .position(|a| a == "--passphrase")
        .and_then(|i| args.get(i + 1))
        .cloned();
    match file {
        Some(f) => match backup::restore(
            &app.cfg,
            &app.secrets,
            &app.db,
            &app.paths,
            std::path::Path::new(f),
            dry,
            passphrase.as_deref(),
        ) {
            Ok(v) => {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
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
    println!("\n{}", ui::approval_box(summary, risk));
    print!("{} ", ui::amber("Pilih [1/2/3]:"));
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return 0;
    }
    let choice = match line.trim().to_lowercase().as_str() {
        "1" | "y" | "yes" | "ya" => 1,
        "2" | "selamanya" | "always" => 2,
        _ => 0,
    };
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

fn make_callbacks(
    app_cfg: &Config,
    app_paths: &Paths,
    yes: bool,
    json_mode: bool,
) -> agent::AgentCallbacks {
    use std::cell::RefCell;
    use std::collections::HashSet;
    use std::rc::Rc;
    let spinner: Rc<RefCell<Option<ui::Spinner>>> = Rc::new(RefCell::new(None));
    let md: Rc<RefCell<ui::MarkdownStream>> = Rc::new(RefCell::new(ui::MarkdownStream::new()));
    let tool_start: Rc<RefCell<Option<std::time::Instant>>> = Rc::new(RefCell::new(None));
    if !json_mode && std::io::stdout().is_terminal() {
        *spinner.borrow_mut() = Some(ui::Spinner::start("berpikir"));
    }
    let sp1 = spinner.clone();
    let md1 = md.clone();
    let sp2 = spinner.clone();
    let md2 = md.clone();
    let ts = tool_start.clone();
    let always: Rc<RefCell<HashSet<String>>> = Rc::new(RefCell::new(HashSet::new()));
    let cfg_clone = app_cfg.clone();
    let paths_home = app_paths.home.clone();
    agent::AgentCallbacks {
        on_delta: Box::new(move |d| {
            if json_mode {
                return;
            }
            if let Some(sp) = sp1.borrow_mut().take() {
                sp.stop();
            }
            let out = md1.borrow_mut().push(d);
            if !out.is_empty() {
                print!("{}", out);
                let _ = std::io::stdout().flush();
            }
        }),
        on_tool: Box::new(move |label, status| {
            if json_mode {
                return;
            }
            if let Some(sp) = sp2.borrow_mut().take() {
                sp.stop();
            }
            let tail = md2.borrow_mut().finish();
            if !tail.is_empty() {
                print!("{}", tail);
            }
            match status {
                "running" => {
                    *ts.borrow_mut() = Some(std::time::Instant::now());
                    println!("\n{}", ui::tool_running(label));
                }
                "ok" => {
                    let dur = ts.borrow_mut().take().map(|t| t.elapsed());
                    println!("{}", ui::tool_card(true, label, dur));
                }
                _ => {
                    let dur = ts.borrow_mut().take().map(|t| t.elapsed());
                    println!("{}", ui::tool_card(false, label, dur));
                }
            }
            let _ = std::io::stdout().flush();
        }),
        approve: Box::new(move |summary, risk, hash| {
            if yes {
                return true;
            }
            let tool = summary
                .split([' ', ':', '('])
                .next()
                .unwrap_or(summary)
                .to_string();
            if always.borrow().contains(&tool) {
                return true;
            }
            match approval_prompt(summary, risk, hash) {
                1 => true,
                2 => {
                    always.borrow_mut().insert(tool.clone());
                    let paths = Paths {
                        home: paths_home.clone(),
                    };
                    let mut cfg = config::load_config(&paths);
                    if !cfg.permissions.allow.iter().any(|a| a == &tool) {
                        cfg.permissions.allow.push(tool);
                    }
                    let _ = cfg_clone;
                    if let Err(e) = config::save_config(&paths, &cfg) {
                        eprintln!("gagal menyimpan izin selamanya: {}", e);
                    }
                    true
                }
                _ => false,
            }
        }),
    }
}

fn cmd_run(app: &mut App, args: &[String]) -> i32 {
    ensure_gateway(app);
    let json_mode = args.iter().any(|a| a == "--json");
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
    let session = store::create_session(&app.db, None, &util::truncate(&goal, 60), "main");
    let mut cb = make_callbacks(&app.cfg, &app.paths, yes, json_mode);
    let out = agent::run_task(agent::RunTask {
        cfg: &app.cfg,
        secrets: &app.secrets,
        db: &app.db,
        paths: &app.paths,
        session_id: &session,
        goal: &goal,
        channel: "cli",
        telegram_chat_id: 0,
        cb: &mut cb,
    });
    if json_mode {
        println!(
            "{}",
            json!({"task_id": out.task_id, "session_id": session, "status": out.status,
            "text": out.text, "error_code": out.error_code, "trace_id": out.trace_id, "exit_code": out.exit_code})
        );
    } else if out.status == "completed" {
        println!("\n{}", ui::render_markdown(&out.text));
    } else {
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

fn cmd_chat(app: &mut App, _args: &[String]) -> i32 {
    ensure_gateway(app);
    // first run opens setup
    if !app.paths.config().exists() && std::io::stdin().is_terminal() {
        println!("{}", ui::green("NekoAgent setup"));
        let _ = setup::run_setup(&mut app.cfg, &mut app.secrets, &app.paths, &[]);
        app.cfg = config::load_config(&app.paths);
        app.secrets = Secrets::load(&app.paths);
    }
    let model = app
        .cfg
        .provider_for_role("brain")
        .map(|p| format!("{}/{}", p.name, p.model))
        .unwrap_or_else(|| "belum diatur — /settings".into());
    let mut session = store::create_session(&app.db, None, "utama", "main");
    println!(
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
    println!("{}", ui::footer());
    let mut editor = ui::LineEditor::new();
    let mut last_goal = String::new();
    loop {
        let line = match editor.read_line(&ui::prompt()) {
            Some(l) => l,
            None => {
                println!();
                return 0;
            }
        };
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
                    println!("{}", ui::gray("Sesi baru."));
                }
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
                    agent::INTERRUPT.store(true, Ordering::SeqCst);
                    println!("{}", ui::amber("Interupsi diminta."));
                }
                "retry" => {
                    if last_goal.is_empty() {
                        println!("Belum ada tugas untuk diulang.");
                    } else {
                        run_chat_turn(app, &session, &last_goal.clone());
                    }
                }
                "logs" => {
                    cmd_logs(app, &["--errors".into(), "--limit".into(), "10".into()]);
                }
                "doctor" => {
                    let r = doctor::doctor(&app.cfg, &app.secrets, &app.db, &app.paths, false);
                    print_doctor(&r);
                }
                "settings" => {
                    println!(
                        "gateway mode: {} (reliable=Andal, battery_saver=Hemat, mixed=Campuran)",
                        app.cfg.power.gateway_mode
                    );
                    println!("dilewati: {}", app.cfg.skipped_sections().join(", "));
                    println!(
                        "Ubah lewat `neko setup` atau config.toml: {}",
                        app.paths.config().display()
                    );
                }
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
                other => println!(
                    "Slash tidak dikenal: /{} — /new /status /model /stop /retry /logs /doctor /settings /skills /memory /cron /exit",
                    other
                ),
            }
            continue;
        }
        last_goal = input.clone();
        println!("{}", ui::user_msg("Jack", &input));
        run_chat_turn(app, &session, &input);
    }
}

fn run_chat_turn(app: &mut App, session: &str, goal: &str) {
    println!("{}", ui::neko_label());
    let mut cb = make_callbacks(&app.cfg, &app.paths, false, false);
    let out = agent::run_task(agent::RunTask {
        cfg: &app.cfg,
        secrets: &app.secrets,
        db: &app.db,
        paths: &app.paths,
        session_id: session,
        goal,
        channel: "cli",
        telegram_chat_id: 0,
        cb: &mut cb,
    });
    if out.status == "completed" {
        // text already streamed; ensure final visible if streaming was empty
        println!();
    } else {
        println!(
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
