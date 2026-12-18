//! Wizard `neko setup`: langsung satu-satu identitas sampai gateway,
//! Enter = skip/pakai default. Tanpa menu mode awal, tanpa menu permission,
//! workspace dibuat otomatis. API key ditampilkan apa adanya.
//! Mode non-interaktif untuk otomasi/test:
//!   --skip-all
//!   --provider-url URL --provider-model MODEL [--provider-protocol P]
//!   --provider-key-env NAMA_ENV   (nilai env disalin ke secrets.toml)
//!   --telegram-token-env NAMA_ENV --allowlist 123,456
use serde_json::{json, Value};
use std::io::{BufRead, IsTerminal, Write};

use crate::config::{save_config, Config, Paths, ProviderCfg, Secrets};
use crate::log::LogRecord;
use crate::util;

pub const STEPS: &[&str] = &["provider", "telegram"];

fn log_err(code: &str, msg: impl Into<String>, cause: impl Into<String>) {
    LogRecord::new("error", "setup", code, msg)
        .cause(cause)
        .hint("jalankan `neko doctor` untuk diagnosis")
        .emit();
}

fn persist(cfg: &Config, secrets: &Secrets, paths: &Paths) -> Result<(), String> {
    paths.ensure_all(cfg);
    save_config(paths, cfg).inspect_err(|e| {
        log_err(
            "SETUP_SAVE_CONFIG_FAILED",
            "gagal menyimpan config.toml",
            e.clone(),
        );
    })?;
    util::set_mode(&paths.config(), 0o600);
    secrets.save(paths).inspect_err(|e| {
        log_err(
            "SETUP_SAVE_SECRETS_FAILED",
            "gagal menyimpan secrets.toml",
            e.clone(),
        );
    })?;
    util::set_mode(&paths.secrets(), 0o600);
    Ok(())
}

fn mark(cfg: &mut Config, step: &str, state: &str) {
    cfg.setup
        .progress
        .insert(step.to_string(), state.to_string());
    if state == "skipped" {
        if !cfg.setup.skipped.iter().any(|s| s == step) {
            cfg.setup.skipped.push(step.to_string());
        }
    } else {
        cfg.setup.skipped.retain(|s| s != step);
    }
}

// ---------- input helpers ----------
struct Input {
    stdin: std::io::Stdin,
    eof: bool,
}
impl Input {
    fn new() -> Self {
        Input {
            stdin: std::io::stdin(),
            eof: false,
        }
    }
    fn line(&mut self, prompt: &str) -> String {
        if self.eof {
            return String::new();
        }
        print!("{}", prompt);
        let _ = std::io::stdout().flush();
        let mut s = String::new();
        match self.stdin.lock().read_line(&mut s) {
            Ok(0) => {
                self.eof = true;
                String::new()
            }
            Ok(_) => s.trim().to_string(),
            Err(e) => {
                log_err(
                    "SETUP_STDIN_FAILED",
                    "gagal membaca input setup",
                    e.to_string(),
                );
                self.eof = true;
                String::new()
            }
        }
    }
    fn ask(&mut self, label: &str, current: &str) -> String {
        let v = self.line(&format!(
            "{} [{}]: ",
            label,
            if current.is_empty() { "-" } else { current }
        ));
        if v.is_empty() {
            current.to_string()
        } else {
            v
        }
    }
}

fn parse_i64_list(s: &str) -> Vec<i64> {
    s.split([',', ' ', ';'])
        .filter_map(|p| p.trim().parse::<i64>().ok())
        .collect()
}

