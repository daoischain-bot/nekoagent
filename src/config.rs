use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::log::{self, LogRecord};
use crate::util;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub setup: SetupCfg,
    pub agent: AgentCfg,
    pub providers: Vec<ProviderCfg>,
    pub features: Features,
    pub tools: ToolsCfg,
    pub web: WebCfg,
    pub browser: BrowserCfg,
    pub telegram: TelegramCfg,
    pub power: PowerCfg,
    pub memory: MemoryCfg,
    pub learning: LearningCfg,
    pub dashboard: DashboardCfg,
    pub update: UpdateCfg,
    pub logging: LoggingCfg,
    pub retention: RetentionCfg,
    pub mcp_servers: Vec<McpServerCfg>,
    pub lsp: LspCfg,
    pub agents: Vec<AgentProfileCfg>,
    pub permissions: PermissionsCfg,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SetupCfg {
    pub completed: bool,
    pub skipped: Vec<String>,
    pub progress: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentCfg {
    pub display_name: String,
    pub persona: String,
    pub language: String,
    pub timezone: String,
    pub permission_mode: String, // read-only|workspace|full
    pub workspace: String,
    pub max_steps: u32,
    pub max_task_seconds: u64,
    pub max_tokens_per_task: u64,
    pub system_prompt_extra: String,
    pub theme: String, // neko|sakura|ocean|mono
}
impl Default for AgentCfg {
    fn default() -> Self {
        AgentCfg {
            display_name: "NekoAgent".into(),
            persona: "".into(),
            language: "id".into(),
            timezone: "Asia/Jakarta".into(),
            permission_mode: "workspace".into(),
            workspace: "".into(),
            max_steps: 40,
            max_task_seconds: 1800,
            max_tokens_per_task: 400_000,
            system_prompt_extra: "".into(),
            theme: "neko".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderCfg {
    pub name: String,
    pub protocol: String, // openai-chat-completions|openai-responses|anthropic-messages|gemini-generate-content
    pub base_url: String,
    pub api_key_env: String, // name in secrets.toml or env var
    pub model: String,
    pub roles: Vec<String>, // brain|judge|vision|transcription|tts|embedding|fallback
    pub headers: BTreeMap<String, String>,
    pub secret_headers: Vec<String>, // header names whose values live in secrets.toml as provider:header
    pub timeout_seconds: u64,
    pub max_retries: u32,
    pub capabilities: Capabilities,
    pub quirks: Vec<String>,
    pub price_input_per_mtok: f64,
    pub price_output_per_mtok: f64,
}
impl Default for ProviderCfg {
    fn default() -> Self {
        ProviderCfg {
            name: "utama".into(),
            protocol: "openai-chat-completions".into(),
            base_url: "".into(),
            api_key_env: "NEKO_PROVIDER_KEY".into(),
            model: "".into(),
            roles: vec!["brain".into()],
            headers: BTreeMap::new(),
            secret_headers: vec![],
            timeout_seconds: 180,
            max_retries: 2,
            capabilities: Capabilities::default(),
            quirks: vec![],
            price_input_per_mtok: 0.0,
            price_output_per_mtok: 0.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Capabilities {
    pub streaming: String,
    pub tool_calling: String,
    pub vision: String,
    pub transcription: String,
    pub text_to_speech: String,
    pub embedding: String,
    pub context_tokens: u64,
}
impl Default for Capabilities {
    fn default() -> Self {
        Capabilities {
            streaming: "auto".into(),
            tool_calling: "auto".into(),
            vision: "auto".into(),
            transcription: "auto".into(),
            text_to_speech: "auto".into(),
            embedding: "auto".into(),
            context_tokens: 128_000,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Features {
    pub dashboard: bool,
    pub heartbeat: bool,
    pub learning: bool,
    pub cron: bool,
    pub voice: String,
    pub vision: String,
    pub subagents: bool,
    pub multi_agent: bool,
}
impl Default for Features {
    fn default() -> Self {
        Features {
            dashboard: false,
            heartbeat: true,
            learning: true,
            cron: true,
            voice: "auto".into(),
            vision: "auto".into(),
            subagents: true,
            multi_agent: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolsCfg {
    pub shell: bool,
    pub files: bool,
    pub git: bool,
    pub web_fetch: bool,
    pub web_search: bool,
    pub browsing: String, // off|fetch|obscura|chromium|firefox|external|auto
    pub termux_api: String,
    pub mcp: bool,
    pub lsp: String,
    pub bash_timeout_seconds: u64,
    pub max_output_bytes: usize,
}
impl Default for ToolsCfg {
    fn default() -> Self {
        ToolsCfg {
            shell: true,
            files: true,
            git: true,
            web_fetch: true,
            web_search: true,
            browsing: "auto".into(),
            termux_api: "auto".into(),
            mcp: true,
            lsp: "auto".into(),
            bash_timeout_seconds: 300,
            max_output_bytes: 60_000,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WebCfg {
    pub search_base_url: String,
    pub search_api_key_env: String,
    pub fetch_timeout_seconds: u64,
    pub max_fetch_bytes: usize,
    pub allow_private_network: bool,
    pub user_agent: String,
}
impl Default for WebCfg {
    fn default() -> Self {
        WebCfg {
            search_base_url: "".into(),
            search_api_key_env: "NEKO_SEARCH_KEY".into(),
            fetch_timeout_seconds: 30,
            max_fetch_bytes: 2_000_000,
            allow_private_network: false,
            user_agent: "NekoAgent/1.0 (Termux; +https://example.invalid/nekoagent)".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserCfg {
    pub primary_engine: String,
    pub fallback_engine: String,
    pub profile: String,
    pub headless: bool,
    pub cdp_transport: String,
    pub idle_timeout_seconds: u64,
    pub max_tabs: usize,
    pub viewport: String,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub block_media: String,
    pub human_handoff: bool,
    pub obscura_path: String,
    pub chromium_path: String,
    pub firefox_path: String,
    pub obscura_cdp_port: u16,
    pub download_max_bytes: usize,
    pub allow_private_network: bool,
}
impl Default for BrowserCfg {
    fn default() -> Self {
        BrowserCfg {
            primary_engine: "obscura".into(),
            fallback_engine: "chromium".into(),
            profile: "ephemeral".into(),
            headless: true,
            cdp_transport: "pipe".into(),
            idle_timeout_seconds: 120,
            max_tabs: 2,
            viewport: "mobile".into(),
            viewport_width: 412,
            viewport_height: 915,
            block_media: "auto".into(),
            human_handoff: true,
            obscura_path: "".into(),
            chromium_path: "".into(),
            firefox_path: "".into(),
            obscura_cdp_port: 0,
            download_max_bytes: 50_000_000,
            allow_private_network: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TelegramCfg {
    pub enabled: bool,
    pub token_env: String,
    pub allowlist: Vec<i64>,
    pub group_policy: String, // mention|command|all|off
    pub group_allowlist: Vec<i64>,
    pub poll_timeout_seconds: u64,
    pub stream_edit_min_ms: u64,
    pub max_download_bytes: usize,
}
impl Default for TelegramCfg {
    fn default() -> Self {
        TelegramCfg {
            enabled: false,
            token_env: "NEKO_TELEGRAM_TOKEN".into(),
            allowlist: vec![],
            group_policy: "mention".into(),
            group_allowlist: vec![],
            poll_timeout_seconds: 40,
            stream_edit_min_ms: 1200,
            max_download_bytes: 20_000_000,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct PowerCfg {
    pub gateway_mode: String, // reliable|battery_saver|mixed
    pub heartbeat_min_battery: u32,
    pub heavy_work_min_battery: u32,
    pub quiet_hours: String,
    pub heartbeat_interval_seconds: u64,
    pub process_budget: usize,
    pub max_parallel_subagents: usize,
    pub wake_lock: String, // auto|always|never
}
impl Default for PowerCfg {
    fn default() -> Self {
        PowerCfg {
            gateway_mode: "mixed".into(),
            heartbeat_min_battery: 25,
            heavy_work_min_battery: 40,
            quiet_hours: "23:00-06:30".into(),
            heartbeat_interval_seconds: 1800,
            process_budget: 14,
            max_parallel_subagents: 2,
            wake_lock: "auto".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryCfg {
    pub core_max_chars: usize,
    pub consolidation: bool,
    pub embedding: String,
}
impl Default for MemoryCfg {
    fn default() -> Self {
        MemoryCfg {
            core_max_chars: 12000,
            consolidation: true,
            embedding: "auto".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LearningCfg {
    pub auto_promote: bool,
    pub eval_budget_tokens: u64,
    pub min_eval_cases: usize,
    pub candidate_build: String, // auto|github-actions|local|queue
    pub repo_path: String,
}
impl Default for LearningCfg {
    fn default() -> Self {
        LearningCfg {
            auto_promote: true,
            eval_budget_tokens: 200_000,
            min_eval_cases: 6,
            candidate_build: "auto".into(),
            repo_path: "".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DashboardCfg {
    pub enabled: bool,
    pub port: u16,
    pub token_env: String,
}
impl Default for DashboardCfg {
    fn default() -> Self {
        DashboardCfg {
            enabled: false,
            port: 18789,
            token_env: "NEKO_DASHBOARD_TOKEN".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateCfg {
    pub channel_url: String,
    pub pinned_signer_pubkey: String,
    pub auto_update: bool,
    pub allow_downgrade: bool,
}
impl Default for UpdateCfg {
    fn default() -> Self {
        UpdateCfg {
            channel_url: "".into(),
            pinned_signer_pubkey: "".into(),
            auto_update: false,
            allow_downgrade: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingCfg {
    pub debug: bool,
    pub max_file_bytes: u64,
    pub keep_files: usize,
    pub retention_days: i64,
}
impl Default for LoggingCfg {
    fn default() -> Self {
        LoggingCfg {
            debug: false,
            max_file_bytes: 5_000_000,
            keep_files: 5,
            retention_days: 30,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RetentionCfg {
    pub event_days: i64,
    pub trajectory_days: i64,
    pub artifact_days: i64,
    pub artifact_quota_bytes: u64,
    pub telemetry: bool,
}
impl Default for RetentionCfg {
    fn default() -> Self {
        RetentionCfg {
            event_days: 180,
            trajectory_days: 90,
            artifact_days: 30,
            artifact_quota_bytes: 500_000_000,
            telemetry: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct McpServerCfg {
    pub name: String,
    pub transport: String, // stdio|http
    pub command: String,
    pub args: Vec<String>,
    pub url: String,
    pub env: BTreeMap<String, String>,
    pub enabled: bool,
    pub pinned_tools_hash: String,
    pub allowed_tools: Vec<String>,
    pub timeout_seconds: u64,
}
impl Default for McpServerCfg {
    fn default() -> Self {
        McpServerCfg {
            name: "".into(),
            transport: "stdio".into(),
            command: "".into(),
            args: vec![],
            url: "".into(),
            env: BTreeMap::new(),
            enabled: true,
            pinned_tools_hash: "".into(),
            allowed_tools: vec![],
            timeout_seconds: 60,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LspCfg {
    pub servers: BTreeMap<String, String>,
    pub timeout_seconds: u64,
}
impl Default for LspCfg {
    fn default() -> Self {
        LspCfg {
            servers: BTreeMap::new(),
            timeout_seconds: 30,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentProfileCfg {
    pub name: String,
    pub persona: String,
    pub provider: String,
    pub model: String,
    pub workspace: String,
    pub permission_mode: String,
    pub allowed_tools: Vec<String>,
    pub telegram_chat_id: i64,
}
impl Default for AgentProfileCfg {
    fn default() -> Self {
        AgentProfileCfg {
            name: "".into(),
            persona: "".into(),
            provider: "".into(),
            model: "".into(),
            workspace: "".into(),
            permission_mode: "workspace".into(),
            allowed_tools: vec![],
            telegram_chat_id: 0,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PermissionsCfg {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
    pub allowed_paths: Vec<String>,
    pub denied_paths: Vec<String>,
}

pub struct Paths {
    pub home: PathBuf,
}
impl Paths {
    pub fn new() -> Self {
        Paths {
            home: util::home_dir(),
        }
    }
    pub fn config(&self) -> PathBuf {
        self.home.join("config.toml")
    }
    pub fn secrets(&self) -> PathBuf {
        self.home.join("secrets.toml")
    }
    pub fn db(&self) -> PathBuf {
        self.home.join("state.sqlite")
    }
    pub fn logs(&self) -> PathBuf {
        self.home.join("logs")
    }
    pub fn skills(&self) -> PathBuf {
        self.home.join("skills")
    }
    pub fn recipes(&self) -> PathBuf {
        self.home.join("recipes")
    }
    pub fn artifacts(&self) -> PathBuf {
        self.home.join("artifacts")
    }
    pub fn snapshots(&self) -> PathBuf {
        self.home.join("snapshots")
    }
    pub fn evals(&self) -> PathBuf {
        self.home.join("evals")
    }
    pub fn workspace(&self, cfg: &Config) -> PathBuf {
        if cfg.agent.workspace.is_empty() {
            self.home.join("workspace")
        } else {
            PathBuf::from(&cfg.agent.workspace)
        }
    }
    pub fn ensure_all(&self, cfg: &Config) {
        for d in [
            self.home.clone(),
            self.logs(),
            self.skills(),
            self.recipes(),
            self.artifacts(),
            self.snapshots(),
            self.evals(),
            self.home.join("memory"),
            self.home.join("sessions"),
            self.home.join("browser-profiles"),
            self.home.join("quarantine"),
            self.workspace(cfg),
        ] {
            if let Err(e) = util::ensure_dir(&d) {
                LogRecord::new(
                    "error",
                    "system",
                    "STORAGE_MKDIR_FAILED",
                    format!("gagal membuat folder {}", d.display()),
                )
                .cause(e.to_string())
                .hint("periksa izin dan ruang storage Termux")
                .emit();
            }
        }
    }
}

pub fn load_config(paths: &Paths) -> Config {
    match std::fs::read_to_string(paths.config()) {
        Ok(text) => match toml::from_str::<Config>(&text) {
            Ok(cfg) => cfg,
            Err(e) => {
                LogRecord::new(
                    "error",
                    "config",
                    "CONFIG_PARSE_FAILED",
                    "config.toml tidak valid; memakai default aman",
                )
                .cause(e.to_string())
                .hint("perbaiki config.toml atau jalankan `neko setup`")
                .emit();
                Config::default()
            }
        },
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                LogRecord::new(
                    "error",
                    "config",
                    "CONFIG_READ_FAILED",
                    "gagal membaca config.toml",
                )
                .cause(e.to_string())
                .emit();
            }
            Config::default()
        }
    }
}
pub fn save_config(paths: &Paths, cfg: &Config) -> Result<(), String> {
    let text = toml::to_string_pretty(cfg).map_err(|e| {
        LogRecord::new(
            "error",
            "config",
            "CONFIG_SERIALIZE_FAILED",
            "gagal serialisasi config",
        )
        .cause(e.to_string())
        .emit();
        e.to_string()
    })?;
    util::atomic_write(&paths.config(), text.as_bytes()).map_err(|e| {
        LogRecord::new(
            "error",
            "config",
            "CONFIG_WRITE_FAILED",
            "gagal menulis config.toml",
        )
        .cause(e.to_string())
        .hint("periksa izin folder ~/.nekoagent")
        .emit();
        e.to_string()
    })
}

#[derive(Default)]
pub struct Secrets {
    map: BTreeMap<String, String>,
}
impl Secrets {
    pub fn load(paths: &Paths) -> Secrets {
        let mut map = BTreeMap::new();
        if let Ok(text) = std::fs::read_to_string(paths.secrets()) {
            match toml::from_str::<BTreeMap<String, String>>(&text) {
                Ok(m) => map = m,
                Err(e) => LogRecord::new(
                    "error",
                    "config",
                    "SECRETS_PARSE_FAILED",
                    "secrets.toml tidak valid",
                )
                .cause(e.to_string())
                .hint("format: KUNCI = \"nilai\" per baris")
                .emit(),
            }
        }
        for v in map.values() {
            log::register_secret(v);
        }
        Secrets { map }
    }
    pub fn get(&self, name: &str) -> Option<String> {
        if let Some(v) = self.map.get(name) {
            if !v.is_empty() {
                return Some(v.clone());
            }
        }
        std::env::var(name).ok().filter(|v| !v.is_empty())
    }
    pub fn set(&mut self, name: &str, value: &str) {
        self.map.insert(name.into(), value.into());
        log::register_secret(value);
    }
    pub fn save(&self, paths: &Paths) -> Result<(), String> {
        let text = toml::to_string_pretty(&self.map).map_err(|e| e.to_string())?;
        util::atomic_write(&paths.secrets(), text.as_bytes()).map_err(|e| {
            LogRecord::new(
                "error",
                "config",
                "SECRETS_WRITE_FAILED",
                "gagal menulis secrets.toml",
            )
            .cause(e.to_string())
            .emit();
            e.to_string()
        })?;
        util::set_mode(&paths.secrets(), 0o600);
        Ok(())
    }
    pub fn names(&self) -> Vec<String> {
        self.map.keys().cloned().collect()
    }
}

impl Config {
    pub fn provider_for_role(&self, role: &str) -> Option<&ProviderCfg> {
        self.providers
            .iter()
            .find(|p| {
                p.roles.iter().any(|r| r == role) && !p.base_url.is_empty() && !p.model.is_empty()
            })
            .or_else(|| {
                if role == "brain" {
                    self.providers
                        .iter()
                        .find(|p| !p.base_url.is_empty() && !p.model.is_empty())
                } else {
                    None
                }
            })
    }
    pub fn activation_state(&self) -> &'static str {
        let brain = self.provider_for_role("brain").is_some();
        if !brain {
            "belum_diatur"
        } else if self.telegram.enabled && !self.telegram.allowlist.is_empty() {
            "siap"
        } else {
            "degradasi"
        }
    }
    pub fn skipped_sections(&self) -> Vec<String> {
        let mut v = vec![];
        if self.provider_for_role("brain").is_none() {
            v.push("provider".into());
        }
        if !self.telegram.enabled {
            v.push("telegram".into());
        }
        if self.tools.browsing == "off" {
            v.push("browser".into());
        }
        if !self.dashboard.enabled {
            v.push("dashboard".into());
        }
        if !self.features.heartbeat {
            v.push("heartbeat".into());
        }
        if !self.features.learning {
            v.push("learning".into());
        }
        v
    }
}
