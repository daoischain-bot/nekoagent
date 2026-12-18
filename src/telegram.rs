//! Telegram gateway: long polling with a persistent inbox (update rows + offset
//! committed in ONE transaction before the next poll, so a crash never loses or
//! replays an update), allowlist + group policy, streaming status edits with
//! coalescing and 429 handling, inline-keyboard approvals (single-use nonce,
//! expiry, action hash, authenticated callback), and file/photo/voice intake
//! through quarantine + artifacts with size caps and MIME sniffing.
//!
//! Tasks run on worker threads (one per chat) so the poll loop keeps receiving
//! approval callbacks while a task blocks waiting for a decision. Approvals are
//! resolved through the `approvals` table, which is also the cross-thread channel.
//!
//! Every error is logged with component "telegram" and a stable code:
//! TELEGRAM_POLL / TELEGRAM_429 / TELEGRAM_OFFSET / TELEGRAM_INBOX /
//! TELEGRAM_CALLBACK / TELEGRAM_SEND / TELEGRAM_EDIT / TELEGRAM_UPLOAD /
//! TELEGRAM_DOWNLOAD / TELEGRAM_AUTH, with http_status and retry count.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::{Config, Paths, Secrets};
use crate::log::{self, LogRecord};
use crate::store::Db;
use crate::util;

const API_BASE: &str = "https://api.telegram.org";
pub const MAX_MESSAGE_CHARS: usize = 4096;
const MAX_CAPTION_CHARS: usize = 1024;
const APPROVAL_TTL_MS: i64 = 10 * 60 * 1000;

// ---------------------------------------------------------------------------
// small helpers (pure, unit-tested)
// ---------------------------------------------------------------------------

/// Split a long message into Telegram-sized chunks, preferring newline then
/// space boundaries. Counts chars (close enough to Telegram's UTF-16 units for
/// the 4096 limit; astral-plane heavy text is split a little early, never late
/// by more than the boundary search window).
pub fn split_message(text: &str, limit: usize) -> Vec<String> {
    if limit == 0 {
        return vec![text.to_string()];
    }
    if text.chars().count() <= limit {
        return vec![text.to_string()];
    }
    let mut chunks = Vec::new();
    let mut rest = text;
    while rest.chars().count() > limit {
        // byte index of the `limit`-th char
        let mut cut = rest.len();
        for (i, (b, _)) in rest.char_indices().enumerate() {
            if i == limit {
                cut = b;
                break;
            }
        }
        let window = &rest[..cut];
        // prefer last newline, then last space, if reasonably far into the window
        let boundary = window
            .rfind('\n')
            .filter(|&p| p > cut / 2)
            .or_else(|| window.rfind(' ').filter(|&p| p > cut / 2));
        let (head, tail) = match boundary {
            Some(p) => (&rest[..p], rest[p..].trim_start_matches(['\n', ' '])),
            None => (&rest[..cut], &rest[cut..]),
        };
        if !head.is_empty() {
            chunks.push(head.to_string());
        }
        rest = tail;
        if rest.is_empty() {
            break;
        }
    }
    if !rest.is_empty() {
        chunks.push(rest.to_string());
    }
    if chunks.is_empty() {
        chunks.push(String::new());
    }
    chunks
}

pub fn approval_expired(expires_ms: i64, now_ms: i64) -> bool {
    now_ms >= expires_ms
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalChoice {
    Once,
    /// Izinkan selamanya — hanya untuk aksi persis ini (hash), bukan tool.
    AlwaysExact,
    Deny,
}

/// Parse approval callback_data "apv:<nonce>:<1|2|0>"
/// (1 = sekali, 2 = selamanya untuk perintah persis ini, 0 = tolak).
#[allow(dead_code)]
pub fn parse_approval_callback_ex(data: &str) -> Option<(String, ApprovalChoice)> {
    let mut parts = data.split(':');
    if parts.next()? != "apv" {
        return None;
    }
    let nonce = parts.next()?;
    if nonce.is_empty() || nonce.len() > 32 || !nonce.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    match parts.next()? {
        "1" => Some((nonce.to_string(), ApprovalChoice::Once)),
        "2" => Some((nonce.to_string(), ApprovalChoice::AlwaysExact)),
        "0" => Some((nonce.to_string(), ApprovalChoice::Deny)),
        _ => None,
    }
}

/// Back-compat wrapper: approved (once or always) vs denied.
#[allow(dead_code)]
pub fn parse_approval_callback(data: &str) -> Option<(String, bool)> {
    parse_approval_callback_ex(data).map(|(n, c)| (n, c != ApprovalChoice::Deny))
}

/// Sniff a simple MIME type / extension from magic bytes. Returns
/// (mime, extension, executable?) — executables are quarantined, never promoted.
pub fn sniff_mime(bytes: &[u8]) -> (&'static str, &'static str, bool) {
    let starts = |pat: &[u8]| bytes.len() >= pat.len() && &bytes[..pat.len()] == pat;
    if starts(&[0xFF, 0xD8, 0xFF]) {
        return ("image/jpeg", "jpg", false);
    }
    if starts(&[0x89, b'P', b'N', b'G']) {
        return ("image/png", "png", false);
    }
    if starts(b"GIF8") {
        return ("image/gif", "gif", false);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return ("image/webp", "webp", false);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return ("audio/wav", "wav", false);
    }
    if starts(b"%PDF") {
        return ("application/pdf", "pdf", false);
    }
    if starts(b"OggS") {
        return ("audio/ogg", "ogg", false);
    }
    if starts(b"ID3") || starts(&[0xFF, 0xFB]) {
        return ("audio/mpeg", "mp3", false);
    }
    if bytes.len() >= 8 && &bytes[4..8] == b"ftyp" {
        return ("video/mp4", "mp4", false);
    }
    if starts(b"PK\x03\x04") {
        return ("application/zip", "zip", false);
    }
    if starts(b"MZ") || starts(&[0x7F, b'E', b'L', b'F']) || starts(b"#!") {
        return ("application/octet-stream", "bin", true);
    }
    if !bytes.is_empty()
        && bytes.iter().take(512).all(|&b| {
            b == b'\n' || b == b'\r' || b == b'\t' || (0x20..0x7F).contains(&b) || b >= 0x80
        })
    {
        return ("text/plain", "txt", false);
    }
    ("application/octet-stream", "bin", false)
}

fn sanitize_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("file");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_start_matches('.').to_string();
    if cleaned.is_empty() {
        "file".into()
    } else {
        util::truncate(&cleaned, 80)
    }
}

fn gateway_mode_label(mode: &str) -> &'static str {
    match mode {
        "reliable" => "Andal",
        "battery_saver" => "Hemat",
        _ => "Campuran",
    }
}

/// Strip embedded `[CODE]`, redact, one line, bounded — for provider/tool
/// error strings shown to the user exactly once.
fn clean_user_error(msg: &str) -> String {
    let redacted = log::redact(msg);
    let first = redacted.lines().next().unwrap_or("").trim();
    let first = if first.starts_with('[') {
        match first.find("] ") {
            Some(p) => first[p + 2..].trim(),
            None => first,
        }
    } else {
        first
    };
    util::truncate(first, 300)
}

fn log_err(code: &str, msg: impl Into<String>) -> LogRecord {
    LogRecord::new("error", "telegram", code, msg)
}

// ---------------------------------------------------------------------------
// Bot API client (ureq, blocking, no tokio)
// ---------------------------------------------------------------------------

struct ApiError {
    code: &'static str, // stable TELEGRAM_* code
    message: String,
    http_status: Option<u16>,
    retry_after_s: Option<u64>,
}

impl ApiError {
    fn log(&self, retry: u32) {
        let mut rec = log_err(self.code, self.message.clone()).retry(retry);
        if let Some(s) = self.http_status {
            rec = rec.http(s);
        }
        if let Some(r) = self.retry_after_s {
            rec = rec.field("retry_after_s", r.to_string());
        }
        rec.emit();
    }
    /// One clean sentence for the user: no error code, no trace, no raw
    /// Bot API description. Detail stays in the log file.
    fn summary(&self) -> String {
        match self.code {
            "TELEGRAM_AUTH" => {
                "⚠️ Bot Telegram belum terhubung. Periksa token di `neko setup` bagian Telegram."
                    .into()
            }
            "TELEGRAM_DOWNLOAD" => "⚠️ File gagal diunduh dari Telegram. Coba kirim ulang.".into(),
            "TELEGRAM_UPLOAD" => "⚠️ File gagal dikirim ke Telegram. Coba lagi.".into(),
            "TELEGRAM_429" => {
                "⚠️ Telegram sedang membatasi pengiriman; coba lagi sebentar lagi.".into()
            }
            _ => "⚠️ Gagal terhubung ke Telegram. Coba lagi sebentar lagi.".into(),
        }
    }
}

fn agent(timeout_s: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(timeout_s.max(5)))
        .timeout_write(Duration::from_secs(60))
        .build()
}

/// One Bot API call. Returns the `result` value. Does not retry; callers that
/// can retry (send/edit/poll) wrap this with `call_retry`.
fn api_call(
    token: &str,
    method: &str,
    body: &Value,
    timeout_s: u64,
    err_code: &'static str,
) -> Result<Value, ApiError> {
    let url = format!("{}/bot{}/{}", API_BASE, token, method);
    match agent(timeout_s).post(&url).send_json(body.clone()) {
        Ok(resp) => parse_api_response(resp, method, err_code),
        Err(ureq::Error::Status(status, resp)) => {
            let v: Value = resp.into_json().unwrap_or_else(|_| json!({}));
            Err(api_error_from(status, &v, method, err_code))
        }
        Err(ureq::Error::Transport(t)) => Err(ApiError {
            code: err_code,
            message: format!(
                "{} gagal (transport): {}",
                method,
                log::redact(&t.to_string())
            ),
            http_status: None,
            retry_after_s: None,
        }),
    }
}

fn parse_api_response(
    resp: ureq::Response,
    method: &str,
    err_code: &'static str,
) -> Result<Value, ApiError> {
    let status = resp.status();
    let v: Value = resp.into_json().map_err(|e| ApiError {
        code: err_code,
        message: format!("{}: respons bukan JSON: {}", method, e),
        http_status: Some(status),
        retry_after_s: None,
    })?;
    if v.get("ok").and_then(|o| o.as_bool()) == Some(true) {
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    } else {
        Err(api_error_from(status, &v, method, err_code))
    }
}

fn api_error_from(status: u16, v: &Value, method: &str, err_code: &'static str) -> ApiError {
    let desc = v
        .get("description")
        .and_then(|d| d.as_str())
        .unwrap_or("tanpa deskripsi");
    let retry_after = v
        .pointer("/parameters/retry_after")
        .and_then(|r| r.as_u64());
    ApiError {
        code: if status == 429 {
            "TELEGRAM_429"
        } else {
            err_code
        },
        message: format!("{} ditolak Telegram: {}", method, log::redact(desc)),
        http_status: Some(status),
        retry_after_s: retry_after,
    }
}

/// Call with bounded retries: honors 429 retry_after, backs off on transport
/// errors. Every failed attempt is logged with its retry count.
fn call_retry(
    token: &str,
    method: &str,
    body: &Value,
    timeout_s: u64,
    err_code: &'static str,
    max_retries: u32,
) -> Result<Value, ApiError> {
    let mut attempt = 0u32;
    loop {
        match api_call(token, method, body, timeout_s, err_code) {
            Ok(v) => return Ok(v),
            Err(e) => {
                e.log(attempt);
                let retryable = e.http_status == Some(429)
                    || e.http_status.is_none()
                    || e.http_status.map(|s| s >= 500).unwrap_or(false);
                if !retryable || attempt >= max_retries {
                    return Err(e);
                }
                let wait = e
                    .retry_after_s
                    .map(|s| s.min(120))
                    .unwrap_or(1u64 << attempt.min(4));
                std::thread::sleep(Duration::from_secs(wait));
                attempt += 1;
            }
        }
    }
}

// Global send pacing: Telegram allows ~30 msg/s overall, 1/s per chat. We stay
// well under: at most one send/edit per 60ms process-wide, edits additionally
// coalesced per stream (stream_edit_min_ms).
static LAST_SEND: Mutex<Option<Instant>> = Mutex::new(None);
fn pace_send() {
    let mut last = LAST_SEND.lock().unwrap();
    if let Some(t) = *last {
        let elapsed = t.elapsed();
        let min = Duration::from_millis(60);
        if elapsed < min {
            std::thread::sleep(min - elapsed);
        }
    }
    *last = Some(Instant::now());
}

fn token_of(cfg: &Config, secrets: &Secrets) -> Result<String, ApiError> {
    secrets
        .get(&cfg.telegram.token_env)
        .ok_or_else(|| ApiError {
            code: "TELEGRAM_AUTH",
            message: format!(
                "token Telegram belum diatur ({} kosong)",
                cfg.telegram.token_env
            ),
            http_status: None,
            retry_after_s: None,
        })
}

// ---------------------------------------------------------------------------
// public send API
// ---------------------------------------------------------------------------

fn send_text(
    token: &str,
    chat_id: i64,
    text: &str,
    reply_markup: Option<&Value>,
) -> Result<i64, ApiError> {
    let chunks = split_message(text, MAX_MESSAGE_CHARS);
    let mut last_id = 0i64;
    for (i, chunk) in chunks.iter().enumerate() {
        pace_send();
        let mut body = json!({"chat_id": chat_id, "text": chunk});
        if i == chunks.len() - 1 {
            if let Some(m) = reply_markup {
                body["reply_markup"] = m.clone();
            }
        }
        let result = call_retry(token, "sendMessage", &body, 30, "TELEGRAM_SEND", 3)?;
        last_id = result
            .get("message_id")
            .and_then(|m| m.as_i64())
            .unwrap_or(0);
    }
    Ok(last_id)
}

