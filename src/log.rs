//! Structured logging for EVERY error and significant event. No error is swallowed:
//! callers use `log_err` / `NekoError::log` and the `?`-with-context helpers.
//! Records go to a JSONL file ONLY. Raw logs are never printed to the terminal
//! (chat / setup / streaming stay clean) unless the caller explicitly enables
//! stderr via [`set_stderr_enabled`] (e.g. a `--verbose` flag); `debug` only
//! widens what is written to the file, it never un-redacts and never prints.
//! Secrets are redacted BEFORE persistence and before any rendering.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Seek, SeekFrom, Write};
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
        // File saja secara bawaan: log mentah tidak boleh mengotori
        // terminal chat/setup/streaming.
        stderr: false,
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
/// Explicit opt-in: also mirror log records to stderr. Only a deliberate
/// verbose mode should call this; chat/setup/streaming must not.
pub fn set_stderr_enabled(enabled: bool) {
    if let Some(cfg) = CFG.lock().unwrap().as_mut() {
        cfg.stderr = enabled;
    }
}
pub fn stderr_enabled() -> bool {
    CFG.lock()
        .unwrap()
        .as_ref()
        .map(|c| c.stderr)
        .unwrap_or(false)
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
    let mut registered: Vec<String> = SECRETS.lock().unwrap().clone();
    registered.sort_by_key(|x| std::cmp::Reverse(x.len()));
    for sec in registered.iter() {
        if out.contains(sec.as_str()) {
            out = out.replace(sec.as_str(), "[REDACTED]");
        }
    }
    // pattern-based: bearer tokens, api keys, telegram bot tokens, key=value secrets
    out = redact_patterns(&out);
    out
}
/// Redaksi khusus teks goal (dashboard/log/DB tugas): redaksi biasa
/// plus token polos mirip secret (campuran huruf+angka panjang tanpa
/// konteks kunci, mis. "pakai abc123def456ghi789"). Kata biasa tanpa
/// angka tidak disentuh.
pub fn redact_goal(s: &str) -> String {
    let base = redact(s);
    let mut out = String::with_capacity(base.len());
    for token in base.split_inclusive(|c: char| {
        c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | '(' | ')' | '[' | ']')
    }) {
        let t = token.trim_matches(|c: char| {
            c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | '(' | ')' | '[' | ']')
        });
        let plain_secret = t.len() >= 12
            && t.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '/' | '=' | '.')
            })
            && t.chars().any(|c| c.is_ascii_digit())
            && t.chars().any(|c| c.is_ascii_alphabetic());
        if plain_secret && !t.starts_with("[REDACTED]") {
            out.push_str(&token.replace(t, "[REDACTED]"));
        } else {
            out.push_str(token);
        }
    }
    out
}
/// Keys whose value is always a secret, in `key=value`, `key: value`,
/// `"key": "value"`, `--key value`, and URL query (`?api_key=...&x=1`) forms.
const SECRET_KEYS: &[&str] = &[
    "x-api-key",
    "api_key",
    "api-key",
    "apikey",
    "access_token",
    "refresh_token",
    "id_token",
    "auth_token",
    "client_secret",
    "private_key",
    "secret_key",
    "authorization",
    "proxy-authorization",
    "set-cookie",
    "cookie",
    "password",
    "passwd",
    "passphrase",
    "pass_phrase",
    "goal",
    "secret",
    "token",
    "session_id",
    "sessionid",
    "session",
];
/// Keys whose value runs to end-of-line (headers carry `;`-separated pairs).
const LINE_VALUE_KEYS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    // Passphrase/password/goal ber-spasi: nilai sampai akhir baris,
    // bukan hanya kata pertama ("passphrase: kata sandi panjang").
    "passphrase",
    "pass_phrase",
    "password",
    "passwd",
    "goal",
];

fn is_value_delim(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '&' | ';' | ',' | '"' | '\'' | ')' | ']' | '}' | '<' | '>' | '|'
        )
}

