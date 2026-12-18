//! Provider client: custom provider saja, sinkron (ureq, tanpa tokio).
//!
//! Empat protokol kawat di belakang satu API kanonis:
//! - `openai-chat-completions`  POST {base}/chat/completions (SSE, tool_calls per index)
//! - `openai-responses`         POST {base}/responses (event streaming, reasoning opaque)
//! - `anthropic-messages`       POST {base}/messages (x-api-key, blok konten, thinking opaque)
//! - `gemini-generate-content`  POST {base}/models/{model}:generateContent / :streamGenerateContent
//!   (functionDeclarations, thoughtSignature opaque yang WAJIB dikembalikan apa adanya)
//!
//! Aturan keras modul ini:
//! - Secret (api key, secret header, `?key=`) tidak pernah masuk log/pesan error:
//!   semua pesan disaring (`scrub`) sebelum dilog/dikembalikan, dan log sendiri
//!   meredaksi lagi. URL yang dilog hanya label endpoint tanpa query/host kredensial.
//! - Setiap error dilog terstruktur sekali di titik lahirnya (komponen `provider`,
//!   kode stabil `PROVIDER_*`, hint perbaikan, http_status, retry attempt).
//! - Fallback hanya sebelum output pertama: begitu satu delta teks (atau fragmen
//!   tool call) keluar, error diteruskan apa adanya, tidak pindah profil diam-diam.
//! - State opaque provider (signature thinking, thoughtSignature, item reasoning
//!   terenkripsi, reasoning_content) disimpan verbatim di `opaque` dan dikembalikan
//!   verbatim pada giliran berikutnya; tidak pernah diedit/diringkas di sini.

use serde_json::{json, Map, Value};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::time::{Duration, Instant};

use crate::config::{Config, ProviderCfg, Secrets};
use crate::log::{self, LogRecord};
use crate::store::Db;
use crate::types::{ChatMessage, ProviderError, ProviderResponse, Role, ToolCall, ToolDef, Usage};
use crate::util;

/// Versi skema probe; naikkan bila langkah probe berubah agar cache lama gugur.
pub const PROBE_VERSION: u32 = 1;
const MAX_JSON_BYTES: usize = 32 * 1024 * 1024;
const MAX_STREAM_BYTES: usize = 32 * 1024 * 1024;
const MAX_AUDIO_BYTES: usize = 50 * 1024 * 1024;
const ANTHROPIC_VERSION: &str = "2023-06-01";

// ---------------------------------------------------------------------------
// API publik
// ---------------------------------------------------------------------------

/// Header rahasia terlarut: (nama header, nilai dari secrets.toml).
pub type SecretHeaders = Vec<(String, String)>;
/// Satu profil siap pakai untuk fallback: (config, api key, header rahasia).
pub type ProviderProfile = (ProviderCfg, Option<String>, SecretHeaders);

/// Klien terikat satu profil provider (pembungkus tipis di atas fungsi bebas).
/// Ini pintu masuk kanonis untuk peran vision/transcription/tts/embedding/
/// brain: resolusi api key + header rahasia dari secrets hanya di sini,
/// pemanggil (Telegram, memory, doctor) tidak merakit header sendiri.
#[derive(Clone, Debug)]
pub struct ProviderClient {
    pub cfg: ProviderCfg,
    pub api_key: Option<String>,
    pub secret_headers: SecretHeaders,
}
impl ProviderClient {
    pub fn new(cfg: ProviderCfg, api_key: Option<String>, secret_headers: SecretHeaders) -> Self {
        ProviderClient {
            cfg,
            api_key,
            secret_headers,
        }
    }
    pub fn chat(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDef],
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<ProviderResponse, ProviderError> {
        chat(
            &self.cfg,
            self.api_key.as_deref(),
            &self.secret_headers,
            messages,
            tools,
            on_delta,
        )
    }
    /// Rakit klien dari satu profil: api key dari `api_key_env`, nilai header
    /// rahasia dari kunci secrets `<nama profil>:<nama header>`.
    pub fn from_profile(cfg: &ProviderCfg, secrets: &Secrets) -> Self {
        let secret_headers = cfg
            .secret_headers
            .iter()
            .filter_map(|h| {
                secrets
                    .get(&format!("{}:{}", cfg.name, h))
                    .map(|v| (h.clone(), v))
            })
            .collect();
        ProviderClient::new(cfg.clone(), secrets.get(&cfg.api_key_env), secret_headers)
    }
    /// Klien untuk peran tertentu (brain|vision|transcription|tts|embedding|…).
    /// None = peran belum diatur (setup dilewati); pemanggil wajib degradasi
    /// anggun (antre/FTS/beri tahu pengguna), bukan error keras.
    pub fn for_role(cfg: &Config, secrets: &Secrets, role: &str) -> Option<Self> {
        cfg.provider_for_role(role)
            .map(|p| ProviderClient::from_profile(p, secrets))
    }
    pub fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        list_models(&self.cfg, self.api_key.as_deref(), &self.secret_headers)
    }
    // Probe kemampuan: pakai fungsi bebas `probe` (dipanggil doctor/CLI).
    pub fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, ProviderError> {
        embed(
            &self.cfg,
            self.api_key.as_deref(),
            &self.secret_headers,
            texts,
        )
    }
    pub fn transcribe(&self, audio: &[u8], filename: &str) -> Result<String, ProviderError> {
        transcribe(
            &self.cfg,
            self.api_key.as_deref(),
            &self.secret_headers,
            audio,
            filename,
        )
    }
    pub fn tts(&self, text: &str) -> Result<Vec<u8>, ProviderError> {
        tts(
            &self.cfg,
            self.api_key.as_deref(),
            &self.secret_headers,
            text,
        )
    }
}

/// Satu panggilan chat. `on_delta` dipanggil per fragmen teks yang tiba
/// (streaming) atau sekali dengan teks penuh (non-streaming).
/// Streaming dimatikan bila `cfg.capabilities.streaming == "false"`;
/// bila `"auto"` dan stream gagal sebelum output pertama, dicoba ulang
/// sekali secara non-streaming (gateway yang mengaku stream tapi tidak bisa).
pub fn chat(
    cfg: &ProviderCfg,
    api_key: Option<&str>,
    secret_headers: &[(String, String)],
    messages: &[ChatMessage],
    tools: &[ToolDef],
    on_delta: &mut dyn FnMut(&str),
) -> Result<ProviderResponse, ProviderError> {
    let req = Req {
        cfg,
        api_key,
        secret_headers,
        attempt: 0,
    };
    chat_internal(&req, messages, tools, on_delta, None)
}

/// Daftar model yang tersedia di provider (terurut, tanpa duplikat).
pub fn list_models(
    cfg: &ProviderCfg,
    api_key: Option<&str>,
    secret_headers: &[(String, String)],
) -> Result<Vec<String>, ProviderError> {
    let req = Req {
        cfg,
        api_key,
        secret_headers,
        attempt: 0,
    };
    list_models_req(&req)
}

/// Embedding untuk sekumpulan teks. OpenAI: POST /embeddings.
/// Gemini: :batchEmbedContents (fallback per teks). Anthropic: tidak didukung.
pub fn embed(
    cfg: &ProviderCfg,
    api_key: Option<&str>,
    secret_headers: &[(String, String)],
    texts: &[String],
) -> Result<Vec<Vec<f32>>, ProviderError> {
    let req = Req {
        cfg,
        api_key,
        secret_headers,
        attempt: 0,
    };
    embed_req(&req, texts)
}

/// Transkripsi audio. OpenAI: POST /audio/transcriptions (multipart).
/// `cfg.model` adalah model transkripsi profil ini (mis. whisper-1).
pub fn transcribe(
    cfg: &ProviderCfg,
    api_key: Option<&str>,
    secret_headers: &[(String, String)],
    audio: &[u8],
    filename: &str,
) -> Result<String, ProviderError> {
    let req = Req {
        cfg,
        api_key,
        secret_headers,
        attempt: 0,
    };
    transcribe_req(&req, audio, filename)
}

/// Text-to-speech. OpenAI: POST /audio/speech. Voice/format dari quirks
/// `voice=<nama>` / `tts_format=<mp3|wav|opus|...>` (default alloy/mp3).
pub fn tts(
    cfg: &ProviderCfg,
    api_key: Option<&str>,
    secret_headers: &[(String, String)],
    text: &str,
) -> Result<Vec<u8>, ProviderError> {
    let req = Req {
        cfg,
        api_key,
        secret_headers,
        attempt: 0,
    };
    tts_req(&req, text)
}

/// Chat dengan retry per profil + fallback antar profil.
/// - Retry (backoff eksponensial + jitter, `Retry-After` dihormati) hanya untuk
///   error retryable dan hanya sebelum output pertama.
/// - Pindah profil untuk error apa pun (auth/quota/model/context/malformed/…)
///   selama belum ada output; sesudah output pertama error langsung dikembalikan.
/// - Profil dicoba berurutan; error terakhir dikembalikan bila semua gagal.
pub fn chat_with_fallback(
    profiles: &[ProviderProfile],
    messages: &[ChatMessage],
    tools: &[ToolDef],
    on_delta: &mut dyn FnMut(&str),
) -> Result<ProviderResponse, ProviderError> {
    if profiles.is_empty() {
        let err = pure_err(
            "PROVIDER_NOT_CONFIGURED",
            "tidak ada profil provider yang dikonfigurasi",
            false,
            Some("jalankan `neko setup` dan isi base URL, API key, dan model provider"),
        );
        LogRecord::new("error", "provider", &err.code, err.message.clone())
            .hint(err.hint.clone().unwrap_or_default())
            .outcome("tidak ada profil untuk dicoba")
            .emit();
        return Err(err);
    }
    let mut last_err: Option<ProviderError> = None;
    for (pi, (cfg, api_key, secret_headers)) in profiles.iter().enumerate() {
        let max_attempts = 1 + cfg.max_retries.min(5);
        for attempt in 0..max_attempts {
            let emitted = Cell::new(false);
            let result = {
                let mut wrapped = |s: &str| {
                    if !s.is_empty() {
                        emitted.set(true);
                    }
                    on_delta(s);
                };
                let req = Req {
                    cfg,
                    api_key: api_key.as_deref(),
                    secret_headers,
                    attempt,
                };
                chat_internal(&req, messages, tools, &mut wrapped, None)
            };
            match result {
                Ok(resp) => {
                    if pi > 0 || attempt > 0 {
                        LogRecord::new("info", "provider", "PROVIDER_FALLBACK_SUCCEEDED",
                            format!("berhasil lewat profil '{}' model '{}' setelah {} profil/{} percobaan gagal",
                                cfg.name, cfg.model, pi, attempt))
                            .field("provider", cfg.name.clone())
                            .field("protocol", cfg.protocol.clone())
                            .field("model", cfg.model.clone())
                            .retry(attempt).emit();
                    }
                    return Ok(resp);
                }
                Err(err) => {
                    let any_output = emitted.get() || err.partial_output;
                    if any_output {
                        LogRecord::new("error", "provider", "PROVIDER_NO_FALLBACK_AFTER_OUTPUT",
                            format!("profil '{}' gagal sesudah output pertama keluar; fallback dihentikan agar jawaban tidak dobel/tercampur", cfg.name))
                            .field("provider", cfg.name.clone())
                            .field("error_code", err.code.clone())
                            .retry(attempt)
                            .outcome("error diteruskan ke pemanggil").emit();
                        return Err(err);
                    }
                    let category = error_category(&err);
                    let will_retry = err.retryable && attempt + 1 < max_attempts;
                    let will_fallback = !will_retry && pi + 1 < profiles.len();
                    if will_retry {
                        let wait_ms = backoff_ms(attempt, err.retry_after_s, jitter_ms());
                        LogRecord::new(
                            "warn",
                            "provider",
                            "PROVIDER_RETRY",
                            format!(
                                "profil '{}' gagal ({}/{}); mencoba lagi dalam {} ms",
                                cfg.name, err.code, category, wait_ms
                            ),
                        )
                        .field("provider", cfg.name.clone())
                        .field("error_code", err.code.clone())
                        .field("category", category)
                        .retry(attempt + 1)
                        .outcome(format!("retry ke-{}", attempt + 1))
                        .emit();
                        if wait_ms > 0 {
                            std::thread::sleep(Duration::from_millis(wait_ms));
                        }
                    } else if will_fallback {
                        LogRecord::new(
                            "warn",
                            "provider",
                            "PROVIDER_FALLBACK",
                            format!(
                                "profil '{}' gagal ({}/{}); pindah ke profil '{}'",
                                cfg.name,
                                err.code,
                                category,
                                profiles[pi + 1].0.name
                            ),
                        )
                        .field("provider", cfg.name.clone())
                        .field("error_code", err.code.clone())
                        .field("category", category)
                        .retry(attempt)
                        .outcome("fallback ke profil berikutnya")
                        .emit();
                    }
                    last_err = Some(err);
                    if !will_retry {
                        break;
                    }
                }
            }
        }
    }
    Err(last_err
        .unwrap_or_else(|| pure_err("PROVIDER_NOT_CONFIGURED", "semua profil gagal", false, None)))
}

/// Kategori kasar error untuk keputusan retry/fallback/doctor:
/// auth|rate_limit|quota|model|network|malformed|context|unsupported|config|other
pub fn error_category(err: &ProviderError) -> &'static str {
    let c = err.code.as_str();
    if c.contains("AUTH") {
        "auth"
    } else if c.contains("RATE_LIMIT") || c.contains("OVERLOADED") {
        "rate_limit"
    } else if c.contains("QUOTA") {
        "quota"
    } else if c.contains("MODEL_NOT_FOUND") {
        "model"
    } else if c.contains("CONTEXT_OVERFLOW") {
        "context"
    } else if c.contains("MALFORMED")
        || c.contains("TOOL_PARSE")
        || c.contains("EMPTY_RESPONSE")
        || c.contains("STREAM_BROKEN")
    {
        "malformed"
    } else if c.contains("DNS")
        || c.contains("TLS")
        || c.contains("CONNECT")
        || c.contains("TIMEOUT")
        || c.contains("NETWORK")
    {
        "network"
    } else if c.contains("UNSUPPORTED") || c.contains("UNKNOWN_PROTOCOL") {
        "unsupported"
    } else if c.contains("NOT_CONFIGURED") || c.contains("BAD_BASE_URL") {
        "config"
    } else {
        "other"
    }
}

// ---------------------------------------------------------------------------
// Inti request: header auth, kirim, klasifikasi, logging error
// ---------------------------------------------------------------------------

struct Req<'a> {
    cfg: &'a ProviderCfg,
    api_key: Option<&'a str>,
    secret_headers: &'a [(String, String)],
    attempt: u32,
}

impl<'a> Req<'a> {
    fn register_secrets(&self) {
        if let Some(k) = self.api_key {
            log::register_secret(k);
        }
        for (_, v) in self.secret_headers {
            log::register_secret(v);
        }
    }
    /// Hapus nilai secret yang diketahui + pola secret generik dari teks bebas.
    fn scrub(&self, s: &str) -> String {
        let mut out = s.to_string();
        if let Some(k) = self.api_key {
            if k.len() >= 4 {
                out = out.replace(k, "[REDACTED]");
            }
        }
        for (_, v) in self.secret_headers {
            if v.len() >= 4 {
                out = out.replace(v.as_str(), "[REDACTED]");
            }
        }
        scrub_patterns(&out)
    }
    /// Log error terstruktur (sekali) lalu kembalikan error yang sudah bersih.
    fn fail(&self, mut err: ProviderError, endpoint: &str) -> ProviderError {
        err.message = util::truncate(&self.scrub(&err.message), 1000);
        if let Some(h) = &err.hint {
            err.hint = Some(self.scrub(h));
        }
        let mut rec = LogRecord::new("error", "provider", &err.code, err.message.clone())
            .field("provider", self.cfg.name.clone())
            .field("protocol", self.cfg.protocol.clone())
            .field("model", self.cfg.model.clone())
            .field("endpoint", endpoint.to_string())
            .field("category", error_category(&err))
            .field("retryable", err.retryable.to_string())
            .field("partial_output", err.partial_output.to_string())
            .retry(self.attempt)
            .outcome(if err.partial_output {
                "gagal sesudah output parsial; tidak di-retry/fallback"
            } else if err.retryable {
                "gagal sebelum output; boleh retry/fallback"
            } else {
                "gagal sebelum output; fallback profil lain masih boleh"
            });
        if let Some(s) = err.http_status {
            rec = rec.http(s);
        }
        if let Some(r) = err.retry_after_s {
            rec = rec.field("retry_after_s", r.to_string());
        }
        if let Some(h) = &err.hint {
            rec = rec.hint(h.clone());
        }
        rec.emit();
        err
    }
    fn base(&self, endpoint: &str) -> Result<String, ProviderError> {
        let b = self.cfg.base_url.trim().trim_end_matches('/');
        if b.is_empty() {
            return Err(self.fail(
                pure_err(
                    "PROVIDER_NOT_CONFIGURED",
                    format!("base_url provider '{}' kosong", self.cfg.name),
                    false,
                    Some("isi base URL provider di config/setup, mis. https://api.openai.com/v1"),
                ),
                endpoint,
            ));
        }
        if !(b.starts_with("http://") || b.starts_with("https://")) {
            return Err(self.fail(pure_err("PROVIDER_BAD_BASE_URL",
                format!("base_url provider '{}' tidak diawali http:// atau https://", self.cfg.name), false,
                Some("perbaiki base URL; sertakan skema https:// dan path versi bila ada (mis. /v1)")), endpoint));
        }
        Ok(b.to_string())
    }
    fn require_model(&self, endpoint: &str) -> Result<(), ProviderError> {
        if self.cfg.model.trim().is_empty() {
            return Err(self.fail(pure_err("PROVIDER_NOT_CONFIGURED",
                format!("model provider '{}' kosong", self.cfg.name), false,
                Some("pilih model di setup/config, atau jalankan daftar model untuk melihat yang tersedia")), endpoint));
        }
        Ok(())
    }
    fn agent(&self) -> ureq::Agent {
        let total = self.cfg.timeout_seconds.max(5);
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(total.min(20)))
            .timeout_read(Duration::from_secs(total))
            .timeout_write(Duration::from_secs(total.min(120)))
            .user_agent("NekoAgent/1.0 (Termux)")
            .build()
    }
    /// Pasang header: auth per protokol, lalu header config, lalu secret header
    /// (secret menang). Gemini memakai query `key=` (lihat `gemini_url`) plus
    /// header x-goog-api-key agar gateway yang menolak key di query tetap jalan.
    fn decorate(&self, mut r: ureq::Request) -> ureq::Request {
        match self.cfg.protocol.as_str() {
            "anthropic-messages" => {
                if let Some(k) = self.api_key {
                    r = r.set("x-api-key", k);
                }
                r = r.set("anthropic-version", ANTHROPIC_VERSION);
            }
            "gemini-generate-content" => {
                if let Some(k) = self.api_key {
                    r = r.set("x-goog-api-key", k);
                }
            }
            _ => {
                if let Some(k) = self.api_key {
                    r = r.set("Authorization", &format!("Bearer {}", k));
                }
            }
        }
        for (k, v) in &self.cfg.headers {
            r = r.set(k, v);
        }
        for (k, v) in self.secret_headers {
            r = r.set(k, v);
        }
        r
    }
    fn handle(
        &self,
        result: Result<ureq::Response, ureq::Error>,
        endpoint: &str,
    ) -> Result<ureq::Response, ProviderError> {
        self.register_secrets();
        match result {
            Ok(resp) => Ok(resp),
            Err(ureq::Error::Status(status, resp)) => {
                let retry_after = resp.header("retry-after").and_then(parse_retry_after);
                let body = read_capped(resp.into_reader(), 64 * 1024)
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default();
                Err(self.fail(classify_http(status, &body, retry_after), endpoint))
            }
            Err(ureq::Error::Transport(t)) => {
                let kind = format!("{:?}", t.kind());
                let detail = self.scrub(&t.to_string());
                Err(self.fail(classify_transport(&kind, &detail), endpoint))
            }
        }
    }
    fn post_json(
        &self,
        url: &str,
        body: &Value,
        endpoint: &str,
    ) -> Result<ureq::Response, ProviderError> {
        let r = self
            .decorate(self.agent().post(url))
            .set("Accept", "application/json");
        self.handle(r.send_json(body.clone()), endpoint)
    }
    fn get(&self, url: &str, endpoint: &str) -> Result<ureq::Response, ProviderError> {
        let r = self
            .decorate(self.agent().get(url))
            .set("Accept", "application/json");
        self.handle(r.call(), endpoint)
    }
    fn read_json(&self, resp: ureq::Response, endpoint: &str) -> Result<Value, ProviderError> {
        let bytes = read_capped(resp.into_reader(), MAX_JSON_BYTES)
            .map_err(|e| self.fail(stream_broken(&e, false), endpoint))?;
        serde_json::from_slice::<Value>(&bytes).map_err(|e| {
            self.fail(pure_err("PROVIDER_MALFORMED",
                format!("respons provider bukan JSON valid: {} (awal respons: {})",
                    e, util::truncate(&String::from_utf8_lossy(&bytes), 200)),
                true, Some("cek base URL menunjuk API yang benar (bukan halaman web/proxy login); coba protokol lain bila gateway berbeda")), endpoint)
        })
    }
}