// ---------- langkah-langkah ----------
fn step_provider(inp: &mut Input, cfg: &mut Config, secrets: &mut Secrets, paths: &Paths) {
    if cfg.providers.is_empty() {
        cfg.providers.push(ProviderCfg::default());
    }
    let mut p = cfg.providers[0].clone();
    p.base_url = inp.ask("Base URL", &p.base_url.clone());
    if p.base_url.contains("anthropic.com") {
        p.protocol = "anthropic-messages".into();
    } else if p.base_url.contains("generativelanguage.googleapis.com") {
        p.protocol = "gemini-generate-content".into();
    } else if !p.base_url.is_empty() && p.protocol.is_empty() {
        p.protocol = "openai-chat-completions".into();
    }
    let key = inp.line("API key: ");
    if !key.is_empty() {
        secrets.set(&p.api_key_env.clone(), &key);
    }
    if p.base_url.is_empty() {
        cfg.providers[0] = p;
        return;
    }
    let api_key = secrets.get(&p.api_key_env);
    print!("Mengambil daftar model... ");
    let _ = std::io::stdout().flush();
    let fetched = {
        let _quiet = crate::ui::NoEchoGuard::enter();
        crate::provider::list_models(&p, api_key.as_deref(), &[])
    };
    crate::ui::clear_line();
    match fetched {
        Ok(models) if !models.is_empty() => {
            println!("{} model", models.len());
            if let Some(m) = crate::ui::pick_model(&models, &p.model, &p.name) {
                p.model = m;
            }
        }
        Ok(_) => {
            println!("kosong.");
            p.model = inp.ask("Model", &p.model.clone());
        }
        Err(e) => {
            println!(
                "\n{}",
                crate::ui::notify_err(
                    &format!("Gagal mengambil daftar model: {}", e.message),
                    None
                )
            );
            p.model = inp.ask("Model", &p.model.clone());
        }
    }
    if !p.model.is_empty() {
        if let Ok(db) = crate::store::open(&paths.db()) {
            let report = {
                let _quiet = crate::ui::NoEchoGuard::enter();
                crate::provider::probe(&p, api_key.as_deref(), &[], &db, false)
            };
            crate::ui::clear_line();
            let tc = report["capabilities"]["tool_calling"]["status"]
                .as_str()
                .unwrap_or("unknown");
            if tc == "supported" {
                println!(
                    "{}",
                    crate::ui::notify_ok("Tes model OK, tool-calling didukung.", None)
                );
            } else {
                println!(
                    "{}",
                    crate::ui::notify_warn(&format!("Tes model: tool-calling {}.", tc), None)
                );
            }
        }
    }
    cfg.providers[0] = p;
}

fn step_telegram(inp: &mut Input, cfg: &mut Config, secrets: &mut Secrets) {
    let token = inp.line("Token bot (Enter = skip): ");
    if token.is_empty() && secrets.get(&cfg.telegram.token_env).is_none() {
        cfg.telegram.enabled = false;
        return;
    }
    if !token.is_empty() {
        secrets.set(&cfg.telegram.token_env.clone(), &token);
    }
    cfg.telegram.enabled = true;
    let allow = cfg
        .telegram
        .allowlist
        .iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    cfg.telegram.allowlist = parse_i64_list(&inp.ask("User ID kamu", &allow));
    if cfg.telegram.group_policy.is_empty() {
        cfg.telegram.group_policy = "mention".into();
    }
}

fn run_step(step: &str, inp: &mut Input, cfg: &mut Config, secrets: &mut Secrets, paths: &Paths) {
    match step {
        "provider" => step_provider(inp, cfg, secrets, paths),
        "telegram" => step_telegram(inp, cfg, secrets),
        _ => {}
    }
}

fn step_title(step: &str) -> &'static str {
    match step {
        "provider" => "Provider",
        "telegram" => "Telegram",
        _ => "Langkah",
    }
}

