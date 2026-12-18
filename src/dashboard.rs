//! Lightweight local dashboard: std::net TcpListener on 127.0.0.1 only, no
//! framework. Auth via X-Neko-Token header (API clients) or ?token= once,
//! exchanged for an HttpOnly session cookie; sessions expire, POSTs require a
//! per-session CSRF token. Mobile-friendly single page + JSON APIs
//! (/api/status /api/logs /api/tasks /api/metrics).
//!
//! Every error is logged with component "dashboard" and a stable code:
//! DASHBOARD_BIND / DASHBOARD_AUTH / DASHBOARD_CSRF / DASHBOARD_REQUEST /
//! DASHBOARD_RENDER / DASHBOARD_SETTINGS.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::config::{Config, Paths, Secrets};
use crate::log::{self, LogRecord};
use crate::store::{self, Db};
use crate::util;

const SESSION_TTL_MS: i64 = 12 * 60 * 60 * 1000;
const MAX_HEAD_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 64 * 1024;

fn log_err(code: &str, msg: impl Into<String>) -> LogRecord {
    LogRecord::new("error", "dashboard", code, msg)
}

// ---------------------------------------------------------------------------
// pure auth helpers (unit-tested, no network)
// ---------------------------------------------------------------------------

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

pub fn session_valid(expires_ms: i64, now_ms: i64) -> bool {
    now_ms < expires_ms
}

pub fn parse_cookie(header: &str, name: &str) -> Option<String> {
    for part in header.split(';') {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=') {
            if k.trim() == name {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

pub fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

pub fn parse_query(qs: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in qs.split('&') {
        if pair.is_empty() {
            continue;
        }
        match pair.split_once('=') {
            Some((k, v)) => {
                map.insert(url_decode(k), url_decode(v));
            }
            None => {
                map.insert(url_decode(pair), String::new());
            }
        }
    }
    map
}

pub fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Decide authentication from the presented credentials. Returns the session
/// id when cookie-authenticated (for CSRF lookup).
#[derive(Debug, PartialEq)]
pub enum Auth {
    HeaderToken,
    Session(String),
    Denied,
}

pub fn check_auth(
    expected_token: &str,
    header_token: Option<&str>,
    cookie_session: Option<&str>,
    sessions: &HashMap<String, Session>,
    now_ms: i64,
) -> Auth {
    if expected_token.is_empty() {
        return Auth::Denied;
    }
    if let Some(t) = header_token {
        if constant_time_eq(t, expected_token) {
            return Auth::HeaderToken;
        }
    }
    if let Some(sid) = cookie_session {
        if let Some(sess) = sessions.get(sid) {
            if session_valid(sess.expires_ms, now_ms) {
                return Auth::Session(sid.to_string());
            }
        }
    }
    Auth::Denied
}

#[derive(Clone)]
pub struct Session {
    pub expires_ms: i64,
    pub csrf: String,
}

type Sessions = Arc<Mutex<HashMap<String, Session>>>;

// ---------------------------------------------------------------------------
// server
// ---------------------------------------------------------------------------

struct Ctx {
    cfg: Config,
    token: String,
    db: Db,
    paths: Paths,
    sessions: Sessions,
}

/// Keadaan bind nyata port dashboard: "bound" bila ada yang
/// mendengarkan di 127.0.0.1:port, "free" bila bind percobaan
/// berhasil (dashboard tidak jalan), selain itu pesan error.
pub fn bind_state(port: u16) -> &'static str {
    // Probe connect, bukan bind: probe tidak boleh merebut port
    // sesaat dan menggagalkan bind dashboard yang sedang start.
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    match std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(300)) {
        Ok(_) => "bound",
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => "free",
        Err(_) => "error",
    }
}

/// Blocking dashboard server; returns when `stop` is set or binding fails.
/// Binds 127.0.0.1 only — never exposed to the LAN.
pub fn run_dashboard(cfg: &Config, secrets: &Secrets, db: &Db, paths: &Paths, stop: &AtomicBool) {
    let token = match secrets.get(&cfg.dashboard.token_env) {
        Some(t) if t.len() >= 12 => t,
        _ => {
            log_err("DASHBOARD_AUTH",
                format!("token dashboard belum diatur/terlalu pendek ({}); dashboard tidak dimulai", cfg.dashboard.token_env))
                .hint("isi token acak minimal 12 karakter di secrets.toml atau jalankan `neko setup` bagian dashboard")
                .emit();
            return;
        }
    };
    let listener = match TcpListener::bind(("127.0.0.1", cfg.dashboard.port)) {
        Ok(l) => l,
        Err(e) => {
            log_err(
                "DASHBOARD_BIND",
                format!("gagal bind 127.0.0.1:{}", cfg.dashboard.port),
            )
            .cause(e.to_string())
            .hint("port mungkin dipakai proses lain; ubah dashboard.port di config")
            .emit();
            return;
        }
    };
    if let Err(e) = listener.set_nonblocking(true) {
        log_err("DASHBOARD_BIND", "gagal set nonblocking listener")
            .cause(e.to_string())
            .emit();
        return;
    }
    LogRecord::new(
        "info",
        "dashboard",
        "DASHBOARD_BIND",
        format!(
            "dashboard mendengarkan di http://127.0.0.1:{}",
            cfg.dashboard.port
        ),
    )
    .emit();

    let ctx = Arc::new(Ctx {
        cfg: cfg.clone(),
        token,
        db: db.clone(),
        paths: Paths {
            home: paths.home.clone(),
        },
        sessions: Arc::new(Mutex::new(HashMap::new())),
    });
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _addr)) => {
                let ctx = ctx.clone();
                std::thread::spawn(move || handle_connection(stream, &ctx));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                log_err("DASHBOARD_BIND", "accept koneksi gagal")
                    .cause(e.to_string())
                    .emit();
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }
    LogRecord::new("info", "dashboard", "DASHBOARD_BIND", "dashboard berhenti").emit();
}