/// Redact `key<sep>value` occurrences anywhere in the text (URLs, JSON,
/// headers, shell commands), keeping the key and separator visible.
fn redact_key_values(s: &str) -> String {
    let bytes = s.as_bytes();
    let lower = s.to_lowercase();
    let lb = lower.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize; // byte cursor copied verbatim up to here
    let mut scan = 0usize;
    while scan < s.len() {
        // find earliest secret-key match at/after scan
        let mut best: Option<(usize, &'static str)> = None;
        for key in SECRET_KEYS {
            let mut from = scan;
            while let Some(pos) = lower[from..].find(key).map(|p| p + from) {
                // boundary before: not glued to a longer identifier
                // (allows `?`, `&`, `"`, `-` of `--key`, space, `{`, ...)
                let before_ok = pos == 0 || {
                    let c = lb[pos - 1] as char;
                    !(c.is_ascii_alphanumeric() || c == '_')
                };
                if before_ok {
                    if best.map(|(b, _)| pos < b).unwrap_or(true) {
                        best = Some((pos, key));
                    }
                    break;
                }
                from = pos + key.len();
                if from >= s.len() {
                    break;
                }
            }
        }
        let Some((kpos, key)) = best else { break };
        let mut j = kpos + key.len();
        // optional closing quote of a JSON key: "api_key":
        if j < s.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
            j += 1;
        }
        // separator: spaces/tabs then ':' or '=', or (only after --key) space
        let mut k = j;
        while k < s.len() && (bytes[k] == b' ' || bytes[k] == b'\t') {
            k += 1;
        }
        let dashdash = kpos >= 2 && &s[kpos - 2..kpos] == "--";
        let sep_end = if k < s.len() && (bytes[k] == b':' || bytes[k] == b'=') {
            let mut e = k + 1;
            while e < s.len() && (bytes[e] == b' ' || bytes[e] == b'\t') {
                e += 1;
            }
            Some(e)
        } else if dashdash && k > j {
            Some(k)
        } else {
            None
        };
        let Some(mut vstart) = sep_end else {
            scan = kpos + key.len();
            continue;
        };
        // optional opening quote of the value
        let quote = if vstart < s.len() && (bytes[vstart] == b'"' || bytes[vstart] == b'\'') {
            let q = bytes[vstart] as char;
            vstart += 1;
            Some(q)
        } else {
            None
        };
        // value extent
        let mut vend = vstart;
        if let Some(q) = quote {
            while vend < s.len() && !s[vend..].starts_with(q) {
                vend += s[vend..].chars().next().unwrap().len_utf8();
            }
        } else if LINE_VALUE_KEYS.contains(&key) {
            while vend < s.len() && bytes[vend] != b'\n' && bytes[vend] != b'\r' {
                vend += 1;
            }
            // trailing spaces are not part of the secret
            while vend > vstart && (bytes[vend - 1] == b' ' || bytes[vend - 1] == b'\t') {
                vend -= 1;
            }
        } else {
            while vend < s.len() {
                let c = s[vend..].chars().next().unwrap();
                if is_value_delim(c) {
                    break;
                }
                vend += c.len_utf8();
            }
        }
        if vend == vstart {
            scan = vstart.max(kpos + key.len());
            continue;
        }
        out.push_str(&s[i..vstart]);
        out.push_str("[REDACTED]");
        i = vend;
        scan = vend;
    }
    out.push_str(&s[i..]);
    out
}

/// `Bearer <tok>` / `Basic <tok>` anywhere (also inside an Authorization
/// value that was not already swallowed whole).
fn redact_auth_schemes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let lower = s.to_lowercase();
    let mut i = 0usize;
    let mut scan = 0usize;
    while scan < s.len() {
        let hit = ["bearer ", "basic "]
            .iter()
            .filter_map(|w| lower[scan..].find(w).map(|p| (p + scan, w.len())))
            .min_by_key(|(p, _)| *p);
        let Some((pos, wlen)) = hit else { break };
        let vstart = pos + wlen;
        let mut vend = vstart;
        while vend < s.len() {
            let c = s[vend..].chars().next().unwrap();
            if is_value_delim(c) {
                break;
            }
            vend += c.len_utf8();
        }
        if vend - vstart < 6 {
            scan = vstart;
            continue;
        }
        out.push_str(&s[i..vstart]);
        out.push_str("[REDACTED]");
        i = vend;
        scan = vend;
    }
    out.push_str(&s[i..]);
    out
}