fn edit_text(
    token: &str,
    chat_id: i64,
    message_id: i64,
    text: &str,
    reply_markup: Option<&Value>,
) -> Result<(), ApiError> {
    pace_send();
    let chunk = split_message(text, MAX_MESSAGE_CHARS)
        .into_iter()
        .next()
        .unwrap_or_default();
    let mut body = json!({"chat_id": chat_id, "message_id": message_id, "text": chunk});
    if let Some(m) = reply_markup {
        body["reply_markup"] = m.clone();
    }
    match call_retry(token, "editMessageText", &body, 30, "TELEGRAM_EDIT", 2) {
        Ok(_) => Ok(()),
        Err(e) if e.message.contains("message is not modified") => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn send_message(
    cfg: &Config,
    secrets: &Secrets,
    chat_id: i64,
    text: &str,
) -> Result<i64, String> {
    let token = token_of(cfg, secrets).map_err(|e| {
        e.log(0);
        e.summary()
    })?;
    send_text(&token, chat_id, text, None).map_err(|e| e.summary())
}

/// Send a local file as a document (photo extensions go as photo when small).
pub fn send_file(
    cfg: &Config,
    secrets: &Secrets,
    chat_id: i64,
    path: &Path,
    caption: &str,
) -> Result<i64, String> {
    let token = token_of(cfg, secrets).map_err(|e| {
        e.log(0);
        e.summary()
    })?;
    send_file_token(&token, chat_id, path, caption).map_err(|e| e.summary())
}

fn send_file_token(token: &str, chat_id: i64, path: &Path, caption: &str) -> Result<i64, ApiError> {
    let data = std::fs::read(path).map_err(|e| ApiError {
        code: "TELEGRAM_UPLOAD",
        message: format!("gagal membaca {}: {}", path.display(), e),
        http_status: None,
        retry_after_s: None,
    })?;
    if data.len() > 50_000_000 {
        let e = ApiError {
            code: "TELEGRAM_UPLOAD",
            message: format!(
                "file {} terlalu besar untuk bot Telegram ({} byte > 50MB)",
                path.display(),
                data.len()
            ),
            http_status: None,
            retry_after_s: None,
        };
        e.log(0);
        return Err(e);
    }
    let filename = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    let (mime, _, _) = sniff_mime(&data);
    let is_photo = mime.starts_with("image/") && data.len() <= 10_000_000;
    let (method, field) = if is_photo {
        ("sendPhoto", "photo")
    } else {
        ("sendDocument", "document")
    };
    let caption = split_message(caption, MAX_CAPTION_CHARS)
        .into_iter()
        .next()
        .unwrap_or_default();
    let boundary = format!("neko{}", util::random_hex(12));
    let mut body: Vec<u8> = Vec::with_capacity(data.len() + 512);
    let push_field = |body: &mut Vec<u8>, name: &str, value: &str| {
        body.extend_from_slice(
            format!(
                "--{}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{}\r\n",
                boundary, name, value
            )
            .as_bytes(),
        );
    };
    push_field(&mut body, "chat_id", &chat_id.to_string());
    if !caption.is_empty() {
        push_field(&mut body, "caption", &caption);
    }
    body.extend_from_slice(format!(
        "--{}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
        boundary, field, sanitize_filename(&filename), mime).as_bytes());
    body.extend_from_slice(&data);
    body.extend_from_slice(format!("\r\n--{}--\r\n", boundary).as_bytes());

    let url = format!("{}/bot{}/{}", API_BASE, token, method);
    let mut attempt = 0u32;
    loop {
        pace_send();
        let resp = agent(120)
            .post(&url)
            .set(
                "Content-Type",
                &format!("multipart/form-data; boundary={}", boundary),
            )
            .send_bytes(&body);
        let result = match resp {
            Ok(r) => parse_api_response(r, method, "TELEGRAM_UPLOAD"),
            Err(ureq::Error::Status(status, r)) => {
                let v: Value = r.into_json().unwrap_or_else(|_| json!({}));
                Err(api_error_from(status, &v, method, "TELEGRAM_UPLOAD"))
            }
            Err(ureq::Error::Transport(t)) => Err(ApiError {
                code: "TELEGRAM_UPLOAD",
                message: format!(
                    "{} gagal (transport): {}",
                    method,
                    log::redact(&t.to_string())
                ),
                http_status: None,
                retry_after_s: None,
            }),
        };
        match result {
            Ok(v) => return Ok(v.get("message_id").and_then(|m| m.as_i64()).unwrap_or(0)),
            Err(e) => {
                e.log(attempt);
                let retryable = e.http_status == Some(429) || e.http_status.is_none();
                if !retryable || attempt >= 2 {
                    return Err(e);
                }
                std::thread::sleep(Duration::from_secs(
                    e.retry_after_s.map(|s| s.min(120)).unwrap_or(2),
                ));
                attempt += 1;
            }
        }
    }
}

/// Doctor: token presence, getMe identity, privacy mode, allowlist/policy state.
/// Privacy mode ON (can_read_all_group_messages=false) means the bot only sees
/// group messages that mention it or are commands — policy "all" cannot work.
pub fn doctor(cfg: &Config, secrets: &Secrets) -> Value {
    let mut checks = Vec::new();
    let token = match token_of(cfg, secrets) {
        Ok(t) => {
            checks.push(json!({"name":"token","ok":true}));
            Some(t)
        }
        Err(e) => {
            e.log(0);
            checks.push(json!({"name":"token","ok":false,"detail":e.message,
                "hint":"isi token bot di secrets.toml atau jalankan `neko setup` bagian Telegram"}));
            None
        }
    };
    let mut bot = Value::Null;
    let mut privacy_mode: Option<bool> = None;
    if let Some(token) = &token {
        match call_retry(token, "getMe", &json!({}), 20, "TELEGRAM_AUTH", 1) {
            Ok(me) => {
                let can_read_all = me
                    .get("can_read_all_group_messages")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                privacy_mode = Some(!can_read_all);
                bot = json!({
                    "id": me.get("id"), "username": me.get("username"),
                    "can_join_groups": me.get("can_join_groups"),
                    "can_read_all_group_messages": can_read_all,
                });
                checks.push(json!({"name":"getMe","ok":true,
                    "detail": format!("@{}", me.get("username").and_then(|u| u.as_str()).unwrap_or("?"))}));
                if !can_read_all && cfg.telegram.group_policy == "all" {
                    checks.push(json!({"name":"privacy_mode","ok":false,
                        "detail":"privacy mode bot AKTIF tetapi group_policy=all; bot tidak akan menerima pesan grup biasa",
                        "hint":"matikan privacy mode via @BotFather (/setprivacy) atau ubah group_policy ke mention/command"}));
                } else {
                    checks.push(json!({"name":"privacy_mode","ok":true,
                        "detail": if can_read_all { "privacy mode mati; bot bisa membaca semua pesan grup" }
                                  else { "privacy mode aktif; bot hanya menerima mention/command di grup" }}));
                }
            }
            Err(e) => checks.push(json!({"name":"getMe","ok":false,"detail":e.message,
                "hint":"token mungkin salah/dicabut; buat ulang di @BotFather"})),
        }
    }
    checks.push(
        json!({"name":"allowlist","ok":!cfg.telegram.allowlist.is_empty(),
        "detail": format!("{} user diizinkan", cfg.telegram.allowlist.len()),
        "hint":"allowlist kosong = semua pesan ditolak; tambahkan user id Telegram kamu"}),
    );
    // Peran provider yang dipakai jalur Telegram/memory: belum diatur bukan
    // error keras (setup boleh dilewati), tetapi dampaknya dinyatakan jelas.
    for (role, dampak) in [
        (
            "vision",
            "foto hanya diteruskan sebagai file, tanpa deskripsi visual",
        ),
        (
            "transcription",
            "voice note diantrekan, tidak langsung ditranskripsi",
        ),
        ("tts", "perintah /tts tidak bisa menyuarakan teks"),
        (
            "embedding",
            "pencarian memori memakai FTS saja, tanpa semantik",
        ),
    ] {
        match crate::provider::ProviderClient::for_role(cfg, secrets, role) {
            Some(c) => checks.push(json!({"name": format!("provider_{}", role), "ok": true, "optional": true,
                "detail": format!("{} ({})", c.cfg.model, c.cfg.name)})),
            None => checks.push(json!({"name": format!("provider_{}", role), "ok": false, "optional": true,
                "detail": format!("peran {} belum diatur; {}", role, dampak),
                "hint": "atur profil provider dengan peran ini di `neko setup`, atau lewati bila tidak dibutuhkan"})),
        }
    }
    let android = crate::android::detect();
    checks.push(json!({"name":"android_bridge","ok":true,
        "detail": format!("termux={} notifikasi={} wake_lock={} baterai={}",
            android["termux"], android["notification_tersedia"],
            android["wake_lock_tersedia"], android["battery_percent"])}));
    checks.push(json!({"name":"group_policy","ok":true,
        "detail": format!("policy={} group_allowlist={} grup", cfg.telegram.group_policy, cfg.telegram.group_allowlist.len())}));
    // Cek opsional (peran provider yang boleh dilewati saat setup) tidak
    // menggagalkan doctor keseluruhan; dampaknya tetap ditampilkan.
    let ok = checks
        .iter()
        .filter(|c| c.get("optional").and_then(|v| v.as_bool()) != Some(true))
        .all(|c| c.get("ok").and_then(|v| v.as_bool()).unwrap_or(false));
    json!({
        "ok": ok, "enabled": cfg.telegram.enabled, "bot": bot,
        "privacy_mode": privacy_mode,
        "allowlist": cfg.telegram.allowlist,
        "group_policy": cfg.telegram.group_policy,
        "group_allowlist": cfg.telegram.group_allowlist,
        "gateway_mode": cfg.power.gateway_mode,
        "gateway_mode_label": gateway_mode_label(&cfg.power.gateway_mode),
        "activation": cfg.activation_state(),
        "skipped": cfg.skipped_sections(),
        "checks": checks,
    })
}

// ---------------------------------------------------------------------------
// approvals: single-use nonce, expiry, action hash, authenticated callback.
// The record in SQLite is the rendezvous between the worker thread waiting for
// a decision and the poll loop receiving the callback_query.
// ---------------------------------------------------------------------------

/// Create an approval record, send the inline keyboard, and block until the
/// user decides, the TTL expires, or sending fails. Returns true only on an
/// authenticated "Setujui" for exactly this action hash. Requires the gateway
/// poll loop to be running (it resolves the record from callback_query).
/// Satu permintaan persetujuan (parameter struct untuk `request_approval`).
#[derive(Clone, Copy, Debug)]
pub struct ApprovalRequest<'a> {
    pub chat_id: i64,
    pub user_id: i64,
    pub task_id: &'a str,
    pub tool: &'a str,
    /// Aksi utuh yang ditampilkan ke user (sudah teredaksi oleh pemanggil;
    /// diredaksi lagi di sini sebelum dikirim/disimpan).
    pub summary: &'a str,
    pub risk: &'a str,
    pub action_hash: &'a str,
    /// 0 = TTL bawaan.
    pub ttl_seconds: u64,
}

pub fn request_approval(
    cfg: &Config,
    secrets: &Secrets,
    db: &Db,
    req: ApprovalRequest<'_>,
) -> bool {
    let token = match token_of(cfg, secrets) {
        Ok(t) => t,
        Err(e) => {
            e.log(0);
            return false;
        }
    };
    request_approval_token(&token, db, req)
}

fn request_approval_token(token: &str, db: &Db, req: ApprovalRequest<'_>) -> bool {
    let ApprovalRequest {
        chat_id,
        user_id,
        task_id,
        tool,
        summary,
        risk,
        action_hash,
        ttl_seconds,
    } = req;
    let nonce = util::random_hex(6); // 12 hex chars, fits callback_data easily
    let now = util::now_ms();
    let ttl_ms = if ttl_seconds == 0 {
        APPROVAL_TTL_MS
    } else {
        (ttl_seconds as i64) * 1000
    };
    {
        let conn = db.lock().unwrap();
        if let Err(e) = conn.execute(
            "INSERT INTO approvals(nonce,task_id,action_hash,tool,summary,user_id,chat_id,status,created_ms,expires_ms,policy_version)
             VALUES(?1,?2,?3,?4,?5,?6,?7,'pending',?8,?9,'1')",
            rusqlite::params![nonce, task_id, action_hash, tool, log::redact(summary), user_id, chat_id, now, now + ttl_ms]) {
            log_err("TELEGRAM_CALLBACK", "gagal membuat record approval").cause(e.to_string()).task(task_id).emit();
            return false;
        }
    }
    let keyboard = json!({"inline_keyboard": [[
        {"text": "✅ Sekali", "callback_data": format!("apv:{}:1", nonce)},
        {"text": "♾️ Selamanya*", "callback_data": format!("apv:{}:2", nonce)},
        {"text": "❌ Tolak", "callback_data": format!("apv:{}:0", nonce)},
    ]]});
    // Ringkas: boilerplate dibuang, pemotongan dinyatakan eksplisit.
    let text = format!(
        "🔐 Perlu persetujuan · risiko {}\n{}\n*selamanya hanya aksi persis ini · berlaku {} menit · hash {}",
        if risk.is_empty() { "tidak diketahui" } else { risk },
        crate::ui::compact_approval(summary, 700),
        ttl_ms / 60000,
        &action_hash[..action_hash.len().min(8)]
    );
    match send_text(token, chat_id, &text, Some(&keyboard)) {
        Ok(message_id) => {
            // Manusia mungkin tidak membuka Telegram: bunyikan notifikasi lokal.
            crate::android::notify(
                "NekoAgent: perlu persetujuan",
                &format!("{} — {}", tool, util::truncate(&log::redact(summary), 160)),
            );
            let conn = db.lock().unwrap();
            let _ = conn.execute(
                "UPDATE approvals SET message_id=?1 WHERE nonce=?2",
                rusqlite::params![message_id, nonce],
            );
        }
        Err(e) => {
            log_err(
                "TELEGRAM_CALLBACK",
                "gagal mengirim keyboard approval; aksi ditolak",
            )
            .cause(e.message)
            .task(task_id)
            .emit();
            resolve_approval(db, &nonce, "denied");
            return false;
        }
    }
    // Wait for the poll loop to resolve the record.
    loop {
        std::thread::sleep(Duration::from_millis(400));
        let (status, expires_ms, stored_hash) = {
            let conn = db.lock().unwrap();
            match conn.query_row(
                "SELECT status,expires_ms,action_hash FROM approvals WHERE nonce=?1",
                rusqlite::params![nonce],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            ) {
                Ok(v) => v,
                Err(e) => {
                    log_err("TELEGRAM_CALLBACK", "record approval hilang saat menunggu")
                        .cause(e.to_string())
                        .task(task_id)
                        .emit();
                    return false;
                }
            }
        };
        match status.as_str() {
            "approved" | "approved_always" => {
                if status == "approved_always" && stored_hash == action_hash {
                    crate::store::record_always_label(db, action_hash, summary);
                    crate::agent::record_always_approval(db, action_hash);
                }
                if stored_hash != action_hash {
                    log_err(
                        "TELEGRAM_CALLBACK",
                        "hash aksi approval tidak cocok; ditolak",
                    )
                    .field("nonce", nonce.clone())
                    .task(task_id)
                    .emit();
                    return false;
                }
                return true;
            }
            "denied" => return false,
            "expired" => return false,
            _ => {
                if approval_expired(expires_ms, util::now_ms()) {
                    // Hanya pemenang transisi yang memberi tahu user:
                    // kedaluwarsa diberitahukan tepat satu kali.
                    if resolve_approval(db, &nonce, "expired") {
                        crate::android::notify(
                            "NekoAgent: persetujuan kedaluwarsa",
                            &format!("{} tidak dijalankan", tool),
                        );
                        let _ = send_text(
                            token,
                            chat_id,
                            "⏰ Permintaan persetujuan kedaluwarsa; aksi tidak dijalankan.",
                            None,
                        );
                    }
                    return false;
                }
            }
        }
    }
}

/// Single-use transition: only a still-pending record can change state.
/// Returns true if this call performed the transition.
fn resolve_approval(db: &Db, nonce: &str, status: &str) -> bool {
    let conn = db.lock().unwrap();
    match conn.execute(
        "UPDATE approvals SET status=?1 WHERE nonce=?2 AND status='pending'",
        rusqlite::params![status, nonce],
    ) {
        Ok(n) => n == 1,
        Err(e) => {
            log_err("TELEGRAM_CALLBACK", "gagal memperbarui status approval")
                .cause(e.to_string())
                .field("nonce", nonce.to_string())
                .emit();
            false
        }
    }
}

fn answer_callback(token: &str, callback_id: &str, text: &str) {
    // Always answered (even on auth failure) so the client spinner stops.
    if let Err(e) = api_call(
        token,
        "answerCallbackQuery",
        &json!({"callback_query_id": callback_id, "text": util::truncate(text, 180)}),
        15,
        "TELEGRAM_CALLBACK",
    ) {
        e.log(0);
    }
}

// ---------------------------------------------------------------------------
// file intake: download -> quarantine -> sniff -> artifacts
// ---------------------------------------------------------------------------

struct Downloaded {
    artifact_path: PathBuf,
    quarantine_path: PathBuf,
    mime: String,
    size: usize,
    sha256: String,
    executable: bool,
}

fn download_file(
    cfg: &Config,
    token: &str,
    db: &Db,
    paths: &Paths,
    file_id: &str,
    suggested_name: &str,
    declared_size: Option<i64>,
) -> Result<Downloaded, ApiError> {
    let max = cfg.telegram.max_download_bytes;
    if let Some(size) = declared_size {
        if size > 0 && (size as usize) > max {
            let e = ApiError {
                code: "TELEGRAM_DOWNLOAD",
                message: format!("file {} byte melebihi batas unduhan {} byte", size, max),
                http_status: None,
                retry_after_s: None,
            };
            e.log(0);
            return Err(e);
        }
    }
    let info = call_retry(
        token,
        "getFile",
        &json!({"file_id": file_id}),
        30,
        "TELEGRAM_DOWNLOAD",
        2,
    )?;
    let file_path = info
        .get("file_path")
        .and_then(|p| p.as_str())
        .ok_or_else(|| ApiError {
            code: "TELEGRAM_DOWNLOAD",
            message: "getFile tidak mengembalikan file_path".into(),
            http_status: None,
            retry_after_s: None,
        })?
        .to_string();
    // file_path is server-provided; never let it escape into a local path.
    let url = format!(
        "{}/file/bot{}/{}",
        API_BASE,
        token,
        file_path.trim_start_matches('/')
    );
    let resp = agent(120).get(&url).call().map_err(|e| match e {
        ureq::Error::Status(status, _) => ApiError {
            code: if status == 429 {
                "TELEGRAM_429"
            } else {
                "TELEGRAM_DOWNLOAD"
            },
            message: format!("unduhan file ditolak HTTP {}", status),
            http_status: Some(status),
            retry_after_s: None,
        },
        ureq::Error::Transport(t) => ApiError {
            code: "TELEGRAM_DOWNLOAD",
            message: format!(
                "unduhan file gagal (transport): {}",
                log::redact(&t.to_string())
            ),
            http_status: None,
            retry_after_s: None,
        },
    })?;
    let mut data = Vec::new();
    resp.into_reader()
        .take((max + 1) as u64)
        .read_to_end(&mut data)
        .map_err(|e| ApiError {
            code: "TELEGRAM_DOWNLOAD",
            message: format!("gagal membaca unduhan: {}", e),
            http_status: None,
            retry_after_s: None,
        })?;
    if data.len() > max {
        let e = ApiError {
            code: "TELEGRAM_DOWNLOAD",
            message: format!("file melebihi batas unduhan {} byte", max),
            http_status: None,
            retry_after_s: None,
        };
        e.log(0);
        return Err(e);
    }
    let (mime, ext, executable) = sniff_mime(&data);
    let id = util::new_id("upl");
    let quarantine_dir = paths.home.join("quarantine");
    if let Err(e) =
        util::ensure_dir(&quarantine_dir).and_then(|_| util::ensure_dir(&paths.artifacts()))
    {
        let err = ApiError {
            code: "TELEGRAM_DOWNLOAD",
            message: format!("gagal membuat folder quarantine/artifacts: {}", e),
            http_status: None,
            retry_after_s: None,
        };
        err.log(0);
        return Err(err);
    }
    let quarantine_path =
        quarantine_dir.join(format!("{}_{}", id, sanitize_filename(suggested_name)));
    if let Err(e) = std::fs::write(&quarantine_path, &data) {
        let err = ApiError {
            code: "TELEGRAM_DOWNLOAD",
            message: format!(
                "gagal menulis quarantine {}: {}",
                quarantine_path.display(),
                e
            ),
            http_status: None,
            retry_after_s: None,
        };
        err.log(0);
        return Err(err);
    }
    // Executables stay in quarantine only; everything else is promoted to
    // artifacts (copy, quarantine original retained for audit) and registered.
    let artifact_path = if executable {
        LogRecord::new(
            "warn",
            "telegram",
            "TELEGRAM_DOWNLOAD",
            format!(
                "file terdeteksi executable ({}); hanya disimpan di quarantine",
                mime
            ),
        )
        .field("path", quarantine_path.display().to_string())
        .emit();
        quarantine_path.clone()
    } else {
        let dest = paths.artifacts().join(format!("{}.{}", id, ext));
        match std::fs::copy(&quarantine_path, &dest) {
            Ok(_) => dest,
            Err(e) => {
                log_err(
                    "TELEGRAM_DOWNLOAD",
                    "gagal menyalin file ke artifacts; memakai quarantine",
                )
                .cause(e.to_string())
                .emit();
                quarantine_path.clone()
            }
        }
    };
    let sha = util::sha256_hex(&data);
    {
        let conn = db.lock().unwrap();
        if let Err(e) = conn.execute(
            "INSERT INTO artifacts(id,path,kind,size,sha256,created_ms,source) VALUES(?1,?2,?3,?4,?5,?6,'telegram')",
            rusqlite::params![id, artifact_path.display().to_string(), mime, data.len() as i64, sha, util::now_ms()]) {
            log_err("TELEGRAM_DOWNLOAD", "gagal mencatat artifact unduhan").cause(e.to_string()).emit();
        }
    }
    Ok(Downloaded {
        artifact_path,
        quarantine_path,
        mime: mime.to_string(),
        size: data.len(),
        sha256: sha,
        executable,
    })
}

// ---------------------------------------------------------------------------
// provider-backed transcription / vision / TTS (custom provider saja,
// satu jalur lewat provider::ProviderClient untuk semua protokol)
// ---------------------------------------------------------------------------

/// Transkripsi lewat provider peran "transcription" (provider::transcribe,
/// semua protokol yang mendukung; header rahasia terlarut di ProviderClient).
/// None = peran belum diatur (setup dilewati) -> audio diantrekan pemanggil.
fn transcribe(cfg: &Config, secrets: &Secrets, path: &Path) -> Option<Result<String, String>> {
    let client = crate::provider::ProviderClient::for_role(cfg, secrets, "transcription")?;
    if client.cfg.capabilities.transcription == "false" {
        return None;
    }
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => return Some(Err(format!("gagal membaca audio: {}", e))),
    };
    let filename = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "voice.ogg".into());
    Some(
        client
            .transcribe(&data, &filename)
            .map_err(|e| e.to_string()),
    )
}