/// Baca sampai `cap` byte; error bila melebihi cap (respons tak wajar).
fn read_capped(reader: impl Read, cap: usize) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let mut limited = reader.take((cap + 1) as u64);
    limited.read_to_end(&mut buf).map_err(|e| e.to_string())?;
    if buf.len() > cap {
        return Err(format!("respons melebihi batas {} byte", cap));
    }
    Ok(buf)
}

fn pure_err(
    code: &str,
    message: impl Into<String>,
    retryable: bool,
    hint: Option<&str>,
) -> ProviderError {
    ProviderError {
        code: code.into(),
        message: message.into(),
        http_status: None,
        retryable,
        retry_after_s: None,
        hint: hint.map(|h| h.into()),
        partial_output: false,
    }
}
fn stream_broken(detail: &str, partial: bool) -> ProviderError {
    let lower = detail.to_lowercase();
    let mut e = if lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("would block")
    {
        pure_err("PROVIDER_TIMEOUT", format!("stream provider timeout: {}", detail), true,
            Some("jaringan lambat/putus atau model berpikir terlalu lama; naikkan timeout_seconds atau coba lagi"))
    } else {
        pure_err("PROVIDER_STREAM_BROKEN", format!("stream provider terputus: {}", detail), true,
            Some("koneksi terputus di tengah stream; coba lagi, atau matikan streaming (capabilities.streaming=false) bila gateway tidak stabil"))
    };
    e.partial_output = partial;
    e
}

/// Saring pola secret generik: `key=...`, `Bearer ...`, `sk-...`, token di query.
fn scrub_patterns(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    loop {
        let lower = rest.to_lowercase();
        let mut hit: Option<(usize, usize)> = None; // (awal nilai, akhir nilai)
        for pat in [
            "key=",
            "api_key=",
            "apikey=",
            "access_token=",
            "token=",
            "bearer ",
            "x-api-key:",
        ] {
            if let Some(pos) = lower.find(pat) {
                let vstart = pos + pat.len();
                let vend = rest[vstart..]
                    .find(|c: char| {
                        c.is_whitespace()
                            || c == '&'
                            || c == '"'
                            || c == '\''
                            || c == ','
                            || c == '}'
                    })
                    .map(|i| vstart + i)
                    .unwrap_or(rest.len());
                if vend > vstart && hit.map(|(a, _)| vstart < a).unwrap_or(true) {
                    hit = Some((vstart, vend));
                }
            }
        }
        match hit {
            None => {
                out.push_str(rest);
                break;
            }
            Some((a, b)) => {
                out.push_str(&rest[..a]);
                out.push_str("[REDACTED]");
                rest = &rest[b..];
            }
        }
    }
    out
}

fn parse_retry_after(v: &str) -> Option<u64> {
    let v = v.trim();
    if let Ok(n) = v.parse::<u64>() {
        return Some(n);
    }
    if let Ok(f) = v.parse::<f64>() {
        if f >= 0.0 {
            return Some(f.ceil() as u64);
        }
    }
    None // bentuk HTTP-date tidak diurai; backoff biasa yang dipakai
}

/// Backoff murni (teruji): Retry-After dihormati (cap 5 menit), selain itu
/// 500ms * 2^attempt (cap 30 detik) + jitter.
fn backoff_ms(attempt: u32, retry_after_s: Option<u64>, jitter_ms: u64) -> u64 {
    if let Some(s) = retry_after_s {
        return s.saturating_mul(1000).min(300_000) + jitter_ms.min(250);
    }
    let base = 500u64.saturating_mul(1u64 << attempt.min(6)).min(30_000);
    base + jitter_ms.min(500)
}
fn jitter_ms() -> u64 {
    let mut b = [0u8; 2];
    if util::getrandom(&mut b).is_ok() {
        (u16::from_le_bytes(b) % 500) as u64
    } else {
        util::now_ms().unsigned_abs() % 500
    }
}

/// Klasifikasi error HTTP dari status + badan error provider (murni, teruji).
/// Mengenali bentuk OpenAI/Anthropic/Gemini: error.{message,code,type,status}.
fn classify_http(status: u16, body: &str, retry_after_s: Option<u64>) -> ProviderError {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let (mut msg, mut code_s, mut type_s) = (String::new(), String::new(), String::new());
    if let Some(v) = &parsed {
        let e = v.get("error").unwrap_or(v);
        msg = e
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string();
        code_s = e
            .get("code")
            .map(|c| {
                c.as_str()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| c.to_string())
            })
            .unwrap_or_default();
        type_s = e
            .get("type")
            .and_then(|t| t.as_str())
            .or_else(|| e.get("status").and_then(|t| t.as_str()))
            .unwrap_or("")
            .to_string();
    }
    if msg.is_empty() {
        msg = util::truncate(body.trim(), 300);
    }
    classify_status(status, &msg, &code_s, &type_s, retry_after_s)
}

fn classify_status(
    status: u16,
    msg: &str,
    code_s: &str,
    type_s: &str,
    retry_after_s: Option<u64>,
) -> ProviderError {
    let hay = format!("{} {} {}", msg, code_s, type_s).to_lowercase();
    let detail = if msg.is_empty() {
        format!("HTTP {}", status)
    } else {
        format!("HTTP {}: {}", status, util::truncate(msg, 400))
    };
    let (code, retryable, hint): (&str, bool, &str) = match status {
        401 => ("PROVIDER_AUTH", false, "API key ditolak; periksa key di secrets.toml/setup dan pastikan key milik provider/base URL ini"),
        403 if hay.contains("quota") || hay.contains("billing") || hay.contains("credit") || hay.contains("insufficient") =>
            ("PROVIDER_QUOTA", false, "kuota/saldo provider habis; isi ulang atau pindah profil provider"),
        403 => ("PROVIDER_AUTH", false, "akses ditolak (403); periksa API key, izin model, dan pembatasan wilayah/IP provider"),
        404 if hay.contains("model") =>
            ("PROVIDER_MODEL_NOT_FOUND", false, "model tidak ditemukan di provider ini; cek nama model persisnya lewat daftar model"),
        404 => ("PROVIDER_HTTP_404", false, "endpoint tidak ditemukan; periksa base URL (path versi /v1 dsb.) dan protokol yang dipilih"),
        408 | 504 => ("PROVIDER_TIMEOUT", true, "provider timeout; coba lagi atau naikkan timeout_seconds"),
        409 => ("PROVIDER_HTTP_409", true, "konflik sesaat di provider; coba lagi"),
        413 => ("PROVIDER_CONTEXT_OVERFLOW", false, "permintaan terlalu besar untuk provider; ringkas konteks atau kurangi lampiran"),
        429 if hay.contains("insufficient_quota") || hay.contains("quota") || hay.contains("billing")
            || hay.contains("credit") || hay.contains("exceeded your current") =>
            ("PROVIDER_QUOTA", false, "kuota/saldo provider habis; isi ulang, tunggu reset kuota, atau pindah profil provider"),
        429 => ("PROVIDER_RATE_LIMIT", true, "kena rate limit provider; tunggu sesuai Retry-After atau kurangi laju permintaan"),
        400 | 422 if hay.contains("context") && (hay.contains("length") || hay.contains("too long")
            || hay.contains("maximum") || hay.contains("exceed") || hay.contains("token")) =>
            ("PROVIDER_CONTEXT_OVERFLOW", false, "konteks melebihi batas model; ringkas riwayat (compaction) atau pilih model berkonteks lebih besar"),
        400 | 422 if hay.contains("tool") || hay.contains("function") || hay.contains("schema") =>
            ("PROVIDER_TOOL_SCHEMA", false, "provider menolak definisi tool/schema; jalankan probe untuk melihat dukungan tool model ini"),
        400 | 422 if hay.contains("model") =>
            ("PROVIDER_MODEL_NOT_FOUND", false, "model tidak dikenal provider; cek nama model persisnya lewat daftar model"),
        400 | 422 => ("PROVIDER_BAD_REQUEST", false, "provider menolak permintaan (400); periksa protokol, model, dan parameter quirks"),
        529 => ("PROVIDER_OVERLOADED", true, "provider kelebihan beban (529); coba lagi sesaat lagi atau fallback profil lain"),
        500..=599 => ("PROVIDER_HTTP_5XX", true, "error server provider; coba lagi atau fallback profil lain"),
        _ => ("PROVIDER_HTTP_ERROR", status >= 500, "periksa base URL, protokol, dan status layanan provider"),
    };
    let code = if code == "PROVIDER_HTTP_5XX" || code == "PROVIDER_HTTP_ERROR" {
        format!("PROVIDER_HTTP_{}", status)
    } else {
        code.to_string()
    };
    ProviderError {
        code,
        message: detail,
        http_status: Some(status),
        retryable,
        retry_after_s,
        hint: Some(hint.into()),
        partial_output: false,
    }
}

/// Error yang tiba di dalam stream (bukan status HTTP) — murni.
fn classify_stream_error(msg: &str, code_s: &str, type_s: &str, partial: bool) -> ProviderError {
    let hay = format!("{} {} {}", msg, code_s, type_s).to_lowercase();
    let status: u16 = code_s.parse().unwrap_or(0);
    let mut e = if status >= 400 {
        classify_status(status, msg, code_s, type_s, None)
    } else if hay.contains("overloaded") {
        let mut e = pure_err(
            "PROVIDER_OVERLOADED",
            format!("provider kelebihan beban: {}", msg),
            true,
            Some("coba lagi sesaat lagi atau fallback profil lain"),
        );
        e.http_status = Some(529);
        e
    } else if hay.contains("rate") && hay.contains("limit") {
        let mut e = pure_err(
            "PROVIDER_RATE_LIMIT",
            format!("rate limit: {}", msg),
            true,
            Some("tunggu sebentar atau kurangi laju permintaan"),
        );
        e.http_status = Some(429);
        e
    } else if hay.contains("authentication")
        || hay.contains("api key")
        || hay.contains("unauthorized")
    {
        let mut e = pure_err(
            "PROVIDER_AUTH",
            format!("autentikasi ditolak: {}", msg),
            false,
            Some("periksa API key di secrets.toml/setup"),
        );
        e.http_status = Some(401);
        e
    } else if hay.contains("context")
        && (hay.contains("length") || hay.contains("too long") || hay.contains("token"))
    {
        pure_err(
            "PROVIDER_CONTEXT_OVERFLOW",
            format!("konteks terlalu panjang: {}", msg),
            false,
            Some("ringkas riwayat (compaction) atau pilih model berkonteks lebih besar"),
        )
    } else if hay.contains("safety") || hay.contains("blocked") || hay.contains("content_filter") {
        pure_err(
            "PROVIDER_CONTENT_BLOCKED",
            format!("konten diblokir filter provider: {}", msg),
            false,
            Some("ubah rumusan permintaan; filter keamanan provider menolak isi ini"),
        )
    } else {
        pure_err(
            "PROVIDER_STREAM_ERROR",
            format!(
                "error dari provider di tengah stream: {}",
                util::truncate(msg, 400)
            ),
            true,
            Some("coba lagi; bila berulang jalankan probe dan cek status layanan provider"),
        )
    };
    e.partial_output = partial;
    e
}

/// Klasifikasi error transport ureq (murni): DNS/TLS/connect/timeout/network.
fn classify_transport(kind: &str, detail: &str) -> ProviderError {
    let hay = format!("{} {}", kind, detail).to_lowercase();
    let (code, hint) = if hay.contains("dns")
        || hay.contains("name resolution")
        || hay.contains("failed to lookup")
    {
        (
            "PROVIDER_DNS",
            "DNS gagal; periksa koneksi internet/DNS Termux dan ejaan host base URL",
        )
    } else if hay.contains("tls")
        || hay.contains("ssl")
        || hay.contains("certificate")
        || hay.contains("rustls")
    {
        ("PROVIDER_TLS", "handshake TLS gagal; periksa jam perangkat, sertifikat provider, dan apakah base URL memang https")
    } else if hay.contains("timed out") || hay.contains("timeout") {
        (
            "PROVIDER_TIMEOUT",
            "koneksi timeout; jaringan lambat/putus atau provider tidak merespons, coba lagi",
        )
    } else if hay.contains("connectionfailed")
        || hay.contains("connection refused")
        || hay.contains("connect")
    {
        ("PROVIDER_CONNECT", "gagal menyambung ke provider; periksa internet, base URL/port, dan apakah layanan hidup")
    } else if hay.contains("invalidurl")
        || hay.contains("unknownscheme")
        || hay.contains("badheader")
    {
        (
            "PROVIDER_BAD_BASE_URL",
            "base URL/header tidak valid; periksa format base URL dan header kustom di config",
        )
    } else {
        (
            "PROVIDER_NETWORK",
            "error jaringan ke provider; periksa koneksi internet lalu coba lagi",
        )
    };
    pure_err(
        code,
        format!("{}: {}", code, util::truncate(detail, 400)),
        code != "PROVIDER_BAD_BASE_URL",
        Some(hint),
    )
}

// ---------------------------------------------------------------------------
// Skema tool kanonis + terjemahan per protokol
// ---------------------------------------------------------------------------

/// Saring JSON Schema ke subset kanonis yang diterima semua protokol.
/// Gemini paling ketat: field tak dikenal ditolak, jadi untuk Gemini dibuang
/// additionalProperties/$ref/allOf/dll dan `type:["string","null"]` menjadi
/// `type:"string", nullable:true`.
fn canonical_schema(v: &Value, gemini: bool, depth: usize) -> Value {
    if depth > 12 {
        return json!({"type": "object", "properties": {}});
    }
    let Some(obj) = v.as_object() else {
        return json!({"type": "string"});
    };
    let mut out = Map::new();
    // const -> enum satu nilai
    if let Some(c) = obj.get("const") {
        if c.is_string() || !gemini {
            out.insert("enum".into(), json!([c]));
        }
    }
    if let Some(t) = obj.get("type") {
        match t {
            Value::String(s) => {
                out.insert("type".into(), json!(s));
            }
            Value::Array(types) => {
                let non_null: Vec<&str> = types
                    .iter()
                    .filter_map(|x| x.as_str())
                    .filter(|s| *s != "null")
                    .collect();
                let nullable = types.iter().any(|x| x.as_str() == Some("null"));
                if gemini {
                    out.insert(
                        "type".into(),
                        json!(non_null.first().copied().unwrap_or("string")),
                    );
                    if nullable {
                        out.insert("nullable".into(), json!(true));
                    }
                } else {
                    out.insert("type".into(), t.clone());
                }
            }
            _ => {}
        }
    }
    for key in [
        "description",
        "format",
        "pattern",
        "minimum",
        "maximum",
        "minLength",
        "maxLength",
        "minItems",
        "maxItems",
        "minProperties",
        "maxProperties",
    ] {
        if let Some(x) = obj.get(key) {
            out.insert(key.into(), x.clone());
        }
    }
    if !gemini {
        for key in ["title", "default", "examples"] {
            if let Some(x) = obj.get(key) {
                out.insert(key.into(), x.clone());
            }
        }
        if let Some(ap) = obj.get("additionalProperties") {
            if ap.is_boolean() {
                out.insert("additionalProperties".into(), ap.clone());
            }
        }
    }
    if let Some(e) = obj.get("enum") {
        if let Some(arr) = e.as_array() {
            if !gemini || arr.iter().all(|x| x.is_string()) {
                out.insert("enum".into(), e.clone());
            }
        }
    }
    if let Some(props) = obj.get("properties").and_then(|p| p.as_object()) {
        let mut pout = Map::new();
        for (k, pv) in props {
            pout.insert(k.clone(), canonical_schema(pv, gemini, depth + 1));
        }
        out.insert("properties".into(), Value::Object(pout));
    }
    if let Some(items) = obj.get("items") {
        if items.is_object() {
            out.insert("items".into(), canonical_schema(items, gemini, depth + 1));
        }
    }
    if let Some(req) = obj.get("required").and_then(|r| r.as_array()) {
        let known: Vec<Value> = req
            .iter()
            .filter(|r| {
                let Some(name) = r.as_str() else { return false };
                if !gemini {
                    return true;
                }
                out.get("properties").and_then(|p| p.get(name)).is_some()
            })
            .cloned()
            .collect();
        if !known.is_empty() {
            out.insert("required".into(), Value::Array(known));
        }
    }
    if gemini && obj.get("nullable").and_then(|n| n.as_bool()) == Some(true) {
        out.insert("nullable".into(), json!(true));
    }
    if !out.contains_key("type") {
        if out.contains_key("properties") {
            out.insert("type".into(), json!("object"));
        } else if out.contains_key("items") {
            out.insert("type".into(), json!("array"));
        } else if out.contains_key("enum") {
            out.insert("type".into(), json!("string"));
        }
    }
    Value::Object(out)
}

/// Parameter tool selalu objek: kosong -> objek kosong; non-objek dibungkus `value`.
fn tool_parameters(tool: &ToolDef, gemini: bool) -> Value {
    let p = &tool.parameters;
    if p.as_object().map(|o| o.is_empty()).unwrap_or(false) || p.is_null() {
        return json!({"type": "object", "properties": {}});
    }
    let canon = canonical_schema(p, gemini, 0);
    let is_object = canon.get("type").and_then(|t| t.as_str()) == Some("object")
        || canon.get("properties").is_some();
    if is_object {
        let mut c = canon;
        if c.get("properties").is_none() {
            if let Some(o) = c.as_object_mut() {
                o.insert("properties".into(), json!({}));
            }
        }
        c
    } else {
        json!({"type": "object",
               "properties": {"value": canon},
               "required": ["value"]})
    }
}

fn tools_enabled(cfg: &ProviderCfg, tools: &[ToolDef]) -> bool {
    !tools.is_empty() && cfg.capabilities.tool_calling != "false"
}
fn vision_enabled(cfg: &ProviderCfg) -> bool {
    cfg.capabilities.vision != "false"
}
fn has_quirk(cfg: &ProviderCfg, q: &str) -> bool {
    cfg.quirks.iter().any(|x| x == q)
}
fn quirk_value<'a>(cfg: &'a ProviderCfg, key: &str) -> Option<&'a str> {
    let prefix = format!("{}=", key);
    cfg.quirks.iter().find_map(|x| x.strip_prefix(&prefix))
}
fn quirk_u64(cfg: &ProviderCfg, key: &str) -> Option<u64> {
    quirk_value(cfg, key).and_then(|v| v.parse().ok())
}
fn quirk_f64(cfg: &ProviderCfg, key: &str) -> Option<f64> {
    quirk_value(cfg, key).and_then(|v| v.parse().ok())
}