struct Request {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: String,
}

fn read_request(stream: &mut TcpStream) -> Result<Request, String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > MAX_HEAD_BYTES {
            return Err("header request terlalu besar".into());
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Err("koneksi ditutup sebelum request lengkap".into()),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) => return Err(format!("gagal membaca request: {}", e)),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.lines();
    let request_line = lines.next().ok_or("request line kosong")?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_uppercase();
    let target = parts.next().unwrap_or("/").to_string();
    if method.is_empty() || !target.starts_with('/') {
        return Err(format!(
            "request line tidak valid: {}",
            util::truncate(request_line, 120)
        ));
    }
    let mut headers: HashMap<String, String> = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
    }
    let content_length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if content_length > MAX_BODY_BYTES {
        return Err(format!(
            "body request {} byte melebihi batas {}",
            content_length, MAX_BODY_BYTES
        ));
    }
    let mut body_bytes: Vec<u8> = buf[head_end..].to_vec();
    while body_bytes.len() < content_length {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => body_bytes.extend_from_slice(&chunk[..n]),
            Err(e) => return Err(format!("gagal membaca body: {}", e)),
        }
    }
    body_bytes.truncate(content_length);
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (url_decode(p), parse_query(q)),
        None => (url_decode(&target), HashMap::new()),
    };
    Ok(Request {
        method,
        path,
        query,
        headers,
        body: String::from_utf8_lossy(&body_bytes).to_string(),
    })
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn respond(
    stream: &mut TcpStream,
    status: u16,
    status_text: &str,
    content_type: &str,
    body: &str,
    extra_headers: &[(&str, String)],
) {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\n",
        status, status_text, content_type, body.len());
    for (k, v) in extra_headers {
        head.push_str(&format!("{}: {}\r\n", k, v));
    }
    head.push_str("\r\n");
    if let Err(e) = stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.write_all(body.as_bytes()))
    {
        log_err("DASHBOARD_REQUEST", "gagal menulis respons")
            .cause(e.to_string())
            .emit();
    }
    let _ = stream.flush();
}

fn respond_json(stream: &mut TcpStream, status: u16, value: &Value) {
    respond(
        stream,
        status,
        if status == 200 { "OK" } else { "Error" },
        "application/json; charset=utf-8",
        &value.to_string(),
        &[],
    );
}

