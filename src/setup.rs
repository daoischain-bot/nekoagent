//! Wizard `neko setup`: langsung satu-satu identitas sampai gateway,
//! Enter = skip/pakai default. Tanpa menu mode awal, tanpa menu permission,
//! workspace dibuat otomatis. API key ditampilkan apa adanya.
//! Mode non-interaktif untuk otomasi/test:
//!   --skip-all
//!   --provider-url URL --provider-model MODEL [--provider-protocol P]
//!   --provider-key-env NAMA_ENV   (nilai env disalin ke secrets.toml)
//!   --telegram-token-env NAMA_ENV --allowlist 123,456
use serde_json::{json, Value};
use std::io::{IsTerminal, Write};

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

/// Hasil satu langkah setup. Jujur: skip/fail tidak pernah dicatat done.
#[derive(Clone, Debug, PartialEq, Eq)]
enum StepOutcome {
    Done,
    Skipped,
    Failed(String),
}
impl StepOutcome {
    fn state(&self) -> &'static str {
        match self {
            StepOutcome::Done => "done",
            StepOutcome::Skipped => "skipped",
            StepOutcome::Failed(_) => "failed",
        }
    }
}
/// Langkah provider hanya Done bila probe terbukti jalan
/// (tool-calling supported). Key tersimpan / fetch model berhasil
/// saja bukan bukti: probe gagal = belum Done.
pub fn provider_step_done(_has_key: bool, _fetch_ok: bool, probe_ok: bool) -> bool {
    probe_ok
}
fn provider_complete(cfg: &Config, secrets: &Secrets) -> bool {
    cfg.provider_for_role("brain")
        .map(|p| secrets.get(&p.api_key_env).is_some())
        .unwrap_or(false)
}
/// Deteksi protokol dari base URL. Dipakai ulang setiap URL berubah,
/// supaya protokol lama tidak nyangkut ke provider baru.
pub fn detect_protocol(base_url: &str) -> &'static str {
    let u = base_url.to_lowercase();
    if u.contains("anthropic.com") || u.contains("/anthropic") {
        "anthropic-messages"
    } else if u.contains("generativelanguage.googleapis.com")
        || u.contains("gemini")
        || u.contains(":generatecontent")
    {
        "gemini-generate-content"
    } else if u.trim_end_matches('/').ends_with("/responses") {
        "openai-responses"
    } else {
        "openai-chat-completions"
    }
}
const KNOWN_PROTOCOLS: &[&str] = &[
    "openai-chat-completions",
    "openai-responses",
    "anthropic-messages",
    "gemini-generate-content",
];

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
    eof: bool,
}
impl Input {
    fn new() -> Self {
        Input { eof: false }
    }
    fn line(&mut self, prompt: &str) -> String {
        if self.eof {
            return String::new();
        }
        print!("{}", prompt);
        let _ = std::io::stdout().flush();
        // Satu jalur paste: fd stdin langsung tanpa buffer userspace,
        // sama dengan picker model. Paste multi-baris terbaca berurutan,
        // tidak ditelan buffer lalu menggantung di langkah berikut.
        match crate::ui::read_line_unbuffered() {
            Some(s) => s.trim().to_string(),
            None => {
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
fn step_provider(
    inp: &mut Input,
    cfg: &mut Config,
    secrets: &mut Secrets,
    paths: &Paths,
) -> StepOutcome {
    if cfg.providers.is_empty() {
        cfg.providers.push(ProviderCfg::default());
    }
    let mut p = cfg.providers[0].clone();
    let old_url = p.base_url.clone();
    p.base_url = inp.ask("Base URL (Enter = skip)", &p.base_url.clone());
    if p.base_url.trim().is_empty() {
        cfg.providers[0] = p;
        println!("{}", crate::ui::notify_skip("Provider dilewati.", None));
        return StepOutcome::Skipped;
    }
    if p.base_url != old_url {
        // URL berubah: deteksi ulang, protokol provider lama dibuang.
        p.protocol = detect_protocol(&p.base_url).into();
    } else if p.protocol.is_empty() {
        p.protocol = detect_protocol(&p.base_url).into();
    }
    let has_key = secrets.get(&p.api_key_env).is_some();
    let key = inp.line(if has_key {
        "API key (Enter = pakai yang tersimpan): "
    } else {
        "API key: "
    });
    if !key.is_empty() {
        secrets.set(&p.api_key_env.clone(), &key);
    }
    let api_key = secrets.get(&p.api_key_env);
    // Fetch timeout pendek + spinner (ui::fetch_models); gagal/kosong/batal
    // selalu jatuh ke ketik model manual, bukan menggantung/menyerah.
    let mut fetch_ok = false;
    match crate::ui::fetch_models(&p, api_key.as_deref()) {
        Ok(models) if !models.is_empty() => {
            fetch_ok = true;
            println!("{} model", models.len());
            match crate::ui::pick_model(&models, &p.model, &p.name) {
                Some(m) => p.model = m,
                None => {
                    println!("Pilihan dibatalkan; ketik model manual atau Enter untuk tetap.");
                    p.model = inp.ask("Model", &p.model.clone());
                }
            }
        }
        Ok(_) => {
            println!("Daftar model kosong dari provider.");
            p.model = inp.ask("Model", &p.model.clone());
        }
        Err(e) => {
            println!(
                "{}",
                crate::ui::notify_err(
                    &format!("Gagal mengambil daftar model: {}", e.message),
                    Some("Ketik model manual di bawah.")
                )
            );
            p.model = inp.ask("Model", &p.model.clone());
        }
    }
    if p.model.trim().is_empty() {
        cfg.providers[0] = p;
        println!(
            "{}",
            crate::ui::notify_err("Model kosong; provider belum selesai diatur.", None)
        );
        return StepOutcome::Failed("model kosong".into());
    }
    // Probe jujur: hanya "OK" bila tool-calling benar-benar didukung.
    let mut probe_ok = false;
    if let Ok(db) = crate::store::open_existing(&paths.db()) {
        let report = {
            let _quiet = crate::ui::NoEchoGuard::enter_keep_queue();
            let spinner = crate::ui::Spinner::start("mengetes model");
            let r = crate::provider::probe(&p, api_key.as_deref(), &[], &db, false);
            drop(spinner);
            r
        };
        crate::ui::clear_line();
        let tc = report["capabilities"]["tool_calling"]["status"]
            .as_str()
            .unwrap_or("unknown");
        if tc == "supported" {
            probe_ok = true;
            println!(
                "{}",
                crate::ui::notify_ok(
                    "Model tersimpan dan terbukti jalan: tool-calling didukung.",
                    None
                )
            );
        } else {
            println!(
                "{}",
                crate::ui::notify_warn(
                    &format!(
                        "Model tersimpan, belum terbukti jalan: tool-calling {}.",
                        tc
                    ),
                    None
                )
            );
        }
    }
    cfg.providers[0] = p;
    // Probe gagal/belum terbukti = bukan Done, walau key tersimpan
    // dan fetch model berhasil. Model tetap tersimpan sebagian.
    if provider_step_done(api_key.is_some(), fetch_ok, probe_ok) {
        StepOutcome::Done
    } else {
        println!(
            "{}",
            crate::ui::notify_warn(
                "Provider tersimpan sebagian, belum terbukti jalan (probe gagal); langkah provider belum selesai.",
                None
            )
        );
        StepOutcome::Failed("probe provider gagal/belum terbukti".into())
    }
}

fn step_telegram(inp: &mut Input, cfg: &mut Config, secrets: &mut Secrets) -> StepOutcome {
    let token = inp.line("Token bot (Enter = skip): ");
    if token.is_empty() && secrets.get(&cfg.telegram.token_env).is_none() {
        cfg.telegram.enabled = false;
        println!("{}", crate::ui::notify_skip("Telegram dilewati.", None));
        return StepOutcome::Skipped;
    }
    if !token.is_empty() {
        secrets.set(&cfg.telegram.token_env.clone(), &token);
    }
    let allow = cfg
        .telegram
        .allowlist
        .iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    cfg.telegram.allowlist = parse_i64_list(&inp.ask("User ID kamu", &allow));
    if cfg.telegram.allowlist.is_empty() {
        cfg.telegram.enabled = false;
        println!(
            "{}",
            crate::ui::notify_err(
                "Allowlist kosong; Telegram belum diaktifkan (bot akan menolak semua pesan).",
                None
            )
        );
        return StepOutcome::Failed("allowlist telegram kosong".into());
    }
    cfg.telegram.enabled = true;
    if cfg.telegram.group_policy.is_empty() {
        cfg.telegram.group_policy = "mention".into();
    }
    StepOutcome::Done
}

fn run_step(
    step: &str,
    inp: &mut Input,
    cfg: &mut Config,
    secrets: &mut Secrets,
    paths: &Paths,
) -> StepOutcome {
    match step {
        "provider" => step_provider(inp, cfg, secrets, paths),
        "telegram" => step_telegram(inp, cfg, secrets),
        _ => StepOutcome::Skipped,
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
    if provider_complete(cfg, secrets) {
        println!(
            "{}",
            crate::ui::notify_ok(
                &format!("Tersimpan. Model aktif {}", model),
                Some("Jalankan: neko")
            )
        );
    } else if !model.is_empty() {
        println!(
            "{}",
            crate::ui::notify_warn(
                &format!(
                    "Tersimpan sebagian. Model {} belum bisa dipakai: API key/provider belum lengkap.",
                    model
                ),
                Some("Jalankan `neko setup` untuk melengkapi provider.")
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
    let telegram_ok = cfg.telegram.enabled
        && !cfg.telegram.allowlist.is_empty()
        && secrets.get(&cfg.telegram.token_env).is_some();
    if telegram_ok {
        println!("{}", crate::ui::notify_ok("Telegram aktif.", None));
    } else if secrets.get(&cfg.telegram.token_env).is_some() || !cfg.telegram.allowlist.is_empty() {
        println!(
            "{}",
            crate::ui::notify_warn(
                "Telegram belum lengkap (token/allowlist); belum diaktifkan.",
                None
            )
        );
    } else {
        println!("{}", crate::ui::notify_skip("Telegram dilewati.", None));
    }
    if !cfg.setup.completed {
        println!(
            "{}",
            crate::ui::notify_warn("Setup belum selesai.", Some("Lanjutkan: `neko setup`."))
        );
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

struct Noninteractive {
    touched: bool,
    failed: Vec<String>,
}

fn apply_noninteractive(
    cfg: &mut Config,
    secrets: &mut Secrets,
    args: &[String],
) -> Noninteractive {
    let mut out = Noninteractive {
        touched: false,
        failed: vec![],
    };
    if let Some(name) = arg_value(args, "--name") {
        if name.trim().is_empty() {
            out.failed.push("nama kosong".into());
        } else {
            cfg.agent.display_name = name;
        }
        out.touched = true;
    }
    let url = arg_value(args, "--provider-url");
    let model = arg_value(args, "--provider-model");
    let protocol = arg_value(args, "--provider-protocol");
    let key_env = arg_value(args, "--provider-key-env");
    if url.is_some() || model.is_some() || protocol.is_some() || key_env.is_some() {
        if cfg.providers.is_empty() {
            cfg.providers.push(ProviderCfg::default());
        }
        let old_url = cfg.providers[0].base_url.clone();
        {
            let p = &mut cfg.providers[0];
            if let Some(u) = &url {
                p.base_url = u.clone();
            }
            if let Some(m) = model {
                p.model = m;
            }
            match &protocol {
                Some(pr) if KNOWN_PROTOCOLS.contains(&pr.as_str()) => p.protocol = pr.clone(),
                Some(pr) => out.failed.push(format!("protokol tidak dikenal: {}", pr)),
                None => {
                    if url.is_some() && p.base_url != old_url {
                        // URL berubah tanpa protokol eksplisit: deteksi ulang.
                        p.protocol = detect_protocol(&p.base_url).into();
                    }
                }
            }
            if let Some(env_name) = &key_env {
                p.api_key_env = env_name.clone();
            }
        }
        if let Some(env_name) = key_env {
            match std::env::var(&env_name) {
                Ok(v) if !v.is_empty() => secrets.set(&env_name, &v),
                _ => {
                    LogRecord::new(
                        "warn",
                        "setup",
                        "SETUP_PROVIDER_KEY_ENV_EMPTY",
                        format!("env {} kosong/tidak ada; API key belum tersimpan", env_name),
                    )
                    .hint("export env tersebut lalu ulangi, atau isi secrets.toml manual")
                    .emit();
                    out.failed
                        .push(format!("env {} kosong; API key belum tersimpan", env_name));
                }
            }
        }
        if provider_complete(cfg, secrets) && out.failed.is_empty() {
            mark(cfg, "provider", "done");
        } else {
            if !provider_complete(cfg, secrets) {
                out.failed
                    .push("provider belum lengkap (base URL/model/API key)".into());
            }
            mark(cfg, "provider", "failed");
        }
        out.touched = true;
    }
    let tg_env = arg_value(args, "--telegram-token-env");
    let allow = arg_value(args, "--allowlist");
    if tg_env.is_some() || allow.is_some() {
        if let Some(env_name) = tg_env {
            cfg.telegram.token_env = env_name.clone();
            match std::env::var(&env_name) {
                Ok(v) if !v.is_empty() => secrets.set(&env_name, &v),
                _ => {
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
                    out.failed.push(format!(
                        "env {} kosong; token Telegram belum tersimpan",
                        env_name
                    ));
                }
            }
        }
        if let Some(a) = allow {
            cfg.telegram.allowlist = parse_i64_list(&a);
        }
        let telegram_ok =
            secrets.get(&cfg.telegram.token_env).is_some() && !cfg.telegram.allowlist.is_empty();
        cfg.telegram.enabled = telegram_ok;
        if telegram_ok {
            mark(cfg, "telegram", "done");
        } else {
            out.failed
                .push("telegram belum lengkap (token/allowlist)".into());
            mark(cfg, "telegram", "failed");
        }
        out.touched = true;
    }
    if let Some(mode) = arg_value(args, "--gateway-mode") {
        match mode.as_str() {
            "andal" | "reliable" => cfg.power.gateway_mode = "reliable".into(),
            "hemat" | "battery_saver" => cfg.power.gateway_mode = "battery_saver".into(),
            "campuran" | "mixed" => cfg.power.gateway_mode = "mixed".into(),
            other => out
                .failed
                .push(format!("mode gateway tidak dikenal: {}", other)),
        }
        if out.failed.is_empty() {
            mark(cfg, "gateway", "done");
        }
        out.touched = true;
    }
    out
}

pub fn run_setup(cfg: &mut Config, secrets: &mut Secrets, paths: &Paths, args: &[String]) -> i32 {
    paths.ensure_all(cfg);
    // Permission TIDAK pernah ditimpa setup: pilihan user (read-only/full/
    // workspace + daftar allow/ask/deny) dipertahankan apa adanya.

    if has_arg(args, "--skip-all") {
        for step in STEPS {
            mark(cfg, step, "skipped");
        }
        // flag non-interaktif lain tetap boleh mengisi sebagian (mis. provider)
        let applied = apply_noninteractive(cfg, secrets, args);
        cfg.setup.completed = provider_complete(cfg, secrets) && applied.failed.is_empty();
        return match persist(cfg, secrets, paths) {
            Ok(()) => {
                if applied.touched {
                    println!("Setup sebagian dari flag; langkah lain dilewati.");
                } else {
                    println!(
                        "Setup dilewati semua. Default aman aktif; fitur yang belum diatur nonaktif."
                    );
                }
                println!("Lanjutkan kapan saja: `neko setup`. Cek status: `neko doctor`.");
                for f in &applied.failed {
                    eprintln!("gagal: {}", f);
                }
                print_summary(cfg, secrets, paths);
                if applied.failed.is_empty() {
                    0
                } else {
                    2
                }
            }
            Err(e) => {
                eprintln!("setup gagal menyimpan: {}", e);
                1
            }
        };
    }

    let applied = apply_noninteractive(cfg, secrets, args);
    if applied.touched && !std::io::stdin().is_terminal() {
        cfg.setup.completed = provider_complete(cfg, secrets) && applied.failed.is_empty();
        return match persist(cfg, secrets, paths) {
            Ok(()) => {
                for f in &applied.failed {
                    eprintln!("gagal: {}", f);
                }
                print_summary(cfg, secrets, paths);
                if applied.failed.is_empty() {
                    0
                } else {
                    2
                }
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
        cfg.setup.completed = provider_complete(cfg, secrets)
            && cfg.setup.progress.get("provider").map(|s| s.as_str()) == Some("done");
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
    paths.ensure_all(cfg);
    let total = STEPS.len();
    let mut outcomes: Vec<StepOutcome> = Vec::new();
    for (i, step) in STEPS.iter().enumerate() {
        println!("\n[{}/{}] {}", i + 1, total, step_title(step));
        let outcome = run_step(step, &mut inp, cfg, secrets, paths);
        mark(cfg, step, outcome.state());
        outcomes.push(outcome);
        cfg.setup.completed = false;
        if let Err(e) = persist(cfg, secrets, paths) {
            eprintln!("gagal menyimpan progres setup: {}", e);
            return 1;
        }
        if inp.eof && i + 1 < total {
            println!(
                "{}",
                crate::ui::notify_warn("Input berakhir; setup belum selesai.", None)
            );
            print_summary(cfg, secrets, paths);
            return 2;
        }
    }
    // Selesai = provider benar-benar bisa dipakai; Telegram boleh skip.
    cfg.setup.completed =
        outcomes.first() == Some(&StepOutcome::Done) && provider_complete(cfg, secrets);
    match persist(cfg, secrets, paths) {
        Ok(()) => {
            print_summary(cfg, secrets, paths);
            if outcomes.iter().any(|o| matches!(o, StepOutcome::Failed(_))) {
                2
            } else {
                0
            }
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
        let applied = apply_noninteractive(&mut cfg, &mut secrets, &args);
        assert!(
            applied.touched && applied.failed.is_empty(),
            "{:?}",
            applied.failed
        );
        assert_eq!(cfg.provider_for_role("brain").unwrap().model, "model-x");
        assert_eq!(cfg.telegram.allowlist, vec![111, 222]);
        assert!(secrets.get("NEKO_TEST_PROVIDER_KEY_X").is_some());
        let report = activation_report(&cfg, &secrets);
        assert_eq!(report["status"], "siap");
        let _ = std::fs::remove_dir_all(&paths.home);
    }
    #[test]
    fn deteksi_ulang_protokol_saat_url_berubah() {
        assert_eq!(
            detect_protocol("https://api.anthropic.com/v1"),
            "anthropic-messages"
        );
        assert_eq!(
            detect_protocol("https://generativelanguage.googleapis.com/v1beta"),
            "gemini-generate-content"
        );
        assert_eq!(
            detect_protocol("https://api.example.com/v1"),
            "openai-chat-completions"
        );
        // Provider lama anthropic, URL diganti tanpa flag protokol:
        // protokol lama tidak boleh nyangkut.
        let mut cfg = Config::default();
        cfg.providers.push(ProviderCfg {
            base_url: "https://api.anthropic.com/v1".into(),
            protocol: "anthropic-messages".into(),
            model: "m".into(),
            ..Default::default()
        });
        let mut secrets = Secrets::default();
        secrets.set("NEKO_PROVIDER_KEY", "sk-x");
        let args = vec![
            "--provider-url".to_string(),
            "https://api.example.com/v1".to_string(),
        ];
        let applied = apply_noninteractive(&mut cfg, &mut secrets, &args);
        assert!(applied.failed.is_empty(), "{:?}", applied.failed);
        assert_eq!(cfg.providers[0].protocol, "openai-chat-completions");
    }
    #[test]
    fn noninteraktif_tidak_lengkap_jujur_failed() {
        let mut cfg = Config::default();
        cfg.agent.permission_mode = "read-only".into();
        cfg.permissions.deny = vec!["bash".into()];
        let mut secrets = Secrets::default();
        // Hanya URL: model + key belum ada -> failed, bukan done.
        let args = vec![
            "--provider-url".to_string(),
            "https://api.example.com/v1".to_string(),
        ];
        let applied = apply_noninteractive(&mut cfg, &mut secrets, &args);
        assert!(!applied.failed.is_empty());
        assert_eq!(
            cfg.setup.progress.get("provider").map(|s| s.as_str()),
            Some("failed")
        );
        assert!(!cfg.setup.skipped.iter().any(|s| s == "provider"));
        // Telegram token env kosong + tanpa allowlist -> failed, tidak enabled.
        std::env::remove_var("NEKO_TEST_TG_KOSONG_X");
        let args = vec![
            "--telegram-token-env".to_string(),
            "NEKO_TEST_TG_KOSONG_X".to_string(),
        ];
        let applied = apply_noninteractive(&mut cfg, &mut secrets, &args);
        assert!(!applied.failed.is_empty());
        assert!(!cfg.telegram.enabled);
        assert_eq!(
            cfg.setup.progress.get("telegram").map(|s| s.as_str()),
            Some("failed")
        );
        // Permission tidak ditimpa setup.
        assert_eq!(cfg.agent.permission_mode, "read-only");
        assert_eq!(cfg.permissions.deny, vec!["bash".to_string()]);
    }
    #[test]
    fn skip_all_tidak_menimpa_permission() {
        let paths = temp_paths("perm");
        let mut cfg = Config::default();
        cfg.agent.permission_mode = "full".into();
        cfg.permissions.allow = vec!["read".into()];
        let mut secrets = Secrets::default();
        let rc = run_setup(&mut cfg, &mut secrets, &paths, &["--skip-all".to_string()]);
        assert_eq!(rc, 0);
        assert_eq!(cfg.agent.permission_mode, "full");
        assert_eq!(cfg.permissions.allow, vec!["read".to_string()]);
        assert_eq!(
            cfg.setup.progress.get("provider").map(|s| s.as_str()),
            Some("skipped")
        );
        let _ = std::fs::remove_dir_all(&paths.home);
    }
}
