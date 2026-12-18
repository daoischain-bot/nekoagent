//! Wizard `neko setup`: interaktif ringan untuk layar HP, setiap langkah
//! punya pilihan "Lewati dulu", di awal ada "Lewati semua", "Mulai cepat",
//! dan "Mulai dengan Telegram". Progres tersimpan di config (setup.progress)
//! sehingga wizard bisa dilanjutkan; bagian yang dilewati tercatat di
//! setup.skipped dan dilaporkan doctor sebagai belum_diatur, bukan error.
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

pub const STEPS: &[&str] = &[
    "identitas",
    "provider",
    "tools",
    "web",
    "browser",
    "telegram",
    "permission",
    "gateway",
    "heartbeat",
    "memory",
    "logging",
];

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
    /// Input rahasia: echo dimatikan bila stdin tty (lewat stty), selalu dipulihkan.
    fn secret(&mut self, prompt: &str) -> String {
        let tty = std::io::stdin().is_terminal();
        if tty {
            let _ = std::process::Command::new("stty").arg("-echo").status();
        }
        let v = self.line(prompt);
        if tty {
            let _ = std::process::Command::new("stty").arg("echo").status();
            println!();
        }
        v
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
    fn yes_no(&mut self, label: &str, current: bool) -> bool {
        let v = self
            .line(&format!(
                "{} [{}] (y/n): ",
                label,
                if current { "y" } else { "n" }
            ))
            .to_lowercase();
        match v.as_str() {
            "y" | "ya" | "yes" | "true" | "1" => true,
            "n" | "tidak" | "no" | "false" | "0" => false,
            _ => current,
        }
    }
    /// Pilihan bernomor; Enter = nilai saat ini bila ada di daftar, selain itu pilihan pertama.
    fn choice(&mut self, label: &str, options: &[(&str, &str)], current: &str) -> String {
        println!("{}", label);
        for (i, (val, desc)) in options.iter().enumerate() {
            println!(
                "  {}. {}{}",
                i + 1,
                desc,
                if *val == current { " (sekarang)" } else { "" }
            );
        }
        let v = self.line("Pilih nomor (Enter = tetap): ");
        if v.is_empty() {
            if options.iter().any(|(val, _)| *val == current) {
                return current.to_string();
            }
            return options
                .first()
                .map(|(val, _)| val.to_string())
                .unwrap_or_default();
        }
        if let Ok(n) = v.parse::<usize>() {
            if n >= 1 && n <= options.len() {
                return options[n - 1].0.to_string();
            }
        }
        // terima juga nilai langsung
        if let Some((val, _)) = options.iter().find(|(val, _)| *val == v) {
            return val.to_string();
        }
        println!("Pilihan tidak dikenal, memakai: {}", current);
        current.to_string()
    }
    fn tri(&mut self, label: &str, current: &str) -> String {
        self.choice(
            label,
            &[
                ("auto", "auto (probe provider)"),
                ("true", "true (paksa aktif)"),
                ("false", "false (paksa mati)"),
            ],
            current,
        )
    }
    /// Gerbang per langkah: true = kerjakan, false = Lewati dulu.
    fn gate(&mut self, title: &str) -> bool {
        let v = self
            .line(&format!(
                "\n== {} ==\nEnter = atur sekarang, s = Lewati dulu: ",
                title
            ))
            .to_lowercase();
        !(v == "s" || v == "skip" || v == "lewati")
    }
}