fn handle_connection(mut stream: TcpStream, ctx: &Ctx) {
    log::new_trace();
    let req = match read_request(&mut stream) {
        Ok(r) => r,
        Err(e) => {
            log_err("DASHBOARD_REQUEST", "request tidak valid")
                .cause(e)
                .emit();
            respond(
                &mut stream,
                400,
                "Bad Request",
                "text/plain; charset=utf-8",
                "Bad Request",
                &[],
            );
            return;
        }
    };

    // ?token= once -> session cookie + redirect without the token in the URL.
    if let Some(presented) = req.query.get("token") {
        if constant_time_eq(presented, &ctx.token) {
            let sid = util::random_hex(24);
            let csrf = util::random_hex(16);
            {
                let mut sessions = ctx.sessions.lock().unwrap();
                prune_sessions(&mut sessions);
                sessions.insert(
                    sid.clone(),
                    Session {
                        expires_ms: util::now_ms() + SESSION_TTL_MS,
                        csrf,
                    },
                );
            }
            let mut q = req.query.clone();
            q.remove("token");
            let location = if q.is_empty() {
                req.path.clone()
            } else {
                format!(
                    "{}?{}",
                    req.path,
                    q.iter()
                        .map(|(k, v)| format!("{}={}", k, v))
                        .collect::<Vec<_>>()
                        .join("&")
                )
            };
            respond(
                &mut stream,
                303,
                "See Other",
                "text/plain; charset=utf-8",
                "",
                &[
                    ("Location", location),
                    (
                        "Set-Cookie",
                        format!(
                            "neko_session={}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
                            sid,
                            SESSION_TTL_MS / 1000
                        ),
                    ),
                ],
            );
            return;
        }
        LogRecord::new(
            "warn",
            "dashboard",
            "DASHBOARD_AUTH",
            "token dashboard salah via query",
        )
        .field("path", req.path.clone())
        .emit();
        respond(
            &mut stream,
            401,
            "Unauthorized",
            "text/plain; charset=utf-8",
            "Token salah.",
            &[],
        );
        return;
    }

    let cookie_sid = req
        .headers
        .get("cookie")
        .and_then(|c| parse_cookie(c, "neko_session"));
    let auth = {
        let sessions = ctx.sessions.lock().unwrap();
        check_auth(
            &ctx.token,
            req.headers.get("x-neko-token").map(|s| s.as_str()),
            cookie_sid.as_deref(),
            &sessions,
            util::now_ms(),
        )
    };
    let csrf_for_page = match &auth {
        Auth::Denied => {
            LogRecord::new(
                "warn",
                "dashboard",
                "DASHBOARD_AUTH",
                "akses dashboard tanpa auth ditolak",
            )
            .field("path", req.path.clone())
            .emit();
            if req.path.starts_with("/api/") {
                respond_json(
                    &mut stream,
                    401,
                    &json!({"error": "unauthorized",
                    "hint": "kirim header X-Neko-Token atau buka /?token=<token> sekali"}),
                );
            } else {
                respond(
                    &mut stream,
                    401,
                    "Unauthorized",
                    "text/html; charset=utf-8",
                    &login_page(),
                    &[],
                );
            }
            return;
        }
        Auth::HeaderToken => String::new(),
        Auth::Session(sid) => ctx
            .sessions
            .lock()
            .unwrap()
            .get(sid)
            .map(|s| s.csrf.clone())
            .unwrap_or_default(),
    };

    // CSRF: cookie-authenticated POSTs must carry the session CSRF token.
    // Header-token requests are exempt (a custom header cannot be forged
    // cross-site), but a presented X-CSRF-Token must still match if a session
    // cookie is also in play.
    if req.method == "POST" {
        if let Auth::Session(sid) = &auth {
            let form = parse_query(&req.body);
            let presented = form
                .get("csrf")
                .map(|s| s.as_str())
                .or_else(|| req.headers.get("x-csrf-token").map(|s| s.as_str()))
                .unwrap_or("");
            let expected = ctx
                .sessions
                .lock()
                .unwrap()
                .get(sid)
                .map(|s| s.csrf.clone())
                .unwrap_or_default();
            if expected.is_empty() || !constant_time_eq(presented, &expected) {
                LogRecord::new(
                    "warn",
                    "dashboard",
                    "DASHBOARD_CSRF",
                    "POST ditolak: CSRF token tidak cocok",
                )
                .field("path", req.path.clone())
                .emit();
                respond(
                    &mut stream,
                    403,
                    "Forbidden",
                    "text/plain; charset=utf-8",
                    "CSRF token tidak cocok.",
                    &[],
                );
                return;
            }
        }
    }

    route(&mut stream, ctx, &req, &csrf_for_page);
}

fn prune_sessions(sessions: &mut HashMap<String, Session>) {
    let now = util::now_ms();
    sessions.retain(|_, s| session_valid(s.expires_ms, now));
    if sessions.len() > 64 {
        // Bound memory: drop the soonest-to-expire sessions.
        let mut ids: Vec<(i64, String)> = sessions
            .iter()
            .map(|(id, s)| (s.expires_ms, id.clone()))
            .collect();
        ids.sort();
        for (_, id) in ids.iter().take(sessions.len() - 64) {
            sessions.remove(id);
        }
    }
}

fn login_page() -> String {
    "<!DOCTYPE html><html lang=\"id\"><head><meta charset=\"utf-8\">\
     <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
     <title>NekoAgent Dashboard</title></head><body style=\"font-family:system-ui;margin:2rem\">\
     <h1>🔐 NekoAgent Dashboard</h1>\
     <p>Buka <code>/?token=&lt;token dashboard&gt;</code> sekali untuk membuat sesi, \
     atau kirim header <code>X-Neko-Token</code> untuk API.</p></body></html>"
        .to_string()
}

// ---------------------------------------------------------------------------
// data
// ---------------------------------------------------------------------------

fn count(db: &Db, sql: &str) -> i64 {
    let conn = db.lock().unwrap();
    conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0)
}

