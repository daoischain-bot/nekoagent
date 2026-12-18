//! Layered memory: core / recall / archival (+ ephemeral), FTS5 search with
//! provenance, dedup by content hash, simple contradiction supersede,
//! tombstone propagation, consolidation, optional provider embeddings.
//! Every error is logged with component "memory" and a stable code.
use rusqlite::params;
use serde_json::{json, Value};

use crate::config::{Config, Paths, Secrets};
use crate::log::LogRecord;
use crate::store::Db;
use crate::util;

fn log_err(code: &str, msg: impl Into<String>, cause: impl Into<String>) {
    LogRecord::new("error", "memory", code, msg)
        .cause(cause)
        .emit();
}
fn log_warn(code: &str, msg: impl Into<String>) {
    LogRecord::new("warn", "memory", code, msg).emit();
}
fn log_info(code: &str, msg: impl Into<String>) {
    LogRecord::new("info", "memory", code, msg).emit();
}

fn normalize(s: &str) -> String {
    s.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn content_hash(layer: &str, scope: &str, owner: &str, content: &str) -> String {
    util::sha256_hex(format!("{}|{}|{}|{}", layer, scope, owner, normalize(content)).as_bytes())
}

/// Subject of a fact-like statement: "kunci: nilai", "kunci = nilai",
/// "kunci adalah nilai", "kunci is nilai". Returns (subject, value).
fn subject_value(content: &str) -> Option<(String, String)> {
    let lower = content.to_lowercase();
    for sep in [":", "=", " adalah ", " is "] {
        if let Some(idx) = lower.find(sep) {
            let subject = normalize(&content[..idx]);
            let value = normalize(&content[idx + sep.len()..]);
            if subject.chars().count() >= 3
                && subject.split_whitespace().count() <= 8
                && !value.is_empty()
            {
                return Some((subject, value));
            }
        }
    }
    None
}

/// Remove a row from the external-content FTS index. The update trigger in
/// store.rs re-inserts content on UPDATE, so tombstoned/superseded/archived
/// rows must be deleted from FTS explicitly here.
fn fts_delete(conn: &rusqlite::Connection, rowid: i64, content: &str) {
    if let Err(e) = conn.execute(
        "INSERT INTO memory_fts(memory_fts, rowid, content) VALUES('delete', ?1, ?2)",
        params![rowid, content],
    ) {
        log_err(
            "MEMORY_FTS_DELETE_FAILED",
            "gagal menghapus entri FTS memori",
            e.to_string(),
        );
    }
}

/// Satu entri memori yang akan disimpan (parameter struct untuk `add`).
#[derive(Clone, Copy, Debug)]
pub struct MemoryEntry<'a> {
    pub layer: &'a str,
    pub scope: &'a str,
    pub owner: &'a str,
    pub content: &'a str,
    pub source: &'a str,
    pub trust: &'a str,
    pub confidence: f64,
}