/// Deskripsi gambar lewat provider peran "vision": provider::chat dengan
/// ChatMessage.images (data URL) diterjemahkan per protokol di provider.rs
/// (OpenAI image_url / Anthropic image source / Gemini inlineData).
/// None = peran vision belum diatur.
fn describe_image(
    cfg: &Config,
    secrets: &Secrets,
    path: &Path,
    mime: &str,
    caption: &str,
) -> Option<Result<String, String>> {
    use base64::Engine;
    let client = crate::provider::ProviderClient::for_role(cfg, secrets, "vision")?;
    if client.cfg.capabilities.vision == "false" || cfg.features.vision == "false" {
        return None;
    }
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => return Some(Err(format!("gagal membaca gambar: {}", e))),
    };
    let prompt = if caption.is_empty() {
        "Jelaskan gambar ini secara ringkas dan faktual dalam Bahasa Indonesia.".to_string()
    } else {
        format!("Pengguna mengirim gambar dengan keterangan: \"{}\". Jelaskan isi gambar yang relevan secara ringkas dan faktual.", caption)
    };
    let mut msg = crate::types::ChatMessage::user(prompt);
    msg.images = vec![format!(
        "data:{};base64,{}",
        mime,
        base64::engine::general_purpose::STANDARD.encode(&data)
    )];
    let mut sink = |_: &str| {};
    Some(match client.chat(&[msg], &[], &mut sink) {
        Ok(resp) if !resp.text.trim().is_empty() => Ok(resp.text),
        Ok(_) => Err("respons vision kosong".to_string()),
        Err(e) => Err(e.to_string()),
    })
}

/// Sintesis suara lewat provider peran "tts" (provider::tts).
/// None = peran tts belum diatur / voice nonaktif.
fn synthesize(cfg: &Config, secrets: &Secrets, text: &str) -> Option<Result<Vec<u8>, String>> {
    if cfg.features.voice == "false" {
        return None;
    }
    let client = crate::provider::ProviderClient::for_role(cfg, secrets, "tts")?;
    if client.cfg.capabilities.text_to_speech == "false" {
        return None;
    }
    Some(client.tts(text).map_err(|e| e.to_string()))
}

// ---------------------------------------------------------------------------
// gateway
// ---------------------------------------------------------------------------

/// /over per USER (bukan per chat): di grup, /over user A tidak
/// memberi izin tanpa prompt ke tugas user B di chat yang sama.
/// Memori saja, tidak pernah permanen/DB.
#[derive(Clone, Default)]
pub struct UserOver {
    set: Arc<Mutex<std::collections::HashSet<i64>>>,
}
impl UserOver {
    pub fn set(&self, user_id: i64, on: bool) {
        let mut g = self.set.lock().unwrap();
        if on {
            g.insert(user_id);
        } else {
            g.remove(&user_id);
        }
    }
    pub fn active(&self, user_id: i64) -> bool {
        self.set.lock().unwrap().contains(&user_id)
    }
}
/// Pesan /stop yang jujur soal batas interupsi.
pub fn stop_reply(running: bool, denied: usize, cancelled: usize) -> String {
    if running {
        format!(
            "🛑 Berhenti diminta: tugas diinterupsi di cek berikutnya (streaming, bash, dan subagent berhenti di batas chunk/langkah), {} persetujuan pending ditolak, {} antrean dibatalkan. Panggilan provider non-streaming/tool lain yang sedang jalan tidak bisa diputus paksa dan menunggu selesai/timeout.",
            denied, cancelled
        )
    } else if denied > 0 || cancelled > 0 {
        format!(
            "🛑 Tidak ada tugas berjalan; {} persetujuan pending ditolak, {} antrean dibatalkan.",
            denied, cancelled
        )
    } else {
        "Tidak ada tugas berjalan di chat ini.".to_string()
    }
}

struct Gateway {
    cfg: Config,
    token: String,
    bot_id: i64,
    bot_username: String,
    db: Db,
    paths: Paths,
    running: Arc<Mutex<HashMap<i64, Arc<AtomicBool>>>>, // chat_id -> stop flag
    /// /over per user: memori saja, tidak pernah permanen/DB.
    over: UserOver,
}

impl Clone for Gateway {
    fn clone(&self) -> Self {
        Gateway {
            cfg: self.cfg.clone(),
            token: self.token.clone(),
            bot_id: self.bot_id,
            bot_username: self.bot_username.clone(),
            db: self.db.clone(),
            paths: Paths {
                home: self.paths.home.clone(),
            },
            running: self.running.clone(),
            over: self.over.clone(),
        }
    }
}
impl Gateway {
    /// Sesi milik chat ini saja: daftar durable per chat + sesi aktif
    /// + sesi lama berjudul "telegram <chat>" (sebelum daftar ada).
    fn chat_sessions(&self, chat_id: i64) -> Vec<String> {
        let mut ids: Vec<String> =
            crate::store::meta_get(&self.db, &format!("tg_sessions_{}", chat_id))
                .and_then(|v| serde_json::from_str::<Vec<String>>(&v).ok())
                .unwrap_or_default();
        if let Some(cur) = crate::store::meta_get(&self.db, &format!("tg_session_{}", chat_id)) {
            if !ids.contains(&cur) {
                ids.push(cur);
            }
        }
        let title = format!("telegram {}", chat_id);
        for s in crate::store::list_sessions(&self.db, 200) {
            if s["title"].as_str() == Some(title.as_str()) {
                if let Some(id) = s["id"].as_str() {
                    if !ids.iter().any(|x| x == id) {
                        ids.push(id.to_string());
                    }
                }
            }
        }
        ids
    }
    fn remember_chat_session(&self, chat_id: i64, id: &str) {
        let mut ids = self.chat_sessions(chat_id);
        if !ids.iter().any(|x| x == id) {
            ids.push(id.to_string());
        }
        crate::store::meta_set(
            &self.db,
            &format!("tg_sessions_{}", chat_id),
            &serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()),
        );
        crate::store::meta_set(&self.db, &format!("tg_session_{}", chat_id), id);
    }
    fn session_for(&self, chat_id: i64) -> String {
        let key = format!("tg_session_{}", chat_id);
        if let Some(s) = crate::store::meta_get(&self.db, &key) {
            self.remember_chat_session(chat_id, &s);
            return s;
        }
        let id =
            crate::store::create_session(&self.db, None, &format!("telegram {}", chat_id), "main");
        self.remember_chat_session(chat_id, &id);
        id
    }
    fn new_session(&self, chat_id: i64) -> String {
        let id =
            crate::store::create_session(&self.db, None, &format!("telegram {}", chat_id), "main");
        self.remember_chat_session(chat_id, &id);
        id
    }
    fn reply(&self, chat_id: i64, text: &str) {
        if let Err(e) = send_text(&self.token, chat_id, text, None) {
            log_err("TELEGRAM_SEND", "gagal membalas pesan")
                .cause(e.message)
                .emit();
        }
    }
    fn is_running(&self, chat_id: i64) -> bool {
        self.running.lock().unwrap().contains_key(&chat_id)
    }
}

/// Penanda keadaan gateway di meta DB (`running`/`stopped:<sebab>` +
/// waktu), supaya polling yang mati terlihat dari status/doctor, bukan
/// diam-diam. `telegram_last_poll_ms` = poll sukses terakhir.
pub fn gateway_state(db: &Db) -> Option<String> {
    crate::store::meta_get(db, "telegram_gateway_state")
}
fn mark_gateway(db: &Db, state: &str) {
    crate::store::meta_set(
        db,
        "telegram_gateway_state",
        &format!("{}:{}", state, util::now_ms()),
    );
}