fn status_value(ctx: &Ctx) -> Value {
    // Fresh config so settings changed via Telegram/CLI show up immediately.
    let cfg = crate::config::load_config(&ctx.paths);
    let brain = cfg.provider_for_role("brain").map(|p| {
        json!({
            "name": p.name, "model": p.model, "protocol": p.protocol, "roles": p.roles,
        })
    });
    // ctx.cfg is the startup snapshot this server actually bound with;
    // a fresh config differing on port means a restart is needed to apply it.
    let restart_needed = cfg.dashboard.port != ctx.cfg.dashboard.port
        || cfg.dashboard.enabled != ctx.cfg.dashboard.enabled;
    json!({
        "agent": cfg.agent.display_name,
        "dashboard": {
            "bind": "127.0.0.1",
            "port": ctx.cfg.dashboard.port,
            "enabled_at_start": ctx.cfg.dashboard.enabled,
            "configured_port": cfg.dashboard.port,
            "restart_needed": restart_needed,
        },
        "activation": cfg.activation_state(),
        "skipped": cfg.skipped_sections(),
        "setup_skipped": cfg.setup.skipped,
        "gateway_mode": cfg.power.gateway_mode,
        "gateway_mode_label": match cfg.power.gateway_mode.as_str() {
            "reliable" => "Andal", "battery_saver" => "Hemat", _ => "Campuran" },
        "provider": brain,
        "providers": cfg.providers.iter().map(|p| json!({
            "name": p.name, "model": p.model, "protocol": p.protocol, "roles": p.roles,
        })).collect::<Vec<_>>(),
        "telegram": {
            "enabled": cfg.telegram.enabled,
            "allowlist": cfg.telegram.allowlist.len(),
            "group_policy": cfg.telegram.group_policy,
            "inbox_pending": count(&ctx.db, "SELECT COUNT(*) FROM telegram_inbox WHERE status='pending'"),
        },
        "tasks_active": count(&ctx.db,
            "SELECT COUNT(*) FROM tasks WHERE status IN ('running','executing_tools','calling_model','queued')"),
        "approvals_pending": count(&ctx.db, "SELECT COUNT(*) FROM approvals WHERE status='pending'"),
        "sessions": count(&ctx.db, "SELECT COUNT(*) FROM sessions"),
        "memory_items": count(&ctx.db, "SELECT COUNT(*) FROM memory WHERE status='active'"),
        "cron_jobs": count(&ctx.db, "SELECT COUNT(*) FROM cron_jobs WHERE enabled=1"),
        "skills": count(&ctx.db, "SELECT COUNT(*) FROM skills WHERE status='active'"),
        "time": util::fmt_time(util::now_ms()),
    })
}

pub fn tasks_value(db: &Db, limit: usize) -> Value {
    let conn = db.lock().unwrap();
    let mut out = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT id,session_id,goal,status,step,tokens_in,tokens_out,cost,created_ms,updated_ms,error
         FROM tasks ORDER BY created_ms DESC LIMIT ?1") {
        if let Ok(rows) = stmt.query_map(rusqlite::params![limit as i64], |r| Ok(json!({
            "id": r.get::<_, String>(0)?, "session_id": r.get::<_, String>(1)?,
            "goal": util::truncate(&crate::log::redact_goal(&r.get::<_, String>(2)?), 300),
            "status": r.get::<_, String>(3)?, "step": r.get::<_, i64>(4)?,
            "tokens_in": r.get::<_, i64>(5)?, "tokens_out": r.get::<_, i64>(6)?,
            "cost": r.get::<_, f64>(7)?, "created_ms": r.get::<_, i64>(8)?,
            "updated_ms": r.get::<_, i64>(9)?,
            "error": r.get::<_, Option<String>>(10)?.map(|e| util::truncate(&crate::log::redact(&e), 500)),
        }))) {
            out = rows.flatten().collect();
        }
    }
    json!({"tasks": out})
}

pub fn metrics_value(db: &Db) -> Value {
    let conn = db.lock().unwrap();
    let (tokens_in, tokens_out, cost, tasks_total, tasks_done, tasks_failed) = conn
        .query_row(
            "SELECT COALESCE(SUM(tokens_in),0), COALESCE(SUM(tokens_out),0), COALESCE(SUM(cost),0),
                COUNT(*),
                COALESCE(SUM(CASE WHEN status IN ('done','completed') THEN 1 ELSE 0 END),0),
                COALESCE(SUM(CASE WHEN status IN ('failed','error') THEN 1 ELSE 0 END),0)
         FROM tasks",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, f64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            },
        )
        .unwrap_or((0, 0, 0.0, 0, 0, 0));
    let mut recent = Vec::new();
    if let Ok(mut stmt) =
        conn.prepare("SELECT ts_ms,name,value,labels FROM metrics ORDER BY ts_ms DESC LIMIT 50")
    {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok(json!({
                "ts_ms": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?,
                "value": r.get::<_, f64>(2)?, "labels": r.get::<_, Option<String>>(3)?,
            }))
        }) {
            recent = rows.flatten().collect();
        }
    }
    json!({
        "tokens_in": tokens_in, "tokens_out": tokens_out, "cost": cost,
        "tasks_total": tasks_total, "tasks_done": tasks_done, "tasks_failed": tasks_failed,
        "recent": recent,
    })
}

fn logs_value(ctx: &Ctx, req: &Request) -> Value {
    let filter = log::LogFilter {
        errors_only: req.query.get("errors").map(|v| v != "0").unwrap_or(true),
        component: req
            .query
            .get("component")
            .filter(|v| !v.is_empty())
            .cloned(),
        task: req.query.get("task").filter(|v| !v.is_empty()).cloned(),
        session: req.query.get("session").filter(|v| !v.is_empty()).cloned(),
        since_ms: req.query.get("since_ms").and_then(|v| v.parse().ok()),
        limit: req
            .query
            .get("limit")
            .and_then(|v| v.parse().ok())
            .unwrap_or(100usize)
            .min(500),
    };
    let records = log::read_logs(&ctx.paths.logs(), &filter);
    json!({"logs": records.iter().rev().map(|r| json!({
        "ts_ms": r.ts_ms, "time": r.time, "level": r.level, "component": r.component,
        "code": r.code, "message": r.message, "causes": r.causes,
        "trace_id": r.trace_id, "task_id": r.task_id, "session_id": r.session_id,
        "http_status": r.http_status, "retry": r.retry, "hint": r.hint,
    })).collect::<Vec<_>>()})
}