pub fn add(db: &Db, entry: MemoryEntry<'_>) -> String {
    let MemoryEntry {
        layer,
        scope,
        owner,
        content,
        source,
        trust,
        confidence,
    } = entry;
    // Kunci memory core: layer core hanya boleh ditulis sumber user/
    // trusted. Tulisan agent/model diturunkan ke recall, tidak pernah
    // masuk prompt inti diam-diam.
    let layer = if layer == "core" && !matches!(trust, "user" | "trusted" | "user_instruction") {
        log_warn(
            "MEMORY_CORE_LOCKED",
            "tulisan core dari sumber tidak tepercaya diturunkan ke recall",
        );
        "recall"
    } else {
        layer
    };
    let clean = crate::log::redact(content.trim());
    if clean.is_empty() {
        log_warn("MEMORY_ADD_EMPTY", "memori kosong ditolak");
        return String::new();
    }
    let conf = confidence.clamp(0.0, 1.0);
    let hash = content_hash(layer, scope, owner, &clean);
    let now = util::now_ms();
    let expires: Option<i64> = match layer {
        "ephemeral" | "session" => Some(now + 7 * 86_400_000),
        _ => None,
    };
    let conn = db.lock().unwrap();

    // Dedup: identical active fact -> refresh, keep original id/provenance.
    let existing: Option<(String, f64)> = conn
        .query_row(
            "SELECT id, confidence FROM memory WHERE hash=?1 AND status='active' LIMIT 1",
            params![hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    if let Some((id, old_conf)) = existing {
        if let Err(e) = conn.execute(
            "UPDATE memory SET updated_ms=?1, confidence=?2 WHERE id=?3",
            params![now, conf.max(old_conf), id],
        ) {
            log_err(
                "MEMORY_DEDUP_UPDATE_FAILED",
                "gagal memperbarui memori duplikat",
                e.to_string(),
            );
        }
        log_info(
            "MEMORY_DEDUP",
            format!("memori duplikat digabung ke {}", id),
        );
        return id;
    }

    // Simple contradiction: same layer/scope/owner + same subject, different value.
    let mut supersedes: Option<String> = None;
    if let Some((subject, value)) = subject_value(&clean) {
        let mut stmt = match conn.prepare(
            "SELECT rowid, id, content, confidence FROM memory \
             WHERE layer=?1 AND scope=?2 AND owner=?3 AND status='active' ORDER BY updated_ms DESC LIMIT 200") {
            Ok(s) => s,
            Err(e) => { log_err("MEMORY_CONTRADICTION_QUERY_FAILED", "gagal memeriksa kontradiksi memori", e.to_string()); return insert_row(&conn, InsertRow { layer, scope, owner, content: &clean, source, trust, conf, now, expires, supersedes: None, hash: &hash }); }
        };
        let rows: Vec<(i64, String, String, f64)> = stmt
            .query_map(params![layer, scope, owner], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map(|it| it.filter_map(|r| r.ok()).collect())
            .unwrap_or_default();
        drop(stmt);
        for (rowid, old_id, old_content, old_conf) in rows {
            if let Some((old_subject, old_value)) = subject_value(&old_content) {
                if old_subject == subject && old_value != value && conf + 0.1 >= old_conf {
                    if let Err(e) = conn.execute(
                        "UPDATE memory SET status='superseded', updated_ms=?1 WHERE id=?2",
                        params![now, old_id],
                    ) {
                        log_err(
                            "MEMORY_SUPERSEDE_FAILED",
                            "gagal menandai memori lama sebagai superseded",
                            e.to_string(),
                        );
                    } else {
                        fts_delete(&conn, rowid, &old_content);
                        log_warn(
                            "MEMORY_SUPERSEDED",
                            format!(
                                "memori {} digantikan fakta baru tentang '{}'",
                                old_id, subject
                            ),
                        );
                        supersedes = Some(old_id);
                    }
                    break;
                }
            }
        }
    }
    insert_row(
        &conn,
        InsertRow {
            layer,
            scope,
            owner,
            content: &clean,
            source,
            trust,
            conf,
            now,
            expires,
            supersedes: supersedes.as_deref(),
            hash: &hash,
        },
    )
}

struct InsertRow<'a> {
    layer: &'a str,
    scope: &'a str,
    owner: &'a str,
    content: &'a str,
    source: &'a str,
    trust: &'a str,
    conf: f64,
    now: i64,
    expires: Option<i64>,
    supersedes: Option<&'a str>,
    hash: &'a str,
}

fn insert_row(conn: &rusqlite::Connection, row: InsertRow<'_>) -> String {
    let InsertRow {
        layer,
        scope,
        owner,
        content,
        source,
        trust,
        conf,
        now,
        expires,
        supersedes,
        hash,
    } = row;
    let id = util::new_id("mem");
    if let Err(e) = conn.execute(
        "INSERT INTO memory(id,layer,scope,owner,content,source,trust,confidence,created_ms,updated_ms,expires_ms,status,supersedes,hash) \
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?9,?10,'active',?11,?12)",
        params![id, layer, scope, owner, content, source, trust, conf, now, expires, supersedes, hash]) {
        log_err("MEMORY_ADD_FAILED", "gagal menyimpan memori", e.to_string());
        return String::new();
    }
    log_info(
        "MEMORY_ADDED",
        format!("memori {} layer={} scope={}", id, layer, scope),
    );
    id
}

fn row_json(r: &rusqlite::Row, score: Option<f64>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, String>(0)?, "layer": r.get::<_, String>(1)?,
        "scope": r.get::<_, String>(2)?, "owner": r.get::<_, String>(3)?,
        "content": r.get::<_, String>(4)?,
        "provenance": {
            "source": r.get::<_, Option<String>>(5)?, "trust": r.get::<_, Option<String>>(6)?,
            "confidence": r.get::<_, Option<f64>>(7)?, "created_ms": r.get::<_, Option<i64>>(8)?,
            "updated_ms": r.get::<_, Option<i64>>(9)?, "supersedes": r.get::<_, Option<String>>(10)?,
        },
        "score": score,
    }))
}
const COLS: &str = "m.id,m.layer,m.scope,m.owner,m.content,m.source,m.trust,m.confidence,m.created_ms,m.updated_ms,m.supersedes";

/// Sanitize free text into a safe FTS5 MATCH expression (quoted prefix terms, OR).
fn fts_query(query: &str) -> String {
    query
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|t| t.chars().count() >= 2)
        .take(16)
        .map(|t| format!("\"{}\"*", t.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" OR ")
}