// ---------- laporan aktivasi ----------
pub fn activation_report(cfg: &Config, secrets: &Secrets) -> Value {
    let brain = cfg.provider_for_role("brain");
    let provider_ok = brain.is_some();
    let key_ok = brain
        .map(|p| secrets.get(&p.api_key_env).is_some())
        .unwrap_or(false);
    let telegram_ok = cfg.telegram.enabled
        && !cfg.telegram.allowlist.is_empty()
        && secrets.get(&cfg.telegram.token_env).is_some();
    let mut skipped: Vec<String> = cfg.setup.skipped.clone();
    for s in cfg.skipped_sections() {
        if !skipped.contains(&s) {
            skipped.push(s);
        }
    }
    let mut next: Vec<String> = vec![];
    if !provider_ok {
        next.push("atur provider: `neko setup` langkah provider (base URL + model)".into());
    } else if !key_ok {
        next.push("isi API key provider di secrets.toml atau jalankan `neko setup`".into());
    }
    if !cfg.telegram.enabled {
        next.push(
            "aktifkan Telegram bila ingin chat dari HP: `neko setup` langkah telegram".into(),
        );
    } else if cfg.telegram.allowlist.is_empty() {
        next.push("isi allowlist Telegram (user ID kamu) agar bot mau merespons".into());
    } else if secrets.get(&cfg.telegram.token_env).is_none() {
        next.push("isi token bot Telegram di secrets.toml".into());
    }
    if cfg.tools.browsing == "off" {
        next.push("browsing mati; aktifkan di config [tools] browsing bila perlu".into());
    }
    if next.is_empty() {
        next.push("siap: jalankan `neko gateway` atau `neko chat`".into());
    }
    json!({
        "status": cfg.activation_state(),
        "state": cfg.activation_state(),
        "setup_completed": cfg.setup.completed,
        "provider": {
            "status": if provider_ok && key_ok { "siap" } else { "belum_diatur" },
            "name": brain.map(|p| p.name.clone()),
            "protocol": brain.map(|p| p.protocol.clone()),
            "model": brain.map(|p| p.model.clone()),
            "api_key_ada": key_ok,
        },
        "telegram": {
            // Status vocabulary is siap|belum_diatur|tidak_didukung|rusak
            // (doctor); disabled Telegram is belum_diatur there too, and
            // `enabled` below distinguishes it from enabled-but-incomplete.
            "status": if telegram_ok { "siap" } else { "belum_diatur" },
            "enabled": cfg.telegram.enabled,
            "allowlist": cfg.telegram.allowlist.len(),
            "token_ada": secrets.get(&cfg.telegram.token_env).is_some(),
        },
        "browser": { "primary": cfg.browser.primary_engine, "fallback": cfg.browser.fallback_engine,
                     "browsing": cfg.tools.browsing },
        "gateway_mode": cfg.power.gateway_mode,
        "dashboard": cfg.dashboard.enabled,
        "heartbeat": cfg.features.heartbeat,
        "learning": cfg.features.learning,
        "skipped": skipped,
        "progress": cfg.setup.progress,
        "next_steps": next,
    })
}

fn print_summary(cfg: &Config, secrets: &Secrets, _paths: &Paths) {
    let report = activation_report(cfg, secrets);
    let profile = report["provider"]["name"].as_str().unwrap_or("");
    let model_owned =
        crate::ui::display_model(profile, report["provider"]["model"].as_str().unwrap_or(""));
    let model = model_owned.as_str();
    if !model.is_empty() {
        println!(
            "{}",
            crate::ui::notify_ok(
                &format!("Tersimpan. Model aktif {}", model),
                Some("Jalankan: neko")
            )
        );
    } else {
        println!(
            "{}",
            crate::ui::notify_warn(
                "Tersimpan. Provider belum diatur.",
                Some("Jalankan `neko setup` untuk mengisi provider.")
            )
        );
    }
    if !cfg.telegram.enabled {
        println!("{}", crate::ui::notify_skip("Telegram dilewati.", None));
    }
}