fn table_rows(db: &Db, sql: &str) -> Vec<Vec<String>> {
    let conn = db.lock().unwrap();
    let mut stmt = match conn.prepare(sql) {
        Ok(s) => s,
        Err(e) => {
            log_err("DASHBOARD_RENDER", "query dashboard gagal")
                .cause(e.to_string())
                .emit();
            return vec![];
        }
    };
    let cols = stmt.column_count();
    let mapped = stmt.query_map([], |r| {
        let mut row = Vec::new();
        for i in 0..cols {
            let v: rusqlite::types::Value = r.get(i)?;
            row.push(match v {
                rusqlite::types::Value::Null => String::new(),
                rusqlite::types::Value::Integer(n) => n.to_string(),
                rusqlite::types::Value::Real(f) => format!("{:.4}", f),
                rusqlite::types::Value::Text(t) => t,
                rusqlite::types::Value::Blob(b) => format!("<{} byte>", b.len()),
            });
        }
        Ok(row)
    });
    match mapped {
        Ok(it) => it.flatten().collect(),
        Err(_) => vec![],
    }
}

// ---------------------------------------------------------------------------
// routing
// ---------------------------------------------------------------------------

fn route(stream: &mut TcpStream, ctx: &Ctx, req: &Request, csrf: &str) {
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") => {
            let html = render_page(ctx, req, csrf);
            respond(stream, 200, "OK", "text/html; charset=utf-8", &html, &[]);
        }
        ("GET", "/api/status") => respond_json(stream, 200, &status_value(ctx)),
        ("GET", "/api/logs") => respond_json(stream, 200, &logs_value(ctx, req)),
        ("GET", "/api/tasks") => {
            if let Some(id) = req.query.get("id").filter(|v| !v.is_empty()) {
                match store::get_task(&ctx.db, id) {
                    Some(task) => respond_json(stream, 200, &json!({"task": task})),
                    None => {
                        LogRecord::new(
                            "warn",
                            "dashboard",
                            "DASHBOARD_TASK_NOT_FOUND",
                            format!("detail tugas tidak ditemukan: {}", id),
                        )
                        .task(id)
                        .emit();
                        respond_json(stream, 404, &json!({"error": "task_not_found", "id": id}));
                    }
                }
                return;
            }
            let limit = req
                .query
                .get("limit")
                .and_then(|v| v.parse().ok())
                .unwrap_or(50usize)
                .min(200);
            respond_json(stream, 200, &tasks_value(&ctx.db, limit));
        }
        ("GET", "/api/metrics") => respond_json(stream, 200, &metrics_value(&ctx.db)),
        ("POST", "/settings") => handle_settings(stream, ctx, req),
        ("POST", "/logout") => {
            if let Some(sid) = req
                .headers
                .get("cookie")
                .and_then(|c| parse_cookie(c, "neko_session"))
            {
                ctx.sessions.lock().unwrap().remove(&sid);
            }
            respond(
                stream,
                303,
                "See Other",
                "text/plain; charset=utf-8",
                "",
                &[
                    ("Location", "/".into()),
                    (
                        "Set-Cookie",
                        "neko_session=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0".into(),
                    ),
                ],
            );
        }
        _ => {
            LogRecord::new(
                "warn",
                "dashboard",
                "DASHBOARD_REQUEST",
                format!("rute tidak dikenal: {} {}", req.method, req.path),
            )
            .emit();
            if req.path.starts_with("/api/") {
                respond_json(
                    stream,
                    404,
                    &json!({"error": "not_found", "path": req.path}),
                );
            } else {
                respond(
                    stream,
                    404,
                    "Not Found",
                    "text/plain; charset=utf-8",
                    "Tidak ditemukan.",
                    &[],
                );
            }
        }
    }
}