/// Urai data URL gambar: (mime, base64). None bila bukan data URL base64.
fn parse_data_url(s: &str) -> Option<(String, String)> {
    let rest = s.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    if !meta.contains(";base64") {
        return None;
    }
    let mime = meta.split(';').next().unwrap_or("image/jpeg").to_string();
    Some((mime, data.to_string()))
}
fn pct_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}
fn normalize_finish(raw: &str, has_tool_calls: bool) -> String {
    let f = match raw {
        "stop" | "end_turn" | "STOP" | "completed" | "" => "stop",
        "tool_calls" | "tool_use" | "function_call" => "tool_calls",
        "length" | "max_tokens" | "MAX_TOKENS" | "max_output_tokens" => "length",
        "content_filter" | "SAFETY" | "refusal" | "PROHIBITED_CONTENT" => "content_filter",
        other => other,
    };
    if has_tool_calls && (f == "stop" || f.is_empty()) {
        "tool_calls".into()
    } else {
        f.into()
    }
}
fn parse_tool_args(raw: &str, tool_name: &str) -> Result<Value, ProviderError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str::<Value>(raw).map_err(|e| {
        let mut err = pure_err("PROVIDER_TOOL_PARSE",
            format!("argumen tool '{}' bukan JSON valid: {} (awal: {})", tool_name, e, util::truncate(raw, 200)),
            false, Some("model menghasilkan argumen tool rusak; coba lagi atau pilih model dengan tool calling lebih andal (jalankan probe)"));
        err.partial_output = true;
        err
    })
}
fn usage_from(v: Option<&Value>, in_keys: &[&str], out_keys: &[&str]) -> Usage {
    let get = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| v.and_then(|u| u.get(k)).and_then(|x| x.as_u64()))
            .unwrap_or(0)
    };
    Usage {
        input_tokens: get(in_keys),
        output_tokens: get(out_keys),
    }
}

// ---------------------------------------------------------------------------
// Dispatch chat
// ---------------------------------------------------------------------------

fn chat_internal(
    req: &Req,
    messages: &[ChatMessage],
    tools: &[ToolDef],
    on_delta: &mut dyn FnMut(&str),
    tool_choice: Option<&str>,
) -> Result<ProviderResponse, ProviderError> {
    req.register_secrets();
    let streaming = req.cfg.capabilities.streaming != "false";
    let emitted = Cell::new(false);
    let mut wrapped = |s: &str| {
        if !s.is_empty() {
            emitted.set(true);
        }
        on_delta(s);
    };
    let mut result = dispatch_chat(req, messages, tools, &mut wrapped, tool_choice, streaming);
    // Gateway mengaku bisa stream tapi stream-nya rusak sebelum output apa pun:
    // satu kali coba non-streaming (hanya mode auto, bukan streaming=true paksa).
    if streaming && req.cfg.capabilities.streaming == "auto" && !emitted.get() {
        if let Err(e) = &result {
            let eligible = !e.partial_output
                && matches!(
                    e.code.as_str(),
                    "PROVIDER_STREAM_BROKEN"
                        | "PROVIDER_STREAM_ERROR"
                        | "PROVIDER_MALFORMED"
                        | "PROVIDER_BAD_REQUEST"
                        | "PROVIDER_EMPTY_RESPONSE"
                );
            if eligible {
                LogRecord::new("warn", "provider", "PROVIDER_STREAM_FALLBACK",
                    format!("streaming profil '{}' gagal sebelum output ({}); mencoba non-streaming sekali",
                        req.cfg.name, e.code))
                    .field("provider", req.cfg.name.clone())
                    .field("protocol", req.cfg.protocol.clone())
                    .retry(req.attempt)
                    .outcome("ulang non-streaming").emit();
                result = dispatch_chat(req, messages, tools, &mut wrapped, tool_choice, false);
            }
        }
    }
    match result {
        Ok(resp) if resp.text.trim().is_empty() && resp.tool_calls.is_empty() => {
            let mut e = pure_err(
                "PROVIDER_EMPTY_RESPONSE",
                format!(
                    "model '{}' mengembalikan respons kosong (finish={})",
                    resp.model, resp.finish_reason
                ),
                true,
                Some("coba lagi; bila berulang periksa model/protokol atau jalankan probe"),
            );
            e.partial_output = emitted.get();
            Err(req.fail(e, "chat"))
        }
        other => other,
    }
}

fn dispatch_chat(
    req: &Req,
    messages: &[ChatMessage],
    tools: &[ToolDef],
    on_delta: &mut dyn FnMut(&str),
    tool_choice: Option<&str>,
    streaming: bool,
) -> Result<ProviderResponse, ProviderError> {
    match req.cfg.protocol.as_str() {
        "openai-chat-completions" => chat_openai(req, messages, tools, on_delta, tool_choice, streaming),
        "openai-responses" => chat_responses(req, messages, tools, on_delta, tool_choice, streaming),
        "anthropic-messages" => chat_anthropic(req, messages, tools, on_delta, tool_choice, streaming),
        "gemini-generate-content" => chat_gemini(req, messages, tools, on_delta, tool_choice, streaming),
        other => Err(req.fail(pure_err("PROVIDER_UNKNOWN_PROTOCOL",
            format!("protokol provider tidak dikenal: '{}'", other), false,
            Some("pilih salah satu: openai-chat-completions, openai-responses, anthropic-messages, gemini-generate-content")), "chat")),
    }
}

/// Baca baris SSE sampai habis; `feed(event_name, data)` per event.
/// Mengembalikan error terlog bila koneksi putus di tengah / event error provider.
fn read_sse<F>(
    req: &Req,
    resp: ureq::Response,
    endpoint: &str,
    has_output: &dyn Fn() -> bool,
    mut feed: F,
) -> Result<(), ProviderError>
where
    F: FnMut(&str, &str) -> Result<(), ProviderError>,
{
    // Baca di thread terpisah + channel: Ctrl-C/interrupt per task
    // memutus streaming per chunk (cek tiap 100ms), termasuk saat
    // provider diam di tengah stream, bukan menunggu timeout baca.
    let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
    std::thread::spawn(move || {
        let reader = BufReader::new(resp.into_reader());
        for line in reader.lines() {
            let msg = line.map_err(|e| e.to_string());
            let done = msg.is_err();
            if tx.send(msg).is_err() || done {
                break;
            }
        }
    });
    let mut event_name = String::new();
    let mut data_buf = String::new();
    let mut total: usize = 0;
    loop {
        if crate::agent::interrupt_requested() {
            let mut e = pure_err("TASK_INTERRUPTED", "streaming dihentikan user", false, None);
            e.partial_output = has_output();
            return Err(e);
        }
        let line = match rx.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(Ok(l)) => l,
            Ok(Err(e)) => return Err(req.fail(stream_broken(&e, has_output()), endpoint)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };
        total += line.len() + 1;
        if total > MAX_STREAM_BYTES {
            let mut e = pure_err(
                "PROVIDER_STREAM_BROKEN",
                format!("stream melebihi batas {} byte", MAX_STREAM_BYTES),
                false,
                Some("respons provider tidak wajar besar; periksa model/gateway"),
            );
            e.partial_output = has_output();
            return Err(req.fail(e, endpoint));
        }
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            if !data_buf.is_empty() {
                let data = std::mem::take(&mut data_buf);
                feed(&event_name, data.trim_end_matches('\n'))
                    .map_err(|e| req.fail(e, endpoint))?;
            }
            event_name.clear();
        } else if let Some(ev) = line.strip_prefix("event:") {
            event_name = ev.trim().to_string();
        } else if let Some(d) = line.strip_prefix("data:") {
            if !data_buf.is_empty() {
                data_buf.push('\n');
            }
            data_buf.push_str(d.strip_prefix(' ').unwrap_or(d));
        }
    }
    if crate::agent::interrupt_requested() {
        let mut e = pure_err("TASK_INTERRUPTED", "streaming dihentikan user", false, None);
        e.partial_output = has_output();
        return Err(e);
    }
    if !data_buf.is_empty() {
        feed(&event_name, data_buf.trim_end_matches('\n')).map_err(|e| req.fail(e, endpoint))?;
    }
    Ok(())
}

fn is_json_response(resp: &ureq::Response) -> bool {
    resp.header("content-type")
        .map(|c| c.to_lowercase().contains("application/json"))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// OpenAI Chat Completions
// ---------------------------------------------------------------------------

fn build_openai_chat_body(
    cfg: &ProviderCfg,
    messages: &[ChatMessage],
    tools: &[ToolDef],
    streaming: bool,
    tool_choice: Option<&str>,
    include_usage: bool,
) -> Value {
    let mut msgs: Vec<Value> = Vec::new();
    for m in messages {
        match m.role {
            Role::System => msgs.push(json!({"role": "system", "content": m.content})),
            Role::User => {
                if vision_enabled(cfg) && !m.images.is_empty() {
                    let mut parts = vec![json!({"type": "text", "text": m.content})];
                    for img in &m.images {
                        parts.push(json!({"type": "image_url", "image_url": {"url": img}}));
                    }
                    msgs.push(json!({"role": "user", "content": parts}));
                } else {
                    msgs.push(json!({"role": "user", "content": m.content}));
                }
            }
            Role::Assistant => {
                if let Some(raw) = m.opaque.as_ref().and_then(|o| o.get("openai_chat_message")) {
                    msgs.push(raw.clone());
                    continue;
                }
                let mut msg = Map::new();
                msg.insert("role".into(), json!("assistant"));
                if m.content.is_empty() && !m.tool_calls.is_empty() {
                    msg.insert("content".into(), Value::Null);
                } else {
                    msg.insert("content".into(), json!(m.content));
                }
                if let Some(rc) = m
                    .opaque
                    .as_ref()
                    .and_then(|o| o.get("reasoning_content"))
                    .and_then(|r| r.as_str())
                {
                    msg.insert("reasoning_content".into(), json!(rc));
                }
                if !m.tool_calls.is_empty() {
                    let calls: Vec<Value> = m
                        .tool_calls
                        .iter()
                        .map(|c| {
                            json!({
                                "id": c.id, "type": "function",
                                "function": {"name": c.name, "arguments": c.arguments.to_string()}
                            })
                        })
                        .collect();
                    msg.insert("tool_calls".into(), Value::Array(calls));
                }
                msgs.push(Value::Object(msg));
            }
            Role::Tool => {
                let mut msg = json!({"role": "tool",
                    "tool_call_id": m.tool_call_id.clone().unwrap_or_default(),
                    "content": m.content});
                if let Some(n) = &m.name {
                    msg["name"] = json!(n);
                }
                msgs.push(msg);
            }
        }
    }
    let mut body = json!({"model": cfg.model, "messages": msgs, "stream": streaming});
    if streaming && include_usage && !has_quirk(cfg, "no_stream_options") {
        body["stream_options"] = json!({"include_usage": true});
    }
    if tools_enabled(cfg, tools) {
        body["tools"] = Value::Array(
            tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "function": {"name": t.name, "description": t.description,
                                     "parameters": tool_parameters(t, false)}
                    })
                })
                .collect(),
        );
        body["tool_choice"] = match tool_choice {
            Some(name) => json!({"type": "function", "function": {"name": name}}),
            None => json!("auto"),
        };
    }
    if let Some(t) = quirk_f64(cfg, "temperature") {
        body["temperature"] = json!(t);
    }
    if let Some(n) = quirk_u64(cfg, "max_completion_tokens") {
        body["max_completion_tokens"] = json!(n);
    } else if let Some(n) = quirk_u64(cfg, "max_tokens") {
        body["max_tokens"] = json!(n);
    }
    body
}

#[derive(Default)]
struct ToolFrag {
    id: String,
    name: String,
    args: String,
}