// ---------- non-interaktif ----------
fn arg_value(args: &[String], name: &str) -> Option<String> {
    let prefix = format!("{}=", name);
    for (i, a) in args.iter().enumerate() {
        if a == name {
            return args.get(i + 1).cloned();
        }
        if let Some(v) = a.strip_prefix(&prefix) {
            return Some(v.to_string());
        }
    }
    None
}
fn has_arg(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn apply_noninteractive(cfg: &mut Config, secrets: &mut Secrets, args: &[String]) -> bool {
    let mut touched = false;
    if let Some(name) = arg_value(args, "--name") {
        cfg.agent.display_name = name;
        touched = true;
    }
    let url = arg_value(args, "--provider-url");
    let model = arg_value(args, "--provider-model");
    let protocol = arg_value(args, "--provider-protocol");
    let key_env = arg_value(args, "--provider-key-env");
    if url.is_some() || model.is_some() || protocol.is_some() || key_env.is_some() {
        if cfg.providers.is_empty() {
            cfg.providers.push(ProviderCfg::default());
        }
        let p = &mut cfg.providers[0];
        if let Some(u) = url {
            p.base_url = u;
        }
        if let Some(m) = model {
            p.model = m;
        }
        if let Some(pr) = protocol {
            p.protocol = pr;
        }
        if let Some(env_name) = key_env {
            // Nilai diambil dari environment proses ini, disimpan ke secrets.toml
            // di bawah nama env yang sama; tidak pernah dicetak/dilog.
            match std::env::var(&env_name) {
                Ok(v) if !v.is_empty() => {
                    p.api_key_env = env_name.clone();
                    secrets.set(&env_name, &v);
                }
                _ => {
                    p.api_key_env = env_name.clone();
                    LogRecord::new(
                        "warn",
                        "setup",
                        "SETUP_PROVIDER_KEY_ENV_EMPTY",
                        format!("env {} kosong/tidak ada; API key belum tersimpan", env_name),
                    )
                    .hint("export env tersebut lalu ulangi, atau isi secrets.toml manual")
                    .emit();
                }
            }
        }
        mark(cfg, "provider", "done");
        touched = true;
    }
    let tg_env = arg_value(args, "--telegram-token-env");
    let allow = arg_value(args, "--allowlist");
    if tg_env.is_some() || allow.is_some() {
        cfg.telegram.enabled = true;
        if let Some(env_name) = tg_env {
            match std::env::var(&env_name) {
                Ok(v) if !v.is_empty() => {
                    cfg.telegram.token_env = env_name.clone();
                    secrets.set(&env_name, &v);
                }
                _ => {
                    cfg.telegram.token_env = env_name.clone();
                    LogRecord::new(
                        "warn",
                        "setup",
                        "SETUP_TELEGRAM_TOKEN_ENV_EMPTY",
                        format!(
                            "env {} kosong/tidak ada; token Telegram belum tersimpan",
                            env_name
                        ),
                    )
                    .hint("export env tersebut lalu ulangi, atau isi secrets.toml manual")
                    .emit();
                }
            }
        }
        if let Some(a) = allow {
            cfg.telegram.allowlist = parse_i64_list(&a);
        }
        mark(cfg, "telegram", "done");
        touched = true;
    }
    if let Some(mode) = arg_value(args, "--gateway-mode") {
        cfg.power.gateway_mode = match mode.as_str() {
            "andal" | "reliable" => "reliable".into(),
            "hemat" | "battery_saver" => "battery_saver".into(),
            _ => "mixed".into(),
        };
        mark(cfg, "gateway", "done");
        touched = true;
    }
    touched
}

pub fn run_setup(cfg: &mut Config, secrets: &mut Secrets, paths: &Paths, args: &[String]) -> i32 {
    paths.ensure_all(cfg);

    if has_arg(args, "--skip-all") {
        for step in STEPS {
            mark(cfg, step, "skipped");
        }
        cfg.setup.completed = false;
        // flag non-interaktif lain tetap boleh mengisi sebagian (mis. provider)
        apply_noninteractive(cfg, secrets, args);
        return match persist(cfg, secrets, paths) {
            Ok(()) => {
                println!(
                    "Setup dilewati semua. Default aman aktif; fitur yang belum diatur nonaktif."
                );
                println!("Lanjutkan kapan saja: `neko setup`. Cek status: `neko doctor`.");
                print_summary(cfg, secrets, paths);
                0
            }
            Err(e) => {
                eprintln!("setup gagal menyimpan: {}", e);
                1
            }
        };
    }

    let noninteractive = apply_noninteractive(cfg, secrets, args);
    if noninteractive && !std::io::stdin().is_terminal() {
        if cfg.provider_for_role("brain").is_some() {
            cfg.setup.completed = true;
        }
        return match persist(cfg, secrets, paths) {
            Ok(()) => {
                print_summary(cfg, secrets, paths);
                0
            }
            Err(e) => {
                eprintln!("setup gagal menyimpan: {}", e);
                1
            }
        };
    }
    if !std::io::stdin().is_terminal() {
        // Tanpa tty dan tanpa flag: jangan menggantung menunggu input.
        LogRecord::new(
            "warn",
            "setup",
            "SETUP_NO_TTY",
            "stdin bukan terminal dan tidak ada flag non-interaktif; memakai default aman",
        )
        .hint("gunakan --skip-all atau --provider-url/--provider-model/--provider-key-env")
        .emit();
        for step in STEPS {
            if cfg.setup.progress.get(*step).map(|s| s.as_str()) != Some("done") {
                mark(cfg, step, "skipped");
            }
        }
        return match persist(cfg, secrets, paths) {
            Ok(()) => {
                print_summary(cfg, secrets, paths);
                0
            }
            Err(e) => {
                eprintln!("setup gagal menyimpan: {}", e);
                1
            }
        };
    }

    // ---------- interaktif: langsung satu-satu, Enter = skip/default ----------
    let mut inp = Input::new();
    println!("{}\nSetup", crate::ui::banner(env!("CARGO_PKG_VERSION")));
    cfg.agent.permission_mode = "workspace".into();
    paths.ensure_all(cfg);
    let total = STEPS.len();
    for (i, step) in STEPS.iter().enumerate() {
        println!("\n[{}/{}] {}", i + 1, total, step_title(step));
        run_step(step, &mut inp, cfg, secrets, paths);
        mark(cfg, step, "done");
        if let Err(e) = persist(cfg, secrets, paths) {
            eprintln!("gagal menyimpan progres setup: {}", e);
            return 1;
        }
        if inp.eof {
            print_summary(cfg, secrets, paths);
            return 0;
        }
    }
    cfg.setup.completed = true;
    match persist(cfg, secrets, paths) {
        Ok(()) => {
            print_summary(cfg, secrets, paths);
            0
        }
        Err(e) => {
            eprintln!("setup gagal menyimpan: {}", e);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp_paths(tag: &str) -> Paths {
        let home =
            std::env::temp_dir().join(format!("neko-setup-test-{}-{}", tag, util::random_hex(6)));
        Paths { home }
    }
    #[test]
    fn skip_all_menyimpan_default_aman() {
        let paths = temp_paths("skip");
        let mut cfg = Config::default();
        let mut secrets = Secrets::default();
        let rc = run_setup(&mut cfg, &mut secrets, &paths, &["--skip-all".to_string()]);
        assert_eq!(rc, 0);
        assert!(paths.config().exists());
        assert!(paths.secrets().exists());
        assert!(cfg.setup.skipped.iter().any(|s| s == "provider"));
        assert!(!cfg.setup.completed);
        let report = activation_report(&cfg, &secrets);
        assert_eq!(report["status"], "belum_diatur");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(paths.secrets())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_dir_all(&paths.home);
    }
    #[test]
    fn noninteraktif_provider_dan_telegram() {
        let paths = temp_paths("nonint");
        std::env::set_var("NEKO_TEST_PROVIDER_KEY_X", "sk-test-123456");
        std::env::set_var(
            "NEKO_TEST_TG_TOKEN_X",
            "123456789:AAEtesttesttesttesttesttesttest12",
        );
        let mut cfg = Config::default();
        let mut secrets = Secrets::default();
        let args: Vec<String> = [
            "--provider-url",
            "https://api.example.com/v1",
            "--provider-model",
            "model-x",
            "--provider-key-env",
            "NEKO_TEST_PROVIDER_KEY_X",
            "--telegram-token-env",
            "NEKO_TEST_TG_TOKEN_X",
            "--allowlist",
            "111,222",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        // apply langsung agar test tidak bergantung pada tty runner
        assert!(apply_noninteractive(&mut cfg, &mut secrets, &args));
        assert_eq!(cfg.provider_for_role("brain").unwrap().model, "model-x");
        assert_eq!(cfg.telegram.allowlist, vec![111, 222]);
        assert!(secrets.get("NEKO_TEST_PROVIDER_KEY_X").is_some());
        let report = activation_report(&cfg, &secrets);
        assert_eq!(report["status"], "siap");
        let _ = std::fs::remove_dir_all(&paths.home);
    }
}