/// Parse form settings: checkbox tidak tercentang tidak terkirim
/// browser, jadi marker *_present membedakan "dimatikan" dari
/// "tidak diubah". Tanpa ini heartbeat/learning tidak bisa dimatikan.
pub fn parse_settings_form(body: &str) -> (Option<String>, Option<bool>, Option<bool>) {
    let form = parse_query(body);
    let mode = form.get("gateway_mode").cloned();
    let flag = |name: &str| -> Option<bool> {
        if form.contains_key(&format!("{}_present", name)) || form.contains_key(name) {
            Some(
                form.get(name)
                    .map(|v| v == "1" || v == "on")
                    .unwrap_or(false),
            )
        } else {
            None
        }
    };
    (mode, flag("heartbeat"), flag("learning"))
}
fn handle_settings(stream: &mut TcpStream, ctx: &Ctx, req: &Request) {
    let form = parse_query(&req.body);
    let (mode_parsed, heartbeat_parsed, learning_parsed) = parse_settings_form(&req.body);
    let _ = &form;
    let mut cfg = crate::config::load_config(&ctx.paths);
    if let Some(mode) = &mode_parsed {
        if !matches!(mode.as_str(), "reliable" | "battery_saver" | "mixed") {
            log_err(
                "DASHBOARD_SETTINGS",
                format!("mode gateway tidak valid: {}", mode),
            )
            .emit();
            respond(
                stream,
                400,
                "Bad Request",
                "text/plain; charset=utf-8",
                "Mode gateway harus reliable, battery_saver, atau mixed.",
                &[],
            );
            return;
        }
        cfg.power.gateway_mode = mode.clone();
    }
    if let Some(v) = heartbeat_parsed {
        cfg.features.heartbeat = v;
    }
    if let Some(v) = learning_parsed {
        cfg.features.learning = v;
    }
    match crate::config::save_config(&ctx.paths, &cfg) {
        Ok(_) => {
            LogRecord::new(
                "info",
                "dashboard",
                "DASHBOARD_SETTINGS",
                format!(
                    "pengaturan diubah: mode={} heartbeat={} learning={}",
                    cfg.power.gateway_mode, cfg.features.heartbeat, cfg.features.learning
                ),
            )
            .emit();
            if req
                .headers
                .get("accept")
                .map(|a| a.contains("application/json"))
                .unwrap_or(false)
            {
                respond_json(
                    stream,
                    200,
                    &json!({"ok": true, "gateway_mode": cfg.power.gateway_mode}),
                );
            } else {
                respond(
                    stream,
                    303,
                    "See Other",
                    "text/plain; charset=utf-8",
                    "",
                    &[("Location", "/#settings".into())],
                );
            }
        }
        Err(e) => {
            log_err("DASHBOARD_SETTINGS", "gagal menyimpan pengaturan")
                .cause(e.clone())
                .emit();
            respond(
                stream,
                500,
                "Internal Server Error",
                "text/plain; charset=utf-8",
                &format!("Gagal menyimpan: {}", html_escape(&e)),
                &[],
            );
        }
    }
}

// ---------------------------------------------------------------------------
// HTML page (mobile, single file, no external assets)
// ---------------------------------------------------------------------------

fn section(title: &str, id: &str, body: String) -> String {
    format!(
        "<section id=\"{}\"><h2>{}</h2>{}</section>",
        id,
        html_escape(title),
        body
    )
}

fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    if rows.is_empty() {
        return "<p class=\"muted\">(kosong)</p>".into();
    }
    let mut out = String::from("<div class=\"scroll\"><table><thead><tr>");
    for h in headers {
        out.push_str(&format!("<th>{}</th>", html_escape(h)));
    }
    out.push_str("</tr></thead><tbody>");
    for row in rows {
        out.push_str("<tr>");
        for cell in row {
            out.push_str(&format!(
                "<td>{}</td>",
                html_escape(&util::truncate(cell, 240))
            ));
        }
        out.push_str("</tr>");
    }
    out.push_str("</tbody></table></div>");
    out
}

