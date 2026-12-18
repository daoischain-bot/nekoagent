//! Structured logging for EVERY error and significant event. No error is swallowed:
//! callers use `log_err` / `NekoError::log` and the `?`-with-context helpers.
//! Records go to JSONL (machine) and render colored for Termux from the same record.
//! Secrets are redacted BEFORE persistence; debug mode never un-redacts.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::util;

/// Structured-log macros: `log_info!(component, code, message)` or with a
/// builder closure for fields/hints: `log_error!(c, code, msg, |r| r.hint(..))`.
macro_rules! log_info {
    ($comp:expr, $code:expr, $msg:expr) => {
        $crate::log::LogRecord::new("info", $comp, $code, $msg).emit()
    };
    ($comp:expr, $code:expr, $msg:expr, $build:expr) => {
        $build($crate::log::LogRecord::new("info", $comp, $code, $msg)).emit()
    };
}
macro_rules! log_warn {
    ($comp:expr, $code:expr, $msg:expr) => {
        $crate::log::LogRecord::new("warn", $comp, $code, $msg).emit()
    };
    ($comp:expr, $code:expr, $msg:expr, $build:expr) => {
        $build($crate::log::LogRecord::new("warn", $comp, $code, $msg)).emit()
    };
}
macro_rules! log_error {
    ($comp:expr, $code:expr, $msg:expr) => {
        $crate::log::LogRecord::new("error", $comp, $code, $msg).emit()
    };
    ($comp:expr, $code:expr, $msg:expr, $build:expr) => {
        $build($crate::log::LogRecord::new("error", $comp, $code, $msg)).emit()
    };
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LogRecord {
    pub ts_ms: i64,
    pub time: String,
    pub level: String, // trace|debug|info|warn|error|fatal
    pub component: String,
    pub code: String, // stable error/event code, e.g. PROVIDER_HTTP_429
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub causes: Vec<String>,
    pub trace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    #[serde(default)]
    pub retry: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl LogRecord {
    pub fn new(level: &str, component: &str, code: &str, message: impl Into<String>) -> Self {
        let ts = util::now_ms();
        LogRecord {
            ts_ms: ts,
            time: util::fmt_time(ts),
            level: level.into(),
            component: component.into(),
            code: code.into(),
            message: message.into(),
            causes: vec![],
            trace_id: current_trace(),
            task_id: None,
            session_id: None,
            fields: BTreeMap::new(),
            http_status: None,
            exit_code: None,
            signal: None,
            retry: 0,
            outcome: None,
            hint: None,
        }
    }
    pub fn task(mut self, t: &str) -> Self {
        self.task_id = Some(t.into());
        self
    }
    pub fn session(mut self, s: &str) -> Self {
        self.session_id = Some(s.into());
        self
    }
    pub fn field(mut self, k: &str, v: impl Into<String>) -> Self {
        self.fields.insert(k.into(), v.into());
        self
    }
    pub fn cause(mut self, c: impl Into<String>) -> Self {
        self.causes.push(c.into());
        self
    }
    pub fn hint(mut self, h: impl Into<String>) -> Self {
        self.hint = Some(h.into());
        self
    }
    pub fn outcome(mut self, o: impl Into<String>) -> Self {
        self.outcome = Some(o.into());
        self
    }
    pub fn http(mut self, s: u16) -> Self {
        self.http_status = Some(s);
        self
    }
    pub fn exit(mut self, c: i32) -> Self {
        self.exit_code = Some(c);
        self
    }
    pub fn signal(mut self, s: i32) -> Self {
        self.signal = Some(s);
        self
    }
    pub fn retry(mut self, r: u32) -> Self {
        self.retry = r;
        self
    }
    pub fn emit(self) {
        emit(self);
    }
}

thread_local! {
    static TRACE: std::cell::RefCell<String> = std::cell::RefCell::new(util::new_id("trace"));
    static TASK: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static SESSION: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}
pub fn new_trace() -> String {
    let t = util::new_id("trace");
    set_trace(&t);
    t
}
pub fn set_trace(t: &str) {
    TRACE.with(|c| *c.borrow_mut() = t.into());
}
pub fn current_trace() -> String {
    TRACE.with(|c| c.borrow().clone())
}
pub fn set_context(task: Option<&str>, session: Option<&str>) {
    TASK.with(|c| *c.borrow_mut() = task.map(|s| s.into()));
    SESSION.with(|c| *c.borrow_mut() = session.map(|s| s.into()));
}

pub struct LogConfig {
    pub dir: PathBuf,
    pub max_bytes: u64,
    pub keep_files: usize,
    pub retention_days: i64,
    pub debug: bool,
    pub stderr: bool,
}
static CFG: Mutex<Option<LogConfig>> = Mutex::new(None);
static SECRETS: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn init(dir: PathBuf, max_bytes: u64, keep_files: usize, retention_days: i64, debug: bool) {
    let _ = util::ensure_dir(&dir);
    *CFG.lock().unwrap() = Some(LogConfig {
        dir,
        max_bytes,
        keep_files,
        retention_days,
        debug,
        stderr: true,
    });
    prune_old();
    log_info!(
        "system",
        "LOG_INIT",
        format!(
            "logging terstruktur aktif (retensi {} hari)",
            retention_days
        )
    );
}
pub fn register_secret(s: &str) {
    if s.len() >= 6 {
        let mut v = SECRETS.lock().unwrap();
        if !v.iter().any(|x| x == s) {
            v.push(s.to_string());
        }
    }
}
pub fn redact(s: &str) -> String {
    let mut out = s.to_string();
    for sec in SECRETS.lock().unwrap().iter() {
        if out.contains(sec.as_str()) {
            out = out.replace(sec.as_str(), "[REDACTED]");
        }
    }
    // pattern-based: bearer tokens, api keys, telegram bot tokens, key=value secrets
    out = redact_patterns(&out);
    out
}
fn redact_patterns(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for token in s.split_inclusive(|c: char| {
        c.is_whitespace() || c == '"' || c == '\'' || c == ',' || c == ';'
    }) {
        let t = token.trim();
        let lower = t.to_lowercase();
        let secretish = (t.starts_with("sk-") && t.len() > 12)
            || (t.starts_with("Bearer") && t.len() > 12)
            || lower.starts_with("api_key=")
            || lower.starts_with("apikey=")
            || lower.starts_with("token=")
            || lower.starts_with("password=")
            || lower.starts_with("secret=")
            || lower.starts_with("authorization:")
            || is_telegram_token(t)
            || (t.len() > 40
                && t.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                && t.chars().any(|c| c.is_ascii_digit())
                && t.chars().any(|c| c.is_ascii_uppercase())
                && t.chars().any(|c| c.is_ascii_lowercase()));
        if secretish {
            // keep key name if present
            if let Some(eq) = token.find('=') {
                out.push_str(&token[..=eq]);
                out.push_str("[REDACTED]");
            } else {
                out.push_str("[REDACTED]");
            }
            let trail: String = token
                .chars()
                .rev()
                .take_while(|c| {
                    c.is_whitespace() || *c == '"' || *c == '\'' || *c == ',' || *c == ';'
                })
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            out.push_str(&trail);
        } else {
            out.push_str(token);
        }
    }
    out
}
fn is_telegram_token(t: &str) -> bool {
    // 123456789:AAE... 35 chars after colon
    if let Some((a, b)) = t.split_once(':') {
        a.len() >= 8
            && a.chars().all(|c| c.is_ascii_digit())
            && b.len() >= 30
            && b.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    } else {
        false
    }
}

fn level_rank(l: &str) -> u8 {
    match l {
        "trace" => 0,
        "debug" => 1,
        "info" => 2,
        "warn" => 3,
        "error" => 4,
        "fatal" => 5,
        _ => 2,
    }
}

pub fn emit(mut rec: LogRecord) {
    if rec.task_id.is_none() {
        rec.task_id = TASK.with(|c| c.borrow().clone());
    }
    if rec.session_id.is_none() {
        rec.session_id = SESSION.with(|c| c.borrow().clone());
    }
    rec.message = redact(&rec.message);
    rec.causes = rec.causes.iter().map(|c| redact(c)).collect();
    for v in rec.fields.values_mut() {
        *v = redact(v);
    }
    if let Some(h) = &rec.hint {
        rec.hint = Some(redact(h));
    }
    let line = serde_json::to_string(&rec).unwrap_or_else(|_| "{}".into());
    let guard = CFG.lock().unwrap();
    if let Some(cfg) = guard.as_ref() {
        if cfg.debug || level_rank(&rec.level) >= 2 {
            let path = cfg.dir.join("neko.jsonl");
            rotate_if_needed(cfg, &path);
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            {
                let _ = writeln!(f, "{}", line);
            }
        }
        if cfg.stderr && level_rank(&rec.level) >= 3 {
            eprintln!("{}", render_colored(&rec));
        }
    } else if level_rank(&rec.level) >= 3 {
        eprintln!("{}", render_colored(&rec));
    }
}

fn rotate_if_needed(cfg: &LogConfig, path: &Path) {
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() >= cfg.max_bytes {
            for i in (1..cfg.keep_files).rev() {
                let from = cfg.dir.join(format!("neko.jsonl.{}", i));
                let to = cfg.dir.join(format!("neko.jsonl.{}", i + 1));
                let _ = std::fs::rename(&from, &to);
            }
            let _ = std::fs::rename(path, cfg.dir.join("neko.jsonl.1"));
        }
    }
}
fn prune_old() {
    let (removed, failures) = {
        let guard = CFG.lock().unwrap();
        let mut removed = 0usize;
        let mut failures = 0usize;
        if let Some(cfg) = guard.as_ref() {
            let cutoff = util::now_ms() - cfg.retention_days * 86_400_000;
            if let Ok(rd) = std::fs::read_dir(&cfg.dir) {
                for e in rd.flatten() {
                    if let Ok(meta) = e.metadata() {
                        if let Ok(modified) = meta.modified() {
                            if let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH) {
                                if (dur.as_millis() as i64) < cutoff {
                                    match std::fs::remove_file(e.path()) {
                                        Ok(()) => removed += 1,
                                        Err(_) => failures += 1,
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        (removed, failures)
    };
    if failures > 0 {
        log_warn!(
            "system",
            "LOG_PRUNE_FAILED",
            format!("{} file log lama gagal dihapus saat retensi", failures)
        );
    }
    if removed > 0 {
        log_info!(
            "system",
            "LOG_PRUNED",
            format!("{} file log lama dihapus (retensi)", removed)
        );
    }
}

pub fn render_colored(rec: &LogRecord) -> String {
    use std::io::IsTerminal;
    let use_color = std::env::var_os("NO_COLOR").is_none()
        && (std::io::stdout().is_terminal() || std::io::stderr().is_terminal());
    if !use_color {
        let mut s = format!(
            "[{}] {} {} {} — {}",
            rec.level.to_uppercase(),
            rec.time,
            rec.component,
            rec.code,
            rec.message
        );
        if let Some(h) = rec.http_status {
            s.push_str(&format!(" http={}", h));
        }
        if let Some(e) = rec.exit_code {
            s.push_str(&format!(" exit={}", e));
        }
        if rec.retry > 0 {
            s.push_str(&format!(" retry={}", rec.retry));
        }
        s.push_str(&format!(" trace={}", rec.trace_id));
        if let Some(t) = &rec.task_id {
            s.push_str(&format!(" task={}", t));
        }
        for c in &rec.causes {
            s.push_str(&format!("\n  sebab: {}", c));
        }
        if let Some(h) = &rec.hint {
            s.push_str(&format!("\n  perbaikan: {}", h));
        }
        return s;
    }
    let color = match rec.level.as_str() {
        "fatal" => "\x1b[1;41m",
        "error" => "\x1b[1;31m",
        "warn" => "\x1b[1;33m",
        "info" => "\x1b[36m",
        "debug" => "\x1b[2m",
        _ => "\x1b[2m",
    };
    let mut s = format!(
        "{}[{}]\x1b[0m {} {} {} — {}",
        color,
        rec.level.to_uppercase(),
        rec.time,
        rec.component,
        rec.code,
        rec.message
    );
    if let Some(h) = rec.http_status {
        s.push_str(&format!(" http={}", h));
    }
    if let Some(e) = rec.exit_code {
        s.push_str(&format!(" exit={}", e));
    }
    if let Some(sig) = rec.signal {
        s.push_str(&format!(" signal={}", sig));
    }
    if rec.retry > 0 {
        s.push_str(&format!(" retry={}", rec.retry));
    }
    s.push_str(&format!(" trace={}", rec.trace_id));
    if let Some(t) = &rec.task_id {
        s.push_str(&format!(" task={}", t));
    }
    for c in &rec.causes {
        s.push_str(&format!("\n  sebab: {}", c));
    }
    if let Some(h) = &rec.hint {
        s.push_str(&format!("\n  perbaikan: {}", h));
    }
    s
}

/// Safe user-facing summary for chat errors: message + stable code + trace id.
pub fn user_summary(rec: &LogRecord) -> String {
    format!(
        "⚠️ {} [{}] trace={}{}",
        redact(&rec.message),
        rec.code,
        rec.trace_id,
        rec.hint
            .as_ref()
            .map(|h| format!("\n💡 {}", h))
            .unwrap_or_default()
    )
}

#[derive(Default, Clone)]
pub struct LogFilter {
    pub errors_only: bool,
    pub component: Option<String>,
    pub task: Option<String>,
    pub session: Option<String>,
    pub since_ms: Option<i64>,
    pub limit: usize,
}
pub fn read_logs(dir: &Path, filter: &LogFilter) -> Vec<LogRecord> {
    let mut out = Vec::new();
    let mut files = vec![dir.join("neko.jsonl")];
    for i in 1..=10 {
        files.push(dir.join(format!("neko.jsonl.{}", i)));
    }
    for f in files {
        if let Ok(text) = std::fs::read_to_string(&f) {
            for line in text.lines() {
                if let Ok(rec) = serde_json::from_str::<LogRecord>(line) {
                    if filter.errors_only && level_rank(&rec.level) < 4 {
                        continue;
                    }
                    if let Some(c) = &filter.component {
                        if &rec.component != c {
                            continue;
                        }
                    }
                    if let Some(t) = &filter.task {
                        if rec.task_id.as_deref() != Some(t.as_str()) {
                            continue;
                        }
                    }
                    if let Some(s) = &filter.session {
                        if rec.session_id.as_deref() != Some(s.as_str()) {
                            continue;
                        }
                    }
                    if let Some(since) = filter.since_ms {
                        if rec.ts_ms < since {
                            continue;
                        }
                    }
                    out.push(rec);
                }
            }
        }
    }
    out.sort_by_key(|r| r.ts_ms);
    let limit = if filter.limit == 0 { 200 } else { filter.limit };
    if out.len() > limit {
        out.drain(..out.len() - limit);
    }
    out
}

/// Install panic hook: panic is logged structured before unwinding.
pub fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "panic tanpa pesan".into()
        };
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_default();
        log_error!(
            "system",
            "PANIC",
            format!("panic: {}", msg),
            |mut r: LogRecord| {
                r.level = "fatal".into();
                r.field("location", loc)
                    .hint("jalankan `neko logs --errors` dan `neko doctor`; state persisten aman di SQLite")
                    .outcome("proses akan keluar; supervisor/watchdog dapat me-restart")
            }
        );
        prev(info);
    }));
}