/// Long-polling gateway. Blocks until `stop` is set. Inbox rows + offset are
/// committed in one transaction before processing, and leftover pending rows
/// from a previous crash are processed first on startup.
pub fn run_gateway(cfg: &Config, secrets: &Secrets, db: &Db, paths: &Paths, stop: &AtomicBool) {
    let token = match token_of(cfg, secrets) {
        Ok(t) => t,
        Err(e) => {
            e.log(0);
            mark_gateway(db, "stopped:token_belum_diatur");
            crate::android::notify(
                "NekoAgent: gateway Telegram mati",
                "Token Telegram belum diatur; polling tidak berjalan.",
            );
            return;
        }
    };
    if cfg.telegram.allowlist.is_empty() {
        LogRecord::new(
            "warn",
            "telegram",
            "TELEGRAM_AUTH",
            "allowlist Telegram kosong; semua pesan akan ditolak",
        )
        .hint("tambahkan user id kamu di config telegram.allowlist")
        .emit();
    }
    // Identity + privacy mode up front (also used for mention detection).
    let (bot_id, bot_username) = match call_retry(
        &token,
        "getMe",
        &json!({}),
        20,
        "TELEGRAM_AUTH",
        2,
    ) {
        Ok(me) => {
            let can_read_all = me
                .get("can_read_all_group_messages")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !can_read_all && cfg.telegram.group_policy == "all" {
                LogRecord::new("warn", "telegram", "TELEGRAM_AUTH",
                    "privacy mode bot aktif tetapi group_policy=all; pesan grup biasa tidak akan diterima")
                    .hint("matikan privacy mode via @BotFather (/setprivacy) atau ubah group_policy").emit();
            }
            (
                me.get("id").and_then(|v| v.as_i64()).unwrap_or(0),
                me.get("username")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            )
        }
        Err(e) => {
            log_err("TELEGRAM_AUTH", "getMe gagal; gateway tidak dimulai")
                .cause(e.message)
                .emit();
            mark_gateway(db, "stopped:getme_gagal");
            crate::android::notify(
                "NekoAgent: gateway Telegram mati",
                "getMe gagal; polling tidak dimulai. Cek token/koneksi.",
            );
            return;
        }
    };
    LogRecord::new(
        "info",
        "telegram",
        "TELEGRAM_POLL",
        format!(
            "gateway Telegram mulai sebagai @{} (policy grup: {})",
            bot_username, cfg.telegram.group_policy
        ),
    )
    .emit();
    // Wake-lock mengikuti mode gateway + power.wake_lock:
    // always -> ambil; never -> jangan; auto -> ambil kecuali mode Hemat
    // saat tidak mengisi daya (gateway boleh tidur demi baterai).
    let want_wake_lock = match cfg.power.wake_lock.as_str() {
        "always" => true,
        "never" => false,
        _ => {
            cfg.power.gateway_mode != "battery_saver"
                || crate::android::is_charging().unwrap_or(false)
        }
    };
    let wake_lock_held = want_wake_lock && crate::android::wake_lock(true);
    if want_wake_lock {
        LogRecord::new(
            "info",
            "telegram",
            "TELEGRAM_POLL",
            format!(
                "wake-lock gateway mode {} ({}): {}",
                gateway_mode_label(&cfg.power.gateway_mode),
                cfg.power.gateway_mode,
                if wake_lock_held {
                    "dipegang"
                } else {
                    "gagal/tidak tersedia"
                }
            ),
        )
        .emit();
    }

    let gw = Gateway {
        cfg: cfg.clone(),
        token,
        bot_id,
        bot_username,
        db: db.clone(),
        paths: Paths {
            home: paths.home.clone(),
        },
        running: Arc::new(Mutex::new(HashMap::new())),
        over: UserOver::default(),
    };

    // Poll TIDAK memblokir pemrosesan dan sebaliknya: dispatcher thread
    // terpisah meng-claim inbox + antrean tugas. Media/transkripsi/
    // /model list yang lambat tidak menahan getUpdates, callback
    // approval, atau /stop.
    reset_processing_inbox(db);
    let dispatcher_stop = Arc::new(AtomicBool::new(false));
    {
        let gw_dispatch = gw.clone();
        let stop_dispatch = dispatcher_stop.clone();
        std::thread::spawn(move || dispatcher_loop(gw_dispatch, stop_dispatch));
    }

    mark_gateway(db, "running");
    let poll_timeout = cfg.telegram.poll_timeout_seconds.clamp(5, 50);
    let mut backoff_s = 1u64;
    let mut consecutive_poll_failures = 0u32;
    let mut poll_outage_notified = false;
    while !stop.load(Ordering::SeqCst) {
        let offset: i64 = crate::store::meta_get(db, "telegram_offset")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let body = json!({
            "offset": offset, "timeout": poll_timeout,
            "allowed_updates": ["message", "edited_message", "callback_query"],
        });
        let updates = match api_call(
            &gw.token,
            "getUpdates",
            &body,
            poll_timeout + 15,
            "TELEGRAM_POLL",
        ) {
            Ok(v) => {
                backoff_s = 1;
                if poll_outage_notified {
                    LogRecord::new(
                        "info",
                        "telegram",
                        "TELEGRAM_POLL_RECOVERED",
                        format!(
                            "polling Telegram pulih setelah {} kegagalan beruntun",
                            consecutive_poll_failures
                        ),
                    )
                    .emit();
                    crate::android::notify(
                        "NekoAgent: gateway Telegram pulih",
                        "Polling berjalan lagi.",
                    );
                    poll_outage_notified = false;
                }
                consecutive_poll_failures = 0;
                crate::store::meta_set(db, "telegram_last_poll_ms", &util::now_ms().to_string());
                v
            }
            Err(e) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                e.log(0);
                consecutive_poll_failures += 1;
                mark_gateway(db, &format!("polling_gagal_{}x", consecutive_poll_failures));
                // Mati berkepanjangan harus terlihat: log jelas + satu
                // notifikasi per outage (bukan spam tiap retry).
                if consecutive_poll_failures >= 5 && !poll_outage_notified {
                    poll_outage_notified = true;
                    LogRecord::new(
                        "error",
                        "telegram",
                        "TELEGRAM_POLL_DOWN",
                        format!(
                            "polling Telegram gagal {} kali beruntun; gateway dianggap mati sampai poll berikutnya sukses",
                            consecutive_poll_failures
                        ),
                    )
                    .hint("cek koneksi/token; lihat telegram_gateway_state dan telegram_last_poll_ms")
                    .emit();
                    crate::android::notify(
                        "NekoAgent: polling Telegram mati",
                        "Polling gagal beruntun; pesan Telegram tidak diterima sampai pulih.",
                    );
                }
                let wait = e.retry_after_s.map(|s| s.min(120)).unwrap_or(backoff_s);
                backoff_s = (backoff_s * 2).min(60);
                sleep_interruptible(stop, Duration::from_secs(wait));
                continue;
            }
        };
        let updates = match updates.as_array() {
            Some(a) => a.clone(),
            None => {
                log_err(
                    "TELEGRAM_POLL",
                    "getUpdates mengembalikan bentuk tak dikenal",
                )
                .emit();
                continue;
            }
        };
        if updates.is_empty() {
            continue;
        }
        // Persist inbox + advance offset atomically BEFORE processing/polling on.
        if let Err(e) = persist_updates(db, &updates) {
            log_err(
                "TELEGRAM_INBOX",
                "gagal menyimpan inbox/offset; update akan diambil ulang",
            )
            .cause(e)
            .emit();
            sleep_interruptible(stop, Duration::from_secs(2));
            continue;
        }
        // Pemrosesan diserahkan dispatcher; poll lanjut seketika.
    }
    dispatcher_stop.store(true, Ordering::SeqCst);
    if wake_lock_held {
        crate::android::wake_lock(false);
    }
    mark_gateway(db, "stopped");
    LogRecord::new(
        "info",
        "telegram",
        "TELEGRAM_POLL",
        "gateway Telegram berhenti",
    )
    .emit();
}

fn sleep_interruptible(stop: &AtomicBool, total: Duration) {
    let mut waited = Duration::ZERO;
    while waited < total && !stop.load(Ordering::SeqCst) {
        let step = Duration::from_millis(200).min(total - waited);
        std::thread::sleep(step);
        waited += step;
    }
}