fn render_page(ctx: &Ctx, req: &Request, csrf: &str) -> String {
    let cfg = crate::config::load_config(&ctx.paths);
    let status = status_value(ctx);
    let metrics = metrics_value(&ctx.db);

    let mut body = String::new();
    body.push_str(&format!(
        "<header><h1>🐾 {} Dashboard</h1><p class=\"muted\">{} · aktivasi <b>{}</b> · mode gateway <b>{}</b> ({})</p>\
         <nav><a href=\"#status\">Status</a> <a href=\"#tasks\">Tugas</a> <a href=\"#logs\">Log</a> \
         <a href=\"#memory\">Memori</a> <a href=\"#skills\">Skill</a> <a href=\"#cron\">Cron</a> \
         <a href=\"#learning\">Learning</a> <a href=\"#metrics\">Metrics</a> <a href=\"#settings\">Settings</a></nav></header>",
        html_escape(&cfg.agent.display_name),
        html_escape(status["time"].as_str().unwrap_or("")),
        html_escape(status["activation"].as_str().unwrap_or("?")),
        html_escape(status["gateway_mode_label"].as_str().unwrap_or("?")),
        html_escape(status["gateway_mode"].as_str().unwrap_or("?"))));

    // status + provider
    let provider_line = match cfg.provider_for_role("brain") {
        Some(p) => format!(
            "{} — {} [{}] role {}",
            p.name,
            p.model,
            p.protocol,
            p.roles.join(",")
        ),
        None => "belum diatur (jalankan `neko setup`)".into(),
    };
    body.push_str(&section("Status aktivasi", "status", format!(
        "<ul><li>Provider utama: {}</li><li>Telegram: {} (allowlist {} user, policy grup {}, inbox menunggu {})</li>\
         <li>Tugas aktif: {} · approval menunggu: {} · sesi: {}</li>\
         <li>Dashboard: 127.0.0.1:{} (config {}), restart dibutuhkan: {}</li>\
         <li>Bagian dilewati/belum diatur: {}</li><li>Dilewati saat setup: {}</li></ul>",
        html_escape(&provider_line),
        if cfg.telegram.enabled { "aktif" } else { "nonaktif" },
        cfg.telegram.allowlist.len(), html_escape(&cfg.telegram.group_policy),
        status["telegram"]["inbox_pending"],
        status["tasks_active"], status["approvals_pending"], status["sessions"],
        status["dashboard"]["port"], status["dashboard"]["configured_port"],
        status["dashboard"]["restart_needed"],
        html_escape(&cfg.skipped_sections().join(", ")),
        html_escape(&cfg.setup.skipped.join(", ")))));

    // tasks
    let mut task_rows = table_rows(&ctx.db,
        "SELECT status, goal, step, tokens_in+tokens_out, cost, datetime(created_ms/1000,'unixepoch') \
         FROM tasks ORDER BY created_ms DESC LIMIT 20");
    for row in task_rows.iter_mut() {
        if let Some(goal) = row.get_mut(1) {
            *goal = util::truncate(&crate::log::redact_goal(goal), 300);
        }
    }
    body.push_str(&section(
        "Tugas",
        "tasks",
        table(
            &["Status", "Tujuan", "Step", "Token", "Biaya", "Dibuat (UTC)"],
            &task_rows,
        ),
    ));

    // logs with filter
    let log_component = req.query.get("log_component").cloned().unwrap_or_default();
    let errors_only = req.query.get("errors").map(|v| v != "0").unwrap_or(true);
    let records = log::read_logs(
        &ctx.paths.logs(),
        &log::LogFilter {
            errors_only,
            component: if log_component.is_empty() {
                None
            } else {
                Some(log_component.clone())
            },
            limit: 50,
            ..Default::default()
        },
    );
    let log_rows: Vec<Vec<String>> = records
        .iter()
        .rev()
        .map(|r| {
            vec![
                r.time.clone(),
                r.level.clone(),
                r.component.clone(),
                r.code.clone(),
                r.message.clone(),
                r.trace_id.clone(),
            ]
        })
        .collect();
    body.push_str(&section(
        "Log error",
        "logs",
        format!(
            "<form method=\"get\" action=\"/#logs\"><label>Komponen \
         <input name=\"log_component\" value=\"{}\" placeholder=\"telegram/provider/…\"></label> \
         <label><input type=\"checkbox\" name=\"errors\" value=\"1\"{}> hanya error</label> \
         <button type=\"submit\">Filter</button></form>{}",
            html_escape(&log_component),
            if errors_only { " checked" } else { "" },
            table(
                &["Waktu", "Level", "Komponen", "Kode", "Pesan", "Trace"],
                &log_rows
            )
        ),
    ));

    // memory search
    let q = req.query.get("q").cloned().unwrap_or_default();
    let memory_rows = if q.is_empty() {
        table_rows(&ctx.db,
            "SELECT layer, scope, content, confidence FROM memory WHERE status='active' ORDER BY updated_ms DESC LIMIT 20")
    } else {
        let conn = ctx.db.lock().unwrap();
        let mut rows = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT layer, scope, content, confidence FROM memory WHERE status='active' AND content LIKE ?1 ORDER BY updated_ms DESC LIMIT 20") {
            if let Ok(mapped) = stmt.query_map(rusqlite::params![format!("%{}%", q)],
                |r| Ok(vec![r.get::<_, String>(0)?, r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?, format!("{:.2}", r.get::<_, f64>(3)?)])) {
                rows = mapped.flatten().collect();
            }
        }
        rows
    };
    body.push_str(&section("Memori", "memory", format!(
        "<form method=\"get\" action=\"/#memory\"><input name=\"q\" value=\"{}\" placeholder=\"cari memori…\"> \
         <button type=\"submit\">Cari</button></form>{}",
        html_escape(&q), table(&["Layer", "Scope", "Isi", "Confidence"], &memory_rows))));

    // skills / cron / learning
    let skill_rows = table_rows(
        &ctx.db,
        "SELECT name, status, uses, successes, failures FROM skills ORDER BY name LIMIT 50",
    );
    body.push_str(&section(
        "Skill",
        "skills",
        table(
            &["Nama", "Status", "Dipakai", "Sukses", "Gagal"],
            &skill_rows,
        ),
    ));

    let cron_rows = table_rows(&ctx.db,
        "SELECT name, schedule, kind, enabled, status, datetime(next_run_ms/1000,'unixepoch') FROM cron_jobs ORDER BY name LIMIT 50");
    body.push_str(&section(
        "Cron",
        "cron",
        table(
            &[
                "Nama",
                "Jadwal",
                "Jenis",
                "Aktif",
                "Status",
                "Berikutnya (UTC)",
            ],
            &cron_rows,
        ),
    ));

    let learning_rows = table_rows(
        &ctx.db,
        "SELECT datetime(ts_ms/1000,'unixepoch'), kind, target, decision, eval_result \
         FROM learning_ledger ORDER BY ts_ms DESC LIMIT 20",
    );
    body.push_str(&section(
        "Learning ledger",
        "learning",
        table(
            &["Waktu (UTC)", "Jenis", "Target", "Keputusan", "Eval"],
            &learning_rows,
        ),
    ));

    // metrics
    body.push_str(&section(
        "Metrics",
        "metrics",
        format!(
            "<ul><li>Token masuk: {} · keluar: {}</li><li>Biaya total: {:.4}</li>\
         <li>Tugas: {} total · {} selesai · {} gagal</li></ul>",
            metrics["tokens_in"],
            metrics["tokens_out"],
            metrics["cost"].as_f64().unwrap_or(0.0),
            metrics["tasks_total"],
            metrics["tasks_done"],
            metrics["tasks_failed"]
        ),
    ));

    // settings
    let mode = cfg.power.gateway_mode.as_str();
    let radio = |value: &str, label: &str| {
        format!(
            "<label><input type=\"radio\" name=\"gateway_mode\" value=\"{}\"{}> {}</label> ",
            value,
            if mode == value { " checked" } else { "" },
            label
        )
    };
    body.push_str(&section("Settings", "settings", format!(
        "<form method=\"post\" action=\"/settings\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{}\">\
         <p>Mode gateway: {}{}{}</p>\
         <input type=\"hidden\" name=\"heartbeat_present\" value=\"1\"><input type=\"hidden\" name=\"learning_present\" value=\"1\">\
         <p><label><input type=\"checkbox\" name=\"heartbeat\" value=\"1\"{}> Heartbeat</label> \
         <label><input type=\"checkbox\" name=\"learning\" value=\"1\"{}> Learning</label></p>\
         <button type=\"submit\">Simpan</button></form>\
         <form method=\"post\" action=\"/logout\" style=\"margin-top:1rem\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{}\"><button type=\"submit\">Logout</button></form>",
        html_escape(csrf),
        radio("reliable", "Andal"), radio("battery_saver", "Hemat"), radio("mixed", "Campuran"),
        if cfg.features.heartbeat { " checked" } else { "" },
        if cfg.features.learning { " checked" } else { "" },
        html_escape(csrf))));

    format!(
        "<!DOCTYPE html><html lang=\"id\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{} Dashboard</title><style>\
         body{{font-family:system-ui,sans-serif;margin:0 auto;max-width:860px;padding:1rem;line-height:1.45}}\
         nav a{{margin-right:.6rem}} section{{border-top:1px solid #8884;padding:.5rem 0}}\
         .scroll{{overflow-x:auto}} table{{border-collapse:collapse;font-size:.85rem}}\
         th,td{{border:1px solid #8884;padding:.3rem .5rem;text-align:left;vertical-align:top}}\
         .muted{{opacity:.7}} input,button{{font-size:1rem;padding:.35rem}}\
         @media (prefers-color-scheme:dark){{body{{background:#111;color:#eee}}}}\
         </style></head><body>{}</body></html>",
        html_escape(&cfg.agent.display_name), body)
}