#[derive(Default)]
struct OpenAiAcc {
    text: String,
    reasoning: String,
    frags: BTreeMap<usize, ToolFrag>,
    finish: String,
    usage: Usage,
    model: String,
    done: bool,
}
impl OpenAiAcc {
    fn has_output(&self) -> bool {
        !self.text.is_empty() || !self.frags.is_empty()
    }
    fn feed_line(
        &mut self,
        data: &str,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<(), ProviderError> {
        let data = data.trim();
        if data.is_empty() {
            return Ok(());
        }
        if data == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        let v: Value = serde_json::from_str(data).map_err(|e| {
            let mut err = pure_err(
                "PROVIDER_MALFORMED",
                format!(
                    "chunk stream bukan JSON: {} (awal: {})",
                    e,
                    util::truncate(data, 160)
                ),
                true,
                Some("gateway mengembalikan stream rusak; matikan streaming atau periksa base URL"),
            );
            err.partial_output = self.has_output();
            err
        })?;
        if let Some(e) = v.get("error") {
            if !e.is_null() {
                let msg = e
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("error provider");
                let code = e
                    .get("code")
                    .map(|c| {
                        c.as_str()
                            .map(|s| s.into())
                            .unwrap_or_else(|| c.to_string())
                    })
                    .unwrap_or_default();
                let typ = e.get("type").and_then(|t| t.as_str()).unwrap_or("");
                return Err(classify_stream_error(msg, &code, typ, self.has_output()));
            }
        }
        if let Some(m) = v.get("model").and_then(|m| m.as_str()) {
            self.model = m.into();
        }
        if let Some(u) = v.get("usage") {
            if !u.is_null() {
                self.usage = usage_from(
                    Some(u),
                    &["prompt_tokens", "input_tokens"],
                    &["completion_tokens", "output_tokens"],
                );
            }
        }
        if let Some(choice) = v
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|a| a.first())
        {
            if let Some(fr) = choice.get("finish_reason").and_then(|f| f.as_str()) {
                self.finish = fr.into();
            }
            let delta = choice.get("delta").or_else(|| choice.get("message"));
            if let Some(delta) = delta {
                if let Some(rc) = delta
                    .get("reasoning_content")
                    .and_then(|r| r.as_str())
                    .or_else(|| delta.get("reasoning").and_then(|r| r.as_str()))
                {
                    self.reasoning.push_str(rc);
                }
                match delta.get("content") {
                    Some(Value::String(s)) if !s.is_empty() => {
                        self.text.push_str(s);
                        on_delta(s);
                    }
                    Some(Value::Array(parts)) => {
                        for p in parts {
                            if let Some(t) = p.get("text").and_then(|t| t.as_str()) {
                                if !t.is_empty() {
                                    self.text.push_str(t);
                                    on_delta(t);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                if let Some(calls) = delta.get("tool_calls").and_then(|c| c.as_array()) {
                    for (pos, call) in calls.iter().enumerate() {
                        let idx = call
                            .get("index")
                            .and_then(|i| i.as_u64())
                            .unwrap_or(pos as u64) as usize;
                        let frag = self.frags.entry(idx).or_default();
                        if let Some(id) = call.get("id").and_then(|i| i.as_str()) {
                            if !id.is_empty() {
                                frag.id = id.into();
                            }
                        }
                        if let Some(f) = call.get("function") {
                            if let Some(n) = f.get("name").and_then(|n| n.as_str()) {
                                if frag.name.is_empty() {
                                    frag.name = n.into();
                                } else if !frag.name.ends_with(n) {
                                    frag.name.push_str(n);
                                }
                            }
                            if let Some(a) = f.get("arguments").and_then(|a| a.as_str()) {
                                frag.args.push_str(a);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
    fn finalize(
        self,
        provider: &str,
        fallback_model: &str,
    ) -> Result<ProviderResponse, ProviderError> {
        let mut tool_calls = Vec::new();
        for (idx, frag) in self.frags {
            if frag.name.is_empty() && frag.args.trim().is_empty() {
                continue;
            }
            let arguments = parse_tool_args(&frag.args, &frag.name)?;
            tool_calls.push(ToolCall {
                id: if frag.id.is_empty() {
                    util::new_id("call")
                } else {
                    frag.id
                },
                name: frag.name,
                arguments,
            });
            let _ = idx;
        }
        let finish = normalize_finish(&self.finish, !tool_calls.is_empty());
        Ok(ProviderResponse {
            text: self.text,
            tool_calls,
            finish_reason: finish,
            usage: self.usage,
            opaque: if self.reasoning.is_empty() {
                None
            } else {
                Some(json!({"reasoning_content": self.reasoning}))
            },
            model: if self.model.is_empty() {
                fallback_model.into()
            } else {
                self.model
            },
            provider: provider.into(),
        })
    }
}

fn parse_openai_chat_response(
    v: &Value,
    provider: &str,
    fallback_model: &str,
) -> Result<ProviderResponse, ProviderError> {
    if let Some(e) = v.get("error") {
        if !e.is_null() {
            let msg = e
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("error provider");
            let code = e
                .get("code")
                .map(|c| {
                    c.as_str()
                        .map(|s| s.into())
                        .unwrap_or_else(|| c.to_string())
                })
                .unwrap_or_default();
            let typ = e.get("type").and_then(|t| t.as_str()).unwrap_or("");
            return Err(classify_stream_error(msg, &code, typ, false));
        }
    }
    let choice =
        v.get("choices")
            .and_then(|c| c.as_array())
            .and_then(|a| a.first())
            .ok_or_else(|| {
                pure_err("PROVIDER_MALFORMED",
            format!("respons chat tanpa choices: {}", util::truncate(&v.to_string(), 240)), true,
            Some("periksa protokol/base URL; respons tidak berbentuk OpenAI chat completions"))
            })?;
    let message = choice.get("message").cloned().unwrap_or_else(|| json!({}));
    let mut acc = OpenAiAcc {
        model: v.get("model").and_then(|m| m.as_str()).unwrap_or("").into(),
        finish: choice
            .get("finish_reason")
            .and_then(|f| f.as_str())
            .unwrap_or("")
            .into(),
        usage: usage_from(
            v.get("usage"),
            &["prompt_tokens", "input_tokens"],
            &["completion_tokens", "output_tokens"],
        ),
        ..Default::default()
    };
    if let Some(rc) = message
        .get("reasoning_content")
        .and_then(|r| r.as_str())
        .or_else(|| message.get("reasoning").and_then(|r| r.as_str()))
    {
        acc.reasoning = rc.into();
    }
    match message.get("content") {
        Some(Value::String(s)) => acc.text = s.clone(),
        Some(Value::Array(parts)) => {
            for p in parts {
                if let Some(t) = p.get("text").and_then(|t| t.as_str()) {
                    acc.text.push_str(t);
                }
            }
        }
        _ => {}
    }
    if let Some(calls) = message.get("tool_calls").and_then(|c| c.as_array()) {
        for (i, call) in calls.iter().enumerate() {
            let f = call.get("function").cloned().unwrap_or_else(|| json!({}));
            acc.frags.insert(
                i,
                ToolFrag {
                    id: call.get("id").and_then(|x| x.as_str()).unwrap_or("").into(),
                    name: f.get("name").and_then(|x| x.as_str()).unwrap_or("").into(),
                    args: f
                        .get("arguments")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .into(),
                },
            );
        }
    }
    // function_call gaya lama (deprecated) tetap diterima
    if acc.frags.is_empty() {
        if let Some(fc) = message.get("function_call") {
            acc.frags.insert(
                0,
                ToolFrag {
                    id: util::new_id("call"),
                    name: fc.get("name").and_then(|x| x.as_str()).unwrap_or("").into(),
                    args: fc
                        .get("arguments")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .into(),
                },
            );
        }
    }
    acc.finalize(provider, fallback_model)
}

fn chat_openai(
    req: &Req,
    messages: &[ChatMessage],
    tools: &[ToolDef],
    on_delta: &mut dyn FnMut(&str),
    tool_choice: Option<&str>,
    streaming: bool,
) -> Result<ProviderResponse, ProviderError> {
    let endpoint = "POST /chat/completions";
    let base = req.base(endpoint)?;
    req.require_model(endpoint)?;
    let url = format!("{}/chat/completions", base);
    let body = build_openai_chat_body(req.cfg, messages, tools, streaming, tool_choice, true);
    let resp = match req.post_json(&url, &body, endpoint) {
        Ok(r) => r,
        Err(e) => {
            // Gateway menolak stream_options: ulangi sekali tanpa field itu.
            if streaming
                && e.code == "PROVIDER_BAD_REQUEST"
                && e.message.to_lowercase().contains("stream_options")
            {
                LogRecord::new("warn", "provider", "PROVIDER_QUIRK_APPLIED",
                    "gateway menolak stream_options; mengulang tanpa stream_options (usage stream mungkin kosong)")
                    .field("provider", req.cfg.name.clone()).retry(req.attempt).emit();
                let body2 =
                    build_openai_chat_body(req.cfg, messages, tools, streaming, tool_choice, false);
                req.post_json(&url, &body2, endpoint)?
            } else {
                return Err(e);
            }
        }
    };
    if !streaming || is_json_response(&resp) {
        let v = req.read_json(resp, endpoint)?;
        let out = parse_openai_chat_response(&v, &req.cfg.name, &req.cfg.model)
            .map_err(|e| req.fail(e, endpoint))?;
        if !out.text.is_empty() {
            on_delta(&out.text);
        }
        return Ok(out);
    }
    let mut acc = OpenAiAcc::default();
    {
        let acc_ref = std::cell::RefCell::new(&mut acc);
        read_sse(
            req,
            resp,
            endpoint,
            &|| acc_ref.borrow().has_output(),
            |_ev, data| acc_ref.borrow_mut().feed_line(data, on_delta),
        )?;
    }
    acc.finalize(&req.cfg.name, &req.cfg.model)
        .map_err(|e| req.fail(e, endpoint))
}

// ---------------------------------------------------------------------------
// OpenAI Responses
// ---------------------------------------------------------------------------

fn build_responses_body(
    cfg: &ProviderCfg,
    messages: &[ChatMessage],
    tools: &[ToolDef],
    streaming: bool,
    tool_choice: Option<&str>,
) -> Value {
    let mut instructions: Vec<String> = Vec::new();
    let mut input: Vec<Value> = Vec::new();
    for m in messages {
        match m.role {
            Role::System => instructions.push(m.content.clone()),
            Role::User => {
                let mut parts = vec![json!({"type": "input_text", "text": m.content})];
                if vision_enabled(cfg) {
                    for img in &m.images {
                        parts.push(json!({"type": "input_image", "image_url": img}));
                    }
                }
                input.push(json!({"role": "user", "content": parts}));
            }
            Role::Assistant => {
                // Item reasoning opaque (terenkripsi) dikembalikan verbatim,
                // sebelum teks/function_call giliran itu.
                if let Some(items) = m
                    .opaque
                    .as_ref()
                    .and_then(|o| o.get("responses_items"))
                    .and_then(|i| i.as_array())
                {
                    for it in items {
                        input.push(it.clone());
                    }
                }
                if !m.content.is_empty() {
                    input.push(json!({"role": "assistant",
                        "content": [{"type": "output_text", "text": m.content}]}));
                }
                for c in &m.tool_calls {
                    input.push(json!({"type": "function_call", "call_id": c.id,
                        "name": c.name, "arguments": c.arguments.to_string()}));
                }
            }
            Role::Tool => {
                input.push(json!({"type": "function_call_output",
                    "call_id": m.tool_call_id.clone().unwrap_or_default(),
                    "output": m.content}));
            }
        }
    }
    let mut body = json!({"model": cfg.model, "input": input, "stream": streaming, "store": false});
    if !instructions.is_empty() {
        body["instructions"] = json!(instructions.join("\n\n"));
    }
    if !has_quirk(cfg, "no_encrypted_reasoning") {
        body["include"] = json!(["reasoning.encrypted_content"]);
    }
    if tools_enabled(cfg, tools) {
        body["tools"] = Value::Array(
            tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function", "name": t.name, "description": t.description,
                        "parameters": tool_parameters(t, false), "strict": false
                    })
                })
                .collect(),
        );
        body["tool_choice"] = match tool_choice {
            Some(name) => json!({"type": "function", "name": name}),
            None => json!("auto"),
        };
    }
    if let Some(t) = quirk_f64(cfg, "temperature") {
        body["temperature"] = json!(t);
    }
    if let Some(n) = quirk_u64(cfg, "max_output_tokens").or_else(|| quirk_u64(cfg, "max_tokens")) {
        body["max_output_tokens"] = json!(n);
    }
    body
}

#[derive(Default)]
struct ResponsesAcc {
    text: String,
    frags: BTreeMap<String, ToolFrag>, // kunci: item_id atau output_index
    frag_order: Vec<String>,
    reasoning_items: Vec<Value>,
    finish: String,
    usage: Usage,
    model: String,
    saw_completed: bool,
}
impl ResponsesAcc {
    fn has_output(&self) -> bool {
        !self.text.is_empty() || !self.frags.is_empty()
    }
    fn frag_mut(&mut self, key: &str) -> &mut ToolFrag {
        if !self.frags.contains_key(key) {
            self.frag_order.push(key.to_string());
        }
        self.frags.entry(key.to_string()).or_default()
    }
    fn absorb_output_item(&mut self, item: &Value, on_delta: &mut dyn FnMut(&str)) {
        match item.get("type").and_then(|t| t.as_str()).unwrap_or("") {
            "reasoning" => {
                if !self.reasoning_items.iter().any(|r| r == item) {
                    self.reasoning_items.push(item.clone());
                }
            }
            "function_call" => {
                let key = item
                    .get("id")
                    .and_then(|i| i.as_str())
                    .or_else(|| item.get("call_id").and_then(|i| i.as_str()))
                    .unwrap_or("fc")
                    .to_string();
                let frag = self.frag_mut(&key);
                if let Some(cid) = item.get("call_id").and_then(|i| i.as_str()) {
                    frag.id = cid.into();
                }
                if let Some(n) = item.get("name").and_then(|n| n.as_str()) {
                    frag.name = n.into();
                }
                if let Some(a) = item.get("arguments").and_then(|a| a.as_str()) {
                    if a.len() >= frag.args.len() {
                        frag.args = a.into();
                    }
                }
            }
            "message" if self.text.is_empty() => {
                if let Some(parts) = item.get("content").and_then(|c| c.as_array()) {
                    for p in parts {
                        if let Some(t) = p.get("text").and_then(|t| t.as_str()) {
                            self.text.push_str(t);
                            on_delta(t);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    fn feed_line(
        &mut self,
        data: &str,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<(), ProviderError> {
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            return Ok(());
        }
        let v: Value = serde_json::from_str(data).map_err(|e| {
            let mut err = pure_err(
                "PROVIDER_MALFORMED",
                format!("event stream responses bukan JSON: {}", e),
                true,
                Some("gateway mengembalikan stream rusak; matikan streaming atau periksa base URL"),
            );
            err.partial_output = self.has_output();
            err
        })?;
        self.feed_value(&v, on_delta)
    }
    fn feed_value(
        &mut self,
        v: &Value,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<(), ProviderError> {
        let typ = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match typ {
            "response.output_text.delta" => {
                if let Some(d) = v.get("delta").and_then(|d| d.as_str()) {
                    if !d.is_empty() {
                        self.text.push_str(d);
                        on_delta(d);
                    }
                }
            }
            "response.function_call_arguments.delta" => {
                let key = v
                    .get("item_id")
                    .and_then(|i| i.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| {
                        format!(
                            "idx{}",
                            v.get("output_index").and_then(|i| i.as_u64()).unwrap_or(0)
                        )
                    });
                if let Some(d) = v.get("delta").and_then(|d| d.as_str()) {
                    self.frag_mut(&key).args.push_str(d);
                }
            }
            "response.function_call_arguments.done" => {
                let key = v
                    .get("item_id")
                    .and_then(|i| i.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| {
                        format!(
                            "idx{}",
                            v.get("output_index").and_then(|i| i.as_u64()).unwrap_or(0)
                        )
                    });
                if let Some(a) = v.get("arguments").and_then(|a| a.as_str()) {
                    let frag = self.frag_mut(&key);
                    if a.len() >= frag.args.len() {
                        frag.args = a.into();
                    }
                }
            }
            "response.output_item.added" | "response.output_item.done" => {
                if let Some(item) = v.get("item") {
                    // teks message hanya diambil dari item.done agar tidak dobel
                    // dengan delta; reasoning/function_call aman dari keduanya.
                    if typ == "response.output_item.done"
                        || item.get("type").and_then(|t| t.as_str()) != Some("message")
                    {
                        self.absorb_output_item(item, on_delta);
                    }
                }
            }
            "response.completed" | "response.incomplete" => {
                self.saw_completed = true;
                if let Some(r) = v.get("response") {
                    self.absorb_response(r, on_delta);
                }
            }
            "response.failed" | "error" => {
                let e = v
                    .get("response")
                    .and_then(|r| r.get("error"))
                    .or_else(|| v.get("error"))
                    .cloned()
                    .unwrap_or_else(|| v.clone());
                let msg = e
                    .get("message")
                    .and_then(|m| m.as_str())
                    .or_else(|| v.get("message").and_then(|m| m.as_str()))
                    .unwrap_or("respons gagal di provider");
                let code = e
                    .get("code")
                    .map(|c| {
                        c.as_str()
                            .map(|s| s.into())
                            .unwrap_or_else(|| c.to_string())
                    })
                    .or_else(|| {
                        v.get("code").map(|c| {
                            c.as_str()
                                .map(|s| s.into())
                                .unwrap_or_else(|| c.to_string())
                        })
                    })
                    .unwrap_or_default();
                return Err(classify_stream_error(msg, &code, typ, self.has_output()));
            }
            _ => {} // event lain (created, in_progress, part added, ...) diabaikan
        }
        Ok(())
    }
    fn absorb_response(&mut self, r: &Value, on_delta: &mut dyn FnMut(&str)) {
        if let Some(m) = r.get("model").and_then(|m| m.as_str()) {
            self.model = m.into();
        }
        self.usage = usage_from(
            r.get("usage"),
            &["input_tokens", "prompt_tokens"],
            &["output_tokens", "completion_tokens"],
        );
        let status = r.get("status").and_then(|s| s.as_str()).unwrap_or("");
        if status == "incomplete" {
            self.finish = r
                .get("incomplete_details")
                .and_then(|d| d.get("reason"))
                .and_then(|x| x.as_str())
                .unwrap_or("length")
                .into();
        } else if !status.is_empty() {
            self.finish = status.into();
        }
        if let Some(output) = r.get("output").and_then(|o| o.as_array()) {
            for item in output {
                self.absorb_output_item(item, on_delta);
            }
        }
        if self.text.is_empty() {
            if let Some(t) = r.get("output_text").and_then(|t| t.as_str()) {
                if !t.is_empty() {
                    self.text.push_str(t);
                    on_delta(t);
                }
            }
        }
    }
    fn finalize(
        self,
        provider: &str,
        fallback_model: &str,
    ) -> Result<ProviderResponse, ProviderError> {
        let mut tool_calls = Vec::new();
        for key in &self.frag_order {
            if let Some(frag) = self.frags.get(key) {
                if frag.name.is_empty() && frag.args.trim().is_empty() {
                    continue;
                }
                tool_calls.push(ToolCall {
                    id: if frag.id.is_empty() {
                        util::new_id("call")
                    } else {
                        frag.id.clone()
                    },
                    name: frag.name.clone(),
                    arguments: parse_tool_args(&frag.args, &frag.name)?,
                });
            }
        }
        let finish = normalize_finish(&self.finish, !tool_calls.is_empty());
        Ok(ProviderResponse {
            text: self.text,
            tool_calls,
            finish_reason: finish,
            usage: self.usage,
            opaque: if self.reasoning_items.is_empty() {
                None
            } else {
                Some(json!({"responses_items": self.reasoning_items}))
            },
            model: if self.model.is_empty() {
                fallback_model.into()
            } else {
                self.model
            },
            provider: provider.into(),
        })
    }
}

fn parse_responses_response(
    v: &Value,
    provider: &str,
    fallback_model: &str,
    on_delta: &mut dyn FnMut(&str),
) -> Result<ProviderResponse, ProviderError> {
    if let Some(e) = v.get("error") {
        if !e.is_null() {
            let msg = e
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("error provider");
            let code = e
                .get("code")
                .map(|c| {
                    c.as_str()
                        .map(|s| s.into())
                        .unwrap_or_else(|| c.to_string())
                })
                .unwrap_or_default();
            return Err(classify_stream_error(msg, &code, "", false));
        }
    }
    if v.get("output").is_none() && v.get("output_text").is_none() {
        return Err(pure_err(
            "PROVIDER_MALFORMED",
            format!(
                "respons tanpa output: {}",
                util::truncate(&v.to_string(), 240)
            ),
            true,
            Some("periksa protokol/base URL; respons tidak berbentuk OpenAI Responses"),
        ));
    }
    let mut acc = ResponsesAcc::default();
    acc.absorb_response(v, on_delta);
    acc.finalize(provider, fallback_model)
}

fn chat_responses(
    req: &Req,
    messages: &[ChatMessage],
    tools: &[ToolDef],
    on_delta: &mut dyn FnMut(&str),
    tool_choice: Option<&str>,
    streaming: bool,
) -> Result<ProviderResponse, ProviderError> {
    let endpoint = "POST /responses";
    let base = req.base(endpoint)?;
    req.require_model(endpoint)?;
    let url = format!("{}/responses", base);
    let body = build_responses_body(req.cfg, messages, tools, streaming, tool_choice);
    let resp = req.post_json(&url, &body, endpoint)?;
    if !streaming || is_json_response(&resp) {
        let v = req.read_json(resp, endpoint)?;
        return parse_responses_response(&v, &req.cfg.name, &req.cfg.model, on_delta)
            .map_err(|e| req.fail(e, endpoint));
    }
    let mut acc = ResponsesAcc::default();
    {
        let acc_ref = std::cell::RefCell::new(&mut acc);
        read_sse(
            req,
            resp,
            endpoint,
            &|| acc_ref.borrow().has_output(),
            |_ev, data| acc_ref.borrow_mut().feed_line(data, on_delta),
        )?;
    }
    acc.finalize(&req.cfg.name, &req.cfg.model)
        .map_err(|e| req.fail(e, endpoint))
}

// ---------------------------------------------------------------------------
// Anthropic Messages
// ---------------------------------------------------------------------------

fn build_anthropic_body(
    cfg: &ProviderCfg,
    messages: &[ChatMessage],
    tools: &[ToolDef],
    streaming: bool,
    tool_choice: Option<&str>,
) -> Value {
    let mut system_parts: Vec<String> = Vec::new();
    // (role, blocks) lalu gabung role berurutan yang sama: Anthropic mewajibkan
    // user/assistant bergantian, tool_result hidup di pesan user.
    let mut turns: Vec<(String, Vec<Value>)> = Vec::new();
    let push_turn = |role: &str, blocks: Vec<Value>, turns: &mut Vec<(String, Vec<Value>)>| {
        if blocks.is_empty() {
            return;
        }
        if let Some((r, b)) = turns.last_mut() {
            if r == role {
                b.extend(blocks);
                return;
            }
        }
        turns.push((role.to_string(), blocks));
    };
    for m in messages {
        match m.role {
            Role::System => system_parts.push(m.content.clone()),
            Role::User => {
                let mut blocks: Vec<Value> = Vec::new();
                if vision_enabled(cfg) {
                    for img in &m.images {
                        if let Some((mime, data)) = parse_data_url(img) {
                            blocks.push(json!({"type": "image", "source":
                                {"type": "base64", "media_type": mime, "data": data}}));
                        } else if img.starts_with("http") {
                            blocks.push(json!({"type": "image", "source":
                                {"type": "url", "url": img}}));
                        }
                    }
                }
                if !m.content.is_empty() || blocks.is_empty() {
                    blocks.push(json!({"type": "text", "text": m.content}));
                }
                push_turn("user", blocks, &mut turns);
            }
            Role::Assistant => {
                if let Some(blocks) = m
                    .opaque
                    .as_ref()
                    .and_then(|o| o.get("anthropic_content"))
                    .and_then(|b| b.as_array())
                {
                    push_turn("assistant", blocks.clone(), &mut turns);
                    continue;
                }
                let mut blocks: Vec<Value> = Vec::new();
                // Blok thinking + signature opaque dikembalikan verbatim, di depan.
                if let Some(thinking) = m
                    .opaque
                    .as_ref()
                    .and_then(|o| o.get("anthropic_thinking"))
                    .and_then(|t| t.as_array())
                {
                    for b in thinking {
                        blocks.push(b.clone());
                    }
                }
                if !m.content.is_empty() {
                    blocks.push(json!({"type": "text", "text": m.content}));
                }
                for c in &m.tool_calls {
                    let input = if c.arguments.is_object() {
                        c.arguments.clone()
                    } else {
                        json!({"value": c.arguments})
                    };
                    blocks.push(json!({"type": "tool_use", "id": c.id,
                        "name": c.name, "input": input}));
                }
                if blocks.is_empty() {
                    blocks.push(json!({"type": "text", "text": ""}));
                }
                push_turn("assistant", blocks, &mut turns);
            }
            Role::Tool => {
                let is_error = m.content.starts_with("ERROR") || m.content.starts_with("Error:");
                let mut block = json!({"type": "tool_result",
                    "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
                    "content": m.content});
                if is_error {
                    block["is_error"] = json!(true);
                }
                push_turn("user", vec![block], &mut turns);
            }
        }
    }
    let msgs: Vec<Value> = turns
        .into_iter()
        .map(|(role, blocks)| json!({"role": role, "content": blocks}))
        .collect();
    let max_tokens = quirk_u64(cfg, "max_tokens").unwrap_or(8192);
    let mut body = json!({"model": cfg.model, "max_tokens": max_tokens,
        "messages": msgs, "stream": streaming});
    if !system_parts.is_empty() {
        body["system"] = json!(system_parts.join("\n\n"));
    }
    if tools_enabled(cfg, tools) {
        body["tools"] = Value::Array(
            tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name, "description": t.description,
                        "input_schema": tool_parameters(t, false)
                    })
                })
                .collect(),
        );
        body["tool_choice"] = match tool_choice {
            Some(name) => json!({"type": "tool", "name": name}),
            None => json!({"type": "auto"}),
        };
    }
    if let Some(t) = quirk_f64(cfg, "temperature") {
        body["temperature"] = json!(t);
    }
    body
}

#[derive(Default)]
struct AnthropicBlock {
    kind: String, // text|thinking|redacted_thinking|tool_use
    text: String,
    thinking: String,
    signature: String,
    raw: Value, // blok apa adanya dari content_block_start
    tool_id: String,
    tool_name: String,
    tool_input_start: Value,
    partial_json: String,
}

#[derive(Default)]
struct AnthropicAcc {
    text: String,
    blocks: BTreeMap<usize, AnthropicBlock>,
    finish: String,
    usage: Usage,
    model: String,
}
impl AnthropicAcc {
    fn has_output(&self) -> bool {
        !self.text.is_empty() || self.blocks.values().any(|b| b.kind == "tool_use")
    }
    fn absorb_usage(&mut self, u: &Value, is_start: bool) {
        let input = u.get("input_tokens").and_then(|x| x.as_u64()).unwrap_or(0)
            + u.get("cache_read_input_tokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0)
            + u.get("cache_creation_input_tokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
        if is_start || input > 0 {
            self.usage.input_tokens = input;
        }
        if let Some(o) = u.get("output_tokens").and_then(|x| x.as_u64()) {
            self.usage.output_tokens = o;
        }
    }
    fn feed(
        &mut self,
        event: &str,
        data: &str,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<(), ProviderError> {
        let data = data.trim();
        if data.is_empty() {
            return Ok(());
        }
        let v: Value = serde_json::from_str(data).map_err(|e| {
            let mut err = pure_err(
                "PROVIDER_MALFORMED",
                format!("event stream anthropic bukan JSON: {}", e),
                true,
                Some("gateway mengembalikan stream rusak; matikan streaming atau periksa base URL"),
            );
            err.partial_output = self.has_output();
            err
        })?;
        let typ = if event.is_empty() {
            v.get("type")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .to_string()
        } else {
            event.to_string()
        };
        match typ.as_str() {
            "message_start" => {
                if let Some(m) = v.get("message") {
                    if let Some(model) = m.get("model").and_then(|x| x.as_str()) {
                        self.model = model.into();
                    }
                    if let Some(u) = m.get("usage") {
                        self.absorb_usage(u, true);
                    }
                }
            }
            "content_block_start" => {
                let idx = v.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
                if let Some(cb) = v.get("content_block") {
                    let kind = cb
                        .get("type")
                        .and_then(|t| t.as_str())
                        .unwrap_or("")
                        .to_string();
                    let mut block = AnthropicBlock {
                        kind: kind.clone(),
                        raw: cb.clone(),
                        text: cb.get("text").and_then(|t| t.as_str()).unwrap_or("").into(),
                        thinking: cb
                            .get("thinking")
                            .and_then(|t| t.as_str())
                            .unwrap_or("")
                            .into(),
                        signature: cb
                            .get("signature")
                            .and_then(|t| t.as_str())
                            .unwrap_or("")
                            .into(),
                        tool_id: cb.get("id").and_then(|t| t.as_str()).unwrap_or("").into(),
                        tool_name: cb.get("name").and_then(|t| t.as_str()).unwrap_or("").into(),
                        tool_input_start: cb.get("input").cloned().unwrap_or_else(|| json!({})),
                        partial_json: String::new(),
                    };
                    if kind == "text" && !block.text.is_empty() {
                        self.text.push_str(&block.text);
                        on_delta(&block.text.clone());
                    }
                    block.text = if kind == "text" {
                        block.text
                    } else {
                        String::new()
                    };
                    self.blocks.insert(idx, block);
                }
            }
            "content_block_delta" => {
                let idx = v.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
                if let Some(delta) = v.get("delta") {
                    match delta.get("type").and_then(|t| t.as_str()).unwrap_or("") {
                        "text_delta" => {
                            if let Some(t) = delta.get("text").and_then(|t| t.as_str()) {
                                if !t.is_empty() {
                                    self.text.push_str(t);
                                    on_delta(t);
                                    self.blocks.entry(idx).or_default().text.push_str(t);
                                }
                            }
                        }
                        "input_json_delta" => {
                            if let Some(p) = delta.get("partial_json").and_then(|p| p.as_str()) {
                                self.blocks.entry(idx).or_default().partial_json.push_str(p);
                            }
                        }
                        "thinking_delta" => {
                            if let Some(t) = delta.get("thinking").and_then(|t| t.as_str()) {
                                self.blocks.entry(idx).or_default().thinking.push_str(t);
                            }
                        }
                        "signature_delta" => {
                            if let Some(s) = delta.get("signature").and_then(|s| s.as_str()) {
                                self.blocks.entry(idx).or_default().signature.push_str(s);
                            }
                        }
                        _ => {}
                    }
                }
            }
            "message_delta" => {
                if let Some(sr) = v
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(|s| s.as_str())
                {
                    self.finish = sr.into();
                }
                if let Some(u) = v.get("usage") {
                    self.absorb_usage(u, false);
                }
            }
            "error" => {
                let e = v.get("error").cloned().unwrap_or_else(|| json!({}));
                let msg = e
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("error anthropic");
                let typ2 = e.get("type").and_then(|t| t.as_str()).unwrap_or("");
                return Err(classify_stream_error(msg, "", typ2, self.has_output()));
            }
            _ => {} // ping, content_block_stop, message_stop: tidak ada aksi
        }
        Ok(())
    }
    fn finalize(
        self,
        provider: &str,
        fallback_model: &str,
    ) -> Result<ProviderResponse, ProviderError> {
        let mut tool_calls = Vec::new();
        let mut thinking_blocks: Vec<Value> = Vec::new();
        for block in self.blocks.values() {
            match block.kind.as_str() {
                "tool_use" => {
                    let arguments = if block.partial_json.trim().is_empty() {
                        block.tool_input_start.clone()
                    } else {
                        parse_tool_args(&block.partial_json, &block.tool_name)?
                    };
                    tool_calls.push(ToolCall {
                        id: if block.tool_id.is_empty() {
                            util::new_id("toolu")
                        } else {
                            block.tool_id.clone()
                        },
                        name: block.tool_name.clone(),
                        arguments,
                    });
                }
                "thinking" => {
                    // Signature opaque: blok direkonstruksi persis untuk dikembalikan.
                    thinking_blocks.push(json!({"type": "thinking",
                        "thinking": block.thinking, "signature": block.signature}));
                }
                "redacted_thinking" => thinking_blocks.push(block.raw.clone()),
                _ => {}
            }
        }
        let finish = normalize_finish(&self.finish, !tool_calls.is_empty());
        Ok(ProviderResponse {
            text: self.text,
            tool_calls,
            finish_reason: finish,
            usage: self.usage,
            opaque: if thinking_blocks.is_empty() {
                None
            } else {
                Some(json!({"anthropic_thinking": thinking_blocks}))
            },
            model: if self.model.is_empty() {
                fallback_model.into()
            } else {
                self.model
            },
            provider: provider.into(),
        })
    }
}

fn parse_anthropic_response(
    v: &Value,
    provider: &str,
    fallback_model: &str,
) -> Result<ProviderResponse, ProviderError> {
    if let Some(e) = v.get("error") {
        if !e.is_null() {
            let msg = e
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("error anthropic");
            let typ = e.get("type").and_then(|t| t.as_str()).unwrap_or("");
            return Err(classify_stream_error(msg, "", typ, false));
        }
    }
    let content = v.get("content").and_then(|c| c.as_array()).ok_or_else(|| {
        pure_err(
            "PROVIDER_MALFORMED",
            format!(
                "respons anthropic tanpa content blocks: {}",
                util::truncate(&v.to_string(), 240)
            ),
            true,
            Some("periksa protokol/base URL; respons tidak berbentuk Anthropic Messages"),
        )
    })?;
    let mut acc = AnthropicAcc {
        model: v.get("model").and_then(|m| m.as_str()).unwrap_or("").into(),
        finish: v
            .get("stop_reason")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .into(),
        ..Default::default()
    };
    if let Some(u) = v.get("usage") {
        acc.absorb_usage(u, true);
    }
    for (i, block) in content.iter().enumerate() {
        let kind = block
            .get("type")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string();
        if kind == "text" {
            if let Some(t) = block.get("text").and_then(|t| t.as_str()) {
                acc.text.push_str(t);
            }
        }
        acc.blocks.insert(
            i,
            AnthropicBlock {
                kind,
                raw: block.clone(),
                text: block
                    .get("text")
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .into(),
                thinking: block
                    .get("thinking")
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .into(),
                signature: block
                    .get("signature")
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .into(),
                tool_id: block
                    .get("id")
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .into(),
                tool_name: block
                    .get("name")
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .into(),
                tool_input_start: block.get("input").cloned().unwrap_or_else(|| json!({})),
                partial_json: String::new(),
            },
        );
    }
    acc.finalize(provider, fallback_model)
}

fn chat_anthropic(
    req: &Req,
    messages: &[ChatMessage],
    tools: &[ToolDef],
    on_delta: &mut dyn FnMut(&str),
    tool_choice: Option<&str>,
    streaming: bool,
) -> Result<ProviderResponse, ProviderError> {
    let endpoint = "POST /messages";
    let base = req.base(endpoint)?;
    req.require_model(endpoint)?;
    let url = format!("{}/messages", base);
    let body = build_anthropic_body(req.cfg, messages, tools, streaming, tool_choice);
    let resp = req.post_json(&url, &body, endpoint)?;
    if !streaming || is_json_response(&resp) {
        let v = req.read_json(resp, endpoint)?;
        let out = parse_anthropic_response(&v, &req.cfg.name, &req.cfg.model)
            .map_err(|e| req.fail(e, endpoint))?;
        if !out.text.is_empty() {
            on_delta(&out.text);
        }
        return Ok(out);
    }
    let mut acc = AnthropicAcc::default();
    {
        let acc_ref = std::cell::RefCell::new(&mut acc);
        read_sse(
            req,
            resp,
            endpoint,
            &|| acc_ref.borrow().has_output(),
            |ev, data| acc_ref.borrow_mut().feed(ev, data, on_delta),
        )?;
    }
    acc.finalize(&req.cfg.name, &req.cfg.model)
        .map_err(|e| req.fail(e, endpoint))
}

// ---------------------------------------------------------------------------
// Gemini generateContent
// ---------------------------------------------------------------------------

fn gemini_model_id(model: &str) -> &str {
    model.strip_prefix("models/").unwrap_or(model)
}
/// URL Gemini dengan key di query (sesuai API). URL ini tidak pernah dilog.
fn gemini_url(req: &Req, base: &str, path: &str, extra_query: &str) -> String {
    let mut url = format!("{}{}", base, path);
    let mut sep = '?';
    if !extra_query.is_empty() {
        url.push_str(&format!("{}{}", sep, extra_query));
        sep = '&';
    }
    if let Some(k) = req.api_key {
        url.push_str(&format!("{}key={}", sep, pct_encode(k)));
    }
    url
}

fn build_gemini_body(
    cfg: &ProviderCfg,
    messages: &[ChatMessage],
    tools: &[ToolDef],
    tool_choice: Option<&str>,
) -> Value {
    let mut system_parts: Vec<String> = Vec::new();
    let mut contents: Vec<Value> = Vec::new();
    // nama tool per tool_call_id untuk functionResponse
    let mut id_to_name: BTreeMap<String, String> = BTreeMap::new();
    for m in messages {
        for c in &m.tool_calls {
            id_to_name.insert(c.id.clone(), c.name.clone());
        }
    }
    for m in messages {
        match m.role {
            Role::System => system_parts.push(m.content.clone()),
            Role::User => {
                let mut parts: Vec<Value> = Vec::new();
                if !m.content.is_empty() || m.images.is_empty() {
                    parts.push(json!({"text": m.content}));
                }
                if vision_enabled(cfg) {
                    for img in &m.images {
                        if let Some((mime, data)) = parse_data_url(img) {
                            parts.push(json!({"inlineData": {"mimeType": mime, "data": data}}));
                        } else if img.starts_with("http") {
                            parts.push(
                                json!({"fileData": {"fileUri": img, "mimeType": "image/jpeg"}}),
                            );
                        }
                    }
                }
                contents.push(json!({"role": "user", "parts": parts}));
            }
            Role::Assistant => {
                // Parts verbatim dari respons sebelumnya: functionCall +
                // thoughtSignature wajib dikembalikan persis seperti diterima.
                if let Some(parts) = m
                    .opaque
                    .as_ref()
                    .and_then(|o| o.get("gemini_parts"))
                    .and_then(|p| p.as_array())
                {
                    if !parts.is_empty() {
                        contents.push(json!({"role": "model", "parts": parts}));
                        continue;
                    }
                }
                let mut parts: Vec<Value> = Vec::new();
                if !m.content.is_empty() {
                    parts.push(json!({"text": m.content}));
                }
                let sigs = m.opaque.as_ref().and_then(|o| o.get("thought_signatures"));
                let single_sig = m
                    .opaque
                    .as_ref()
                    .and_then(|o| o.get("thoughtSignature"))
                    .and_then(|s| s.as_str());
                for (i, c) in m.tool_calls.iter().enumerate() {
                    let mut part = json!({"functionCall": {"name": c.name, "args": c.arguments}});
                    let sig = sigs
                        .and_then(|s| s.get(&c.id))
                        .and_then(|s| s.as_str())
                        .or(if i == 0 { single_sig } else { None });
                    if let Some(sig) = sig {
                        part["thoughtSignature"] = json!(sig);
                    }
                    parts.push(part);
                }
                if parts.is_empty() {
                    parts.push(json!({"text": ""}));
                }
                contents.push(json!({"role": "model", "parts": parts}));
            }
            Role::Tool => {
                let name = m
                    .name
                    .clone()
                    .or_else(|| {
                        m.tool_call_id
                            .as_ref()
                            .and_then(|id| id_to_name.get(id).cloned())
                    })
                    .unwrap_or_else(|| "tool".into());
                let response = match serde_json::from_str::<Value>(&m.content) {
                    Ok(Value::Object(mut o)) => {
                        o.entry("output".to_string())
                            .or_insert_with(|| json!(m.content));
                        Value::Object(o)
                    }
                    Ok(other) => json!({"output": m.content, "result": other}),
                    Err(_) => json!({"output": m.content, "result": m.content}),
                };
                contents.push(json!({"role": "user", "parts": [
                    {"functionResponse": {"name": name, "response": response}}
                ]}));
            }
        }
    }
    let mut body = json!({"contents": contents});
    if !system_parts.is_empty() {
        body["systemInstruction"] = json!({"parts": [{"text": system_parts.join("\n\n")}]});
    }
    if tools_enabled(cfg, tools) {
        let decls: Vec<Value> = tools
            .iter()
            .map(|t| {
                let params = tool_parameters(t, true);
                let mut decl = json!({"name": t.name, "description": t.description});
                let has_props = params
                    .get("properties")
                    .and_then(|p| p.as_object())
                    .map(|o| !o.is_empty())
                    .unwrap_or(false);
                if has_props {
                    decl["parameters"] = params;
                }
                decl
            })
            .collect();
        body["tools"] = json!([{"functionDeclarations": decls}]);
        body["toolConfig"] = match tool_choice {
            Some(name) => json!({"functionCallingConfig":
                {"mode": "ANY", "allowedFunctionNames": [name]}}),
            None => json!({"functionCallingConfig": {"mode": "AUTO"}}),
        };
    }
    let mut gen = Map::new();
    if let Some(t) = quirk_f64(cfg, "temperature") {
        gen.insert("temperature".into(), json!(t));
    }
    if let Some(n) = quirk_u64(cfg, "max_output_tokens").or_else(|| quirk_u64(cfg, "max_tokens")) {
        gen.insert("maxOutputTokens".into(), json!(n));
    }
    if !gen.is_empty() {
        body["generationConfig"] = Value::Object(gen);
    }
    body
}

#[derive(Default)]
struct GeminiAcc {
    text: String,
    parts: Vec<Value>, // parts model verbatim (untuk opaque round-trip)
    tool_calls: Vec<ToolCall>,
    signatures: BTreeMap<String, String>,
    finish: String,
    usage: Usage,
    model: String,
}
impl GeminiAcc {
    fn has_output(&self) -> bool {
        !self.text.is_empty() || !self.tool_calls.is_empty()
    }
    fn feed_value(
        &mut self,
        v: &Value,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<(), ProviderError> {
        if let Some(e) = v.get("error") {
            if !e.is_null() {
                let msg = e
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("error gemini");
                let code = e
                    .get("code")
                    .map(|c| {
                        c.as_str()
                            .map(|s| s.into())
                            .unwrap_or_else(|| c.to_string())
                    })
                    .unwrap_or_default();
                let status = e.get("status").and_then(|s| s.as_str()).unwrap_or("");
                return Err(classify_stream_error(msg, &code, status, self.has_output()));
            }
        }
        if let Some(m) = v.get("modelVersion").and_then(|m| m.as_str()) {
            self.model = m.into();
        }
        if let Some(u) = v.get("usageMetadata") {
            self.usage = Usage {
                input_tokens: u
                    .get("promptTokenCount")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0),
                output_tokens: u
                    .get("candidatesTokenCount")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0)
                    + u.get("thoughtsTokenCount")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0),
            };
        }
        if let Some(block) = v
            .get("promptFeedback")
            .and_then(|p| p.get("blockReason"))
            .and_then(|b| b.as_str())
        {
            let mut e = pure_err(
                "PROVIDER_CONTENT_BLOCKED",
                format!("prompt diblokir filter Gemini: {}", block),
                false,
                Some("ubah rumusan permintaan; filter keamanan provider menolak isi ini"),
            );
            e.partial_output = self.has_output();
            return Err(e);
        }
        let candidate = v
            .get("candidates")
            .and_then(|c| c.as_array())
            .and_then(|a| a.first());
        if let Some(cand) = candidate {
            if let Some(fr) = cand.get("finishReason").and_then(|f| f.as_str()) {
                self.finish = fr.into();
            }
            if let Some(parts) = cand
                .get("content")
                .and_then(|c| c.get("parts"))
                .and_then(|p| p.as_array())
            {
                for part in parts {
                    self.absorb_part(part, on_delta);
                }
            }
        }
        Ok(())
    }
    fn absorb_part(&mut self, part: &Value, on_delta: &mut dyn FnMut(&str)) {
        let is_thought = part
            .get("thought")
            .and_then(|t| t.as_bool())
            .unwrap_or(false);
        if let Some(fc) = part.get("functionCall") {
            let name = fc
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or("")
                .to_string();
            let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
            let id = util::new_id("call");
            if let Some(sig) = part.get("thoughtSignature").and_then(|s| s.as_str()) {
                self.signatures.insert(id.clone(), sig.into());
            }
            self.tool_calls.push(ToolCall {
                id,
                name,
                arguments: args,
            });
            self.parts.push(part.clone());
            return;
        }
        if let Some(t) = part.get("text").and_then(|t| t.as_str()) {
            if is_thought {
                // teks pikiran tidak ditampilkan; part disimpan verbatim saja
                self.parts.push(part.clone());
                return;
            }
            if !t.is_empty() {
                self.text.push_str(t);
                on_delta(t);
            }
            // gabung part teks berurutan tanpa signature agar opaque ringkas;
            // part bersignature selalu dipertahankan apa adanya
            let has_sig = part.get("thoughtSignature").is_some();
            if !has_sig {
                if let Some(last) = self.parts.last_mut() {
                    let last_is_plain_text = last.get("text").is_some()
                        && last.get("thoughtSignature").is_none()
                        && last.get("thought").is_none();
                    if last_is_plain_text {
                        let merged = format!(
                            "{}{}",
                            last.get("text").and_then(|x| x.as_str()).unwrap_or(""),
                            t
                        );
                        *last = json!({"text": merged});
                        return;
                    }
                }
            }
            self.parts.push(part.clone());
            return;
        }
        // part lain (inlineData hasil model, executableCode, ...) verbatim
        self.parts.push(part.clone());
    }
    fn feed_line(
        &mut self,
        data: &str,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<(), ProviderError> {
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            return Ok(());
        }
        let v: Value = serde_json::from_str(data).map_err(|e| {
            let mut err = pure_err(
                "PROVIDER_MALFORMED",
                format!("chunk stream gemini bukan JSON: {}", e),
                true,
                Some("gateway mengembalikan stream rusak; matikan streaming atau periksa base URL"),
            );
            err.partial_output = self.has_output();
            err
        })?;
        self.feed_value(&v, on_delta)
    }
    fn finalize(self, provider: &str, fallback_model: &str) -> ProviderResponse {
        let finish = normalize_finish(&self.finish, !self.tool_calls.is_empty());
        let mut opaque = Map::new();
        if !self.parts.is_empty() {
            opaque.insert("gemini_parts".into(), Value::Array(self.parts));
        }
        if !self.signatures.is_empty() {
            opaque.insert(
                "thought_signatures".into(),
                Value::Object(
                    self.signatures
                        .into_iter()
                        .map(|(k, v)| (k, json!(v)))
                        .collect(),
                ),
            );
        }
        ProviderResponse {
            text: self.text,
            tool_calls: self.tool_calls,
            finish_reason: finish,
            usage: self.usage,
            opaque: if opaque.is_empty() {
                None
            } else {
                Some(Value::Object(opaque))
            },
            model: if self.model.is_empty() {
                fallback_model.into()
            } else {
                self.model
            },
            provider: provider.into(),
        }
    }
}

fn parse_gemini_response(
    v: &Value,
    provider: &str,
    fallback_model: &str,
    on_delta: &mut dyn FnMut(&str),
) -> Result<ProviderResponse, ProviderError> {
    if v.get("candidates").is_none()
        && v.get("error").is_none()
        && v.get("promptFeedback").is_none()
    {
        return Err(pure_err(
            "PROVIDER_MALFORMED",
            format!(
                "respons gemini tanpa candidates: {}",
                util::truncate(&v.to_string(), 240)
            ),
            true,
            Some("periksa protokol/base URL; respons tidak berbentuk Gemini generateContent"),
        ));
    }
    let mut acc = GeminiAcc::default();
    acc.feed_value(v, on_delta)?;
    Ok(acc.finalize(provider, fallback_model))
}

fn chat_gemini(
    req: &Req,
    messages: &[ChatMessage],
    tools: &[ToolDef],
    on_delta: &mut dyn FnMut(&str),
    tool_choice: Option<&str>,
    streaming: bool,
) -> Result<ProviderResponse, ProviderError> {
    let model = gemini_model_id(&req.cfg.model).to_string();
    let (endpoint, path, query) = if streaming {
        (
            "POST /models/{model}:streamGenerateContent",
            format!("/models/{}:streamGenerateContent", pct_encode(&model)),
            "alt=sse",
        )
    } else {
        (
            "POST /models/{model}:generateContent",
            format!("/models/{}:generateContent", pct_encode(&model)),
            "",
        )
    };
    let base = req.base(endpoint)?;
    req.require_model(endpoint)?;
    let url = gemini_url(req, &base, &path, query);
    let body = build_gemini_body(req.cfg, messages, tools, tool_choice);
    let resp = req.post_json(&url, &body, endpoint)?;
    if !streaming || is_json_response(&resp) {
        let v = req.read_json(resp, endpoint)?;
        return parse_gemini_response(&v, &req.cfg.name, &req.cfg.model, on_delta)
            .map_err(|e| req.fail(e, endpoint));
    }
    let mut acc = GeminiAcc::default();
    {
        let acc_ref = std::cell::RefCell::new(&mut acc);
        read_sse(
            req,
            resp,
            endpoint,
            &|| acc_ref.borrow().has_output(),
            |_ev, data| acc_ref.borrow_mut().feed_line(data, on_delta),
        )?;
    }
    Ok(acc.finalize(&req.cfg.name, &req.cfg.model))
}

// ---------------------------------------------------------------------------
// Daftar model
// ---------------------------------------------------------------------------

fn list_models_req(req: &Req) -> Result<Vec<String>, ProviderError> {
    req.register_secrets();
    let endpoint = "GET /models";
    let base = req.base(endpoint)?;
    let mut models: Vec<String> = Vec::new();
    match req.cfg.protocol.as_str() {
        "gemini-generate-content" => {
            let mut page_token = String::new();
            for _ in 0..10 {
                let query = if page_token.is_empty() {
                    "pageSize=1000".to_string()
                } else {
                    format!("pageSize=1000&pageToken={}", pct_encode(&page_token))
                };
                let url = gemini_url(req, &base, "/models", &query);
                let resp = req.get(&url, endpoint)?;
                let v = req.read_json(resp, endpoint)?;
                if let Some(arr) = v.get("models").and_then(|m| m.as_array()) {
                    for m in arr {
                        let methods = m
                            .get("supportedGenerationMethods")
                            .and_then(|x| x.as_array());
                        let supports = methods
                            .map(|a| a.iter().any(|x| x.as_str() == Some("generateContent")))
                            .unwrap_or(true);
                        if supports {
                            if let Some(name) = m.get("name").and_then(|n| n.as_str()) {
                                models.push(gemini_model_id(name).to_string());
                            }
                        }
                    }
                }
                match v.get("nextPageToken").and_then(|t| t.as_str()) {
                    Some(t) if !t.is_empty() => page_token = t.into(),
                    _ => break,
                }
            }
        }
        "anthropic-messages" => {
            let mut after_id = String::new();
            for _ in 0..10 {
                let url = if after_id.is_empty() {
                    format!("{}/models?limit=1000", base)
                } else {
                    format!(
                        "{}/models?limit=1000&after_id={}",
                        base,
                        pct_encode(&after_id)
                    )
                };
                let resp = req.get(&url, endpoint)?;
                let v = req.read_json(resp, endpoint)?;
                let mut last_id = String::new();
                if let Some(arr) = v.get("data").and_then(|d| d.as_array()) {
                    for m in arr {
                        if let Some(id) = m.get("id").and_then(|i| i.as_str()) {
                            models.push(id.into());
                            last_id = id.into();
                        }
                    }
                }
                let has_more = v.get("has_more").and_then(|h| h.as_bool()).unwrap_or(false);
                if has_more && !last_id.is_empty() {
                    after_id = last_id;
                } else {
                    break;
                }
            }
        }
        "openai-chat-completions" | "openai-responses" => {
            let url = format!("{}/models", base);
            let resp = req.get(&url, endpoint)?;
            let v = req.read_json(resp, endpoint)?;
            let arr = v
                .get("data")
                .and_then(|d| d.as_array())
                .or_else(|| v.as_array());
            if let Some(arr) = arr {
                for m in arr {
                    if let Some(id) = m.get("id").and_then(|i| i.as_str()) {
                        models.push(id.into());
                    } else if let Some(s) = m.as_str() {
                        models.push(s.into());
                    }
                }
            }
        }
        other => {
            return Err(req.fail(pure_err("PROVIDER_UNKNOWN_PROTOCOL",
                format!("protokol provider tidak dikenal: '{}'", other), false,
                Some("pilih salah satu: openai-chat-completions, openai-responses, anthropic-messages, gemini-generate-content")), endpoint));
        }
    }
    models.sort();
    models.dedup();
    Ok(models)
}

// ---------------------------------------------------------------------------
// Embedding / transkripsi / TTS
// ---------------------------------------------------------------------------

fn unsupported(req: &Req, what: &str, endpoint: &str, hint: &str) -> ProviderError {
    req.fail(
        pure_err(
            "PROVIDER_UNSUPPORTED",
            format!(
                "{} tidak didukung protokol '{}' pada profil '{}'",
                what, req.cfg.protocol, req.cfg.name
            ),
            false,
            Some(hint),
        ),
        endpoint,
    )
}

fn embed_req(req: &Req, texts: &[String]) -> Result<Vec<Vec<f32>>, ProviderError> {
    req.register_secrets();
    if texts.is_empty() {
        return Ok(vec![]);
    }
    match req.cfg.protocol.as_str() {
        "openai-chat-completions" | "openai-responses" => {
            let endpoint = "POST /embeddings";
            let base = req.base(endpoint)?;
            req.require_model(endpoint)?;
            let url = format!("{}/embeddings", base);
            let body = json!({"model": req.cfg.model, "input": texts});
            let resp = req.post_json(&url, &body, endpoint)?;
            let v = req.read_json(resp, endpoint)?;
            parse_openai_embeddings(&v, texts.len()).map_err(|e| req.fail(e, endpoint))
        }
        "gemini-generate-content" => {
            let endpoint = "POST /models/{model}:batchEmbedContents";
            let base = req.base(endpoint)?;
            req.require_model(endpoint)?;
            let model = gemini_model_id(&req.cfg.model).to_string();
            let requests: Vec<Value> = texts
                .iter()
                .map(|t| {
                    json!({
                        "model": format!("models/{}", model),
                        "content": {"parts": [{"text": t}]}
                    })
                })
                .collect();
            let path = format!("/models/{}:batchEmbedContents", pct_encode(&model));
            let url = gemini_url(req, &base, &path, "");
            let batch = req
                .post_json(&url, &json!({"requests": requests}), endpoint)
                .and_then(|resp| req.read_json(resp, endpoint))
                .and_then(|v| {
                    parse_gemini_embeddings(&v, texts.len()).map_err(|e| req.fail(e, endpoint))
                });
            match batch {
                Ok(v) => Ok(v),
                Err(e) => {
                    // Batch tidak didukung gateway/model tertentu: per teks.
                    if matches!(error_category(&e), "auth" | "quota" | "model") {
                        return Err(e);
                    }
                    LogRecord::new(
                        "warn",
                        "provider",
                        "PROVIDER_EMBED_BATCH_FALLBACK",
                        format!(
                            "batchEmbedContents gagal ({}); mengulang embed per teks",
                            e.code
                        ),
                    )
                    .field("provider", req.cfg.name.clone())
                    .retry(req.attempt)
                    .emit();
                    let mut out = Vec::with_capacity(texts.len());
                    for t in texts {
                        out.push(gemini_embed_one(req, &base, &model, t)?);
                    }
                    Ok(out)
                }
            }
        }
        _ => Err(unsupported(
            req,
            "embedding",
            "embed",
            "pakai profil provider embedding berprotokol OpenAI atau Gemini untuk peran embedding",
        )),
    }
}

fn gemini_embed_one(
    req: &Req,
    base: &str,
    model: &str,
    text: &str,
) -> Result<Vec<f32>, ProviderError> {
    let endpoint = "POST /models/{model}:embedContent";
    let path = format!("/models/{}:embedContent", pct_encode(model));
    let url = gemini_url(req, base, &path, "");
    let body = json!({"model": format!("models/{}", model),
        "content": {"parts": [{"text": text}]}});
    let resp = req.post_json(&url, &body, endpoint)?;
    let v = req.read_json(resp, endpoint)?;
    let values = v
        .get("embedding")
        .and_then(|e| e.get("values"))
        .and_then(|x| x.as_array())
        .ok_or_else(|| {
            req.fail(
                pure_err(
                    "PROVIDER_MALFORMED",
                    "respons embedContent tanpa embedding.values",
                    true,
                    Some("periksa model embedding Gemini yang dipakai"),
                ),
                endpoint,
            )
        })?;
    Ok(values
        .iter()
        .filter_map(|x| x.as_f64())
        .map(|x| x as f32)
        .collect())
}

fn parse_openai_embeddings(v: &Value, expected: usize) -> Result<Vec<Vec<f32>>, ProviderError> {
    let data = v.get("data").and_then(|d| d.as_array()).ok_or_else(|| {
        pure_err(
            "PROVIDER_MALFORMED",
            format!(
                "respons embeddings tanpa data: {}",
                util::truncate(&v.to_string(), 200)
            ),
            true,
            Some("periksa model embedding dan base URL"),
        )
    })?;
    let mut indexed: Vec<(usize, Vec<f32>)> = Vec::new();
    for (pos, item) in data.iter().enumerate() {
        let idx = item
            .get("index")
            .and_then(|i| i.as_u64())
            .unwrap_or(pos as u64) as usize;
        let emb = item
            .get("embedding")
            .and_then(|e| e.as_array())
            .ok_or_else(|| {
                pure_err(
                    "PROVIDER_MALFORMED",
                    "item embeddings tanpa array embedding",
                    true,
                    Some("periksa model embedding dan base URL"),
                )
            })?;
        indexed.push((
            idx,
            emb.iter()
                .filter_map(|x| x.as_f64())
                .map(|x| x as f32)
                .collect(),
        ));
    }
    indexed.sort_by_key(|(i, _)| *i);
    let out: Vec<Vec<f32>> = indexed.into_iter().map(|(_, e)| e).collect();
    if out.len() != expected {
        return Err(pure_err(
            "PROVIDER_MALFORMED",
            format!(
                "jumlah embedding {} tidak sama dengan jumlah teks {}",
                out.len(),
                expected
            ),
            true,
            Some("provider mengembalikan embedding tidak lengkap; coba lagi"),
        ));
    }
    Ok(out)
}

fn parse_gemini_embeddings(v: &Value, expected: usize) -> Result<Vec<Vec<f32>>, ProviderError> {
    let arr = v
        .get("embeddings")
        .and_then(|e| e.as_array())
        .ok_or_else(|| {
            pure_err(
                "PROVIDER_MALFORMED",
                format!(
                    "respons batchEmbedContents tanpa embeddings: {}",
                    util::truncate(&v.to_string(), 200)
                ),
                true,
                Some("periksa model embedding Gemini yang dipakai"),
            )
        })?;
    let out: Vec<Vec<f32>> = arr
        .iter()
        .map(|e| {
            e.get("values")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_f64())
                        .map(|x| x as f32)
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect();
    if out.len() != expected || out.iter().any(|e| e.is_empty()) {
        return Err(pure_err(
            "PROVIDER_MALFORMED",
            "embedding Gemini tidak lengkap/kosong",
            true,
            Some("provider mengembalikan embedding tidak lengkap; coba lagi"),
        ));
    }
    Ok(out)
}

fn audio_mime(filename: &str) -> &'static str {
    let lower = filename.to_lowercase();
    if lower.ends_with(".mp3") {
        "audio/mpeg"
    } else if lower.ends_with(".wav") {
        "audio/wav"
    } else if lower.ends_with(".m4a") {
        "audio/mp4"
    } else if lower.ends_with(".ogg") || lower.ends_with(".oga") {
        "audio/ogg"
    } else if lower.ends_with(".opus") {
        "audio/opus"
    } else if lower.ends_with(".flac") {
        "audio/flac"
    } else if lower.ends_with(".webm") {
        "audio/webm"
    } else {
        "application/octet-stream"
    }
}

fn transcribe_req(req: &Req, audio: &[u8], filename: &str) -> Result<String, ProviderError> {
    req.register_secrets();
    if !matches!(
        req.cfg.protocol.as_str(),
        "openai-chat-completions" | "openai-responses"
    ) {
        return Err(unsupported(
            req,
            "transkripsi",
            "POST /audio/transcriptions",
            "pakai profil provider transkripsi berprotokol OpenAI (endpoint /audio/transcriptions)",
        ));
    }
    let endpoint = "POST /audio/transcriptions";
    let base = req.base(endpoint)?;
    req.require_model(endpoint)?;
    if audio.len() > MAX_AUDIO_BYTES {
        return Err(req.fail(
            pure_err(
                "PROVIDER_BAD_REQUEST",
                format!(
                    "audio {} byte melebihi batas transkripsi {} byte",
                    audio.len(),
                    MAX_AUDIO_BYTES
                ),
                false,
                Some("potong/kompres audio sebelum transkripsi"),
            ),
            endpoint,
        ));
    }
    if audio.is_empty() {
        return Err(req.fail(
            pure_err(
                "PROVIDER_BAD_REQUEST",
                "audio kosong",
                false,
                Some("rekam/unggah audio yang berisi suara terlebih dahulu"),
            ),
            endpoint,
        ));
    }
    let safe_name: String = filename
        .chars()
        .filter(|c| !matches!(c, '"' | '\r' | '\n' | '/' | '\\'))
        .collect();
    let safe_name = if safe_name.is_empty() {
        "audio.ogg".to_string()
    } else {
        safe_name
    };
    let boundary = format!("----neko{}", util::random_hex(12));
    let mut body: Vec<u8> = Vec::with_capacity(audio.len() + 512);
    let field = |body: &mut Vec<u8>, name: &str, value: &str| {
        body.extend_from_slice(
            format!(
                "--{}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{}\r\n",
                boundary, name, value
            )
            .as_bytes(),
        );
    };
    field(&mut body, "model", &req.cfg.model);
    field(&mut body, "response_format", "json");
    if let Some(lang) = quirk_value(req.cfg, "language") {
        field(&mut body, "language", lang);
    }
    body.extend_from_slice(format!(
        "--{}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
        boundary, safe_name, audio_mime(&safe_name)).as_bytes());
    body.extend_from_slice(audio);
    body.extend_from_slice(format!("\r\n--{}--\r\n", boundary).as_bytes());
    let url = format!("{}/audio/transcriptions", base);
    let r = req.decorate(req.agent().post(&url)).set(
        "Content-Type",
        &format!("multipart/form-data; boundary={}", boundary),
    );
    let resp = req.handle(r.send_bytes(&body), endpoint)?;
    let bytes = read_capped(resp.into_reader(), MAX_JSON_BYTES)
        .map_err(|e| req.fail(stream_broken(&e, false), endpoint))?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if let Ok(v) = serde_json::from_str::<Value>(&text) {
        if let Some(t) = v.get("text").and_then(|t| t.as_str()) {
            return Ok(t.to_string());
        }
        return Err(req.fail(
            pure_err(
                "PROVIDER_MALFORMED",
                format!(
                    "respons transkripsi tanpa field text: {}",
                    util::truncate(&text, 200)
                ),
                true,
                Some("periksa model transkripsi dan format audio"),
            ),
            endpoint,
        ));
    }
    Ok(text.trim().to_string())
}

fn tts_req(req: &Req, text: &str) -> Result<Vec<u8>, ProviderError> {
    req.register_secrets();
    if !matches!(
        req.cfg.protocol.as_str(),
        "openai-chat-completions" | "openai-responses"
    ) {
        return Err(unsupported(
            req,
            "text-to-speech",
            "POST /audio/speech",
            "pakai profil provider TTS berprotokol OpenAI (endpoint /audio/speech)",
        ));
    }
    let endpoint = "POST /audio/speech";
    let base = req.base(endpoint)?;
    req.require_model(endpoint)?;
    if text.trim().is_empty() {
        return Err(req.fail(
            pure_err(
                "PROVIDER_BAD_REQUEST",
                "teks TTS kosong",
                false,
                Some("isi teks yang akan disuarakan"),
            ),
            endpoint,
        ));
    }
    let voice = quirk_value(req.cfg, "voice").unwrap_or("alloy");
    let format = quirk_value(req.cfg, "tts_format").unwrap_or("mp3");
    let url = format!("{}/audio/speech", base);
    let body = json!({"model": req.cfg.model, "input": text,
        "voice": voice, "response_format": format});
    let resp = req.post_json(&url, &body, endpoint)?;
    let bytes = read_capped(resp.into_reader(), MAX_AUDIO_BYTES)
        .map_err(|e| req.fail(stream_broken(&e, false), endpoint))?;
    if bytes.is_empty() {
        return Err(req.fail(
            pure_err(
                "PROVIDER_EMPTY_RESPONSE",
                "provider TTS mengembalikan audio kosong",
                true,
                Some("coba lagi atau periksa model/voice TTS"),
            ),
            endpoint,
        ));
    }
    Ok(bytes)
}

// ---------------------------------------------------------------------------
// Capability probe bertingkat + cache
// ---------------------------------------------------------------------------

fn cap_entry(status: &str, confidence: f64, detail: impl Into<String>, started: Instant) -> Value {
    json!({
        "status": status,               // supported|unsupported|unknown
        "confidence": confidence,       // 0.0..=1.0
        "detail": detail.into(),
        "latency_ms": started.elapsed().as_millis() as u64,
        "checked_at_ms": util::now_ms(),
    })
}
fn cap_unknown(detail: &str) -> Value {
    json!({"status": "unknown", "confidence": 0.0, "detail": detail,
           "latency_ms": 0, "checked_at_ms": util::now_ms()})
}

fn probe_tool() -> ToolDef {
    ToolDef {
        name: "probe_echo".into(),
        description: "Probe tool: echo back the given value. Always call this when asked.".into(),
        parameters: json!({"type": "object",
            "properties": {"value": {"type": "string", "description": "value to echo"}},
            "required": ["value"], "additionalProperties": false}),
        risk: "read".into(),
        idempotent: true,
    }
}
fn probe_complex_tool() -> ToolDef {
    ToolDef {
        name: "probe_complex".into(),
        description: "Probe tool with a nested schema.".into(),
        parameters: json!({"type": "object",
            "properties": {
                "item": {"type": "object",
                    "properties": {
                        "name": {"type": "string"},
                        "count": {"type": "integer", "minimum": 0},
                        "tags": {"type": "array", "items": {"type": "string"}},
                        "mode": {"type": "string", "enum": ["fast", "slow"]},
                        "note": {"type": ["string", "null"]}
                    },
                    "required": ["name", "count"], "additionalProperties": false},
                "priority": {"type": "number"}
            },
            "required": ["item"], "additionalProperties": false}),
        risk: "read".into(),
        idempotent: true,
    }
}

/// Probe kemampuan provider secara bertingkat dan cache hasilnya di
/// `capability_cache` (kunci: hash protokol+base+model+versi probe+sidik jari
/// key+deep; sidik jari hanya hash, bukan key). Hasil per kemampuan:
/// supported/unsupported/unknown + confidence + waktu cek.
/// - Dasar: koneksi/daftar model, chat, streaming, forced tool call,
///   kelanjutan hasil tool (sekalian membuktikan opaque round-trip).
/// - Deep: parallel tool calls, kelanjutan sesudah tool error, skema kompleks.
///
/// Probe memakai timeout maks 60 detik dan tanpa retry agar tidak menggantung;
/// setiap langkah yang gagal karena langkah sebelumnya ditandai unknown, bukan
/// unsupported, agar doctor tidak menyimpulkan berlebihan.
pub fn probe(
    cfg: &ProviderCfg,
    api_key: Option<&str>,
    secret_headers: &[(String, String)],
    db: &Db,
    deep: bool,
) -> Value {
    if let Some(k) = api_key {
        log::register_secret(k);
    }
    for (_, v) in secret_headers {
        log::register_secret(v);
    }
    let key_fp = api_key
        .map(|k| util::sha256_hex(k.as_bytes())[..12].to_string())
        .unwrap_or_else(|| "tanpa-key".into());
    let cache_key = util::sha256_hex(
        format!(
            "{}|{}|{}|probe-v{}|{}|{}",
            cfg.protocol,
            cfg.base_url.trim_end_matches('/'),
            cfg.model,
            PROBE_VERSION,
            key_fp,
            if deep { "deep" } else { "shallow" }
        )
        .as_bytes(),
    );
    if let Some(cached) = probe_cache_get(db, &cache_key) {
        let mut v = cached;
        v["cached"] = json!(true);
        return v;
    }

    // Konfigurasi probe: timeout dibatasi, tanpa retry, tool calling dipaksa
    // auto (probe menguji provider apa adanya, bukan setelan capability).
    let mut pcfg = cfg.clone();
    pcfg.timeout_seconds = pcfg.timeout_seconds.clamp(5, 60);
    pcfg.max_retries = 0;
    pcfg.capabilities.tool_calling = "auto".into();
    let mut caps = Map::new();
    let mut errors: Vec<Value> = Vec::new();
    let note_err = |errors: &mut Vec<Value>, step: &str, e: &ProviderError| {
        errors.push(json!({"step": step, "code": e.code,
            "category": error_category(e), "http_status": e.http_status,
            "message": util::truncate(&e.message, 300)}));
    };

    // 1) Koneksi + daftar model (kegagalan /models saja bukan bukti chat mati)
    let t0 = Instant::now();
    let req0 = Req {
        cfg: &pcfg,
        api_key,
        secret_headers,
        attempt: 0,
    };
    let models_result = list_models_req(&req0);
    let models_ok = models_result.is_ok();
    match &models_result {
        Ok(models) => {
            let listed = models
                .iter()
                .any(|m| m == gemini_model_id(&cfg.model) || m == &cfg.model);
            caps.insert(
                "models_list".into(),
                cap_entry(
                    "supported",
                    0.95,
                    format!(
                        "{} model terdaftar; model terkonfigurasi {}",
                        models.len(),
                        if listed {
                            "ada di daftar"
                        } else {
                            "TIDAK ada di daftar"
                        }
                    ),
                    t0,
                ),
            );
            caps.insert("model_listed".into(), cap_entry(
                if listed { "supported" } else { "unknown" },
                if listed { 0.95 } else { 0.4 },
                if listed { "model terkonfigurasi muncul di daftar model" }
                else { "model tidak muncul di daftar; bisa jadi alias/gateway tidak mendaftarkannya" }, t0));
        }
        Err(e) => {
            note_err(&mut errors, "models_list", e);
            caps.insert(
                "models_list".into(),
                cap_entry(
                    "unknown",
                    0.3,
                    format!("daftar model gagal ({}); chat tetap diuji", e.code),
                    t0,
                ),
            );
            caps.insert(
                "model_listed".into(),
                cap_unknown("daftar model tidak tersedia"),
            );
        }
    }

    // 2) Chat dasar non-streaming
    let mut chat_cfg = pcfg.clone();
    chat_cfg.capabilities.streaming = "false".into();
    let t0 = Instant::now();
    let chat_result = {
        let req = Req {
            cfg: &chat_cfg,
            api_key,
            secret_headers,
            attempt: 0,
        };
        let mut sink = |_: &str| {};
        chat_internal(
            &req,
            &[ChatMessage::user("Reply with exactly: OK")],
            &[],
            &mut sink,
            None,
        )
    };
    let chat_ok = chat_result.is_ok();
    match &chat_result {
        Ok(resp) => {
            caps.insert(
                "chat".into(),
                cap_entry(
                    "supported",
                    0.98,
                    format!(
                        "chat dasar menjawab ({} token masuk, {} keluar)",
                        resp.usage.input_tokens, resp.usage.output_tokens
                    ),
                    t0,
                ),
            );
            caps.insert(
                "usage_reporting".into(),
                cap_entry(
                    if resp.usage.input_tokens > 0 || resp.usage.output_tokens > 0 {
                        "supported"
                    } else {
                        "unknown"
                    },
                    if resp.usage.input_tokens > 0 {
                        0.9
                    } else {
                        0.3
                    },
                    format!(
                        "usage dilaporkan: in={} out={}",
                        resp.usage.input_tokens, resp.usage.output_tokens
                    ),
                    t0,
                ),
            );
        }
        Err(e) => {
            note_err(&mut errors, "chat", e);
            let status = match error_category(e) {
                "auth" | "model" | "config" | "unsupported" => "unsupported",
                _ => "unknown",
            };
            caps.insert(
                "chat".into(),
                cap_entry(
                    status,
                    0.8,
                    format!(
                        "chat dasar gagal: [{}] {}",
                        e.code,
                        util::truncate(&e.message, 200)
                    ),
                    t0,
                ),
            );
            caps.insert("usage_reporting".into(), cap_unknown("chat dasar gagal"));
        }
    }
    caps.insert(
        "connection".into(),
        if models_ok || chat_ok {
            cap_entry("supported", 0.98, "provider terjangkau dan merespons", t0)
        } else {
            cap_entry(
                "unknown",
                0.5,
                "provider tidak merespons daftar model maupun chat; cek jaringan/base URL/key",
                t0,
            )
        },
    );

    if !chat_ok {
        for name in [
            "streaming",
            "tool_calling",
            "tool_result_continuation",
            "opaque_roundtrip",
            "parallel_tool_calls",
            "tool_error_continuation",
            "complex_schema",
        ] {
            caps.insert(name.into(), cap_unknown("dilewati: chat dasar gagal"));
        }
    } else {
        // 3) Streaming (dipaksa true agar fallback auto tidak menutupi hasil)
        let mut stream_cfg = pcfg.clone();
        stream_cfg.capabilities.streaming = "true".into();
        let t0 = Instant::now();
        let mut delta_count = 0usize;
        let stream_result = {
            let req = Req {
                cfg: &stream_cfg,
                api_key,
                secret_headers,
                attempt: 0,
            };
            let mut count = |s: &str| {
                if !s.is_empty() {
                    delta_count += 1;
                }
            };
            chat_internal(
                &req,
                &[ChatMessage::user("Count from 1 to 5, one number per line.")],
                &[],
                &mut count,
                None,
            )
        };
        match &stream_result {
            Ok(_) if delta_count >= 2 => {
                caps.insert(
                    "streaming".into(),
                    cap_entry(
                        "supported",
                        0.95,
                        format!("streaming mengalir dalam {} delta", delta_count),
                        t0,
                    ),
                );
            }
            Ok(_) => {
                caps.insert(
                    "streaming".into(),
                    cap_entry(
                        "unknown",
                        0.4,
                        format!(
                            "respons tiba dalam {} delta; mungkin gateway men-buffer stream",
                            delta_count
                        ),
                        t0,
                    ),
                );
            }
            Err(e) => {
                note_err(&mut errors, "streaming", e);
                caps.insert(
                    "streaming".into(),
                    cap_entry(
                        "unsupported",
                        0.8,
                        format!(
                            "streaming gagal: [{}] {}",
                            e.code,
                            util::truncate(&e.message, 200)
                        ),
                        t0,
                    ),
                );
            }
        }

        // 4) Forced tool call
        let tool = probe_tool();
        let t0 = Instant::now();
        let forced_result = {
            let req = Req {
                cfg: &chat_cfg,
                api_key,
                secret_headers,
                attempt: 0,
            };
            let mut sink = |_: &str| {};
            chat_internal(&req,
                &[ChatMessage::user("Call the probe_echo tool with value exactly \"probe-42\". Do not answer with text.")],
                std::slice::from_ref(&tool), &mut sink, Some("probe_echo"))
        };
        let mut forced_call: Option<(ToolCall, Option<Value>)> = None;
        match &forced_result {
            Ok(resp) => {
                if let Some(call) = resp.tool_calls.iter().find(|c| c.name == "probe_echo") {
                    let value_ok =
                        call.arguments.get("value").and_then(|v| v.as_str()) == Some("probe-42");
                    caps.insert(
                        "tool_calling".into(),
                        cap_entry(
                            "supported",
                            if value_ok { 0.98 } else { 0.8 },
                            if value_ok {
                                "forced tool call menghasilkan probe_echo(value=probe-42)".into()
                            } else {
                                format!(
                                    "tool call keluar tetapi argumen berbeda: {}",
                                    call.arguments
                                )
                            },
                            t0,
                        ),
                    );
                    forced_call = Some((call.clone(), resp.opaque.clone()));
                } else {
                    caps.insert("tool_calling".into(), cap_entry("unsupported", 0.75,
                        "model menjawab teks walau tool call dipaksa; tool calling tidak andal di model/gateway ini", t0));
                }
            }
            Err(e) => {
                note_err(&mut errors, "tool_calling", e);
                let status = if e.code == "PROVIDER_TOOL_SCHEMA" || e.code == "PROVIDER_BAD_REQUEST"
                {
                    "unsupported"
                } else {
                    "unknown"
                };
                caps.insert(
                    "tool_calling".into(),
                    cap_entry(
                        status,
                        0.8,
                        format!(
                            "forced tool call gagal: [{}] {}",
                            e.code,
                            util::truncate(&e.message, 200)
                        ),
                        t0,
                    ),
                );
            }
        }

        // 5) Kelanjutan hasil tool + opaque round-trip (signature dikembalikan)
        match &forced_call {
            Some((call, opaque)) => {
                let mut assistant = ChatMessage::assistant("");
                assistant.tool_calls = vec![call.clone()];
                assistant.opaque = opaque.clone();
                let messages = vec![
                    ChatMessage::user("Call the probe_echo tool with value exactly \"probe-42\"."),
                    assistant,
                    ChatMessage::tool_result(&call.id, &call.name, "PROBE_RESULT_42"),
                    ChatMessage::user("Reply with exactly the code from the tool result."),
                ];
                let t0 = Instant::now();
                let cont_result = {
                    let req = Req {
                        cfg: &chat_cfg,
                        api_key,
                        secret_headers,
                        attempt: 0,
                    };
                    let mut sink = |_: &str| {};
                    chat_internal(
                        &req,
                        &messages,
                        std::slice::from_ref(&tool),
                        &mut sink,
                        None,
                    )
                };
                match &cont_result {
                    Ok(resp) => {
                        let marker = resp.text.contains("PROBE_RESULT_42");
                        caps.insert("tool_result_continuation".into(), cap_entry("supported",
                            if marker { 0.98 } else { 0.7 },
                            if marker { "model memakai hasil tool dan mengembalikan kode penanda".into() }
                            else { format!("model menjawab sesudah hasil tool (tanpa penanda persis): {}",
                                util::truncate(&resp.text, 120)) }, t0));
                        caps.insert("opaque_roundtrip".into(), cap_entry("supported",
                            if opaque.is_some() { 0.95 } else { 0.6 },
                            if opaque.is_some() {
                                "state opaque (signature/reasoning) dikembalikan verbatim dan diterima provider"
                            } else {
                                "provider tidak memberi state opaque pada probe ini; tidak ada yang perlu dikembalikan"
                            }, t0));
                    }
                    Err(e) => {
                        note_err(&mut errors, "tool_result_continuation", e);
                        caps.insert(
                            "tool_result_continuation".into(),
                            cap_entry(
                                "unsupported",
                                0.85,
                                format!(
                                    "kelanjutan hasil tool gagal: [{}] {}",
                                    e.code,
                                    util::truncate(&e.message, 200)
                                ),
                                t0,
                            ),
                        );
                        caps.insert("opaque_roundtrip".into(), cap_entry(
                            if opaque.is_some() { "unknown" } else { "supported" }, 0.5,
                            "kelanjutan gagal; belum jelas apakah sebabnya state opaque atau format hasil tool", t0));
                    }
                }
            }
            None => {
                caps.insert(
                    "tool_result_continuation".into(),
                    cap_unknown("dilewati: forced tool call tidak menghasilkan tool call"),
                );
                caps.insert(
                    "opaque_roundtrip".into(),
                    cap_unknown("dilewati: tidak ada tool call untuk diuji round-trip-nya"),
                );
            }
        }

        // 6) Deep probe
        if deep {
            // 6a) Parallel tool calls (model boleh memilih sekuensial -> unknown, bukan unsupported)
            let t0 = Instant::now();
            let parallel_result = {
                let req = Req {
                    cfg: &chat_cfg,
                    api_key,
                    secret_headers,
                    attempt: 0,
                };
                let mut sink = |_: &str| {};
                chat_internal(&req,
                    &[ChatMessage::user("Call the probe_echo tool twice in the same turn: once with value \"A\" and once with value \"B\". Both calls must be in this single response.")],
                    std::slice::from_ref(&tool), &mut sink, None)
            };
            match &parallel_result {
                Ok(resp) if resp.tool_calls.len() >= 2 => {
                    caps.insert(
                        "parallel_tool_calls".into(),
                        cap_entry(
                            "supported",
                            0.95,
                            format!("{} tool call dalam satu giliran", resp.tool_calls.len()),
                            t0,
                        ),
                    );
                }
                Ok(resp) => {
                    caps.insert("parallel_tool_calls".into(), cap_entry("unknown", 0.4,
                        format!("model hanya mengeluarkan {} tool call; bisa jadi pilihan model, bukan batas provider",
                            resp.tool_calls.len()), t0));
                }
                Err(e) => {
                    note_err(&mut errors, "parallel_tool_calls", e);
                    caps.insert(
                        "parallel_tool_calls".into(),
                        cap_entry(
                            "unknown",
                            0.4,
                            format!("probe parallel gagal: [{}]", e.code),
                            t0,
                        ),
                    );
                }
            }

            // 6b) Kelanjutan sesudah tool error
            match &forced_call {
                Some((call, opaque)) => {
                    let mut assistant = ChatMessage::assistant("");
                    assistant.tool_calls = vec![call.clone()];
                    assistant.opaque = opaque.clone();
                    let messages = vec![
                        ChatMessage::user(
                            "Call the probe_echo tool with value exactly \"probe-42\".",
                        ),
                        assistant,
                        ChatMessage::tool_result(
                            &call.id,
                            &call.name,
                            "ERROR: probe simulated tool failure (PROVIDER_PROBE_SIMULATED)",
                        ),
                        ChatMessage::user("The tool failed. Reply with exactly: PROBE_RECOVERED"),
                    ];
                    let t0 = Instant::now();
                    let err_result = {
                        let req = Req {
                            cfg: &chat_cfg,
                            api_key,
                            secret_headers,
                            attempt: 0,
                        };
                        let mut sink = |_: &str| {};
                        chat_internal(
                            &req,
                            &messages,
                            std::slice::from_ref(&tool),
                            &mut sink,
                            None,
                        )
                    };
                    match &err_result {
                        Ok(resp) => {
                            let marker = resp.text.contains("PROBE_RECOVERED");
                            caps.insert(
                                "tool_error_continuation".into(),
                                cap_entry(
                                    "supported",
                                    if marker { 0.95 } else { 0.7 },
                                    if marker {
                                        "model pulih sesudah hasil tool error".into()
                                    } else {
                                        format!(
                                            "model menjawab sesudah tool error: {}",
                                            util::truncate(&resp.text, 120)
                                        )
                                    },
                                    t0,
                                ),
                            );
                        }
                        Err(e) => {
                            note_err(&mut errors, "tool_error_continuation", e);
                            caps.insert(
                                "tool_error_continuation".into(),
                                cap_entry(
                                    "unsupported",
                                    0.85,
                                    format!(
                                        "kelanjutan sesudah tool error gagal: [{}] {}",
                                        e.code,
                                        util::truncate(&e.message, 200)
                                    ),
                                    t0,
                                ),
                            );
                        }
                    }
                }
                None => {
                    caps.insert(
                        "tool_error_continuation".into(),
                        cap_unknown("dilewati: tidak ada tool call dasar"),
                    );
                }
            }

            // 6c) Skema kompleks bersarang
            let complex = probe_complex_tool();
            let t0 = Instant::now();
            let complex_result = {
                let req = Req {
                    cfg: &chat_cfg,
                    api_key,
                    secret_headers,
                    attempt: 0,
                };
                let mut sink = |_: &str| {};
                chat_internal(&req,
                    &[ChatMessage::user("Call probe_complex with item.name=\"widget\", item.count=3, item.tags=[\"a\",\"b\"], item.mode=\"fast\", item.note=null, priority=1.5.")],
                    std::slice::from_ref(&complex), &mut sink, Some("probe_complex"))
            };
            match &complex_result {
                Ok(resp) => {
                    if let Some(call) = resp.tool_calls.iter().find(|c| c.name == "probe_complex") {
                        let nested_ok = call
                            .arguments
                            .get("item")
                            .and_then(|i| i.get("name"))
                            .and_then(|n| n.as_str())
                            == Some("widget");
                        caps.insert(
                            "complex_schema".into(),
                            cap_entry(
                                "supported",
                                if nested_ok { 0.95 } else { 0.75 },
                                format!(
                                    "skema bersarang diterima; argumen: {}",
                                    util::truncate(&call.arguments.to_string(), 200)
                                ),
                                t0,
                            ),
                        );
                    } else {
                        caps.insert(
                            "complex_schema".into(),
                            cap_entry(
                                "unknown",
                                0.4,
                                "model tidak memanggil tool skema kompleks walau dipaksa",
                                t0,
                            ),
                        );
                    }
                }
                Err(e) => {
                    note_err(&mut errors, "complex_schema", e);
                    let status =
                        if e.code == "PROVIDER_TOOL_SCHEMA" || e.code == "PROVIDER_BAD_REQUEST" {
                            "unsupported"
                        } else {
                            "unknown"
                        };
                    caps.insert(
                        "complex_schema".into(),
                        cap_entry(
                            status,
                            0.8,
                            format!(
                                "skema kompleks ditolak: [{}] {}",
                                e.code,
                                util::truncate(&e.message, 200)
                            ),
                            t0,
                        ),
                    );
                }
            }
        } else {
            for name in [
                "parallel_tool_calls",
                "tool_error_continuation",
                "complex_schema",
            ] {
                caps.insert(name.into(), cap_unknown("butuh probe deep"));
            }
        }
    }

    // Kemampuan yang tidak diuji probe ini (butuh media/model peran lain)
    caps.insert(
        "vision".into(),
        cap_unknown("tidak diuji probe teks; atur capabilities.vision atau uji manual"),
    );
    caps.insert(
        "embedding".into(),
        cap_unknown("diuji lewat profil peran embedding, bukan probe chat"),
    );
    caps.insert(
        "transcription".into(),
        cap_unknown("diuji lewat profil peran transcription"),
    );
    caps.insert(
        "text_to_speech".into(),
        cap_unknown("diuji lewat profil peran tts"),
    );

    let status_of = |caps: &Map<String, Value>, name: &str| -> String {
        caps.get(name)
            .and_then(|c| c.get("status"))
            .and_then(|s| s.as_str())
            .unwrap_or("unknown")
            .to_string()
    };
    let overall = if status_of(&caps, "chat") == "supported"
        && status_of(&caps, "tool_calling") == "supported"
        && status_of(&caps, "tool_result_continuation") == "supported"
    {
        "supported"
    } else if status_of(&caps, "chat") == "supported" {
        "degraded"
    } else if status_of(&caps, "chat") == "unsupported" {
        "unsupported"
    } else {
        "unknown"
    };
    let now = util::now_ms();
    let result = json!({
        "provider": cfg.name,
        "protocol": cfg.protocol,
        "model": cfg.model,
        "base_url": cfg.base_url.trim_end_matches('/'),
        "deep": deep,
        "cached": false,
        "cache_key": cache_key,
        "probe_version": PROBE_VERSION,
        "probed_at_ms": now,
        "probed_at": util::fmt_time(now),
        "overall": overall,
        "capabilities": Value::Object(caps),
        "errors": errors,
    });
    // Kegagalan auth/koneksi di-cache singkat saja agar perbaikan key/jaringan
    // cepat terlihat; hasil sehat di-cache seminggu.
    let ttl_ms: i64 = if overall == "supported" || overall == "degraded" {
        7 * 24 * 3600 * 1000
    } else {
        3600 * 1000
    };
    probe_cache_put(db, &cache_key, &result, now, now + ttl_ms);
    LogRecord::new(
        "info",
        "provider",
        "PROVIDER_PROBE_DONE",
        format!(
            "probe {} profil '{}' model '{}': overall={}",
            if deep { "deep" } else { "dasar" },
            cfg.name,
            cfg.model,
            overall
        ),
    )
    .field("provider", cfg.name.clone())
    .field("protocol", cfg.protocol.clone())
    .field("model", cfg.model.clone())
    .outcome(format!("hasil di-cache {} jam", ttl_ms / 3_600_000))
    .emit();
    result
}

fn probe_cache_get(db: &Db, key: &str) -> Option<Value> {
    let conn = db.lock().unwrap();
    let row: Option<(String, i64)> = conn
        .query_row(
            "SELECT v, expires_ms FROM capability_cache WHERE k=?1",
            rusqlite::params![key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    match row {
        Some((v, expires_ms)) if expires_ms > util::now_ms() => {
            match serde_json::from_str::<Value>(&v) {
                Ok(parsed) => Some(parsed),
                Err(e) => {
                    LogRecord::new(
                        "warn",
                        "provider",
                        "PROVIDER_PROBE_CACHE_CORRUPT",
                        "cache probe rusak; probe ulang dijalankan",
                    )
                    .cause(e.to_string())
                    .emit();
                    None
                }
            }
        }
        _ => None,
    }
}
fn probe_cache_put(db: &Db, key: &str, value: &Value, ts_ms: i64, expires_ms: i64) {
    let conn = db.lock().unwrap();
    if let Err(e) = conn.execute(
        "INSERT INTO capability_cache(k,v,ts_ms,expires_ms) VALUES(?1,?2,?3,?4)
         ON CONFLICT(k) DO UPDATE SET v=?2, ts_ms=?3, expires_ms=?4",
        rusqlite::params![key, value.to_string(), ts_ms, expires_ms],
    ) {
        LogRecord::new(
            "warn",
            "provider",
            "PROVIDER_PROBE_CACHE_WRITE_FAILED",
            "gagal menyimpan cache probe; hasil probe tetap dikembalikan",
        )
        .cause(e.to_string())
        .hint("periksa ruang storage/SQLite; probe berikutnya akan mengulang panggilan")
        .emit();
    }
}

// ---------------------------------------------------------------------------
// Unit tests (tanpa jaringan: parser & klasifikasi murni)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(protocol: &str) -> ProviderCfg {
        ProviderCfg {
            name: "uji".into(),
            protocol: protocol.into(),
            base_url: "https://contoh.invalid/v1".into(),
            model: "model-uji".into(),
            ..Default::default()
        }
    }

    #[test]
    fn openai_stream_tool_call_terfragmentasi() {
        let lines = [
            r#"{"model":"m1","choices":[{"delta":{"role":"assistant","content":"Halo "},"finish_reason":null}]}"#,
            r#"{"choices":[{"delta":{"content":"dunia"},"finish_reason":null}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"probe_echo","arguments":"{\"val"}}]},"finish_reason":null}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"ue\": \"probe-"}}]},"finish_reason":null}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_2","function":{"name":"lain","arguments":"{}"}}]},"finish_reason":null}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"42\"}"}}]},"finish_reason":"tool_calls"}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#,
            "[DONE]",
        ];
        let mut acc = OpenAiAcc::default();
        let mut deltas: Vec<String> = Vec::new();
        for line in lines {
            acc.feed_line(line, &mut |s| deltas.push(s.to_string()))
                .unwrap();
        }
        assert_eq!(deltas, vec!["Halo ".to_string(), "dunia".to_string()]);
        let resp = acc.finalize("uji", "model-uji").unwrap();
        assert_eq!(resp.text, "Halo dunia");
        assert_eq!(resp.finish_reason, "tool_calls");
        assert_eq!(resp.usage.input_tokens, 10);
        assert_eq!(resp.usage.output_tokens, 5);
        assert_eq!(resp.tool_calls.len(), 2);
        assert_eq!(resp.tool_calls[0].id, "call_1");
        assert_eq!(resp.tool_calls[0].name, "probe_echo");
        assert_eq!(resp.tool_calls[0].arguments["value"], json!("probe-42"));
        assert_eq!(resp.tool_calls[1].name, "lain");
    }

    #[test]
    fn openai_stream_argumen_rusak_jadi_tool_parse() {
        let mut acc = OpenAiAcc::default();
        acc.feed_line(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"x","arguments":"{rusak"}}]},"finish_reason":"tool_calls"}]}"#,
            &mut |_| {}).unwrap();
        let err = acc.finalize("uji", "m").unwrap_err();
        assert_eq!(err.code, "PROVIDER_TOOL_PARSE");
        assert!(err.partial_output);
        assert_eq!(error_category(&err), "malformed");
    }

    #[test]
    fn responses_stream_delta_dan_reasoning_opaque() {
        let mut acc = ResponsesAcc::default();
        let mut deltas: Vec<String> = Vec::new();
        let events = [
            r#"{"type":"response.output_item.done","item":{"type":"reasoning","id":"rs_1","encrypted_content":"RAHASIA-OPAQUE"}}"#,
            r#"{"type":"response.output_text.delta","delta":"Ha"}"#,
            r#"{"type":"response.output_text.delta","delta":"lo"}"#,
            r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"fc_1","call_id":"call_9","name":"probe_echo","arguments":""}}"#,
            r#"{"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"{\"value\":"}"#,
            r#"{"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"\"probe-42\"}"}"#,
            r#"{"type":"response.completed","response":{"model":"m1","status":"completed","usage":{"input_tokens":7,"output_tokens":3},"output":[]}}"#,
        ];
        for ev in events {
            acc.feed_line(ev, &mut |s| deltas.push(s.to_string()))
                .unwrap();
        }
        assert_eq!(deltas.join(""), "Halo");
        let resp = acc.finalize("uji", "model-uji").unwrap();
        assert_eq!(resp.text, "Halo");
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].id, "call_9");
        assert_eq!(resp.tool_calls[0].arguments["value"], json!("probe-42"));
        let opaque = resp.opaque.expect("reasoning opaque harus tersimpan");
        assert_eq!(
            opaque["responses_items"][0]["encrypted_content"],
            json!("RAHASIA-OPAQUE")
        );
        // round-trip: item reasoning dikembalikan verbatim di input berikutnya
        let mut assistant = ChatMessage::assistant("Halo");
        assistant.tool_calls = resp.tool_calls.clone();
        assistant.opaque = Some(opaque);
        let body = build_responses_body(
            &cfg("openai-responses"),
            &[
                ChatMessage::user("hai"),
                assistant,
                ChatMessage::tool_result("call_9", "probe_echo", "PROBE_RESULT_42"),
            ],
            &[probe_tool()],
            false,
            None,
        );
        let input = body["input"].as_array().unwrap();
        assert!(input.iter().any(|i| i["type"] == json!("reasoning")
            && i["encrypted_content"] == json!("RAHASIA-OPAQUE")));
        assert!(
            input
                .iter()
                .any(|i| i["type"] == json!("function_call_output")
                    && i["call_id"] == json!("call_9"))
        );
    }

    #[test]
    fn anthropic_stream_blok_dan_signature_thinking() {
        let mut acc = AnthropicAcc::default();
        let mut deltas: Vec<String> = Vec::new();
        let events: &[(&str, &str)] = &[
            (
                "message_start",
                r#"{"type":"message_start","message":{"model":"claude-uji","usage":{"input_tokens":11,"output_tokens":1}}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"berpikir"}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"SIG-ABC"}}"#,
            ),
            (
                "content_block_stop",
                r#"{"type":"content_block_stop","index":0}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Siap"}}"#,
            ),
            (
                "content_block_start",
                r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"probe_echo","input":{}}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"value\": \"pro"}}"#,
            ),
            (
                "content_block_delta",
                r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"be-42\"}"}}"#,
            ),
            (
                "message_delta",
                r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":9}}"#,
            ),
            ("message_stop", r#"{"type":"message_stop"}"#),
        ];
        for (ev, data) in events {
            acc.feed(ev, data, &mut |s| deltas.push(s.to_string()))
                .unwrap();
        }
        assert_eq!(deltas, vec!["Siap".to_string()]);
        let resp = acc.finalize("uji", "model-uji").unwrap();
        assert_eq!(resp.text, "Siap");
        assert_eq!(resp.finish_reason, "tool_calls");
        assert_eq!(resp.usage.input_tokens, 11);
        assert_eq!(resp.usage.output_tokens, 9);
        assert_eq!(resp.tool_calls[0].arguments["value"], json!("probe-42"));
        let opaque = resp.opaque.expect("thinking opaque harus tersimpan");
        assert_eq!(
            opaque["anthropic_thinking"][0]["signature"],
            json!("SIG-ABC")
        );
        assert_eq!(
            opaque["anthropic_thinking"][0]["thinking"],
            json!("berpikir")
        );
        // round-trip: blok thinking + signature kembali verbatim, system terpisah,
        // tool_result menjadi blok di pesan user
        let mut assistant = ChatMessage::assistant("Siap");
        assistant.tool_calls = resp.tool_calls.clone();
        assistant.opaque = Some(opaque);
        let body = build_anthropic_body(
            &cfg("anthropic-messages"),
            &[
                ChatMessage::system("kamu asisten"),
                ChatMessage::user("hai"),
                assistant,
                ChatMessage::tool_result("toolu_1", "probe_echo", "PROBE_RESULT_42"),
            ],
            &[probe_tool()],
            false,
            None,
        );
        assert_eq!(body["system"], json!("kamu asisten"));
        let msgs = body["messages"].as_array().unwrap();
        let assistant_blocks = msgs[1]["content"].as_array().unwrap();
        assert_eq!(assistant_blocks[0]["type"], json!("thinking"));
        assert_eq!(assistant_blocks[0]["signature"], json!("SIG-ABC"));
        assert_eq!(assistant_blocks[2]["type"], json!("tool_use"));
        assert_eq!(msgs[2]["role"], json!("user"));
        assert_eq!(msgs[2]["content"][0]["type"], json!("tool_result"));
        assert_eq!(msgs[2]["content"][0]["tool_use_id"], json!("toolu_1"));
    }

    #[test]
    fn gemini_thought_signature_round_trip() {
        let v = json!({
            "candidates": [{
                "content": {"role": "model", "parts": [
                    {"text": "Siap"},
                    {"functionCall": {"name": "probe_echo", "args": {"value": "probe-42"}},
                     "thoughtSignature": "SIG-GEMINI-123"}
                ]},
                "finishReason": "STOP"
            }],
            "usageMetadata": {"promptTokenCount": 13, "candidatesTokenCount": 4},
            "modelVersion": "gemini-uji"
        });
        let mut deltas: Vec<String> = Vec::new();
        let resp =
            parse_gemini_response(&v, "uji", "model-uji", &mut |s| deltas.push(s.to_string()))
                .unwrap();
        assert_eq!(resp.text, "Siap");
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].arguments["value"], json!("probe-42"));
        assert_eq!(resp.usage.input_tokens, 13);
        let opaque = resp
            .opaque
            .clone()
            .expect("gemini parts opaque harus tersimpan");
        assert_eq!(
            opaque["gemini_parts"][1]["thoughtSignature"],
            json!("SIG-GEMINI-123")
        );
        // giliran berikutnya: thoughtSignature WAJIB ikut kembali apa adanya
        let mut assistant = ChatMessage::assistant("Siap");
        assistant.tool_calls = resp.tool_calls.clone();
        assistant.opaque = resp.opaque.clone();
        let body = build_gemini_body(
            &cfg("gemini-generate-content"),
            &[
                ChatMessage::system("kamu asisten"),
                ChatMessage::user("hai"),
                assistant,
                ChatMessage::tool_result(&resp.tool_calls[0].id, "probe_echo", "PROBE_RESULT_42"),
            ],
            &[probe_tool()],
            None,
        );
        assert_eq!(
            body["systemInstruction"]["parts"][0]["text"],
            json!("kamu asisten")
        );
        let contents = body["contents"].as_array().unwrap();
        let model_parts = contents[1]["parts"].as_array().unwrap();
        assert_eq!(model_parts[1]["functionCall"]["name"], json!("probe_echo"));
        assert_eq!(model_parts[1]["thoughtSignature"], json!("SIG-GEMINI-123"));
        let fr = &contents[2]["parts"][0]["functionResponse"];
        assert_eq!(fr["name"], json!("probe_echo"));
        assert_eq!(fr["response"]["output"], json!("PROBE_RESULT_42"));
        // functionDeclarations memakai skema yang sudah disaring untuk Gemini
        let decl = &body["tools"][0]["functionDeclarations"][0];
        assert_eq!(decl["name"], json!("probe_echo"));
        assert!(decl["parameters"].get("additionalProperties").is_none());
    }

    #[test]
    fn skema_gemini_membuang_field_tak_didukung() {
        let schema = json!({
            "type": "object", "$schema": "https://json-schema.org/draft/2020-12/schema",
            "additionalProperties": false,
            "properties": {
                "note": {"type": ["string", "null"], "description": "catatan"},
                "mode": {"type": "string", "enum": ["fast", "slow"], "default": "fast"},
                "nested": {"type": "object", "additionalProperties": false,
                    "properties": {"x": {"$ref": "#/$defs/x", "type": "integer"}},
                    "required": ["x", "hilang"]}
            },
            "required": ["mode"]
        });
        let g = canonical_schema(&schema, true, 0);
        assert!(g.get("additionalProperties").is_none());
        assert!(g.get("$schema").is_none());
        assert_eq!(g["properties"]["note"]["type"], json!("string"));
        assert_eq!(g["properties"]["note"]["nullable"], json!(true));
        assert!(g["properties"]["mode"].get("default").is_none());
        assert!(g["properties"]["nested"]["properties"]["x"]
            .get("$ref")
            .is_none());
        // required yang menunjuk properti tak ada dibuang untuk Gemini
        assert_eq!(g["properties"]["nested"]["required"], json!(["x"]));
        // non-Gemini mempertahankan additionalProperties boolean
        let o = canonical_schema(&schema, false, 0);
        assert_eq!(o["additionalProperties"], json!(false));
    }

    #[test]
    fn klasifikasi_error_http() {
        let e = classify_http(
            401,
            r#"{"error":{"message":"invalid api key","code":"invalid_api_key"}}"#,
            None,
        );
        assert_eq!(e.code, "PROVIDER_AUTH");
        assert!(!e.retryable);
        assert_eq!(error_category(&e), "auth");

        let e = classify_http(
            429,
            r#"{"error":{"message":"Rate limit reached","code":"rate_limit_exceeded"}}"#,
            Some(7),
        );
        assert_eq!(e.code, "PROVIDER_RATE_LIMIT");
        assert!(e.retryable);
        assert_eq!(e.retry_after_s, Some(7));
        assert_eq!(error_category(&e), "rate_limit");

        let e = classify_http(
            429,
            r#"{"error":{"message":"You exceeded your current quota","code":"insufficient_quota"}}"#,
            None,
        );
        assert_eq!(e.code, "PROVIDER_QUOTA");
        assert!(!e.retryable);
        assert_eq!(error_category(&e), "quota");

        let e = classify_http(
            404,
            r#"{"error":{"message":"The model `xyz` does not exist","code":"model_not_found"}}"#,
            None,
        );
        assert_eq!(e.code, "PROVIDER_MODEL_NOT_FOUND");
        assert_eq!(error_category(&e), "model");

        let e = classify_http(
            400,
            r#"{"error":{"message":"This model's maximum context length is 8192 tokens","code":"context_length_exceeded"}}"#,
            None,
        );
        assert_eq!(e.code, "PROVIDER_CONTEXT_OVERFLOW");
        assert!(!e.retryable);

        let e = classify_http(
            400,
            r#"{"error":{"message":"Invalid schema for function probe_echo"}}"#,
            None,
        );
        assert_eq!(e.code, "PROVIDER_TOOL_SCHEMA");

        let e = classify_http(503, "upstream unavailable", None);
        assert_eq!(e.code, "PROVIDER_HTTP_503");
        assert!(e.retryable);

        let e = classify_http(
            529,
            r#"{"error":{"type":"overloaded_error","message":"Overloaded"}}"#,
            None,
        );
        assert_eq!(e.code, "PROVIDER_OVERLOADED");
        assert!(e.retryable);
    }

    #[test]
    fn klasifikasi_transport_dan_stream() {
        assert_eq!(
            classify_transport("Dns", "failed to lookup address").code,
            "PROVIDER_DNS"
        );
        assert_eq!(
            classify_transport("Io", "tls handshake failed: certificate expired").code,
            "PROVIDER_TLS"
        );
        assert_eq!(
            classify_transport("ConnectionFailed", "connection refused").code,
            "PROVIDER_CONNECT"
        );
        assert_eq!(
            classify_transport("Io", "operation timed out").code,
            "PROVIDER_TIMEOUT"
        );
        let e = classify_stream_error("Overloaded", "", "overloaded_error", true);
        assert_eq!(e.code, "PROVIDER_OVERLOADED");
        assert!(e.partial_output);
        assert!(e.retryable);
    }

    #[test]
    fn backoff_menghormati_retry_after() {
        assert_eq!(backoff_ms(0, Some(7), 0), 7000);
        assert_eq!(backoff_ms(3, Some(9999), 0), 300_000); // cap 5 menit
        assert_eq!(backoff_ms(0, None, 0), 500);
        assert_eq!(backoff_ms(1, None, 0), 1000);
        assert_eq!(backoff_ms(10, None, 0), 30_000); // cap backoff
        assert!(backoff_ms(0, None, 999) <= 1000); // jitter dibatasi
    }

    #[test]
    fn scrub_menyembunyikan_secret() {
        let s = scrub_patterns("GET https://x/v1/models?key=AIzaSyRAHASIA123&alt=sse Authorization: Bearer sk-1234567890abcdef");
        assert!(!s.contains("AIzaSyRAHASIA123"));
        assert!(!s.contains("sk-1234567890abcdef"));
        assert!(s.contains("[REDACTED]"));
    }

    #[test]
    fn body_openai_stream_options_dan_tool_choice() {
        let c = cfg("openai-chat-completions");
        let body = build_openai_chat_body(
            &c,
            &[ChatMessage::user("hai")],
            &[probe_tool()],
            true,
            Some("probe_echo"),
            true,
        );
        assert_eq!(body["stream"], json!(true));
        assert_eq!(body["stream_options"]["include_usage"], json!(true));
        assert_eq!(body["tool_choice"]["function"]["name"], json!("probe_echo"));
        assert_eq!(body["tools"][0]["function"]["name"], json!("probe_echo"));
        let body2 = build_openai_chat_body(
            &c,
            &[ChatMessage::user("hai")],
            &[probe_tool()],
            true,
            None,
            false,
        );
        assert!(body2.get("stream_options").is_none());
    }
}