pub fn search(db: &Db, query: &str, limit: usize) -> Vec<Value> {
    let limit = if limit == 0 { 10 } else { limit.min(200) };
    let conn = db.lock().unwrap();
    let fq = fts_query(query);
    if !fq.is_empty() {
        let sql = format!(
            "SELECT {}, bm25(memory_fts) FROM memory_fts JOIN memory m ON m.rowid=memory_fts.rowid \
             WHERE memory_fts MATCH ?1 AND m.status='active' \
             AND (m.expires_ms IS NULL OR m.expires_ms > ?2) ORDER BY bm25(memory_fts) LIMIT ?3", COLS);
        match conn.prepare(&sql) {
            Ok(mut stmt) => {
                let rows = stmt.query_map(params![fq, util::now_ms(), limit as i64], |r| {
                    row_json(r, r.get::<_, Option<f64>>(11)?.map(|s| -s))
                });
                match rows {
                    Ok(it) => {
                        let v: Vec<Value> = it.filter_map(|r| r.ok()).collect();
                        if !v.is_empty() {
                            return v;
                        }
                    }
                    Err(e) => log_err(
                        "MEMORY_FTS_SEARCH_FAILED",
                        "pencarian FTS gagal; fallback LIKE",
                        e.to_string(),
                    ),
                }
            }
            Err(e) => log_err(
                "MEMORY_FTS_PREPARE_FAILED",
                "FTS tidak tersedia; fallback LIKE",
                e.to_string(),
            ),
        }
    }
    // LIKE fallback: every token must appear (substring, case-insensitive).
    let tokens: Vec<String> = query
        .to_lowercase()
        .split_whitespace()
        .map(|t| {
            t.trim_matches(|c: char| !c.is_alphanumeric() && c != '_')
                .to_string()
        })
        .filter(|t| t.len() >= 2)
        .take(8)
        .collect();
    if tokens.is_empty() {
        return vec![];
    }
    let where_clause = tokens
        .iter()
        .map(|_| "lower(m.content) LIKE ? ESCAPE '\\'")
        .collect::<Vec<_>>()
        .join(" AND ");
    let sql = format!(
        "SELECT {} FROM memory m WHERE m.status='active' AND {} \
         AND (m.expires_ms IS NULL OR m.expires_ms > {}) ORDER BY m.confidence DESC, m.updated_ms DESC LIMIT {}",
        COLS, where_clause, util::now_ms(), limit);
    let pats: Vec<String> = tokens
        .iter()
        .map(|t| format!("%{}%", like_escape(t)))
        .collect();
    let prepared = conn.prepare(&sql);
    match prepared {
        Ok(mut stmt) => {
            let rows = stmt.query_map(rusqlite::params_from_iter(pats.iter()), |r| {
                row_json(r, None)
            });
            match rows {
                Ok(it) => it.filter_map(|r| r.ok()).collect(),
                Err(e) => {
                    log_err(
                        "MEMORY_LIKE_SEARCH_FAILED",
                        "pencarian LIKE gagal",
                        e.to_string(),
                    );
                    vec![]
                }
            }
        }
        Err(e) => {
            log_err(
                "MEMORY_LIKE_PREPARE_FAILED",
                "gagal menyiapkan pencarian memori",
                e.to_string(),
            );
            vec![]
        }
    }
}

/// Presedensi scope memori (eksplisit, bukan operator precedence):
/// 1. scope global = bersama untuk semua owner;
/// 2. owner sama persis dengan peminta;
/// 3. peminta main boleh membaca milik user/jack/agent/main/kosong.
///
/// Selain itu ditolak: memori private/user owner lain tidak bocor.
pub fn scope_allowed(scope: &str, owner: &str, requester: &str) -> bool {
    if scope == "global" {
        return true;
    }
    if !owner.is_empty() && owner == requester {
        return true;
    }
    requester == "main" && matches!(owner, "" | "user" | "jack" | "agent" | "main")
}
/// Search dengan scope owner sesuai scope_allowed.
pub fn search_scoped(db: &Db, query: &str, limit: usize, owner: &str) -> Vec<Value> {
    search(db, query, limit.saturating_mul(4).max(limit))
        .into_iter()
        .filter(|h| {
            scope_allowed(
                h["scope"].as_str().unwrap_or(""),
                h["owner"].as_str().unwrap_or(""),
                owner,
            )
        })
        .take(limit)
        .collect()
}