fn parse_i64_list(s: &str) -> Vec<i64> {
    s.split([',', ' ', ';'])
        .filter_map(|p| p.trim().parse::<i64>().ok())
        .collect()
}
fn parse_str_list(s: &str) -> Vec<String> {
    s.split([',', ';'])
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

// ---------- langkah-langkah ----------
fn step_identitas(inp: &mut Input, cfg: &mut Config) {
    cfg.agent.display_name = inp.ask("Nama tampilan agent", &cfg.agent.display_name.clone());
    cfg.agent.persona = inp.ask("Persona (kosong = bawaan)", &cfg.agent.persona.clone());
    cfg.agent.language = inp.ask("Bahasa (id/en/...)", &cfg.agent.language.clone());
    cfg.agent.timezone = inp.ask("Timezone", &cfg.agent.timezone.clone());
}

fn step_provider(inp: &mut Input, cfg: &mut Config, secrets: &mut Secrets) {
    if cfg.providers.is_empty() {
        cfg.providers.push(ProviderCfg::default());
    }
    let mut p = cfg.providers[0].clone();
    p.name = inp.ask("Nama provider", &p.name.clone());
    p.protocol = inp.choice(
        "Protokol provider:",
        &[
            ("openai-chat-completions", "OpenAI Chat Completions"),
            ("openai-responses", "OpenAI Responses"),
            ("anthropic-messages", "Anthropic Messages"),
            ("gemini-generate-content", "Gemini GenerateContent"),
        ],
        &p.protocol.clone(),
    );
    p.base_url = inp.ask(
        "Base URL (mis. https://api.example.com/v1)",
        &p.base_url.clone(),
    );
    let key = inp.secret("API key (tersembunyi, Enter = tetap/kosong): ");
    if !key.is_empty() {
        secrets.set(&p.api_key_env.clone(), &key);
    }
    p.model = inp.ask("Model", &p.model.clone());
    let roles = inp.ask(
        "Peran (brain,judge,vision,transcription,tts,embedding,fallback)",
        &p.roles.join(","),
    );
    let roles = parse_str_list(&roles);
    if !roles.is_empty() {
        p.roles = roles;
    }
    println!("Kemampuan provider (auto = diprobe saat dipakai):");
    p.capabilities.streaming = inp.tri("  streaming", &p.capabilities.streaming.clone());
    p.capabilities.tool_calling = inp.tri("  tool calling", &p.capabilities.tool_calling.clone());
    p.capabilities.vision = inp.tri("  vision", &p.capabilities.vision.clone());
    p.capabilities.transcription =
        inp.tri("  transkripsi suara", &p.capabilities.transcription.clone());
    p.capabilities.text_to_speech =
        inp.tri("  text-to-speech", &p.capabilities.text_to_speech.clone());
    p.capabilities.embedding = inp.tri("  embedding", &p.capabilities.embedding.clone());
    cfg.providers[0] = p;
}

fn step_tools(inp: &mut Input, cfg: &mut Config) {
    cfg.tools.shell = inp.yes_no("Tool shell", cfg.tools.shell);
    cfg.tools.files = inp.yes_no("Tool file", cfg.tools.files);
    cfg.tools.git = inp.yes_no("Tool git", cfg.tools.git);
    cfg.tools.web_fetch = inp.yes_no("Web fetch", cfg.tools.web_fetch);
    cfg.tools.web_search = inp.yes_no("Web search", cfg.tools.web_search);
    cfg.tools.mcp = inp.yes_no("MCP", cfg.tools.mcp);
    cfg.tools.browsing = inp.choice(
        "Browsing:",
        &[
            ("auto", "auto (fetch -> Obscura -> Chromium)"),
            ("fetch", "fetch saja"),
            ("obscura", "Obscura saja"),
            ("chromium", "Chromium saja"),
            ("firefox", "Firefox"),
            ("external", "browser eksternal"),
            ("off", "mati"),
        ],
        &cfg.tools.browsing.clone(),
    );
    cfg.tools.termux_api = inp.tri("Termux:API", &cfg.tools.termux_api.clone());
    cfg.tools.lsp = inp.tri("LSP", &cfg.tools.lsp.clone());
    cfg.features.subagents = inp.yes_no("Subagent", cfg.features.subagents);
    cfg.features.multi_agent = inp.yes_no("Multi-agent", cfg.features.multi_agent);
    cfg.features.voice = inp.tri("Voice", &cfg.features.voice.clone());
    cfg.features.vision = inp.tri("Vision", &cfg.features.vision.clone());
}

fn step_web(inp: &mut Input, cfg: &mut Config, secrets: &mut Secrets) {
    cfg.web.search_base_url = inp.ask(
        "Base URL search API (kosong = tanpa search berbayar)",
        &cfg.web.search_base_url.clone(),
    );
    if !cfg.web.search_base_url.is_empty() {
        let key = inp.secret("API key search (tersembunyi, Enter = tetap): ");
        if !key.is_empty() {
            secrets.set(&cfg.web.search_api_key_env.clone(), &key);
        }
    }
    if let Ok(n) = inp
        .ask(
            "Timeout fetch (detik)",
            &cfg.web.fetch_timeout_seconds.to_string(),
        )
        .parse()
    {
        cfg.web.fetch_timeout_seconds = n;
    }
    cfg.web.allow_private_network = inp.yes_no(
        "Izinkan fetch jaringan privat/LAN (berisiko SSRF)",
        cfg.web.allow_private_network,
    );
}

fn step_browser(inp: &mut Input, cfg: &mut Config) {
    println!(
        "Browser utama Obscura (render JS), kedua Chromium (CDP) untuk halaman kompleks/login."
    );
    cfg.browser.primary_engine = inp.choice(
        "Browser utama:",
        &[
            ("obscura", "Obscura"),
            ("chromium", "Chromium"),
            ("firefox", "Firefox"),
            ("fetch", "fetch saja"),
            ("off", "mati"),
        ],
        &cfg.browser.primary_engine.clone(),
    );
    cfg.browser.fallback_engine = inp.choice(
        "Browser kedua/cadangan:",
        &[
            ("chromium", "Chromium"),
            ("obscura", "Obscura"),
            ("firefox", "Firefox"),
            ("external", "eksternal"),
            ("off", "tidak ada"),
        ],
        &cfg.browser.fallback_engine.clone(),
    );
    cfg.browser.profile = inp.choice(
        "Profil browser:",
        &[
            ("ephemeral", "ephemeral (bersih tiap sesi)"),
            ("persistent", "persistent (login tersimpan)"),
        ],
        &cfg.browser.profile.clone(),
    );
    cfg.browser.obscura_path = inp.ask(
        "Path binary Obscura (kosong = cari di PATH)",
        &cfg.browser.obscura_path.clone(),
    );
    cfg.browser.chromium_path = inp.ask(
        "Path binary Chromium (kosong = cari di PATH)",
        &cfg.browser.chromium_path.clone(),
    );
    cfg.browser.headless = inp.yes_no("Headless", cfg.browser.headless);
    cfg.browser.human_handoff = inp.yes_no(
        "Serah terima manusia untuk CAPTCHA/2FA/pembayaran",
        cfg.browser.human_handoff,
    );
}

fn step_telegram(inp: &mut Input, cfg: &mut Config, secrets: &mut Secrets) {
    cfg.telegram.enabled = inp.yes_no("Aktifkan Telegram", cfg.telegram.enabled);
    if !cfg.telegram.enabled {
        return;
    }
    let token = inp.secret("Token bot Telegram dari @BotFather (tersembunyi, Enter = tetap): ");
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
    cfg.telegram.allowlist = parse_i64_list(&inp.ask("Allowlist user ID (pisah koma)", &allow));
    cfg.telegram.group_policy = inp.choice(
        "Kebijakan grup:",
        &[
            ("mention", "hanya saat di-mention"),
            ("command", "hanya perintah /"),
            ("all", "semua pesan"),
            ("off", "abaikan grup"),
        ],
        &cfg.telegram.group_policy.clone(),
    );
    let groups = cfg
        .telegram
        .group_allowlist
        .iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    cfg.telegram.group_allowlist = parse_i64_list(&inp.ask(
        "Allowlist grup ID (pisah koma, kosong = semua grup sesuai kebijakan)",
        &groups,
    ));
}

fn step_permission(inp: &mut Input, cfg: &mut Config) {
    cfg.agent.permission_mode = inp.choice(
        "Mode permission:",
        &[
            ("read-only", "read-only (aman, tanpa tulis/eksekusi)"),
            (
                "workspace",
                "workspace (tulis di workspace, aksi berisiko minta izin)",
            ),
            ("full", "full (semua aksi, tetap ada deny-list)"),
        ],
        &cfg.agent.permission_mode.clone(),
    );
    cfg.agent.workspace = inp.ask(
        "Folder workspace (kosong = ~/.nekoagent/workspace)",
        &cfg.agent.workspace.clone(),
    );
}

fn step_gateway(inp: &mut Input, cfg: &mut Config) {
    cfg.power.gateway_mode = inp.choice(
        "Mode gateway:",
        &[
            (
                "reliable",
                "Andal (wake-lock, respons cepat, baterai lebih boros)",
            ),
            ("battery_saver", "Hemat (tidur agresif, heartbeat jarang)"),
            ("mixed", "Campuran (adaptif baterai/quiet hours)"),
        ],
        &cfg.power.gateway_mode.clone(),
    );
    cfg.power.wake_lock = inp.choice(
        "Wake-lock:",
        &[
            ("auto", "auto"),
            ("always", "selalu"),
            ("never", "tidak pernah"),
        ],
        &cfg.power.wake_lock.clone(),
    );
}

fn step_heartbeat(inp: &mut Input, cfg: &mut Config) {
    cfg.features.heartbeat = inp.yes_no("Heartbeat", cfg.features.heartbeat);
    cfg.features.cron = inp.yes_no("Cron/terjadwal", cfg.features.cron);
    if let Ok(n) = inp
        .ask(
            "Interval heartbeat (detik)",
            &cfg.power.heartbeat_interval_seconds.to_string(),
        )
        .parse()
    {
        cfg.power.heartbeat_interval_seconds = n;
    }
    cfg.power.quiet_hours = inp.ask(
        "Quiet hours (HH:MM-HH:MM, kosong = tidak ada)",
        &cfg.power.quiet_hours.clone(),
    );
    if let Ok(n) = inp
        .ask(
            "Baterai minimum heartbeat (%)",
            &cfg.power.heartbeat_min_battery.to_string(),
        )
        .parse()
    {
        cfg.power.heartbeat_min_battery = n;
    }
    if let Ok(n) = inp
        .ask(
            "Baterai minimum kerja berat (%)",
            &cfg.power.heavy_work_min_battery.to_string(),
        )
        .parse()
    {
        cfg.power.heavy_work_min_battery = n;
    }
    if let Ok(n) = inp
        .ask(
            "Process budget (phantom killer)",
            &cfg.power.process_budget.to_string(),
        )
        .parse()
    {
        cfg.power.process_budget = n;
    }
    if let Ok(n) = inp
        .ask(
            "Subagent paralel maksimum",
            &cfg.power.max_parallel_subagents.to_string(),
        )
        .parse()
    {
        cfg.power.max_parallel_subagents = n;
    }
}

fn step_memory(inp: &mut Input, cfg: &mut Config, secrets: &mut Secrets) {
    cfg.memory.consolidation = inp.yes_no("Konsolidasi memori", cfg.memory.consolidation);
    cfg.memory.embedding = inp.tri("Embedding memori", &cfg.memory.embedding.clone());
    cfg.features.learning = inp.yes_no("Learning/self-improvement", cfg.features.learning);
    if cfg.features.learning {
        cfg.learning.auto_promote = inp.yes_no(
            "Promosi otomatis setelah lulus eval",
            cfg.learning.auto_promote,
        );
        cfg.learning.candidate_build = inp.choice(
            "Build kandidat:",
            &[
                ("auto", "auto (jaringan/baterai/storage)"),
                ("github-actions", "GitHub Actions"),
                ("local", "lokal di HP"),
                ("queue", "antre sampai kondisi baik"),
            ],
            &cfg.learning.candidate_build.clone(),
        );
    }
    cfg.dashboard.enabled = inp.yes_no("Dashboard web lokal", cfg.dashboard.enabled);
    cfg.features.dashboard = cfg.dashboard.enabled;
    if cfg.dashboard.enabled {
        if let Ok(n) = inp
            .ask("Port dashboard", &cfg.dashboard.port.to_string())
            .parse()
        {
            cfg.dashboard.port = n;
        }
        if secrets.get(&cfg.dashboard.token_env).is_none() {
            secrets.set(&cfg.dashboard.token_env.clone(), &util::random_hex(24));
            println!("Token dashboard dibuat otomatis dan disimpan di secrets.toml.");
        }
    }
    cfg.update.channel_url = inp.ask(
        "URL manifest update (kosong = update manual)",
        &cfg.update.channel_url.clone(),
    );
    if !cfg.update.channel_url.is_empty() {
        cfg.update.pinned_signer_pubkey = inp.ask(
            "Public key signer update (base64, wajib)",
            &cfg.update.pinned_signer_pubkey.clone(),
        );
        cfg.update.auto_update = inp.yes_no("Auto-update", cfg.update.auto_update);
    }
}

fn step_logging(inp: &mut Input, cfg: &mut Config) {
    cfg.logging.debug = inp.yes_no("Logging debug (secret tetap diredaksi)", cfg.logging.debug);
    if let Ok(n) = inp
        .ask(
            "Retensi log (hari)",
            &cfg.logging.retention_days.to_string(),
        )
        .parse()
    {
        cfg.logging.retention_days = n;
    }
    if let Ok(n) = inp
        .ask(
            "Ukuran maks per file log (byte)",
            &cfg.logging.max_file_bytes.to_string(),
        )
        .parse()
    {
        cfg.logging.max_file_bytes = n;
    }
    if let Ok(n) = inp
        .ask(
            "Jumlah file log disimpan",
            &cfg.logging.keep_files.to_string(),
        )
        .parse()
    {
        cfg.logging.keep_files = n;
    }
}

fn run_step(step: &str, inp: &mut Input, cfg: &mut Config, secrets: &mut Secrets) {
    match step {
        "identitas" => step_identitas(inp, cfg),
        "provider" => step_provider(inp, cfg, secrets),
        "tools" => step_tools(inp, cfg),
        "web" => step_web(inp, cfg, secrets),
        "browser" => step_browser(inp, cfg),
        "telegram" => step_telegram(inp, cfg, secrets),
        "permission" => step_permission(inp, cfg),
        "gateway" => step_gateway(inp, cfg),
        "heartbeat" => step_heartbeat(inp, cfg),
        "memory" => step_memory(inp, cfg, secrets),
        "logging" => step_logging(inp, cfg),
        _ => log_err(
            "SETUP_UNKNOWN_STEP",
            format!("langkah setup tidak dikenal: {}", step),
            "bug internal",
        ),
    }
}

fn step_title(step: &str) -> &'static str {
    match step {
        "identitas" => "Identitas: nama/persona/bahasa/timezone",
        "provider" => "Provider AI (custom provider saja)",
        "tools" => "Tools",
        "web" => "Web fetch/search",
        "browser" => "Browser (Obscura utama, Chromium kedua)",
        "telegram" => "Telegram",
        "permission" => "Permission + workspace",
        "gateway" => "Mode gateway Andal/Hemat/Campuran",
        "heartbeat" => "Heartbeat/cron/quiet hours/baterai",
        "memory" => "Memory/learning/dashboard/update",
        "logging" => "Logging debug/retensi",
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

fn print_summary(cfg: &Config, secrets: &Secrets, paths: &Paths) {
    let report = activation_report(cfg, secrets);
    println!("\n== Ringkasan aktivasi ==");
    println!("Status: {}", report["status"].as_str().unwrap_or("-"));
    if let Some(steps) = report["next_steps"].as_array() {
        for s in steps {
            println!("- {}", s.as_str().unwrap_or(""));
        }
    }
    // doctor akhir ringkas (pasif); kegagalan membuka DB tidak menggagalkan setup.
    match crate::store::open(&paths.db()) {
        Ok(db) => {
            let d = crate::doctor::doctor(cfg, secrets, &db, paths, false);
            if let Some(checks) = d["checks"].as_array() {
                let rusak = checks.iter().filter(|c| c["status"] == "rusak").count();
                let belum = checks
                    .iter()
                    .filter(|c| c["status"] == "belum_diatur")
                    .count();
                println!(
                    "Doctor ringkas: {} cek, {} rusak, {} belum diatur. Detail: `neko doctor`",
                    checks.len(),
                    rusak,
                    belum
                );
                for c in checks.iter().filter(|c| c["status"] == "rusak") {
                    println!(
                        "  RUSAK {}: {}",
                        c["name"].as_str().unwrap_or(""),
                        c["perbaikan"].as_str().unwrap_or("")
                    );
                }
            }
        }
        Err(e) => log_err(
            "SETUP_DOCTOR_SKIPPED",
            "doctor akhir dilewati: DB tidak dapat dibuka",
            e,
        ),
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

    // ---------- interaktif ----------
    let mut inp = Input::new();
    println!("NekoAgent setup — semua langkah bisa dilewati dan dilanjutkan nanti.");
    let resume = !cfg.setup.completed && cfg.setup.progress.values().any(|v| v == "done");
    if resume {
        println!("Progres setup sebelumnya ditemukan; langkah selesai akan dilewati (pakai --redo untuk mengulang semua).");
    }
    let redo = has_arg(args, "--redo");

    let mode = inp.choice(
        "Mulai dari mana?",
        &[
            ("skip-all", "Lewati semua (default aman, atur nanti)"),
            ("quick", "Mulai cepat (identitas + provider + permission)"),
            (
                "telegram",
                "Mulai dengan Telegram (provider + Telegram + permission + gateway)",
            ),
            ("full", "Lengkap (semua langkah)"),
        ],
        "quick",
    );

    if mode == "skip-all" {
        for step in STEPS {
            mark(cfg, step, "skipped");
        }
        cfg.setup.completed = false;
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

    let plan: Vec<&str> = match mode.as_str() {
        "quick" => vec!["identitas", "provider", "permission"],
        "telegram" => vec!["provider", "telegram", "permission", "gateway"],
        _ => STEPS.to_vec(),
    };
    // langkah di luar rencana mode cepat/telegram dicatat sebagai dilewati
    for step in STEPS {
        if !plan.contains(step) && cfg.setup.progress.get(*step).map(|s| s.as_str()) != Some("done")
        {
            mark(cfg, step, "skipped");
        }
    }

    for step in &plan {
        if resume && !redo && cfg.setup.progress.get(*step).map(|s| s.as_str()) == Some("done") {
            println!("(lewati {}: sudah selesai sebelumnya)", step);
            continue;
        }
        if inp.gate(step_title(step)) {
            run_step(step, &mut inp, cfg, secrets);
            mark(cfg, step, "done");
        } else {
            mark(cfg, step, "skipped");
            println!(
                "{} dilewati dulu; bisa diatur nanti dengan `neko setup`.",
                step
            );
        }
        // progres tersimpan tiap langkah: aman bila proses dibunuh Android
        if let Err(e) = persist(cfg, secrets, paths) {
            eprintln!("gagal menyimpan progres setup: {}", e);
            return 1;
        }
        if inp.eof {
            println!("Input berakhir; progres tersimpan, lanjutkan dengan `neko setup`.");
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