/// Insert updates into telegram_inbox and advance the offset meta in a single
/// transaction. INSERT OR IGNORE makes redelivery after a crash harmless.
fn persist_updates(db: &Db, updates: &[Value]) -> Result<(), String> {
    let mut conn = db.lock().unwrap();
    let tx = conn.transaction().map_err(|e| {
        log_err("TELEGRAM_OFFSET", "gagal membuka transaksi inbox")
            .cause(e.to_string())
            .emit();
        e.to_string()
    })?;
    let mut max_id: i64 = -1;
    for u in updates {
        let update_id = match u.get("update_id").and_then(|v| v.as_i64()) {
            Some(id) => id,
            None => {
                log_err("TELEGRAM_INBOX", "update tanpa update_id dilewati").emit();
                continue;
            }
        };
        max_id = max_id.max(update_id);
        tx.execute(
            "INSERT OR IGNORE INTO telegram_inbox(update_id,payload,status,received_ms) VALUES(?1,?2,'pending',?3)",
            rusqlite::params![update_id, u.to_string(), util::now_ms()],
        ).map_err(|e| e.to_string())?;
    }
    if max_id >= 0 {
        tx.execute(
            "INSERT INTO meta(k,v) VALUES('telegram_offset',?1) ON CONFLICT(k) DO UPDATE SET v=?1",
            rusqlite::params![(max_id + 1).to_string()],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| {
        log_err("TELEGRAM_OFFSET", "gagal commit transaksi inbox/offset")
            .cause(e.to_string())
            .emit();
        e.to_string()
    })
}

/// Update yang tidak boleh antre di belakang pemrosesan lambat:
/// callback approval/settings dan /stop.
fn is_urgent_update(update: &Value) -> bool {
    if update.get("callback_query").is_some() {
        return true;
    }
    let text = update
        .pointer("/message/text")
        .or_else(|| update.pointer("/edited_message/text"))
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .trim();
    let cmd = text.split_whitespace().next().unwrap_or("");
    let cmd = cmd.split('@').next().unwrap_or(cmd);
    matches!(
        cmd.to_lowercase().as_str(),
        "/stop" | "/permissions" | "/over" | "/session" | "/learn" | "/browser"
    )
}

/// Claim baris inbox pending secara transaksional: hanya pemenang claim
/// yang memproses, dispatcher/poll lain tidak menduplikasi.
fn claim_inbox(db: &Db, limit: i64) -> Vec<(i64, String)> {
    let mut conn = db.lock().unwrap();
    let tx = match conn.transaction() {
        Ok(tx) => tx,
        Err(e) => {
            log_err("TELEGRAM_INBOX", "gagal membuka transaksi claim inbox")
                .cause(e.to_string())
                .emit();
            return vec![];
        }
    };
    let rows: Vec<(i64, String)> = {
        let mut stmt = match tx.prepare(
            "SELECT update_id,payload FROM telegram_inbox WHERE status='pending' \
             ORDER BY CASE WHEN payload LIKE '%\"callback_query\"%' \
                           OR payload LIKE '%\"/stop%' \
                           OR payload LIKE '%\"/permissions%' THEN 0 ELSE 1 END, \
                      update_id LIMIT ?1",
        ) {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        let mapped = stmt.query_map(rusqlite::params![limit], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        });
        match mapped {
            Ok(it) => it.filter_map(|r| r.ok()).collect(),
            Err(_) => return vec![],
        }
    };
    let mut claimed = Vec::new();
    for (update_id, payload) in rows {
        if let Ok(1) = tx.execute(
            "UPDATE telegram_inbox SET status='processing' WHERE update_id=?1 AND status='pending'",
            rusqlite::params![update_id],
        ) {
            claimed.push((update_id, payload));
        }
    }
    if tx.commit().is_err() {
        return vec![];
    }
    claimed
}
fn finish_inbox(db: &Db, update_id: i64, status: &str) {
    let conn = db.lock().unwrap();
    if let Err(e) = conn.execute(
        "UPDATE telegram_inbox SET status=?1, processed_ms=?2 WHERE update_id=?3 AND status='processing'",
        rusqlite::params![status, util::now_ms(), update_id],
    ) {
        log_err("TELEGRAM_INBOX", "gagal menandai inbox selesai")
            .cause(e.to_string())
            .emit();
    }
}
fn revert_inbox(db: &Db, update_id: i64) {
    let conn = db.lock().unwrap();
    let _ = conn.execute(
        "UPDATE telegram_inbox SET status='pending' WHERE update_id=?1 AND status='processing'",
        rusqlite::params![update_id],
    );
}
fn reset_processing_inbox(db: &Db) {
    let conn = db.lock().unwrap();
    match conn.execute(
        "UPDATE telegram_inbox SET status='pending' WHERE status='processing'",
        [],
    ) {
        Ok(n) if n > 0 => LogRecord::new(
            "warn",
            "telegram",
            "TELEGRAM_INBOX",
            format!("{} update inbox processing dipulihkan ke pending", n),
        )
        .emit(),
        _ => {}
    }
}

const MAX_INBOX_WORKERS: usize = 4;
fn dispatcher_loop(gw: Gateway, stop: Arc<AtomicBool>) {
    let in_flight = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    while !stop.load(Ordering::SeqCst) {
        dispatch_queued(&gw);
        let rows = claim_inbox(&gw.db, 20);
        if rows.is_empty() {
            std::thread::sleep(Duration::from_millis(150));
            continue;
        }
        let mut deferred = false;
        for (update_id, payload) in rows {
            let parsed = serde_json::from_str::<Value>(&payload);
            let urgent = parsed.as_ref().map(is_urgent_update).unwrap_or(false);
            if !urgent {
                // Worker normal terbatas; kelebihan kembali pending,
                // poll dan jalur urgent tidak ikut tertahan.
                let mut cur = in_flight.load(Ordering::SeqCst);
                let acquired = loop {
                    if cur >= MAX_INBOX_WORKERS {
                        break false;
                    }
                    match in_flight.compare_exchange(
                        cur,
                        cur + 1,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    ) {
                        Ok(_) => break true,
                        Err(actual) => cur = actual,
                    }
                };
                if !acquired {
                    revert_inbox(&gw.db, update_id);
                    deferred = true;
                    continue;
                }
            }
            let gw_worker = gw.clone();
            let in_flight_worker = in_flight.clone();
            std::thread::spawn(move || {
                let status = match parsed {
                    Ok(update) => {
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            handle_update(&gw_worker, &update)
                        }));
                        if result.is_err() {
                            log_err("TELEGRAM_INBOX", "pemrosesan update panic; ditandai gagal")
                                .emit();
                            "failed"
                        } else {
                            "processed"
                        }
                    }
                    Err(e) => {
                        log_err(
                            "TELEGRAM_INBOX",
                            format!("payload update {} rusak", update_id),
                        )
                        .cause(e.to_string())
                        .emit();
                        "failed"
                    }
                };
                finish_inbox(&gw_worker.db, update_id, status);
                if !urgent {
                    in_flight_worker.fetch_sub(1, Ordering::SeqCst);
                }
                dispatch_queued(&gw_worker);
            });
        }
        if deferred {
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

fn handle_update(gw: &Gateway, update: &Value) {
    log::new_trace();
    if let Some(cb) = update.get("callback_query") {
        handle_callback(gw, cb);
        return;
    }
    let msg = match update
        .get("message")
        .or_else(|| update.get("edited_message"))
    {
        Some(m) => m,
        None => return, // other update kinds are acknowledged and ignored
    };
    handle_message(gw, msg);
}

fn handle_message(gw: &Gateway, msg: &Value) {
    let chat_id = match msg.pointer("/chat/id").and_then(|v| v.as_i64()) {
        Some(c) => c,
        None => return,
    };
    let chat_type = msg
        .pointer("/chat/type")
        .and_then(|v| v.as_str())
        .unwrap_or("private");
    let user_id = msg
        .pointer("/from/id")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let is_bot = msg
        .pointer("/from/is_bot")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if is_bot || user_id == gw.bot_id {
        return;
    }

    // --- authorization -----------------------------------------------------
    if !gw.cfg.telegram.allowlist.contains(&user_id) {
        LogRecord::new(
            "warn",
            "telegram",
            "TELEGRAM_AUTH",
            format!("pesan dari user {} di luar allowlist ditolak", user_id),
        )
        .field("chat_id", chat_id.to_string())
        .emit();
        if chat_type == "private" {
            gw.reply(chat_id, &format!(
                "⛔ User id kamu ({}) belum ada di allowlist. Tambahkan ke telegram.allowlist di config, lalu restart gateway.", user_id));
        }
        return;
    }
    let is_group = chat_type == "group" || chat_type == "supergroup";
    let text = msg
        .get("text")
        .and_then(|t| t.as_str())
        .or_else(|| msg.get("caption").and_then(|t| t.as_str()))
        .unwrap_or("");
    if is_group {
        if !gw.cfg.telegram.group_allowlist.contains(&chat_id) {
            LogRecord::new(
                "warn",
                "telegram",
                "TELEGRAM_AUTH",
                format!("grup {} di luar group_allowlist ditolak", chat_id),
            )
            .field("user_id", user_id.to_string())
            .emit();
            return;
        }
        if !group_triggered(gw, msg, text) {
            return;
        }
    }

    // --- media intake -------------------------------------------------------
    if let Some(voice) = msg.get("voice").or_else(|| msg.get("audio")) {
        handle_voice(gw, chat_id, user_id, voice);
        return;
    }
    if let Some(photos) = msg.get("photo").and_then(|p| p.as_array()) {
        if let Some(largest) = photos
            .iter()
            .max_by_key(|p| p.get("file_size").and_then(|s| s.as_i64()).unwrap_or(0))
        {
            handle_photo(gw, chat_id, user_id, largest, text);
            return;
        }
    }
    if let Some(doc) = msg.get("document") {
        handle_document(gw, chat_id, user_id, doc, text);
        return;
    }

    let text = strip_mention(text, &gw.bot_username);
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if text.starts_with('/') {
        handle_command(gw, chat_id, user_id, text);
    } else if crate::learning::learn_trigger(text) && text.split_whitespace().count() <= 6 {
        cmd_learn(gw, chat_id);
    } else {
        enqueue_task(gw, chat_id, user_id, text);
    }
}

fn group_triggered(gw: &Gateway, msg: &Value, text: &str) -> bool {
    match gw.cfg.telegram.group_policy.as_str() {
        "off" => false,
        "all" => true,
        "command" => text.trim_start().starts_with('/'),
        _ => {
            // mention (default): @bot mention, command, or reply to the bot
            let mentioned = !gw.bot_username.is_empty()
                && text
                    .to_lowercase()
                    .contains(&format!("@{}", gw.bot_username.to_lowercase()));
            let command = text.trim_start().starts_with('/');
            let reply_to_bot = msg
                .pointer("/reply_to_message/from/id")
                .and_then(|v| v.as_i64())
                == Some(gw.bot_id);
            mentioned || command || reply_to_bot
        }
    }
}

fn strip_mention(text: &str, bot_username: &str) -> String {
    if bot_username.is_empty() {
        return text.to_string();
    }
    text.replace(&format!("@{}", bot_username), "")
        .replace(&format!("@{}", bot_username.to_lowercase()), "")
}

// ---------------------------------------------------------------------------
// media intake -> goal text
// ---------------------------------------------------------------------------

fn handle_voice(gw: &Gateway, chat_id: i64, user_id: i64, voice: &Value) {
    let file_id = match voice.get("file_id").and_then(|v| v.as_str()) {
        Some(f) => f,
        None => return,
    };
    let size = voice.get("file_size").and_then(|v| v.as_i64());
    let dl = match download_file(
        &gw.cfg,
        &gw.token,
        &gw.db,
        &gw.paths,
        file_id,
        "voice.ogg",
        size,
    ) {
        Ok(d) => d,
        Err(e) => {
            gw.reply(chat_id, &e.summary());
            return;
        }
    };
    let secrets = Secrets::load(&gw.paths);
    match transcribe(&gw.cfg, &secrets, &dl.artifact_path) {
        Some(Ok(text)) if !text.trim().is_empty() => {
            gw.reply(
                chat_id,
                &format!("🎙️ Transkripsi: {}", util::truncate(text.trim(), 500)),
            );
            enqueue_task(gw, chat_id, user_id, text.trim());
        }
        Some(Ok(_)) => gw.reply(
            chat_id,
            "🎙️ Transkripsi kosong; coba rekam ulang lebih jelas.",
        ),
        Some(Err(e)) => {
            log_err("TELEGRAM_DOWNLOAD", "transkripsi voice gagal")
                .cause(e.clone())
                .emit();
            queue_transcription(gw, &dl);
            gw.reply(
                chat_id,
                &format!(
                    "🎙️ Transkripsi gagal ({}). Audio disimpan dan diantrekan: {}",
                    clean_user_error(&e),
                    dl.artifact_path.display()
                ),
            );
        }
        None => {
            queue_transcription(gw, &dl);
            gw.reply(chat_id, &format!(
                "🎙️ Belum ada provider role \"transcription\"; audio diantrekan untuk ditranskripsi nanti.\nFile: {}",
                dl.artifact_path.display()));
        }
    }
}

fn queue_transcription(gw: &Gateway, dl: &Downloaded) {
    let conn = gw.db.lock().unwrap();
    if let Err(e) = conn.execute(
        "INSERT INTO queue(id,kind,payload,status,created_ms) VALUES(?1,'transcription',?2,'pending',?3)",
        rusqlite::params![util::new_id("q"),
            json!({"path": dl.artifact_path.display().to_string(), "mime": dl.mime}).to_string(),
            util::now_ms()]) {
        log_err("TELEGRAM_DOWNLOAD", "gagal mengantrekan transkripsi").cause(e.to_string()).emit();
    }
}

fn handle_photo(gw: &Gateway, chat_id: i64, user_id: i64, photo: &Value, caption: &str) {
    let file_id = match photo.get("file_id").and_then(|v| v.as_str()) {
        Some(f) => f,
        None => return,
    };
    let size = photo.get("file_size").and_then(|v| v.as_i64());
    let dl = match download_file(
        &gw.cfg,
        &gw.token,
        &gw.db,
        &gw.paths,
        file_id,
        "photo.jpg",
        size,
    ) {
        Ok(d) => d,
        Err(e) => {
            gw.reply(chat_id, &e.summary());
            return;
        }
    };
    let secrets = Secrets::load(&gw.paths);
    let caption = strip_mention(caption, &gw.bot_username);
    let caption = caption.trim();
    match describe_image(&gw.cfg, &secrets, &dl.artifact_path, &dl.mime, caption) {
        Some(Ok(desc)) => {
            let goal = if caption.is_empty() {
                format!(
                    "[Pengguna mengirim foto: {}]\nDeskripsi visual: {}\nTanggapi foto ini.",
                    dl.artifact_path.display(),
                    desc
                )
            } else {
                format!(
                    "{}\n[Foto terlampir: {}]\nDeskripsi visual: {}",
                    caption,
                    dl.artifact_path.display(),
                    desc
                )
            };
            enqueue_task(gw, chat_id, user_id, &goal);
        }
        Some(Err(e)) => {
            log_err("TELEGRAM_DOWNLOAD", "vision gagal untuk foto")
                .cause(e.clone())
                .emit();
            let goal = format!("{}\n[Foto terlampir: {} — provider vision gagal: {}; gunakan tool untuk memeriksa file bila perlu]",
                if caption.is_empty() { "Pengguna mengirim foto." } else { caption }, dl.artifact_path.display(), e);
            enqueue_task(gw, chat_id, user_id, &goal);
        }
        None => {
            let goal = format!("{}\n[Foto terlampir: {} — belum ada provider role \"vision\"; beri tahu pengguna dan gunakan tool file bila relevan]",
                if caption.is_empty() { "Pengguna mengirim foto." } else { caption }, dl.artifact_path.display());
            enqueue_task(gw, chat_id, user_id, &goal);
        }
    }
}

fn handle_document(gw: &Gateway, chat_id: i64, user_id: i64, doc: &Value, caption: &str) {
    let file_id = match doc.get("file_id").and_then(|v| v.as_str()) {
        Some(f) => f,
        None => return,
    };
    let name = doc
        .get("file_name")
        .and_then(|v| v.as_str())
        .unwrap_or("document");
    let size = doc.get("file_size").and_then(|v| v.as_i64());
    let dl = match download_file(&gw.cfg, &gw.token, &gw.db, &gw.paths, file_id, name, size) {
        Ok(d) => d,
        Err(e) => {
            gw.reply(chat_id, &e.summary());
            return;
        }
    };
    if dl.executable {
        gw.reply(chat_id, &format!(
            "⚠️ File \"{}\" terdeteksi executable dan hanya disimpan di quarantine ({}); tidak dijalankan dan tidak dipromosikan ke artifacts.",
            name, dl.quarantine_path.display()));
        return;
    }
    let caption = strip_mention(caption, &gw.bot_username);
    let caption = caption.trim();
    let goal = format!(
        "{}\n[File terlampir: {} ({} byte, {}, sha256 {})]",
        if caption.is_empty() {
            "Pengguna mengirim file; periksa dan ringkas isinya."
        } else {
            caption
        },
        dl.artifact_path.display(),
        dl.size,
        dl.mime,
        &dl.sha256[..16]
    );
    enqueue_task(gw, chat_id, user_id, &goal);
}

// ---------------------------------------------------------------------------
// task dispatch: one running task per chat, extras queued in SQLite
// ---------------------------------------------------------------------------

/// Pilihan /model per chat: "<provider>" atau "<provider>\n<model>".
/// Diterapkan ke salinan config tugas: provider terpilih jadi brain
/// pertama dengan model terpilih. Tanpa ini /model hanya menyimpan
/// meta yang tidak pernah dipakai.
fn apply_model_choice(cfg: &mut Config, choice: &str) -> bool {
    let mut parts = choice.splitn(2, '\n');
    let provider = parts.next().unwrap_or("").trim();
    let model = parts.next().map(|m| m.trim()).filter(|m| !m.is_empty());
    let Some(idx) = cfg.providers.iter().position(|p| p.name == provider) else {
        return false;
    };
    let mut selected = cfg.providers.remove(idx);
    if let Some(m) = model {
        selected.model = m.to_string();
    }
    if !selected.roles.iter().any(|r| r == "brain") {
        selected.roles.insert(0, "brain".into());
    }
    cfg.providers.insert(0, selected);
    true
}
fn cfg_for_chat(gw: &Gateway, chat_id: i64) -> Config {
    // Config segar dari disk (perubahan /settings & /model CLI berlaku
    // tanpa restart gateway), lalu pilihan model chat ini.
    let mut cfg = crate::config::load_config(&gw.paths);
    if cfg.providers.is_empty() {
        cfg = gw.cfg.clone();
    }
    if let Some(choice) = crate::store::meta_get(&gw.db, &format!("tg_model_{}", chat_id)) {
        apply_model_choice(&mut cfg, &choice);
    }
    cfg
}

/// /stop nyata: flag chat + INTERRUPT agent (dicek di batas langkah),
/// approval pending chat ini ditolak seketika (tugas yang menunggu
/// keputusan langsung lepas), antrean tugas chat dibatalkan.
fn apply_stop(db: &Db, chat_id: i64, flag: Option<&Arc<AtomicBool>>) -> (usize, usize) {
    if let Some(f) = flag {
        f.store(true, Ordering::SeqCst);
        // Hanya flag tugas chat ini; tidak ada INTERRUPT global yang
        // meracuni chat lain.
    }
    crate::store::meta_set(
        db,
        &format!("tg_stop_{}", chat_id),
        &util::now_ms().to_string(),
    );
    let approvals_denied = {
        let conn = db.lock().unwrap();
        conn.execute(
            "UPDATE approvals SET status='denied' WHERE chat_id=?1 AND status='pending'",
            rusqlite::params![chat_id],
        )
        .unwrap_or(0)
    };
    let queued: Vec<(String, String)> = {
        let conn = db.lock().unwrap();
        let mut stmt = match conn.prepare(
            "SELECT id,payload FROM queue WHERE kind='telegram_task' AND status IN ('pending','processing')",
        ) {
            Ok(s) => s,
            Err(_) => return (approvals_denied, 0),
        };
        let mapped = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)));
        mapped
            .map(|it| it.filter_map(|r| r.ok()).collect())
            .unwrap_or_default()
    };
    let mut cancelled = 0;
    for (id, payload) in queued {
        let same_chat = serde_json::from_str::<Value>(&payload)
            .ok()
            .and_then(|v| v.get("chat_id").and_then(|c| c.as_i64()))
            == Some(chat_id);
        if same_chat {
            let conn = db.lock().unwrap();
            if conn
                .execute(
                    "UPDATE queue SET status='cancelled' WHERE id=?1 AND status IN ('pending','processing')",
                    rusqlite::params![id],
                )
                .unwrap_or(0)
                == 1
            {
                cancelled += 1;
            }
        }
    }
    (approvals_denied, cancelled)
}

fn enqueue_task(gw: &Gateway, chat_id: i64, user_id: i64, goal: &str) {
    crate::store::meta_set(&gw.db, &format!("tg_last_goal_{}", chat_id), goal);
    if spawn_task(gw, chat_id, user_id, goal.to_string()) {
        return;
    }
    {
        // Slot chat sedang dipakai: antrekan (claim spawn atomik, jadi
        // dua pesan bersamaan tidak dua-duanya jalan).
        let conn = gw.db.lock().unwrap();
        let payload = json!({"chat_id": chat_id, "user_id": user_id, "goal": goal}).to_string();
        match conn.execute(
            "INSERT INTO queue(id,kind,payload,status,created_ms) VALUES(?1,'telegram_task',?2,'pending',?3)",
            rusqlite::params![util::new_id("q"), payload, util::now_ms()]) {
            Ok(_) => gw.reply(chat_id, "⏳ Tugas sebelumnya masih berjalan; pesan ini diantrekan. /stop untuk menghentikan yang berjalan."),
            Err(e) => {
                log_err("TELEGRAM_INBOX", "gagal mengantrekan tugas Telegram").cause(e.to_string()).emit();
                gw.reply(chat_id, "⚠️ Gagal mengantrekan tugas; coba lagi setelah tugas berjalan selesai.");
            }
        }
    }
}

fn dispatch_queued(gw: &Gateway) {
    // Pulihkan claim antrean basi (crash di antara claim dan spawn).
    {
        let conn = gw.db.lock().unwrap();
        let _ = conn.execute(
            "UPDATE queue SET status='pending', claimed_ms=NULL WHERE kind='telegram_task' \
             AND status='processing' AND (claimed_ms IS NULL OR claimed_ms<?1)",
            rusqlite::params![util::now_ms() - 60_000],
        );
    }
    let rows: Vec<(String, String)> = {
        let conn = gw.db.lock().unwrap();
        let mut stmt = match conn.prepare(
            "SELECT id,payload FROM queue WHERE kind='telegram_task' AND status='pending' ORDER BY created_ms LIMIT 10") {
            Ok(s) => s, Err(_) => return,
        };
        let mapped = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)));
        match mapped {
            Ok(it) => it.filter_map(|r| r.ok()).collect(),
            Err(_) => return,
        }
    };
    for (id, payload) in rows {
        // Claim baris antrean: dispatcher bersamaan tidak menduplikasi.
        {
            let conn = gw.db.lock().unwrap();
            if conn
                .execute(
                    "UPDATE queue SET status='processing', claimed_ms=?1 WHERE id=?2 AND status='pending'",
                    rusqlite::params![util::now_ms(), id],
                )
                .unwrap_or(0)
                != 1
            {
                continue;
            }
        }
        let revert = |gw: &Gateway, id: &str, status: &str| {
            let conn = gw.db.lock().unwrap();
            let _ = conn.execute(
                "UPDATE queue SET status=?1, claimed_ms=NULL WHERE id=?2 AND status='processing'",
                rusqlite::params![status, id],
            );
        };
        let v: Value = match serde_json::from_str(&payload) {
            Ok(v) => v,
            Err(_) => {
                revert(gw, &id, "failed");
                continue;
            }
        };
        let chat_id = v.get("chat_id").and_then(|c| c.as_i64()).unwrap_or(0);
        let user_id = v.get("user_id").and_then(|c| c.as_i64()).unwrap_or(0);
        let goal = v
            .get("goal")
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string();
        if chat_id == 0 || goal.is_empty() {
            revert(gw, &id, "failed");
            continue;
        }
        if spawn_task(gw, chat_id, user_id, goal) {
            revert(gw, &id, "done");
        } else {
            revert(gw, &id, "pending");
        }
    }
}