// ---------------------------------------------------------------------------
// tests (no external network)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sessions_with(id: &str, expires_ms: i64) -> HashMap<String, Session> {
        let mut m = HashMap::new();
        m.insert(
            id.to_string(),
            Session {
                expires_ms,
                csrf: "csrf123".into(),
            },
        );
        m
    }

    #[test]
    fn auth_header_token() {
        let sessions = HashMap::new();
        assert_eq!(
            check_auth(
                "secret-token-123",
                Some("secret-token-123"),
                None,
                &sessions,
                1000
            ),
            Auth::HeaderToken
        );
        assert_eq!(
            check_auth("secret-token-123", Some("wrong"), None, &sessions, 1000),
            Auth::Denied
        );
        assert_eq!(
            check_auth("", Some(""), None, &sessions, 1000),
            Auth::Denied
        );
        assert_eq!(
            check_auth("secret-token-123", None, None, &sessions, 1000),
            Auth::Denied
        );
    }

    #[test]
    fn auth_session_expiry() {
        let sessions = sessions_with("sid1", 5000);
        assert_eq!(
            check_auth("tok", None, Some("sid1"), &sessions, 4999),
            Auth::Session("sid1".into())
        );
        assert_eq!(
            check_auth("tok", None, Some("sid1"), &sessions, 5000),
            Auth::Denied
        );
        assert_eq!(
            check_auth("tok", None, Some("unknown"), &sessions, 1000),
            Auth::Denied
        );
        assert!(session_valid(5000, 4999));
        assert!(!session_valid(5000, 5000));
    }

    #[test]
    fn cookie_and_query_parsing() {
        assert_eq!(
            parse_cookie("a=1; neko_session=abc123; b=2", "neko_session"),
            Some("abc123".into())
        );
        assert_eq!(parse_cookie("a=1", "neko_session"), None);
        let q = parse_query("q=halo+dunia&x=%3D%26&empty");
        assert_eq!(q.get("q").map(|s| s.as_str()), Some("halo dunia"));
        assert_eq!(q.get("x").map(|s| s.as_str()), Some("=&"));
        assert_eq!(q.get("empty").map(|s| s.as_str()), Some(""));
    }

    #[test]
    fn constant_time_eq_basics() {
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "abcd"));
        assert!(!constant_time_eq("", "a"));
    }

    #[test]
    fn html_escape_works() {
        assert_eq!(
            html_escape("<script>\"x\"</script>"),
            "&lt;script&gt;&quot;x&quot;&lt;/script&gt;"
        );
    }
}