/// Core memory blocks for the system prompt: SOUL.md / USER.md / MEMORY.md from
/// the agent home plus DB layer='core', bounded by cfg.memory.core_max_chars.
/// A changed file hash since last load is logged (conflict/change detection).
pub fn core_blocks(db: &Db, paths: &Paths, cfg: &Config) -> String {
    let max = cfg.memory.core_max_chars.max(500);
    let mut out = String::new();
    let per_file = max / 3;
    for name in ["SOUL.md", "USER.md", "MEMORY.md"] {
        let path = paths.home.join(name);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let hash = util::sha256_hex(text.as_bytes());
                let key = format!("core_hash:{}", name);
                let mut blocked = false;
                match crate::store::meta_get(db, &key) {
                    Some(prev) if prev != hash => {
                        // Hash berubah: file TIDAK dimuat dan hash pin
                        // TIDAK diperbarui diam-diam. Manusia meninjau
                        // lalu `neko memory approve-core`.
                        blocked = true;
                        LogRecord::new("warn", "memory", "MEMORY_CORE_CHANGED",
                            format!("{} berubah dari hash ter-pin; tidak dimuat sampai disetujui (neko memory approve-core)", name))
                            .field("file", name).field("old_hash", &prev[..12.min(prev.len())])
                            .field("new_hash", &hash[..12])
                            .hint("tinjau isi file, lalu neko memory approve-core").emit();
                    }
                    None => crate::store::meta_set(db, &key, &hash),
                    _ => {}
                }
                if !blocked && !text.trim().is_empty() {
                    out.push_str(&format!(
                        "\n## {}\n{}\n",
                        name,
                        truncate_chars(text.trim(), per_file)
                    ));
                }
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                log_err(
                    "MEMORY_CORE_READ_FAILED",
                    format!("gagal membaca {}", name),
                    e.to_string(),
                );
            }
            Err(_) => {}
        }
    }
    // DB core layer fills the remaining budget.
    let remaining = max.saturating_sub(out.chars().count());
    if remaining > 100 {
        let conn = db.lock().unwrap();
        let prepared = conn.prepare(
            "SELECT content, source, trust FROM memory WHERE layer='core' AND status='active' AND trust IN ('user','trusted','user_instruction') \
             ORDER BY confidence DESC, updated_ms DESC LIMIT 100",
        );
        match prepared {
            Ok(mut stmt) => {
                let rows = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                });
                if let Ok(it) = rows {
                    let mut block = String::from("\n## Memori inti (database)\n");
                    for (content, source, trust) in it.filter_map(|r| r.ok()) {
                        let line = format!(
                            "- {} [sumber: {}, trust: {}]\n",
                            content,
                            source.unwrap_or_default(),
                            trust.unwrap_or_default()
                        );
                        if block.chars().count() + line.chars().count() > remaining {
                            break;
                        }
                        block.push_str(&line);
                    }
                    if block.lines().count() > 1 {
                        out.push_str(&block);
                    }
                }
            }
            Err(e) => log_err(
                "MEMORY_CORE_QUERY_FAILED",
                "gagal membaca memori inti dari database",
                e.to_string(),
            ),
        }
    }
    truncate_chars(out.trim(), max)
}

/// Setujui isi file memori inti sekarang secara eksplisit (manusia):
/// pin hash SOUL.md/USER.md/MEMORY.md yang ada. Satu-satunya jalan
/// file core yang berubah dimuat lagi.
pub fn approve_core(db: &Db, paths: &Paths) -> Result<usize, String> {
    let mut n = 0;
    for name in ["SOUL.md", "USER.md", "MEMORY.md"] {
        let path = paths.home.join(name);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let hash = util::sha256_hex(text.as_bytes());
                crate::store::meta_set(db, &format!("core_hash:{}", name), &hash);
                n += 1;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("gagal membaca {}: {}", name, e)),
        }
    }
    LogRecord::new(
        "warn",
        "memory",
        "MEMORY_CORE_APPROVED",
        format!("{} file memori inti disetujui manusia, hash ter-pin", n),
    )
    .emit();
    Ok(n)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(20)).collect();
    out.push_str("\n…[terpotong batas memori inti]");
    out
}