fn spawn_task(gw: &Gateway, chat_id: i64, user_id: i64, goal: String) -> bool {
    let stop_flag = Arc::new(AtomicBool::new(false));
    {
        // Claim slot chat atomik: satu tugas berjalan per chat.
        let mut running = gw.running.lock().unwrap();
        if running.contains_key(&chat_id) {
            return false;
        }
        running.insert(chat_id, stop_flag.clone());
    }
    let session_id = gw.session_for(chat_id);
    let cfg = cfg_for_chat(gw, chat_id);
    let gw_done = gw.clone();
    let db = gw.db.clone();
    let paths = Paths {
        home: gw.paths.home.clone(),
    };
    let token = gw.token.clone();
    let running = gw.running.clone();
    let over_set = gw.over.clone();
    let edit_min_ms = cfg.telegram.stream_edit_min_ms;

    std::thread::spawn(move || {
        log::new_trace();
        // Pesan status dikirim di thread tugas, bukan memblokir dispatcher.
        let status_id = send_text(&token, chat_id, "⏳ Memproses…", None).unwrap_or(0);
        let secrets = Secrets::load(&paths);
        // Streaming state shared by the delta/tool callbacks.
        let stream = Arc::new(Mutex::new(StreamState {
            text: String::new(),
            tool_line: String::new(),
            last_edit: Instant::now() - Duration::from_millis(edit_min_ms + 1),
            last_sent: String::new(),
        }));
        let callbacks = {
            let stream_delta = stream.clone();
            let token_delta = token.clone();
            let stream_tool = stream.clone();
            let token_tool = token.clone();
            let db_approve = db.clone();
            let cfg_approve = cfg.clone();
            let paths_approve = Paths {
                home: paths.home.clone(),
            };
            let stop_approve = stop_flag.clone();
            let over_approve = over_set.clone();
            let stop_delta = stop_flag.clone();
            let stop_tool = stop_flag.clone();
            crate::agent::AgentCallbacks {
                on_delta: Box::new(move |delta: &str| {
                    let _ = &stop_delta;
                    let mut st = stream_delta.lock().unwrap();
                    st.text.push_str(delta);
                    maybe_edit(
                        &mut st,
                        &token_delta,
                        chat_id,
                        status_id,
                        edit_min_ms,
                        false,
                    );
                }),
                on_tool: Box::new(move |label: &str, status: &str| {
                    let _ = &stop_tool;
                    // Label dari agent sudah tanpa argumen mentah; tetap
                    // diredaksi + satu baris sebagai pertahanan grup.
                    let icon = match status {
                        "ok" => "✅",
                        "error" => "⚠️",
                        _ => "🔧",
                    };
                    let safe =
                        util::truncate(log::redact(label).lines().next().unwrap_or("tool"), 120);
                    let mut st = stream_tool.lock().unwrap();
                    st.tool_line = format!("{} {}", icon, safe);
                    maybe_edit(&mut st, &token_tool, chat_id, status_id, edit_min_ms, false);
                }),
                approve: Box::new(move |summary: &str, risk: &str, action_hash: &str| {
                    if stop_approve.load(Ordering::SeqCst) {
                        return false;
                    }
                    if over_approve.active(user_id) {
                        return true; // /over aktif untuk user ini: tanpa minta izin
                    }
                    // Jalur publik yang sama untuk semua pemanggil approval
                    // (token terlarut segar dari secrets, bukan salinan lama).
                    let secrets = Secrets::load(&paths_approve);
                    request_approval(
                        &cfg_approve,
                        &secrets,
                        &db_approve,
                        ApprovalRequest {
                            chat_id,
                            user_id,
                            task_id: "",
                            tool: summary
                                .lines()
                                .find_map(|l| l.strip_prefix("Tool: "))
                                .unwrap_or("tool"),
                            summary,
                            risk,
                            action_hash,
                            ttl_seconds: 0,
                        },
                    )
                }),
            }
        };
        let mut callbacks = callbacks;
        let outcome = crate::agent::run_task(crate::agent::RunTask {
            cfg: &cfg,
            secrets: &secrets,
            db: &db,
            paths: &paths,
            session_id: &session_id,
            goal: &goal,
            channel: "telegram",
            telegram_chat_id: chat_id,
            cb: &mut callbacks,
            external_interrupt: Some(stop_flag.clone()),
        });
        let result: Result<String, String> = if outcome.status == "completed" {
            Ok(outcome.text.clone())
        } else {
            Err(outcome.text.clone())
        };
        running.lock().unwrap().remove(&chat_id);
        dispatch_queued(&gw_done);
        match result {
            Ok(answer) => {
                let answer = if answer.trim().is_empty() {
                    "(tidak ada jawaban)".to_string()
                } else {
                    answer
                };
                // Final answer replaces the status message when it fits in one
                // chunk; longer answers are sent as fresh chunked messages.
                if status_id != 0 && answer.chars().count() <= MAX_MESSAGE_CHARS {
                    if let Err(e) = edit_text(&token, chat_id, status_id, &answer, None) {
                        log_err(
                            "TELEGRAM_EDIT",
                            "gagal menulis jawaban akhir ke pesan status",
                        )
                        .cause(e.message)
                        .emit();
                        let _ = send_text(&token, chat_id, &answer, None);
                    }
                } else {
                    if status_id != 0 {
                        let _ = edit_text(
                            &token,
                            chat_id,
                            status_id,
                            "✅ Selesai, jawaban di bawah.",
                            None,
                        );
                    }
                    if let Err(e) = send_message(&cfg, &secrets, chat_id, &answer) {
                        log_err("TELEGRAM_SEND", "gagal mengirim jawaban akhir")
                            .cause(e)
                            .emit();
                    }
                }
            }
            Err(err) => {
                // Tepat satu pesan error bersih ke user (outcome agent sudah
                // tanpa kode/trace); detail lengkap hanya ke file log.
                log_err("TELEGRAM_SEND", "tugas chat gagal")
                    .cause(log::redact(&err))
                    .session(&session_id)
                    .hint("coba /retry, atau cek /doctor dan /logs")
                    .emit();
                let summary =
                    if err.trim_start().starts_with('⚠') || err.trim_start().starts_with('⛔') {
                        log::redact(err.trim())
                    } else {
                        format!("⚠️ {}", clean_user_error(&err))
                    };
                if status_id != 0 {
                    if edit_text(&token, chat_id, status_id, &summary, None).is_err() {
                        let _ = send_text(&token, chat_id, &summary, None);
                    }
                } else {
                    let _ = send_text(&token, chat_id, &summary, None);
                }
            }
        }
    });
    true
}

struct StreamState {
    text: String,
    tool_line: String,
    last_edit: Instant,
    last_sent: String,
}

/// Coalesced streaming edit: at most one edit per stream_edit_min_ms, and only
/// when the visible text actually changed.
fn maybe_edit(
    st: &mut StreamState,
    token: &str,
    chat_id: i64,
    message_id: i64,
    min_ms: u64,
    force: bool,
) {
    if message_id == 0 {
        return;
    }
    if !force && st.last_edit.elapsed() < Duration::from_millis(min_ms) {
        return;
    }
    let mut visible = String::new();
    if !st.tool_line.is_empty() {
        visible.push_str(&st.tool_line);
        visible.push('\n');
    }
    // Show the tail of the streamed text so the newest output is visible.
    let tail: String = {
        let chars: Vec<char> = st.text.chars().collect();
        let start = chars.len().saturating_sub(3500);
        chars[start..].iter().collect()
    };
    visible.push_str(&tail);
    if visible.trim().is_empty() {
        visible = "⏳ Memproses…".into();
    }
    if visible == st.last_sent {
        return;
    }
    st.last_edit = Instant::now();
    st.last_sent = visible.clone();
    if let Err(e) = edit_text(token, chat_id, message_id, &visible, None) {
        // Already logged inside call_retry with TELEGRAM_EDIT/429.
        let _ = e;
    }
}

// ---------------------------------------------------------------------------
// commands
// ---------------------------------------------------------------------------

const HELP: &str = "Perintah:\n\
/new — sesi baru\n\
/session [awalan-id] — daftar sesi / pindah sesi\n\
/over — tanpa minta izin selama aktif untuk user kamu; /over off mematikan\n\
/learn — pelajari tugas terakhir (promosi hanya bila eval lulus)\n\
/browser resume — lanjutkan browser sesudah handoff manusia\n\
/model [nama|list] — lihat/pilih model; list = model tersedia di provider\n\
/tts <teks> — suarakan teks (provider peran tts)\n\
/open <url> — buka URL http/https di browser perangkat (human handoff)\n\
/status — status aktivasi, mode gateway, tugas berjalan\n\
/stop — hentikan tugas yang berjalan di chat ini\n\
/retry — ulangi pesan terakhir\n\
/logs [komponen] — log error terakhir\n\
/doctor — diagnosis Telegram & aktivasi\n\
/settings — mode gateway (Andal/Hemat/Campuran) & bagian yang dilewati\n\
/skills — daftar skill\n\
/memory [kata] — cari memori\n\
/cron — daftar cron job\n\
/permissions [revoke N|all] — daftar & cabut izin selamanya\n\
/help — bantuan ini\n\
Kirim teks, foto, file, atau voice note untuk memberi tugas.";

fn cmd_session(gw: &Gateway, chat_id: i64, arg: &str) {
    if arg.is_empty() {
        let active = gw.session_for(chat_id);
        let sessions = crate::store::list_sessions_among(&gw.db, &gw.chat_sessions(chat_id));
        let mut out = String::from("Sesi:\n");
        for s in &sessions {
            let id = s["id"].as_str().unwrap_or("");
            out.push_str(&format!(
                "{} {} — {}\n",
                if id == active { "●" } else { "○" },
                &id[..id.len().min(24)],
                s["title"].as_str().unwrap_or("")
            ));
        }
        out.push_str("Pindah: /session <awalan-id-unik> · Baru: /new");
        gw.reply(chat_id, &out);
        return;
    }
    match crate::store::resolve_session_prefix_among(&gw.db, arg, &gw.chat_sessions(chat_id)) {
        Ok(id) => {
            gw.remember_chat_session(chat_id, &id);
            gw.reply(
                chat_id,
                &format!("Pindah ke sesi {}.", &id[..id.len().min(24)]),
            );
        }
        Err(e) => gw.reply(chat_id, &format!("Tidak bisa pindah sesi: {}", e)),
    }
}
fn cmd_learn(gw: &Gateway, chat_id: i64) {
    let session = gw.session_for(chat_id);
    let Some(task_id) = crate::store::last_task_id(&gw.db, &session) else {
        gw.reply(
            chat_id,
            "Belum ada tugas terakhir di sesi ini untuk dipelajari.",
        );
        return;
    };
    let queued = crate::learning::queue_reflection_forced(
        &gw.cfg,
        &gw.db,
        &task_id,
        "telegram /learn atau frasa pelajari",
    );
    match queued["queued"].as_bool().unwrap_or(false) {
        true => {
            gw.reply(chat_id, "📚 Refleksi tugas terakhir diantrekan sekarang. Promosi hanya bila eval lulus; hasilnya diberitahukan.");
            let cfg = gw.cfg.clone();
            let db = gw.db.clone();
            let paths = Paths {
                home: gw.paths.home.clone(),
            };
            let gw_done = gw.clone();
            std::thread::spawn(move || {
                let secrets = Secrets::load(&paths);
                let result =
                    crate::learning::process_queued_reflections(&cfg, &secrets, &db, &paths, 3);
                // Hasil diberitahukan di chat ini, bukan hanya notify.
                // Notice durable yang dicatat prosesor diambil di sini
                // agar tidak dobel di chat CLI.
                let notices = crate::learning::drain_chat_notices(&db);
                if notices.is_empty() {
                    if let Some(notice) = crate::learning::chat_notice_for_result(&result) {
                        gw_done.reply(chat_id, &notice);
                    }
                } else {
                    for notice in notices {
                        gw_done.reply(chat_id, &notice);
                    }
                }
            });
        }
        false => gw.reply(
            chat_id,
            &format!(
                "Tidak bisa antre belajar: {}",
                queued["reason"].as_str().unwrap_or("tidak diketahui")
            ),
        ),
    }
}
fn handle_command(gw: &Gateway, chat_id: i64, user_id: i64, text: &str) {
    let mut parts = text.splitn(2, char::is_whitespace);
    let raw_cmd = parts.next().unwrap_or("");
    let arg = parts.next().unwrap_or("").trim();
    // "/cmd@BotName" in groups
    let cmd = raw_cmd.split('@').next().unwrap_or(raw_cmd).to_lowercase();
    match cmd.as_str() {
        "/start" | "/help" => gw.reply(
            chat_id,
            &format!("Halo, aku {}.\n\n{}", gw.cfg.agent.display_name, HELP),
        ),
        "/new" => {
            let id = gw.new_session(chat_id);
            gw.reply(
                chat_id,
                &format!(
                    "🆕 Sesi baru dimulai ({}). Konteks sebelumnya tidak dibawa.",
                    &id[..id.len().min(20)]
                ),
            );
        }
        "/over" => {
            if arg.eq_ignore_ascii_case("off") {
                gw.over.set(user_id, false);
                gw.reply(
                    chat_id,
                    "/over mati untuk user kamu: izin diminta lagi seperti biasa.",
                );
            } else {
                gw.over.set(user_id, true);
                gw.reply(chat_id, "⚡ /over AKTIF untuk user kamu: tanpa minta izin selama aktif (memori saja, tidak permanen, tidak berlaku untuk user lain). Matikan: /over off");
            }
        }
        "/session" => cmd_session(gw, chat_id, arg),
        "/learn" => cmd_learn(gw, chat_id),
        "/browser" => {
            if arg.eq_ignore_ascii_case("resume") {
                let session = gw.session_for(chat_id);
                let r = crate::browser::human_resume(&crate::browser::owner_id(
                    "telegram", chat_id, &session,
                ));
                gw.reply(chat_id, &r.output);
            } else {
                gw.reply(chat_id, "Pakai: /browser resume");
            }
        }
        "/model" => cmd_model(gw, chat_id, arg),
        "/tts" => cmd_tts(gw, chat_id, arg),
        "/open" | "/buka" => cmd_open(gw, chat_id, arg),
        "/status" => cmd_status(gw, chat_id, user_id),
        "/stop" => {
            let flag = gw.running.lock().unwrap().get(&chat_id).cloned();
            let running = flag.is_some();
            let (denied, cancelled) = apply_stop(&gw.db, chat_id, flag.as_ref());
            gw.reply(chat_id, &stop_reply(running, denied, cancelled));
        }
        "/retry" => match crate::store::meta_get(&gw.db, &format!("tg_last_goal_{}", chat_id)) {
            Some(goal) if !goal.is_empty() => enqueue_task(gw, chat_id, user_id, &goal),
            _ => gw.reply(chat_id, "Belum ada pesan terakhir untuk diulang."),
        },
        "/logs" => cmd_logs(gw, chat_id, arg),
        "/doctor" => {
            let secrets = Secrets::load(&gw.paths);
            let report = doctor(&gw.cfg, &secrets);
            let mut out = format!(
                "🩺 Doctor Telegram: {}\nAktivasi: {}\nMode gateway: {} ({})\n",
                if report["ok"].as_bool().unwrap_or(false) {
                    "OK"
                } else {
                    "ADA MASALAH"
                },
                report["activation"].as_str().unwrap_or("?"),
                gateway_mode_label(gw.cfg.power.gateway_mode.as_str()),
                gw.cfg.power.gateway_mode
            );
            if let Some(checks) = report["checks"].as_array() {
                for c in checks {
                    out.push_str(&format!(
                        "{} {} — {}\n",
                        if c["ok"].as_bool().unwrap_or(false) {
                            "✅"
                        } else {
                            "❌"
                        },
                        c["name"].as_str().unwrap_or("?"),
                        c["detail"].as_str().unwrap_or("")
                    ));
                    if let Some(hint) = c["hint"].as_str() {
                        if !c["ok"].as_bool().unwrap_or(false) {
                            out.push_str(&format!("   💡 {}\n", hint));
                        }
                    }
                }
            }
            gw.reply(chat_id, &out);
        }
        "/settings" => send_settings(gw, chat_id, None),
        "/skills" => cmd_skills(gw, chat_id),
        "/memory" => cmd_memory(gw, chat_id, arg),
        "/cron" => cmd_cron(gw, chat_id),
        "/permissions" => cmd_permissions(gw, chat_id, arg),
        other => gw.reply(
            chat_id,
            &format!("Perintah {} tidak dikenal.\n\n{}", other, HELP),
        ),
    }
}