/// Known secret prefixes, redacted wherever they appear (path, query, JSON).
const SECRET_PREFIXES: &[(&str, usize)] = &[
    ("sk-ant-", 10),
    ("sk-proj-", 10),
    ("sk-", 12),
    ("github_pat_", 10),
    ("ghp_", 10),
    ("gho_", 10),
    ("ghu_", 10),
    ("ghs_", 10),
    ("ghr_", 10),
    ("glpat-", 8),
    ("xoxb-", 8),
    ("xoxp-", 8),
    ("xoxa-", 8),
    ("xoxr-", 8),
    ("xoxs-", 8),
    ("AIza", 20),
    ("AKIA", 12),
    ("ASIA", 12),
    ("ya29.", 10),
    ("hf_", 10),
    ("gsk_", 10),
    ("xai-", 10),
    ("pplx-", 10),
    ("r8_", 10),
    ("AIzaSy", 20),
];

fn redact_prefixed(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    let mut scan = 0usize;
    while scan < s.len() {
        let hit = SECRET_PREFIXES
            .iter()
            .filter_map(|(p, min)| s[scan..].find(p).map(|pos| (pos + scan, *p, *min)))
            .min_by_key(|(pos, _, _)| *pos);
        let Some((pos, prefix, min_after)) = hit else {
            break;
        };
        let mut vend = pos + prefix.len();
        while vend < s.len() {
            let c = s[vend..].chars().next().unwrap();
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                vend += c.len_utf8();
            } else {
                break;
            }
        }
        if vend - (pos + prefix.len()) < min_after {
            scan = pos + prefix.len();
            continue;
        }
        out.push_str(&s[i..pos]);
        out.push_str("[REDACTED]");
        i = vend;
        scan = vend;
    }
    out.push_str(&s[i..]);
    out
}

/// Telegram bot tokens (`123456789:AAE...`), bare or inside
/// `https://api.telegram.org/bot<token>/sendMessage` / `.../file/bot<token>/...`.
fn redact_telegram_tokens(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    let mut scan = 0usize;
    while scan < s.len() {
        // find a digit run followed by ':' + >=30 token chars
        let mut found: Option<(usize, usize)> = None;
        let mut j = scan;
        while j < s.len() {
            if bytes[j].is_ascii_digit() {
                let start = j;
                while j < s.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j - start >= 8 && j < s.len() && bytes[j] == b':' {
                    let mut e = j + 1;
                    while e < s.len()
                        && (bytes[e].is_ascii_alphanumeric()
                            || bytes[e] == b'-'
                            || bytes[e] == b'_')
                    {
                        e += 1;
                    }
                    if e - (j + 1) >= 30 {
                        found = Some((start, e));
                        break;
                    }
                }
            } else {
                j += 1;
            }
        }
        let Some((start, end)) = found else { break };
        out.push_str(&s[i..start]);
        out.push_str("[REDACTED]");
        i = end;
        scan = end;
    }
    out.push_str(&s[i..]);
    out
}