/// Tombstone by id or by content query. Propagates along supersedes links in
/// both directions; FTS entries are removed so search can never resurface it.
/// Forget terjaga: hapus massal (>1 cocok) butuh konfirmasi eksplisit.
pub fn forget_guarded(db: &Db, id_or_query: &str, confirmed: bool) -> Value {
    if id_or_query.trim().is_empty() {
        return json!({"deleted": 0, "needs_confirmation": false, "error": "query kosong ditolak"});
    }
    let matches = forget_candidates(db, id_or_query);
    if matches > 1 && !confirmed {
        log_warn(
            "MEMORY_FORGET_NEEDS_CONFIRM",
            format!(
                "forget '{}' cocok {} memori; butuh konfirmasi",
                util::truncate(id_or_query, 60),
                matches
            ),
        );
        return json!({"deleted": 0, "needs_confirmation": true, "matches": matches});
    }
    json!({"deleted": forget_inner(db, id_or_query), "needs_confirmation": false, "matches": matches})
}
/// Escape pola LIKE: %, _, dan \ literal (ESCAPE '\' di SQL).
fn like_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}
/// Seed forget (id persis atau query LIKE ter-escape).
fn forget_seeds(conn: &rusqlite::Connection, id_or_query: &str) -> Vec<String> {
    if let Ok(id) = conn.query_row(
        "SELECT id FROM memory WHERE id=?1",
        params![id_or_query],
        |r| r.get::<_, String>(0),
    ) {
        return vec![id];
    }
    let pat = format!("%{}%", like_escape(&id_or_query.to_lowercase()));
    match conn.prepare(
        "SELECT id FROM memory WHERE status='active' AND lower(content) LIKE ?1 ESCAPE '\\' LIMIT 100",
    ) {
        Ok(mut stmt) => stmt
            .query_map(params![pat], |r| r.get::<_, String>(0))
            .map(|it| it.filter_map(|r| r.ok()).collect())
            .unwrap_or_default(),
        Err(e) => {
            log_err(
                "MEMORY_FORGET_QUERY_FAILED",
                "gagal mencari memori untuk dilupakan",
                e.to_string(),
            );
            vec![]
        }
    }
}
/// Seluruh rantai supersedes (dua arah) dari seed: inilah jumlah
/// yang benar-benar akan dihapus, jadi konfirmasi massal dihitung
/// dari sini, bukan hanya seed.
fn forget_closure(conn: &rusqlite::Connection, seeds: Vec<String>) -> Vec<String> {
    let mut all: Vec<String> = vec![];
    let mut queue = seeds;
    while let Some(id) = queue.pop() {
        if all.contains(&id) {
            continue;
        }
        all.push(id.clone());
        let mut stmt = match conn.prepare(
            "SELECT id FROM memory WHERE supersedes=?1 UNION SELECT supersedes FROM memory WHERE id=?1 AND supersedes IS NOT NULL",
        ) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let rows = stmt.query_map(params![id], |r| r.get::<_, String>(0));
        if let Ok(it) = rows {
            for n in it.filter_map(|r| r.ok()) {
                if !all.contains(&n) {
                    queue.push(n);
                }
            }
        }
    }
    all
}
fn forget_candidates(db: &Db, id_or_query: &str) -> usize {
    let conn = db.lock().unwrap();
    let seeds = forget_seeds(&conn, id_or_query);
    // Hitung hanya yang aktif di rantai (yang akan tombstone).
    forget_closure(&conn, seeds)
        .into_iter()
        .filter(|id| {
            conn.query_row(
                "SELECT COUNT(*) FROM memory WHERE id=?1 AND status='active'",
                params![id],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
                > 0
        })
        .count()
}
fn forget_inner(db: &Db, id_or_query: &str) -> usize {
    let conn = db.lock().unwrap();
    let seeds = forget_seeds(&conn, id_or_query);
    if seeds.is_empty() {
        log_warn(
            "MEMORY_FORGET_NOT_FOUND",
            format!(
                "tidak ada memori cocok untuk '{}'",
                util::truncate(id_or_query, 80)
            ),
        );
        return 0;
    }
    let all = forget_closure(&conn, seeds);
    let now = util::now_ms();
    let mut count = 0usize;
    for id in &all {
        let row: Option<(i64, String, String)> = conn
            .query_row(
                "SELECT rowid, content, status FROM memory WHERE id=?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok();
        if let Some((rowid, content, status)) = row {
            if status == "tombstoned" {
                continue;
            }
            match conn.execute(
                "UPDATE memory SET status='tombstoned', updated_ms=?1 WHERE id=?2",
                params![now, id],
            ) {
                Ok(_) => {
                    fts_delete(&conn, rowid, &content);
                    count += 1;
                }
                Err(e) => log_err(
                    "MEMORY_FORGET_FAILED",
                    format!("gagal men-tombstone {}", id),
                    e.to_string(),
                ),
            }
        }
    }
    LogRecord::new(
        "warn",
        "memory",
        "MEMORY_FORGOTTEN",
        format!(
            "{} memori di-tombstone (termasuk propagasi rantai supersedes)",
            count
        ),
    )
    .field("query", util::truncate(id_or_query, 80))
    .emit();
    count
}

/// Baris recall lama: (id, rowid, content).
type RecallRow = (String, i64, String);
/// Grup recall per (scope, owner) untuk ringkasan arsip.
type RecallGroup = (String, String, Vec<RecallRow>);
type RecallGroupMap = std::collections::BTreeMap<(String, String), Vec<RecallRow>>;

/// Dedup, archive expired, and summarize old recall rows into archival memory.
pub fn consolidate(db: &Db, cfg: &Config) -> Value {
    if !cfg.memory.consolidation {
        return json!({"skipped": true, "reason": "konsolidasi nonaktif di config"});
    }
    let now = util::now_ms();
    let (mut deduped, mut expired, mut archived_recall, mut summaries) =
        (0usize, 0usize, 0usize, 0usize);
    // Phase 1 (lock held): dedup + expiry. Collect recall groups for phase 2.
    let groups: Vec<RecallGroup>;
    {
        let conn = db.lock().unwrap();
        // Dedup: same hash active -> keep highest confidence/newest.
        let dup_hashes: Vec<String> = {
            let mut v = vec![];
            if let Ok(mut stmt) = conn.prepare(
                "SELECT hash FROM memory WHERE status='active' AND hash IS NOT NULL GROUP BY hash HAVING COUNT(*)>1") {
                if let Ok(it) = stmt.query_map([], |r| r.get::<_, String>(0)) { v = it.filter_map(|r| r.ok()).collect(); }
            }
            v
        };
        for hash in dup_hashes {
            let rows: Vec<(i64, String, String)> = conn.prepare(
                "SELECT rowid,id,content FROM memory WHERE hash=?1 AND status='active' ORDER BY confidence DESC, updated_ms DESC")
                .and_then(|mut s| s.query_map(params![hash], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .map(|it| it.filter_map(|r| r.ok()).collect()))
                .unwrap_or_default();
            for (rowid, id, content) in rows.into_iter().skip(1) {
                if conn
                    .execute(
                        "UPDATE memory SET status='archived', updated_ms=?1 WHERE id=?2",
                        params![now, id],
                    )
                    .is_ok()
                {
                    fts_delete(&conn, rowid, &content);
                    deduped += 1;
                }
            }
        }
        // Expired -> archived.
        let exp_rows: Vec<(i64, String, String)> = conn.prepare(
            "SELECT rowid,id,content FROM memory WHERE status='active' AND expires_ms IS NOT NULL AND expires_ms<=?1")
            .and_then(|mut s| s.query_map(params![now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map(|it| it.filter_map(|r| r.ok()).collect()))
            .unwrap_or_default();
        for (rowid, id, content) in exp_rows {
            if conn
                .execute(
                    "UPDATE memory SET status='archived', updated_ms=?1 WHERE id=?2",
                    params![now, id],
                )
                .is_ok()
            {
                fts_delete(&conn, rowid, &content);
                expired += 1;
            }
        }
        // Old recall (>30 days) grouped by scope/owner for summarization.
        let cutoff = now - 30 * 86_400_000;
        let mut map: RecallGroupMap = Default::default();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT scope,owner,id,rowid,content FROM memory WHERE layer='recall' AND status='active' AND updated_ms<?1 ORDER BY updated_ms LIMIT 500") {
            if let Ok(it) = stmt.query_map(params![cutoff], |r| Ok((
                r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?, r.get::<_, String>(4)?))) {
                for (scope, owner, id, rowid, content) in it.filter_map(|r| r.ok()) {
                    map.entry((scope, owner)).or_default().push((id, rowid, content));
                }
            }
        }
        groups = map.into_iter().map(|((a, b), v)| (a, b, v)).collect();
    }
    // Phase 2: write archival summaries via add() (lock released), then archive originals.
    for (scope, owner, rows) in groups {
        if rows.len() < 3 {
            continue;
        } // too few to summarize; leave as recall
        let joined = rows
            .iter()
            .map(|(_, _, c)| format!("- {}", util::truncate(c, 300)))
            .collect::<Vec<_>>()
            .join("\n");
        let summary = format!(
            "Ringkasan arsip recall lama ({} entri, scope {}):\n{}",
            rows.len(),
            scope,
            joined
        );
        let sid = add(
            db,
            MemoryEntry {
                layer: "archival",
                scope: &scope,
                owner: &owner,
                content: &summary,
                source: "consolidation",
                trust: "system",
                confidence: 0.6,
            },
        );
        if sid.is_empty() {
            continue;
        }
        summaries += 1;
        let conn = db.lock().unwrap();
        for (id, rowid, content) in &rows {
            if conn.execute("UPDATE memory SET status='archived', updated_ms=?1 WHERE id=?2 AND status='active'",
                params![now, id]).is_ok() {
                fts_delete(&conn, *rowid, content); archived_recall += 1;
            }
        }
    }
    let result = json!({"deduped": deduped, "expired_archived": expired,
        "recall_archived": archived_recall, "archival_summaries": summaries});
    log_info(
        "MEMORY_CONSOLIDATED",
        format!("konsolidasi selesai: {}", result),
    );
    result
}

// ---------- embedding opsional via provider peran "embedding" ----------

fn fetch_embedding(
    cfg: &Config,
    secrets: &Secrets,
    text: &str,
) -> Result<Option<Vec<f64>>, String> {
    if cfg.memory.embedding == "off" || cfg.memory.embedding == "false" {
        return Ok(None);
    }
    // Satu jalur embedding untuk semua protokol (OpenAI/Gemini) lewat
    // provider::embed; header rahasia + redaksi secret ditangani di sana.
    let client = match crate::provider::ProviderClient::for_role(cfg, secrets, "embedding") {
        Some(c) if c.cfg.capabilities.embedding != "false" => c,
        _ => return Ok(None),
    };
    let texts = vec![util::truncate(text, 8000)];
    match client.embed(&texts) {
        Ok(vecs) => {
            let v: Vec<f64> = vecs
                .into_iter()
                .next()
                .unwrap_or_default()
                .into_iter()
                .map(|x| x as f64)
                .collect();
            if v.is_empty() {
                log_err(
                    "MEMORY_EMBED_EMPTY",
                    "provider tidak mengembalikan vektor embedding",
                    format!("profil {}", client.cfg.name),
                );
                Err("embedding kosong".into())
            } else {
                Ok(Some(v))
            }
        }
        Err(e) => {
            // Error provider sudah dilog terstruktur di provider.rs; di sini
            // cukup catat dampaknya ke memori (fallback FTS oleh pemanggil).
            log_err(
                "MEMORY_EMBED_FAILED",
                "embedding gagal; pencarian memakai FTS",
                e.to_string(),
            );
            Err(e.to_string())
        }
    }
}

/// Embed one memory row and store the vector. Ok(false) = no embedding
/// provider configured (FTS remains the search path), not an error.
pub fn embed_and_store(cfg: &Config, secrets: &Secrets, db: &Db, id: &str) -> Result<bool, String> {
    let content: Option<String> = {
        let conn = db.lock().unwrap();
        conn.query_row(
            "SELECT content FROM memory WHERE id=?1 AND status='active'",
            params![id],
            |r| r.get(0),
        )
        .ok()
    };
    let content = match content {
        Some(c) => c,
        None => {
            log_warn(
                "MEMORY_EMBED_NOT_FOUND",
                format!("memori {} tidak ditemukan/aktif", id),
            );
            return Ok(false);
        }
    };
    match fetch_embedding(cfg, secrets, &content)? {
        None => {
            log_info(
                "MEMORY_EMBED_SKIPPED",
                "tidak ada provider embedding; memakai FTS",
            );
            Ok(false)
        }
        Some(v) => {
            let conn = db.lock().unwrap();
            conn.execute(
                "UPDATE memory SET embedding=?1 WHERE id=?2",
                params![serde_json::to_string(&v).unwrap_or_default(), id],
            )
            .map_err(|e| {
                log_err(
                    "MEMORY_EMBED_STORE_FAILED",
                    "gagal menyimpan embedding",
                    e.to_string(),
                );
                e.to_string()
            })?;
            Ok(true)
        }
    }
}

fn cosine(a: &[f64], b: &[f64]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0.0, 0.0, 0.0);
    for i in 0..a.len() {
        dot += a[i] * b[i];
        na += a[i] * a[i];
        nb += b[i] * b[i];
    }
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na.sqrt() * nb.sqrt())
    }
}

/// Isi embedding untuk baris aktif terbaru yang belum punya vektor (maks
/// `limit`), supaya pencarian semantik punya bahan tanpa jalur tulis khusus.
/// Mengembalikan jumlah yang berhasil; kegagalan per baris dilog, tidak fatal.
fn backfill_embeddings(cfg: &Config, secrets: &Secrets, db: &Db, limit: usize) -> usize {
    let ids: Vec<String> = {
        let conn = db.lock().unwrap();
        let prepared = conn.prepare(
            "SELECT id FROM memory WHERE status='active' AND embedding IS NULL \
             AND (expires_ms IS NULL OR expires_ms > ?1) \
             ORDER BY updated_ms DESC LIMIT ?2",
        );
        match prepared {
            Ok(mut stmt) => stmt
                .query_map(params![util::now_ms(), limit as i64], |r| {
                    r.get::<_, String>(0)
                })
                .map(|it| it.filter_map(|r| r.ok()).collect())
                .unwrap_or_default(),
            Err(e) => {
                log_err(
                    "MEMORY_EMBED_BACKFILL_QUERY_FAILED",
                    "gagal mencari memori tanpa embedding",
                    e.to_string(),
                );
                vec![]
            }
        }
    };
    let mut done = 0usize;
    for id in &ids {
        match embed_and_store(cfg, secrets, db, id) {
            Ok(true) => done += 1,
            // Tidak ada provider / provider gagal: berhenti, jangan hajar berulang.
            Ok(false) | Err(_) => break,
        }
    }
    if done > 0 {
        log_info(
            "MEMORY_EMBED_BACKFILL",
            format!("{} embedding memori diisi (backfill)", done),
        );
    }
    done
}

/// Pencarian memori utama bila config/secrets tersedia: hasil semantik
/// (cosine atas embedding tersimpan) digabung di depan hasil FTS/LIKE
/// `search`, didedup per id. Tanpa provider embedding, embedding kosong,
/// atau provider gagal -> murni FTS (fallback, bukan error). Baris tanpa
/// vektor di-backfill terbatas saat belum ada vektor sama sekali yang cocok.
pub fn semantic_search(
    cfg: &Config,
    secrets: &Secrets,
    db: &Db,
    query: &str,
    limit: usize,
) -> Vec<Value> {
    let limit = if limit == 0 { 10 } else { limit.min(200) };
    let qvec = match fetch_embedding(cfg, secrets, query) {
        Ok(Some(v)) => v,
        // Belum diatur / nonaktif / provider gagal: FTS tetap jalan.
        Ok(None) | Err(_) => return search(db, query, limit),
    };
    let mut scored = scored_embeddings(db, &qvec);
    if scored.is_empty() && backfill_embeddings(cfg, secrets, db, 20) > 0 {
        scored = scored_embeddings(db, &qvec);
    }
    if scored.is_empty() {
        return search(db, query, limit);
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<Value> = Vec::new();
    let mut seen: std::collections::HashSet<String> = Default::default();
    for (_, v) in scored {
        if let Some(id) = v.get("id").and_then(|i| i.as_str()) {
            seen.insert(id.to_string());
        }
        out.push(v);
        if out.len() >= limit {
            return out;
        }
    }
    // Augment: tambahkan hit FTS yang tidak tertangkap semantik.
    for v in search(db, query, limit) {
        let id = v.get("id").and_then(|i| i.as_str()).unwrap_or("");
        if !seen.contains(id) {
            out.push(v);
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

/// Skor cosine semua embedding aktif yang belum kedaluwarsa (scan dibatasi
/// 2000 baris terbaru agar tetap ringan di Termux/ARM).
fn scored_embeddings(db: &Db, qvec: &[f64]) -> Vec<(f64, Value)> {
    let conn = db.lock().unwrap();
    let sql = format!(
        "SELECT {}, m.embedding FROM memory m WHERE m.status='active' \
         AND m.embedding IS NOT NULL \
         AND (m.expires_ms IS NULL OR m.expires_ms > ?1) \
         ORDER BY m.updated_ms DESC LIMIT 2000",
        COLS
    );
    let mut scored: Vec<(f64, Value)> = vec![];
    match conn.prepare(&sql) {
        Ok(mut stmt) => {
            let rows = stmt.query_map(params![util::now_ms()], |r| {
                let emb: Option<String> = r.get(11)?;
                Ok((row_json(r, None)?, emb))
            });
            if let Ok(it) = rows {
                for (mut v, emb) in it.filter_map(|r| r.ok()) {
                    if let Some(emb) = emb {
                        if let Ok(vec) = serde_json::from_str::<Vec<f64>>(&emb) {
                            let s = cosine(qvec, &vec);
                            // Ambang relevansi: di bawah ini FTS lebih dipercaya.
                            if s >= 0.2 {
                                v["score"] = json!(s);
                                v["match"] = json!("semantic");
                                scored.push((s, v));
                            }
                        }
                    }
                }
            }
        }
        Err(e) => log_err(
            "MEMORY_SEMANTIC_QUERY_FAILED",
            "gagal membaca embedding memori",
            e.to_string(),
        ),
    }
    scored
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry<'a>(layer: &'a str, content: &'a str, confidence: f64) -> MemoryEntry<'a> {
        MemoryEntry {
            layer,
            scope: "user",
            owner: "jack",
            content,
            source: "chat",
            trust: "user_instruction",
            confidence,
        }
    }
    fn test_db() -> (Db, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("neko-mem-test-{}", util::new_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        (crate::store::open(&dir.join("state.sqlite")).unwrap(), dir)
    }
    #[test]
    fn fts_search_and_tombstone() {
        let (db, dir) = test_db();
        let id = add(
            &db,
            entry("recall", "Jack suka kopi tubruk tanpa gula", 0.9),
        );
        assert!(!id.is_empty());
        add(&db, entry("recall", "Jack tinggal di Indramayu", 0.9));
        let hits = search(&db, "kopi tubruk", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["provenance"]["source"], "chat");
        // dedup returns same id
        let again = add(
            &db,
            entry("recall", "Jack suka kopi tubruk tanpa gula", 0.8),
        );
        assert_eq!(again, id);
        // tombstone removes from search (FTS + status filter)
        assert_eq!(forget_guarded(&db, &id, false)["deleted"], 1);
        assert!(search(&db, "kopi tubruk", 10).is_empty());
        assert_eq!(search(&db, "Indramayu", 10).len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn contradiction_supersedes() {
        let (db, dir) = test_db();
        add(&db, entry("core", "kota tinggal: Jakarta", 0.8));
        add(&db, entry("core", "kota tinggal: Indramayu", 0.9));
        let hits = search(&db, "kota tinggal", 10);
        assert_eq!(hits.len(), 1);
        assert!(hits[0]["content"].as_str().unwrap().contains("Indramayu"));
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn cosine_dan_fallback_semantik_tanpa_provider() {
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-9);
        assert_eq!(cosine(&[1.0], &[1.0, 2.0]), 0.0);
        let (db, dir) = test_db();
        add(&db, entry("recall", "Jack suka kopi tubruk", 0.9));
        // Tanpa provider embedding: semantic_search jatuh ke FTS, bukan kosong/error.
        let cfg = Config::default();
        let secrets = Secrets::default();
        let hits = semantic_search(&cfg, &secrets, &db, "kopi", 10);
        assert_eq!(hits.len(), 1);
        // embed_and_store tanpa provider = Ok(false), bukan error.
        let id = hits[0]["id"].as_str().unwrap().to_string();
        assert_eq!(embed_and_store(&cfg, &secrets, &db, &id), Ok(false));
        let _ = std::fs::remove_dir_all(dir);
    }
}