fn cmd_permissions(gw: &Gateway, chat_id: i64, arg: &str) {
    let list = crate::store::list_always_approvals(&gw.db);
    let selector = arg
        .strip_prefix("revoke ")
        .or_else(|| arg.strip_prefix("cabut "))
        .or_else(|| arg.strip_prefix("hapus "))
        .map(|v| v.trim());
    if let Some(sel) = selector {
        match crate::store::resolve_always_selector(&list, sel) {
            Ok(hashes) => {
                let revoked = hashes
                    .iter()
                    .filter(|h| crate::store::revoke_always_approval(&gw.db, h))
                    .count();
                gw.reply(chat_id, &format!("✅ {} izin selamanya dicabut.", revoked));
            }
            Err(e) => gw.reply(chat_id, &format!("Tidak bisa mencabut: {}", e)),
        }
        return;
    }
    if !arg.is_empty() && arg != "list" && arg != "daftar" {
        gw.reply(
            chat_id,
            "Pakai: /permissions · /permissions revoke <nomor|prefix-hash|all>",
        );
        return;
    }
    if list.is_empty() {
        gw.reply(chat_id, "Tidak ada izin selamanya.");
        return;
    }
    let mut out = String::from("Izin selamanya (aksi persis):\n");
    for (i, v) in list.iter().enumerate() {
        let label = v["label"].as_str().unwrap_or("");
        let hash = v["hash"].as_str().unwrap_or("");
        out.push_str(&format!(
            "{}. {} (hash {})\n",
            i + 1,
            if label.is_empty() {
                "(tanpa label)"
            } else {
                label
            },
            &hash[..hash.len().min(12)]
        ));
    }
    out.push_str("Cabut: /permissions revoke <nomor|all>");
    gw.reply(chat_id, &out);
}

fn cmd_model(gw: &Gateway, chat_id: i64, arg: &str) {
    let cfg = cfg_for_chat(gw, chat_id);
    if arg == "list" {
        // Daftar model nyata dari provider brain efektif chat ini,
        // timeout pendek agar worker tidak menggantung.
        let secrets = Secrets::load(&gw.paths);
        match crate::provider::ProviderClient::for_role(&cfg, &secrets, "brain") {
            None => gw.reply(
                chat_id,
                "Belum ada provider brain. Jalankan `neko setup` bagian provider.",
            ),
            Some(mut client) => {
                client.cfg = crate::ui::model_fetch_cfg(&client.cfg);
                match client.list_models() {
                    Ok(models) if !models.is_empty() => {
                        let shown: Vec<String> =
                            models.iter().take(50).map(|m| format!("• {}", m)).collect();
                        gw.reply(
                            chat_id,
                            &format!(
                                "Model tersedia di {} ({} total{}):\n{}\nPilih dengan /model <id model>.",
                                client.cfg.name,
                                models.len(),
                                if models.len() > 50 {
                                    ", 50 pertama"
                                } else {
                                    ""
                                },
                                shown.join("\n")
                            ),
                        );
                    }
                    Ok(_) => gw.reply(
                        chat_id,
                        "Provider tidak mengembalikan daftar model. Pakai /model <id model> manual.",
                    ),
                    Err(e) => {
                        log_err("TELEGRAM_SEND", "list_models provider gagal")
                            .cause(e.to_string())
                            .emit();
                        gw.reply(
                            chat_id,
                            &format!(
                                "⚠️ Gagal mengambil daftar model: {}\nPakai /model <id model> manual.",
                                clean_user_error(&e.message)
                            ),
                        );
                    }
                }
            }
        }
        return;
    }
    if cfg.providers.is_empty() {
        gw.reply(chat_id, "Belum ada provider. Jalankan `neko setup` bagian provider (custom provider: base URL, API key, model).");
        return;
    }
    if !arg.is_empty() {
        // Nama provider, model terkonfigurasi, atau id model manual untuk
        // provider brain efektif. Pilihan disimpan dan benar-benar
        // dipakai tugas berikutnya (cfg_for_chat).
        let by_name = cfg.providers.iter().find(|p| p.name == arg);
        let by_model = cfg.providers.iter().find(|p| p.model == arg);
        let brain = cfg.provider_for_role("brain");
        let choice = if let Some(p) = by_name {
            Some((p.name.clone(), p.model.clone()))
        } else if let Some(p) = by_model {
            Some((p.name.clone(), arg.to_string()))
        } else if !arg.chars().any(|c| c.is_whitespace()) {
            brain.map(|p| (p.name.clone(), arg.to_string()))
        } else {
            None
        };
        match choice {
            Some((provider, model)) => {
                crate::store::meta_set(
                    &gw.db,
                    &format!("tg_model_{}", chat_id),
                    &format!("{}\n{}", provider, model),
                );
                gw.reply(
                    chat_id,
                    &format!("✅ Model chat ini: {} ({})", model, provider),
                );
            }
            None => gw.reply(
                chat_id,
                &format!(
                    "Provider/model \"{}\" tidak ditemukan. /model untuk daftar.",
                    arg
                ),
            ),
        }
        return;
    }
    let effective = cfg.provider_for_role("brain");
    let mut out = String::from("Provider terkonfigurasi:\n");
    for p in &cfg.providers {
        let mark = if effective.map(|e| e.name.as_str()) == Some(p.name.as_str()) {
            "👉 "
        } else {
            "• "
        };
        out.push_str(&format!(
            "{}{} — {} [{}] role: {}\n",
            mark,
            p.name,
            p.model,
            p.protocol,
            p.roles.join(",")
        ));
    }
    out.push_str("Pilih dengan /model <nama provider|id model> · daftar: /model list");
    gw.reply(chat_id, &out);
}

fn cmd_tts(gw: &Gateway, chat_id: i64, arg: &str) {
    if arg.trim().is_empty() {
        gw.reply(chat_id, "Pakai: /tts <teks yang akan disuarakan>");
        return;
    }
    let secrets = Secrets::load(&gw.paths);
    match synthesize(&gw.cfg, &secrets, arg.trim()) {
        None => gw.reply(
            chat_id,
            "Belum ada provider peran \"tts\" (atau voice nonaktif). Atur di `neko setup` bagian provider; teks tidak disuarakan.",
        ),
        Some(Err(e)) => {
            log_err("TELEGRAM_SEND", "TTS gagal").cause(e.clone()).emit();
            gw.reply(chat_id, &format!("⚠️ TTS gagal: {}", clean_user_error(&e)));
        }
        Some(Ok(bytes)) => {
            let (_, ext, _) = sniff_mime(&bytes);
            let dir = gw.paths.artifacts();
            if let Err(e) = util::ensure_dir(&dir) {
                log_err("TELEGRAM_UPLOAD", "gagal membuat folder artifacts TTS")
                    .cause(e.to_string())
                    .emit();
                gw.reply(chat_id, "TTS berhasil dibuat tetapi gagal disimpan.");
                return;
            }
            let path = dir.join(format!("{}.{}", util::new_id("tts"), ext));
            match std::fs::write(&path, &bytes) {
                Ok(_) => {
                    if let Err(e) =
                        send_file(&gw.cfg, &secrets, chat_id, &path, &util::truncate(arg.trim(), 200))
                    {
                        log_err("TELEGRAM_UPLOAD", "gagal mengirim audio TTS")
                            .cause(e.clone())
                            .emit();
                        gw.reply(chat_id, &format!("Audio tersimpan di {} tetapi gagal dikirim: {}", path.display(), e));
                    }
                }
                Err(e) => {
                    log_err("TELEGRAM_UPLOAD", "gagal menulis audio TTS")
                        .cause(e.to_string())
                        .emit();
                    gw.reply(chat_id, "TTS berhasil dibuat tetapi gagal disimpan.");
                }
            }
        }
    }
}

/// Human handoff: buka URL di browser perangkat (login/CAPTCHA/2FA manual).
/// Hanya http/https; android::open_url menolak skema lain dan melognya.
fn cmd_open(gw: &Gateway, chat_id: i64, arg: &str) {
    let url = arg.trim();
    if url.is_empty() {
        gw.reply(
            chat_id,
            "Pakai: /open <https://…> untuk membuka di browser perangkat.",
        );
        return;
    }
    if crate::android::open_url(url) {
        gw.reply(
            chat_id,
            &format!("🌐 Dibuka di perangkat: {}", util::truncate(url, 200)),
        );
    } else {
        gw.reply(
            chat_id,
            "Tidak bisa membuka URL di perangkat (hanya http/https; butuh Termux:API). Cek /doctor.",
        );
    }
}

fn cmd_status(gw: &Gateway, chat_id: i64, user_id: i64) {
    let (pending_inbox, pending_approvals, running_tasks) = {
        let conn = gw.db.lock().unwrap();
        let q = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
        (q("SELECT COUNT(*) FROM telegram_inbox WHERE status='pending'"),
         q("SELECT COUNT(*) FROM approvals WHERE status='pending'"),
         q("SELECT COUNT(*) FROM tasks WHERE status IN ('running','executing_tools','calling_model','queued')"))
    };
    let brain = gw
        .cfg
        .provider_for_role("brain")
        .map(|p| format!("{} ({})", p.model, p.name))
        .unwrap_or_else(|| "belum diatur".into());
    gw.reply(chat_id, &format!(
        "📊 Status {}\nAktivasi: {}\nMode gateway: {} ({})\nProvider utama: {}\nTugas chat ini: {}\nTugas aktif total: {}\nInbox menunggu: {}\nApproval menunggu: {}\n/over: {}\nBagian dilewati: {}",
        gw.cfg.agent.display_name, gw.cfg.activation_state(),
        gateway_mode_label(&gw.cfg.power.gateway_mode), gw.cfg.power.gateway_mode,
        brain,
        if gw.is_running(chat_id) { "berjalan" } else { "tidak ada" },
        running_tasks, pending_inbox, pending_approvals,
        if gw.over.active(user_id) { "AKTIF" } else { "mati" },
        if gw.cfg.skipped_sections().is_empty() { "-".into() } else { gw.cfg.skipped_sections().join(", ") }));
}

fn cmd_logs(gw: &Gateway, chat_id: i64, component: &str) {
    let filter = log::LogFilter {
        errors_only: true,
        component: if component.is_empty() {
            None
        } else {
            Some(component.to_string())
        },
        limit: 15,
        ..Default::default()
    };
    let records = log::read_logs(&gw.paths.logs(), &filter);
    if records.is_empty() {
        gw.reply(chat_id, "Tidak ada log error yang cocok. 🎉");
        return;
    }
    let mut out = String::from("🧾 Log error terakhir:\n");
    for r in records.iter().rev().take(15) {
        out.push_str(&format!(
            "• {} {} — {}\n",
            r.time,
            r.component,
            util::truncate(&log::redact(&r.message), 160)
        ));
    }
    gw.reply(chat_id, &out);
}

fn cmd_skills(gw: &Gateway, chat_id: i64) {
    let mut lines: Vec<String> = Vec::new();
    {
        let conn = gw.db.lock().unwrap();
        let prepared = conn.prepare(
            "SELECT name,status,uses,successes,failures FROM skills ORDER BY name LIMIT 50",
        );
        if let Ok(mut stmt) = prepared {
            let mapped = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            });
            if let Ok(rows) = mapped {
                for row in rows.flatten() {
                    lines.push(format!(
                        "• {} [{}] dipakai {}x (sukses {}, gagal {})",
                        row.0, row.1, row.2, row.3, row.4
                    ));
                }
            }
        }
    }
    if lines.is_empty() {
        // Fall back to the skills directory on disk.
        if let Ok(rd) = std::fs::read_dir(gw.paths.skills()) {
            for e in rd.flatten() {
                lines.push(format!("• {}", e.file_name().to_string_lossy()));
            }
        }
    }
    if lines.is_empty() {
        gw.reply(chat_id, "Belum ada skill terdaftar.");
    } else {
        gw.reply(chat_id, &format!("🧩 Skill:\n{}", lines.join("\n")));
    }
}

fn cmd_memory(gw: &Gateway, chat_id: i64, query: &str) {
    let mut lines: Vec<String> = Vec::new();
    if query.is_empty() {
        let conn = gw.db.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT layer,content FROM memory WHERE status='active' ORDER BY updated_ms DESC LIMIT 10",
            )
            .ok();
        if let Some(stmt) = stmt.as_mut() {
            if let Ok(rows) =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            {
                for row in rows.flatten() {
                    lines.push(format!("• [{}] {}", row.0, util::truncate(&row.1, 200)));
                }
            }
        }
        drop(stmt);
        drop(conn);
    } else {
        // Jalur pencarian yang sama dengan agent: semantik (embedding) bila
        // provider peran embedding diatur, digabung/fallback FTS di memory.rs.
        let secrets = Secrets::load(&gw.paths);
        for hit in crate::memory::semantic_search(&gw.cfg, &secrets, &gw.db, query, 10) {
            let layer = hit.get("layer").and_then(|v| v.as_str()).unwrap_or("?");
            let content = hit.get("content").and_then(|v| v.as_str()).unwrap_or("");
            let mark = if hit.get("match").and_then(|v| v.as_str()) == Some("semantic") {
                " (semantik)"
            } else {
                ""
            };
            lines.push(format!(
                "• [{}]{} {}",
                layer,
                mark,
                util::truncate(content, 200)
            ));
        }
    }
    if lines.is_empty() {
        gw.reply(
            chat_id,
            if query.is_empty() {
                "Memori masih kosong."
            } else {
                "Tidak ada memori yang cocok."
            },
        );
    } else {
        gw.reply(chat_id, &format!("🧠 Memori:\n{}", lines.join("\n")));
    }
}

fn cmd_cron(gw: &Gateway, chat_id: i64) {
    let conn = gw.db.lock().unwrap();
    let mut lines: Vec<String> = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT name,schedule,kind,enabled,status,next_run_ms FROM cron_jobs ORDER BY name LIMIT 50") {
        if let Ok(rows) = stmt.query_map([], |r| Ok((
            r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?, r.get::<_, String>(4)?, r.get::<_, Option<i64>>(5)?))) {
            for row in rows.flatten() {
                lines.push(format!("• {} — {} ({}) {} [{}]{}",
                    row.0, row.1, row.2,
                    if row.3 != 0 { "aktif" } else { "nonaktif" }, row.4,
                    row.5.map(|t| format!(" berikutnya {}", util::fmt_time(t))).unwrap_or_default()));
            }
        }
    }
    if lines.is_empty() {
        gw.reply(chat_id, "Belum ada cron job.");
    } else {
        gw.reply(chat_id, &format!("⏰ Cron:\n{}", lines.join("\n")));
    }
}

// ---------------------------------------------------------------------------
// settings (gateway mode buttons + skipped sections)
// ---------------------------------------------------------------------------