/// JWTs (`eyJ.... .... ....`) and URL userinfo passwords (`scheme://u:p@host`).
fn redact_jwt_and_userinfo(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    let mut scan = 0usize;
    while scan < s.len() {
        if let Some(pos) = s[scan..].find("eyJ").map(|p| p + scan) {
            let mut vend = pos;
            while vend < s.len() {
                let c = s[vend..].chars().next().unwrap();
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                    vend += c.len_utf8();
                } else {
                    break;
                }
            }
            let tok = &s[pos..vend];
            if tok.matches('.').count() >= 2 && tok.len() >= 30 {
                out.push_str(&s[i..pos]);
                out.push_str("[REDACTED]");
                i = vend;
                scan = vend;
                continue;
            }
            scan = pos + 3;
        } else {
            break;
        }
    }
    out.push_str(&s[i..]);
    let s = out;
    // userinfo
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    let mut scan = 0usize;
    while let Some(rel) = s[scan..].find("://") {
        let auth_start = scan + rel + 3;
        let rest = &s[auth_start..];
        let auth_end = rest
            .find(|c: char| c == '/' || c.is_whitespace() || c == '"' || c == '\'')
            .unwrap_or(rest.len());
        let authority = &rest[..auth_end];
        if let Some(at) = authority.rfind('@') {
            if let Some(colon) = authority[..at].find(':') {
                let pstart = auth_start + colon + 1;
                let pend = auth_start + at;
                if pend > pstart {
                    out.push_str(&s[i..pstart]);
                    out.push_str("[REDACTED]");
                    i = pend;
                }
            }
        }
        scan = auth_start + auth_end.max(1);
        if scan >= s.len() {
            break;
        }
    }
    out.push_str(&s[i..]);
    out
}

/// PEM private-key blocks and long high-entropy bare tokens.
fn redact_pem_and_long(s: &str) -> String {
    let mut s = s.to_string();
    if let Some(b) = s.find("-----BEGIN") {
        if s[b..].contains("PRIVATE KEY-----") {
            if let Some(e) = s[b..].find("-----END") {
                let end = b + e;
                let tail = s[end..]
                    .find("-----")
                    .map(|p| end + p + 5)
                    .unwrap_or(s.len());
                s = format!("{}[REDACTED]{}", &s[..b], &s[tail..]);
            } else {
                s = format!("{}[REDACTED]", &s[..b]);
            }
        }
    }
    let mut out = String::with_capacity(s.len());
    for token in s.split_inclusive(|c: char| {
        c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | '(' | ')' | '[' | ']')
    }) {
        let t = token.trim_matches(|c: char| {
            c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | '(' | ')' | '[' | ']')
        });
        let long_secret = t.len() > 40
            && t.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '+')
            && t.chars().any(|c| c.is_ascii_digit())
            && t.chars().any(|c| c.is_ascii_uppercase())
            && t.chars().any(|c| c.is_ascii_lowercase());
        if long_secret {
            out.push_str(&token.replace(t, "[REDACTED]"));
        } else {
            out.push_str(token);
        }
    }
    out
}