fn settings_text(cfg: &Config) -> String {
    let skipped = cfg.skipped_sections();
    let setup_skipped = &cfg.setup.skipped;
    format!(
        "⚙️ Pengaturan\nMode gateway: {} ({})\n• Andal (reliable): polling & heartbeat selalu siap, boros baterai.\n• Hemat (battery_saver): kerja berat ditunda saat baterai rendah.\n• Campuran (mixed): adaptif mengikuti baterai & jam tenang. (default)\nAktivasi: {}\nBagian belum diatur/dilewati: {}\nDilewati saat setup: {}",
        gateway_mode_label(&cfg.power.gateway_mode), cfg.power.gateway_mode,
        cfg.activation_state(),
        if skipped.is_empty() { "-".into() } else { skipped.join(", ") },
        if setup_skipped.is_empty() { "-".into() } else { setup_skipped.join(", ") })
}

fn settings_keyboard(current: &str) -> Value {
    let mark = |mode: &str, label: &str| {
        if current == mode {
            format!("👉 {}", label)
        } else {
            label.to_string()
        }
    };
    json!({"inline_keyboard": [[
        {"text": mark("reliable", "Andal"), "callback_data": "set:mode:reliable"},
        {"text": mark("battery_saver", "Hemat"), "callback_data": "set:mode:battery_saver"},
        {"text": mark("mixed", "Campuran"), "callback_data": "set:mode:mixed"},
    ]]})
}

fn send_settings(gw: &Gateway, chat_id: i64, edit_message_id: Option<i64>) {
    // Re-read config so the screen reflects changes made elsewhere.
    let cfg = crate::config::load_config(&gw.paths);
    let text = settings_text(&cfg);
    let keyboard = settings_keyboard(&cfg.power.gateway_mode);
    let result = match edit_message_id {
        Some(mid) => edit_text(&gw.token, chat_id, mid, &text, Some(&keyboard)).map(|_| mid),
        None => send_text(&gw.token, chat_id, &text, Some(&keyboard)),
    };
    if let Err(e) = result {
        log_err("TELEGRAM_SEND", "gagal menampilkan settings")
            .cause(e.message)
            .emit();
    }
}

// ---------------------------------------------------------------------------
// callback queries (approvals + settings) — always answered, always authed
// ---------------------------------------------------------------------------

fn handle_callback(gw: &Gateway, cb: &Value) {
    let callback_id = cb.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let user_id = cb.pointer("/from/id").and_then(|v| v.as_i64()).unwrap_or(0);
    let chat_id = cb
        .pointer("/message/chat/id")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let message_id = cb
        .pointer("/message/message_id")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let data = cb.get("data").and_then(|v| v.as_str()).unwrap_or("");

    if !gw.cfg.telegram.allowlist.contains(&user_id) {
        LogRecord::new(
            "warn",
            "telegram",
            "TELEGRAM_AUTH",
            format!("callback dari user {} di luar allowlist ditolak", user_id),
        )
        .field("chat_id", chat_id.to_string())
        .emit();
        answer_callback(&gw.token, callback_id, "⛔ Tidak diizinkan.");
        return;
    }

    if let Some((nonce, choice)) = parse_approval_callback_ex(data) {
        handle_approval_callback(
            gw,
            callback_id,
            user_id,
            chat_id,
            message_id,
            &nonce,
            choice,
        );
        return;
    }
    if let Some(mode) = data.strip_prefix("set:mode:") {
        if !matches!(mode, "reliable" | "battery_saver" | "mixed") {
            log_err(
                "TELEGRAM_CALLBACK",
                format!("mode gateway tidak dikenal dari callback: {}", mode),
            )
            .emit();
            answer_callback(&gw.token, callback_id, "Mode tidak dikenal.");
            return;
        }
        let mut cfg = crate::config::load_config(&gw.paths);
        cfg.power.gateway_mode = mode.to_string();
        match crate::config::save_config(&gw.paths, &cfg) {
            Ok(_) => {
                answer_callback(
                    &gw.token,
                    callback_id,
                    &format!("Mode gateway: {}", gateway_mode_label(mode)),
                );
                send_settings(
                    gw,
                    chat_id,
                    if message_id != 0 {
                        Some(message_id)
                    } else {
                        None
                    },
                );
            }
            Err(e) => {
                log_err("TELEGRAM_CALLBACK", "gagal menyimpan mode gateway")
                    .cause(e)
                    .emit();
                answer_callback(&gw.token, callback_id, "Gagal menyimpan pengaturan.");
            }
        }
        return;
    }
    log_err(
        "TELEGRAM_CALLBACK",
        format!("callback_data tidak dikenal: {}", util::truncate(data, 64)),
    )
    .emit();
    answer_callback(&gw.token, callback_id, "Aksi tidak dikenal.");
}

fn handle_approval_callback(
    gw: &Gateway,
    callback_id: &str,
    user_id: i64,
    chat_id: i64,
    message_id: i64,
    nonce: &str,
    choice: ApprovalChoice,
) {
    let record = {
        let conn = gw.db.lock().unwrap();
        conn.query_row(
            "SELECT status,expires_ms,user_id,chat_id,tool,summary,action_hash FROM approvals WHERE nonce=?1",
            rusqlite::params![nonce],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?))).ok()
    };
    let (status, expires_ms, rec_user, rec_chat, _tool, summary, action_hash) = match record {
        Some(r) => r,
        None => {
            log_err(
                "TELEGRAM_CALLBACK",
                "callback approval dengan nonce tidak dikenal",
            )
            .field("nonce", nonce.to_string())
            .emit();
            answer_callback(&gw.token, callback_id, "Permintaan tidak ditemukan.");
            return;
        }
    };
    // Authenticate: the deciding user/chat must be the ones the approval was
    // issued to (user_id 0 = any allowlisted user, checked by caller).
    if (rec_user != 0 && rec_user != user_id) || (rec_chat != 0 && rec_chat != chat_id) {
        LogRecord::new(
            "warn",
            "telegram",
            "TELEGRAM_AUTH",
            "callback approval dari user/chat yang tidak sesuai ditolak",
        )
        .field("nonce", nonce.to_string())
        .field("user_id", user_id.to_string())
        .field("chat_id", chat_id.to_string())
        .emit();
        answer_callback(&gw.token, callback_id, "⛔ Approval ini bukan untuk kamu.");
        return;
    }
    if status != "pending" {
        answer_callback(&gw.token, callback_id, "Sudah diputuskan sebelumnya.");
        return;
    }
    if approval_expired(expires_ms, util::now_ms()) {
        let won = resolve_approval(&gw.db, nonce, "expired");
        answer_callback(&gw.token, callback_id, "⏰ Sudah kedaluwarsa.");
        if won && message_id != 0 {
            let _ = edit_text(
                &gw.token,
                chat_id,
                message_id,
                &format!(
                    "⏰ Persetujuan kedaluwarsa; aksi tidak dijalankan.\n{}",
                    crate::ui::compact_approval(&summary, 400)
                ),
                None,
            );
        }
        return;
    }
    if action_hash.is_empty() {
        log_err("TELEGRAM_CALLBACK", "approval tanpa hash aksi ditolak")
            .field("nonce", nonce.to_string())
            .emit();
        resolve_approval(&gw.db, nonce, "denied");
        answer_callback(&gw.token, callback_id, "Hash aksi kosong; ditolak.");
        return;
    }
    let approved = choice != ApprovalChoice::Deny;
    let new_status = match choice {
        ApprovalChoice::Once => "approved",
        ApprovalChoice::AlwaysExact => "approved_always",
        ApprovalChoice::Deny => "denied",
    };
    if !resolve_approval(&gw.db, nonce, new_status) {
        // Lost the race: another callback already decided (single-use).
        answer_callback(&gw.token, callback_id, "Sudah diputuskan sebelumnya.");
        return;
    }
    answer_callback(
        &gw.token,
        callback_id,
        match choice {
            ApprovalChoice::Once => "✅ Diizinkan sekali",
            ApprovalChoice::AlwaysExact => "♾️ Diizinkan selamanya untuk perintah persis ini",
            ApprovalChoice::Deny => "❌ Ditolak",
        },
    );
    if message_id != 0 {
        let _ = edit_text(
            &gw.token,
            chat_id,
            message_id,
            &format!(
                "{} {}\n{}",
                if approved { "✅" } else { "❌" },
                match choice {
                    ApprovalChoice::Once => "Diizinkan sekali",
                    ApprovalChoice::AlwaysExact => {
                        "Diizinkan selamanya untuk perintah persis ini saja"
                    }
                    ApprovalChoice::Deny => "Ditolak",
                },
                crate::ui::compact_approval(&summary, 400)
            ),
            None,
        );
    }
}

// ---------------------------------------------------------------------------
// tests (no external network)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_short_message_unchanged() {
        assert_eq!(split_message("halo", 4096), vec!["halo".to_string()]);
        assert_eq!(split_message("", 4096), vec!["".to_string()]);
    }

    #[test]
    fn split_long_message_respects_limit() {
        let text = "a".repeat(10_000);
        let chunks = split_message(&text, 4096);
        assert_eq!(chunks.len(), 3);
        assert!(chunks.iter().all(|c| c.chars().count() <= 4096));
        assert_eq!(chunks.concat().len(), 10_000);
    }

    #[test]
    fn split_prefers_newline_boundary() {
        let text = format!("{}\n{}", "x".repeat(3000), "y".repeat(3000));
        let chunks = split_message(&text, 4096);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 3000);
        assert_eq!(chunks[1].len(), 3000);
    }

    #[test]
    fn split_multibyte_safe() {
        let text = "🦀".repeat(5000);
        let chunks = split_message(&text, 4096);
        assert!(chunks.iter().all(|c| c.chars().count() <= 4096));
        assert_eq!(chunks.concat().chars().count(), 5000);
    }

    #[test]
    fn approval_callback_parse_and_expiry() {
        assert_eq!(
            parse_approval_callback("apv:abc123:1"),
            Some(("abc123".into(), true))
        );
        assert_eq!(
            parse_approval_callback("apv:abc123:0"),
            Some(("abc123".into(), false))
        );
        assert_eq!(parse_approval_callback("apv::1"), None);
        assert_eq!(
            parse_approval_callback("apv:abc:2"),
            Some(("abc".into(), true))
        ); // 2 = selamanya persis
        assert_eq!(parse_approval_callback("set:mode:mixed"), None);
        assert_eq!(parse_approval_callback("apv:bad nonce!:1"), None);
        assert!(approval_expired(1000, 1000));
        assert!(approval_expired(1000, 2000));
        assert!(!approval_expired(2000, 1000));
    }

    #[test]
    fn sniff_known_types() {
        assert_eq!(sniff_mime(&[0xFF, 0xD8, 0xFF, 0xE0]).0, "image/jpeg");
        assert_eq!(sniff_mime(b"%PDF-1.7").0, "application/pdf");
        assert_eq!(sniff_mime(b"OggS....").0, "audio/ogg");
        assert!(sniff_mime(b"MZ....").2);
        assert!(sniff_mime(&[0x7F, b'E', b'L', b'F']).2);
        assert_eq!(sniff_mime(b"halo dunia\n").0, "text/plain");
    }

    #[test]
    fn approval_callback_always_exact() {
        assert_eq!(
            parse_approval_callback_ex("apv:abc123:2"),
            Some(("abc123".into(), ApprovalChoice::AlwaysExact))
        );
        assert_eq!(
            parse_approval_callback_ex("apv:abc123:1"),
            Some(("abc123".into(), ApprovalChoice::Once))
        );
        assert_eq!(
            parse_approval_callback("apv:abc123:2"),
            Some(("abc123".into(), true))
        );
        assert_eq!(parse_approval_callback_ex("apv:abc123:3"), None);
    }

    #[test]
    fn clean_error_no_code_no_secret() {
        let e = clean_user_error("[TELEGRAM_429] lambat token=supersecret123\ntrace=xyz");
        assert!(!e.contains("TELEGRAM_429"), "{}", e);
        assert!(!e.contains("supersecret123"), "{}", e);
        assert!(!e.contains("trace"), "{}", e);
    }

    #[test]
    fn sanitize_blocks_traversal() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("a b;c.txt"), "a_b_c.txt");
        assert_eq!(sanitize_filename(""), "file");
    }
    #[test]
    fn urgent_update_callback_dan_stop() {
        assert!(is_urgent_update(&json!({"callback_query": {"id": "1"}})));
        assert!(is_urgent_update(&json!({"message": {"text": "/stop"}})));
        assert!(is_urgent_update(
            &json!({"message": {"text": "/stop@NekoBot"}})
        ));
        assert!(!is_urgent_update(&json!({"message": {"text": "halo"}})));
        assert!(!is_urgent_update(
            &json!({"message": {"text": "/model list"}})
        ));
    }
    #[test]
    fn pilihan_model_diterapkan_ke_config_tugas() {
        let mut cfg = Config {
            providers: vec![
                crate::config::ProviderCfg {
                    name: "utama".into(),
                    base_url: "https://a.example/v1".into(),
                    model: "model-a".into(),
                    roles: vec!["brain".into()],
                    ..Default::default()
                },
                crate::config::ProviderCfg {
                    name: "cadangan".into(),
                    base_url: "https://b.example/v1".into(),
                    model: "model-b".into(),
                    roles: vec!["fallback".into()],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert!(apply_model_choice(&mut cfg, "cadangan\nmodel-manual"));
        let brain = cfg.provider_for_role("brain").unwrap();
        assert_eq!(brain.name, "cadangan");
        assert_eq!(brain.model, "model-manual", "/model tidak dipakai tugas");
        assert!(!apply_model_choice(&mut cfg, "tidak-ada"));
    }
    #[test]
    fn claim_inbox_dan_stop_nyata() {
        let dir = std::env::temp_dir().join(format!("neko-tg-test-{}", util::new_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
        persist_updates(&db, &[json!({"update_id": 1, "message": {"text": "halo"}})]).unwrap();
        assert_eq!(claim_inbox(&db, 10).len(), 1);
        assert!(claim_inbox(&db, 10).is_empty(), "inbox ter-claim dua kali");
        finish_inbox(&db, 1, "processed");
        // /stop: approval pending ditolak + antrean chat dibatalkan.
        {
            let conn = db.lock().unwrap();
            conn.execute(
                "INSERT INTO approvals(nonce,task_id,action_hash,tool,summary,user_id,chat_id,status,created_ms,expires_ms) \
                 VALUES('n1','t','h','bash','x',1,42,'pending',0,9999999999999)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO queue(id,kind,payload,status,created_ms) VALUES('q1','telegram_task',?1,'pending',0)",
                rusqlite::params![json!({"chat_id": 42, "goal": "x"}).to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO queue(id,kind,payload,status,created_ms) VALUES('q2','telegram_task',?1,'pending',0)",
                rusqlite::params![json!({"chat_id": 7, "goal": "y"}).to_string()],
            )
            .unwrap();
        }
        let flag = Arc::new(AtomicBool::new(false));
        let (denied, cancelled) = apply_stop(&db, 42, Some(&flag));
        assert_eq!((denied, cancelled), (1, 1));
        assert!(flag.load(Ordering::SeqCst));
        assert!(
            !crate::agent::INTERRUPT.load(Ordering::SeqCst),
            "/stop chat ini tidak boleh menyetel INTERRUPT global"
        );
        let conn = db.lock().unwrap();
        let q2: String = conn
            .query_row("SELECT status FROM queue WHERE id='q2'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(q2, "pending", "antrean chat lain ikut dibatalkan");
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }
}