fn redact_patterns(s: &str) -> String {
    let s = redact_key_values(s);
    let s = redact_auth_schemes(&s);
    let s = redact_prefixed(&s);
    let s = redact_telegram_tokens(&s);
    let s = redact_jwt_and_userinfo(&s);
    redact_pem_and_long(&s)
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

/// A record with every human-readable field redacted. Rendering and
/// persistence both go through this, so a record built by hand (never
/// emitted) still cannot leak a secret when rendered.
fn redacted(rec: &LogRecord) -> LogRecord {
    let mut r = rec.clone();
    r.level = redact(&r.level);
    r.component = redact(&r.component);
    r.code = redact(&r.code);
    r.message = redact(&r.message);
    r.causes = r.causes.iter().map(|c| redact(c)).collect();
    r.trace_id = redact(&r.trace_id);
    r.task_id = r.task_id.as_deref().map(redact);
    r.session_id = r.session_id.as_deref().map(redact);
    r.fields = r
        .fields
        .iter()
        .map(|(k, v)| (redact(k), redact(v)))
        .collect();
    r.outcome = r.outcome.as_deref().map(redact);
    r.hint = r.hint.as_deref().map(redact);
    r
}

#[cfg(unix)]
fn open_log_append(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    // A pre-existing file may carry looser permissions; tighten every time.
    let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
    Ok(f)
}
#[cfg(not(unix))]
fn open_log_append(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

pub fn emit(mut rec: LogRecord) {
    if rec.task_id.is_none() {
        rec.task_id = TASK.with(|c| c.borrow().clone());
    }
    if rec.session_id.is_none() {
        rec.session_id = SESSION.with(|c| c.borrow().clone());
    }
    let rec = redacted(&rec);
    let line = serde_json::to_string(&rec).unwrap_or_else(|_| "{}".into());
    let guard = CFG.lock().unwrap();
    // Tanpa config (belum init): diam. Log mentah tidak pernah dicetak ke
    // terminal chat/setup/streaming; stderr hanya bila diaktifkan eksplisit
    // lewat set_stderr_enabled (mode verbose).
    if let Some(cfg) = guard.as_ref() {
        if cfg.debug || level_rank(&rec.level) >= 2 {
            let path = cfg.dir.join("neko.jsonl");
            rotate_if_needed(cfg, &path);
            if let Ok(mut f) = open_log_append(&path) {
                let _ = writeln!(f, "{}", line);
            }
        }
        if cfg.stderr {
            eprintln!("{}", render_colored(&rec));
        }
    }
}

/// Own log files only: `neko.jsonl` and `neko.jsonl.<digits>`.
/// Returns the rotation index (0 = active) for own files.
fn own_log_index(name: &str) -> Option<usize> {
    if name == "neko.jsonl" {
        return Some(0);
    }
    let rest = name.strip_prefix("neko.jsonl.")?;
    if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
        rest.parse().ok()
    } else {
        None
    }
}

fn list_own_logs(dir: &Path) -> Vec<(usize, PathBuf)> {
    let mut v: Vec<(usize, PathBuf)> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                own_log_index(&name).map(|i| (i, e.path()))
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    v.sort_by_key(|(i, _)| *i);
    v
}

/// `keep_files` is the TOTAL number of log files kept, active included
/// (minimum 1). Rotation therefore leaves exactly `keep_files` files and
/// removes any stale higher-index files left by an older configuration.
fn rotate_if_needed(cfg: &LogConfig, path: &Path) {
    let keep = cfg.keep_files.max(1);
    // Drop stale files beyond the budget even without a rotation.
    for (idx, p) in list_own_logs(&cfg.dir) {
        if idx >= keep {
            let _ = std::fs::remove_file(p);
        }
    }
    if cfg.max_bytes == 0 {
        return; // rotation disabled
    }
    let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if len < cfg.max_bytes {
        return;
    }
    if keep == 1 {
        let _ = std::fs::remove_file(path);
        return;
    }
    // Shift .{keep-2} -> .{keep-1} ... .1 -> .2, active -> .1.
    // The old .{keep-1} is overwritten/removed first: total stays `keep`.
    let oldest = cfg.dir.join(format!("neko.jsonl.{}", keep - 1));
    let _ = std::fs::remove_file(&oldest);
    for i in (1..keep - 1).rev() {
        let from = cfg.dir.join(format!("neko.jsonl.{}", i));
        let to = cfg.dir.join(format!("neko.jsonl.{}", i + 1));
        let _ = std::fs::rename(&from, &to);
    }
    let _ = std::fs::rename(path, cfg.dir.join("neko.jsonl.1"));
    #[cfg(unix)]
    for (_, p) in list_own_logs(&cfg.dir) {
        util::set_mode(&p, 0o600);
    }
}

fn prune_old() {
    let (removed, failures) = {
        let guard = CFG.lock().unwrap();
        let mut removed = 0usize;
        let mut failures = 0usize;
        if let Some(cfg) = guard.as_ref() {
            // retention_days <= 0 means "keep forever", never "delete all".
            if cfg.retention_days > 0 {
                let cutoff = util::now_ms() - cfg.retention_days * 86_400_000;
                // ONLY our own rotated files; the active file and any
                // foreign file in the directory are never touched.
                for (idx, path) in list_own_logs(&cfg.dir) {
                    if idx == 0 {
                        continue;
                    }
                    let old = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| (d.as_millis() as i64) < cutoff)
                        .unwrap_or(false);
                    if old {
                        match std::fs::remove_file(&path) {
                            Ok(()) => removed += 1,
                            Err(_) => failures += 1,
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
    // Render ikut meredaksi: record yang dibangun manual / dibaca dari file
    // lama tidak boleh membocorkan rahasia ke terminal.
    let rec_owned = redacted(rec);
    let rec = &rec_owned;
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

/// Safe user-facing summary for chat errors: one clean sentence plus an
/// optional hint. No error code, no trace id, no raw detail — those live in
/// the log file for `neko logs`.
#[allow(dead_code)]
pub fn user_summary(rec: &LogRecord) -> String {
    let rec = redacted(rec);
    let msg = rec.message.trim();
    let mut s = if msg.is_empty() {
        "⚠️ Terjadi kesalahan.".to_string()
    } else {
        format!("⚠️ {}", msg)
    };
    if let Some(h) = rec.hint.as_deref().map(str::trim).filter(|h| !h.is_empty()) {
        s.push_str(&format!("\n💡 {}", h));
    }
    s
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
fn record_matches(rec: &LogRecord, filter: &LogFilter) -> bool {
    if filter.errors_only && level_rank(&rec.level) < 4 {
        return false;
    }
    if let Some(c) = &filter.component {
        if &rec.component != c {
            return false;
        }
    }
    if let Some(t) = &filter.task {
        if rec.task_id.as_deref() != Some(t.as_str()) {
            return false;
        }
    }
    if let Some(s) = &filter.session {
        if rec.session_id.as_deref() != Some(s.as_str()) {
            return false;
        }
    }
    if let Some(since) = filter.since_ms {
        if rec.ts_ms < since {
            return false;
        }
    }
    true
}

/// Read the newest `limit` matching records, chronological. Scans newest
/// file first and stops as soon as enough records are collected, so a
/// `limit: 5` status check never reads every rotated file.
pub fn read_logs(dir: &Path, filter: &LogFilter) -> Vec<LogRecord> {
    let limit = if filter.limit == 0 { 200 } else { filter.limit };
    let mut files = list_own_logs(dir); // index 0 = active (newest)
    files.sort_by_key(|(i, _)| *i);
    let mut newest_first: Vec<LogRecord> = Vec::new();
    for (_, f) in &files {
        if newest_first.len() >= limit {
            break;
        }
        if let Ok(text) = std::fs::read_to_string(f) {
            for line in text.lines().rev() {
                if newest_first.len() >= limit {
                    break;
                }
                if let Ok(rec) = serde_json::from_str::<LogRecord>(line) {
                    if record_matches(&rec, filter) {
                        newest_first.push(rec);
                    }
                }
            }
        }
    }
    newest_first.sort_by_key(|r| r.ts_ms);
    newest_first
}

/// Incremental cursor for `logs --follow`: remembers a byte offset per file
/// identity (inode on Unix, path elsewhere) so each poll reads only the
/// bytes appended since the last call, across rotations. A partial last
/// line is buffered until its newline arrives.
#[derive(Default)]
pub struct LogCursor {
    offsets: HashMap<String, (u64, String)>, // identity -> (offset, partial line)
    primed: bool,
}

fn file_identity(path: &Path) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(m) = std::fs::metadata(path) {
            return format!("ino:{}", m.ino());
        }
    }
    format!("path:{}", path.display())
}

impl LogCursor {
    /// Cursor positioned at the current end of every log file: the next
    /// `read_logs_after` returns only records written from now on.
    pub fn at_end(dir: &Path) -> Self {
        let mut c = LogCursor {
            offsets: HashMap::new(),
            primed: true,
        };
        for (_, p) in list_own_logs(dir) {
            let len = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            c.offsets.insert(file_identity(&p), (len, String::new()));
        }
        c
    }
}

/// Records appended since the cursor's last call (chronological, filtered,
/// capped at `filter.limit`). Files that appear after an `at_end` cursor
/// (fresh active file after rotation) are read from their start.
pub fn read_logs_after(dir: &Path, filter: &LogFilter, cursor: &mut LogCursor) -> Vec<LogRecord> {
    let limit = if filter.limit == 0 { 200 } else { filter.limit };
    let mut files = list_own_logs(dir);
    files.sort_by_key(|(i, _)| std::cmp::Reverse(*i)); // oldest first
    let mut out: Vec<LogRecord> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (_, path) in &files {
        let id = file_identity(path);
        seen.push(id.clone());
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let (offset, partial) = cursor.offsets.entry(id).or_insert((0, String::new()));
        if size < *offset {
            *offset = 0; // truncated / replaced
            partial.clear();
        }
        if size == *offset {
            continue;
        }
        let mut buf = Vec::new();
        if let Ok(mut f) = std::fs::File::open(path) {
            if f.seek(SeekFrom::Start(*offset)).is_ok() {
                let _ = f.read_to_end(&mut buf);
            }
        }
        *offset = size;
        let mut text = std::mem::take(partial);
        text.push_str(&String::from_utf8_lossy(&buf));
        let mut lines: Vec<&str> = text.split('\n').collect();
        let tail = lines.pop().unwrap_or("");
        *partial = tail.to_string();
        for line in lines {
            let line = line.trim_end_matches('\r');
            if line.is_empty() {
                continue;
            }
            if let Ok(rec) = serde_json::from_str::<LogRecord>(line) {
                if record_matches(&rec, filter) {
                    out.push(rec);
                }
            }
        }
    }
    // Forget identities that rotated away so the map stays bounded.
    cursor.offsets.retain(|id, _| seen.contains(id));
    cursor.primed = true;
    out.sort_by_key(|r| r.ts_ms);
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
        // Raw panic output would pollute chat/setup terminals; the
        // structured record above is the report. Only an explicit verbose
        // mode also gets the default hook's printout.
        if stderr_enabled() {
            prev(info);
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("neko-log-test-{}-{}", tag, util::random_hex(6)));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn redact_url_query_and_json_and_headers() {
        let cases = [
            "GET https://x.test/v1?api_key=supersecret123&model=a HTTP/1.1",
            "GET https://x.test/v1?model=a&api_key=supersecret123",
            r#"{"api_key": "supersecret123", "model": "a"}"#,
            r#"{"api_key":"supersecret123"}"#,
            "x-api-key: supersecret123",
            "X-Api-Key:supersecret123",
            "Cookie: session=abc123secret; theme=dark",
            "Set-Cookie: session=abc123secret; Path=/; HttpOnly",
            "Authorization: Bearer abc123secret456",
            "Authorization: Basic dXNlcjpwYXNz",
            "token=supersecret123 next",
            "--api-key supersecret123 run",
            "password: hunter2secret",
        ];
        for c in cases {
            let r = redact(c);
            assert!(!r.contains("supersecret123"), "{} -> {}", c, r);
            assert!(!r.contains("abc123secret"), "{} -> {}", c, r);
            assert!(!r.contains("dXNlcjpwYXNz"), "{} -> {}", c, r);
            assert!(!r.contains("hunter2secret"), "{} -> {}", c, r);
            assert!(r.contains("[REDACTED]"), "{} -> {}", c, r);
        }
        // non-secret neighbours survive
        assert!(redact("GET https://x.test/v1?api_key=supersecret123&model=a").contains("model=a"));
        assert!(
            redact(r#"{"api_key": "supersecret123", "model": "a"}"#).contains(r#""model": "a""#)
        );
    }

    #[test]
    fn redact_prefixed_and_telegram_and_jwt() {
        let tg = "123456789:AAEabcdefghijklmnopqrstuvwxyz0123456789";
        for c in [
            format!("https://api.telegram.org/bot{}/sendMessage", tg),
            format!("https://api.telegram.org/file/bot{}/photos/x.jpg", tg),
            format!("token bot {}", tg),
            "key sk-abcdefghijklmnopqrstuvwxyz0123456789 end".into(),
            "key sk-ant-api03-abcdefghijklmnopqrstuvwxyz end".into(),
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789".into(),
            "https://user:p4ssw0rdsecret@host.test/path".into(),
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signaturepart123".into(),
        ] {
            let r = redact(&c);
            assert!(!r.contains(tg), "{} -> {}", c, r);
            assert!(
                !r.contains("abcdefghijklmnopqrstuvwxyz0123456789"),
                "{} -> {}",
                c,
                r
            );
            assert!(!r.contains("p4ssw0rdsecret"), "{} -> {}", c, r);
            assert!(!r.contains("signaturepart123"), "{} -> {}", c, r);
        }
    }

    #[test]
    fn render_and_user_summary_redact_and_hide_code_trace() {
        let rec = LogRecord::new(
            "error",
            "provider",
            "PROVIDER_HTTP_401",
            "gagal api_key=supersecret123",
        )
        .cause("x-api-key: supersecret123")
        .hint("cek token=supersecret123");
        let rendered = render_colored(&rec);
        assert!(!rendered.contains("supersecret123"), "{}", rendered);
        let summary = user_summary(&rec);
        assert!(!summary.contains("supersecret123"), "{}", summary);
        assert!(!summary.contains("PROVIDER_HTTP_401"), "{}", summary);
        assert!(!summary.contains("trace"), "{}", summary);
    }

    #[test]
    fn rotation_keeps_exact_total_and_prune_only_own() {
        let dir = tmpdir("rotate");
        std::fs::write(dir.join("keepme.txt"), "x").unwrap();
        std::fs::write(dir.join("neko.jsonl.bak"), "x").unwrap();
        for i in 0..6 {
            let name = if i == 0 {
                "neko.jsonl".into()
            } else {
                format!("neko.jsonl.{}", i)
            };
            std::fs::write(dir.join(name), "x".repeat(100)).unwrap();
        }
        let cfg = LogConfig {
            dir: dir.clone(),
            max_bytes: 10,
            keep_files: 3,
            retention_days: 0,
            debug: false,
            stderr: false,
        };
        rotate_if_needed(&cfg, &dir.join("neko.jsonl"));
        // emit berikutnya membuat file aktif baru: total tepat keep_files
        std::fs::write(dir.join("neko.jsonl"), "baru\n").unwrap();
        let own = list_own_logs(&dir);
        assert_eq!(own.len(), 3, "total harus tepat keep_files: {:?}", own);
        assert!(dir.join("keepme.txt").exists());
        assert!(dir.join("neko.jsonl.bak").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_file_is_0600() {
        let dir = tmpdir("mode");
        let path = dir.join("neko.jsonl");
        std::fs::write(&path, "old\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            let f = open_log_append(&path).unwrap();
            drop(f);
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cursor_reads_only_appended() {
        let dir = tmpdir("cursor");
        let path = dir.join("neko.jsonl");
        let line = |ts: i64, msg: &str| {
            let mut r = LogRecord::new("info", "test", "T", msg);
            r.ts_ms = ts;
            serde_json::to_string(&r).unwrap()
        };
        std::fs::write(&path, format!("{}\n", line(1, "satu"))).unwrap();
        let filter = LogFilter {
            limit: 100,
            ..Default::default()
        };
        let mut cursor = LogCursor::at_end(&dir);
        assert!(read_logs_after(&dir, &filter, &mut cursor).is_empty());
        // append one full + one partial line
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(f, "{}", line(2, "dua")).unwrap();
        write!(f, "{}", &line(3, "tiga")[..20]).unwrap();
        drop(f);
        let got = read_logs_after(&dir, &filter, &mut cursor);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].message, "dua");
        // complete the partial line
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(f, "{}", &line(3, "tiga")[20..]).unwrap();
        drop(f);
        let got = read_logs_after(&dir, &filter, &mut cursor);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].message, "tiga");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
