use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::log::LogRecord;
use crate::util;

pub type Db = Arc<Mutex<Connection>>;

pub fn open(path: &Path) -> Result<Db, String> {
    open_inner(path, true)
}
/// Buka DB tanpa pemulihan startup (tidak me-reset tugas/intent running):
/// untuk proses kedua (mis. setup) saat gateway sedang jalan.
pub fn open_existing(path: &Path) -> Result<Db, String> {
    open_inner(path, false)
}
fn open_inner(path: &Path, recover: bool) -> Result<Db, String> {
    if let Some(p) = path.parent() {
        let _ = util::ensure_dir(p);
    }
    let conn = Connection::open(path).map_err(|e| {
        LogRecord::new(
            "fatal",
            "sqlite",
            "SQLITE_OPEN_FAILED",
            format!("gagal membuka {}", path.display()),
        )
        .cause(e.to_string())
        .hint(
            "periksa izin/storage; database harus di storage internal Termux, bukan shared storage",
        )
        .emit();
        e.to_string()
    })?;
    let db = Arc::new(Mutex::new(conn));
    init_inner(&db, recover)?;
    Ok(db)
}

fn exec(db: &Db, sql: &str) -> Result<(), String> {
    let conn = db.lock().unwrap();
    conn.execute_batch(sql).map_err(|e| {
        LogRecord::new(
            "error",
            "sqlite",
            "SQLITE_SCHEMA_FAILED",
            "gagal menjalankan skema/migrasi SQLite",
        )
        .cause(e.to_string())
        .emit();
        e.to_string()
    })
}

#[allow(dead_code)]
pub fn init(db: &Db) -> Result<(), String> {
    init_inner(db, true)
}
fn init_inner(db: &Db, recover: bool) -> Result<(), String> {
    exec(db, "
        PRAGMA journal_mode=WAL;
        PRAGMA synchronous=FULL;
        PRAGMA foreign_keys=ON;
        PRAGMA busy_timeout=5000;
        PRAGMA journal_size_limit=8388608;
        CREATE TABLE IF NOT EXISTS meta(k TEXT PRIMARY KEY, v TEXT);
        CREATE TABLE IF NOT EXISTS sessions(id TEXT PRIMARY KEY, parent_id TEXT, title TEXT, agent TEXT DEFAULT 'main',
            provider TEXT, model TEXT, created_ms INTEGER, updated_ms INTEGER, status TEXT DEFAULT 'active');
        CREATE TABLE IF NOT EXISTS nodes(id TEXT PRIMARY KEY, session_id TEXT, parent_id TEXT, kind TEXT,
            content TEXT, trust TEXT, opaque TEXT, created_ms INTEGER);
        CREATE TABLE IF NOT EXISTS events(id TEXT PRIMARY KEY, ts_ms INTEGER, session_id TEXT, task_id TEXT,
            kind TEXT, actor TEXT, summary TEXT, payload TEXT, hash TEXT, trace_id TEXT);
        CREATE INDEX IF NOT EXISTS idx_events_task ON events(task_id, ts_ms);
        CREATE INDEX IF NOT EXISTS idx_events_session ON events(session_id, ts_ms);
        CREATE TABLE IF NOT EXISTS tasks(id TEXT PRIMARY KEY, session_id TEXT, goal TEXT, status TEXT,
            step INTEGER DEFAULT 0, created_ms INTEGER, updated_ms INTEGER, result TEXT, error TEXT,
            tokens_in INTEGER DEFAULT 0, tokens_out INTEGER DEFAULT 0, cost REAL DEFAULT 0, trace_id TEXT);
        CREATE TABLE IF NOT EXISTS intents(id TEXT PRIMARY KEY, task_id TEXT, action_hash TEXT, tool TEXT,
            args TEXT, status TEXT, result TEXT, created_ms INTEGER, updated_ms INTEGER);
        CREATE TABLE IF NOT EXISTS approvals(nonce TEXT PRIMARY KEY, task_id TEXT, action_hash TEXT, tool TEXT,
            summary TEXT, user_id INTEGER, chat_id INTEGER, message_id INTEGER, status TEXT,
            created_ms INTEGER, expires_ms INTEGER, policy_version TEXT);
        CREATE TABLE IF NOT EXISTS telegram_inbox(update_id INTEGER PRIMARY KEY, payload TEXT, status TEXT,
            received_ms INTEGER, processed_ms INTEGER);
        CREATE TABLE IF NOT EXISTS memory(id TEXT PRIMARY KEY, layer TEXT, scope TEXT, owner TEXT, content TEXT,
            source TEXT, trust TEXT, confidence REAL, created_ms INTEGER, updated_ms INTEGER,
            expires_ms INTEGER, status TEXT DEFAULT 'active', supersedes TEXT, hash TEXT, embedding TEXT);
        CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(content, content='memory', content_rowid='rowid');
        CREATE TABLE IF NOT EXISTS skills(name TEXT PRIMARY KEY, path TEXT, hash TEXT, version INTEGER,
            trigger_desc TEXT, permissions TEXT, uses INTEGER DEFAULT 0, successes INTEGER DEFAULT 0,
            failures INTEGER DEFAULT 0, status TEXT DEFAULT 'active', updated_ms INTEGER);
        CREATE TABLE IF NOT EXISTS cron_jobs(id TEXT PRIMARY KEY, name TEXT, schedule TEXT, kind TEXT,
            payload TEXT, enabled INTEGER DEFAULT 1, missed_policy TEXT DEFAULT 'coalesce',
            last_run_ms INTEGER, next_run_ms INTEGER, status TEXT DEFAULT 'scheduled');
        CREATE TABLE IF NOT EXISTS queue(id TEXT PRIMARY KEY, kind TEXT, payload TEXT, priority INTEGER DEFAULT 5,
            status TEXT DEFAULT 'pending', created_ms INTEGER, expires_ms INTEGER, attempts INTEGER DEFAULT 0, last_error TEXT);
        CREATE TABLE IF NOT EXISTS learning_ledger(id TEXT PRIMARY KEY, ts_ms INTEGER, kind TEXT, target TEXT,
            proposal TEXT, eval_result TEXT, decision TEXT, snapshot TEXT, detail TEXT);
        CREATE TABLE IF NOT EXISTS trajectories(id TEXT PRIMARY KEY, task_id TEXT, session_id TEXT, ts_ms INTEGER,
            goal TEXT, outcome TEXT, steps TEXT, feedback TEXT, diagnosis TEXT);
        CREATE TABLE IF NOT EXISTS artifacts(id TEXT PRIMARY KEY, path TEXT, kind TEXT, size INTEGER,
            sha256 TEXT, created_ms INTEGER, expires_ms INTEGER, source TEXT);
        CREATE TABLE IF NOT EXISTS capability_cache(k TEXT PRIMARY KEY, v TEXT, ts_ms INTEGER, expires_ms INTEGER);
        CREATE TABLE IF NOT EXISTS metrics(id TEXT PRIMARY KEY, ts_ms INTEGER, name TEXT, value REAL, labels TEXT);
        CREATE TABLE IF NOT EXISTS mcp_tools(server TEXT, tool TEXT, definition TEXT, hash TEXT, approved INTEGER DEFAULT 0,
            PRIMARY KEY(server, tool));
        INSERT OR IGNORE INTO meta(k,v) VALUES('schema_version','1');
    ")?;
    // FTS triggers (external content)
    let _ = exec(db, "
        CREATE TRIGGER IF NOT EXISTS memory_ai AFTER INSERT ON memory BEGIN
            INSERT INTO memory_fts(rowid, content) VALUES (new.rowid, new.content); END;
        CREATE TRIGGER IF NOT EXISTS memory_ad AFTER DELETE ON memory BEGIN
            INSERT INTO memory_fts(memory_fts, rowid, content) VALUES('delete', old.rowid, old.content); END;
        CREATE TRIGGER IF NOT EXISTS memory_au AFTER UPDATE ON memory BEGIN
            INSERT INTO memory_fts(memory_fts, rowid, content) VALUES('delete', old.rowid, old.content);
            INSERT INTO memory_fts(rowid, content) VALUES (new.rowid, new.content); END;
    ");
    // Migrasi kolom claim scheduler (DB lama): lease agar claim
    // transaksional bisa dipulihkan bila pekerja mati di tengah jalan.
    ensure_column(db, "cron_jobs", "claimed_ms", "INTEGER");
    ensure_column(db, "queue", "claimed_ms", "INTEGER");
    // recover unknown intents: running at startup = outcome unknown
    if recover {
        let conn = db.lock().unwrap();
        match conn.execute("UPDATE intents SET status='needs_reconciliation', updated_ms=?1 WHERE status='running'", params![util::now_ms()]) {
            Ok(n) if n > 0 => LogRecord::new("warn", "system", "RESUME_UNKNOWN_ACTIONS",
                format!("{} aksi berstatus tidak diketahui setelah restart; tidak diulang otomatis", n))
                .hint("periksa `neko status` lalu rekonsiliasi manual").emit(),
            Ok(_) => {}
            Err(e) => LogRecord::new("error", "sqlite", "SQLITE_RECOVER_FAILED", "gagal memulihkan intent").cause(e.to_string()).emit(),
        }
        let _ = conn.execute("UPDATE tasks SET status='paused' WHERE status IN ('running','executing_tools','calling_model')", []);
    }
    Ok(())
}

fn ensure_column(db: &Db, table: &str, column: &str, decl: &str) {
    let conn = db.lock().unwrap();
    let exists = conn
        .prepare(&format!("PRAGMA table_info({})", table))
        .and_then(|mut stmt| {
            stmt.query_map([], |r| r.get::<_, String>(1))
                .map(|it| it.filter_map(|r| r.ok()).any(|n| n == column))
        })
        .unwrap_or(false);
    if !exists {
        if let Err(e) = conn.execute(
            &format!("ALTER TABLE {} ADD COLUMN {} {}", table, column, decl),
            [],
        ) {
            LogRecord::new(
                "error",
                "sqlite",
                "SQLITE_MIGRATION_FAILED",
                format!("gagal menambah kolom {}.{}", table, column),
            )
            .cause(e.to_string())
            .emit();
        }
    }
}

pub fn meta_delete(db: &Db, k: &str) -> bool {
    let conn = db.lock().unwrap();
    conn.execute("DELETE FROM meta WHERE k=?1", params![k])
        .map(|n| n > 0)
        .unwrap_or(false)
}

pub fn event(
    db: &Db,
    session: Option<&str>,
    task: Option<&str>,
    kind: &str,
    actor: &str,
    summary: &str,
    payload: &Value,
) {
    let id = util::new_id("evt");
    let payload_s = crate::log::redact(&payload.to_string());
    let hash = util::sha256_hex(format!("{}{}{}", id, kind, payload_s).as_bytes());
    let conn = db.lock().unwrap();
    if let Err(e) = conn.execute(
        "INSERT INTO events(id,ts_ms,session_id,task_id,kind,actor,summary,payload,hash,trace_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![id, util::now_ms(), session, task, kind, actor, crate::log::redact(summary), payload_s, hash, crate::log::current_trace()]) {
        LogRecord::new("error", "sqlite", "EVENT_WRITE_FAILED", format!("gagal menulis event {}", kind)).cause(e.to_string()).emit();
    }
}

pub fn meta_get(db: &Db, k: &str) -> Option<String> {
    let conn = db.lock().unwrap();
    conn.query_row("SELECT v FROM meta WHERE k=?1", params![k], |r| r.get(0))
        .ok()
}
pub fn meta_set(db: &Db, k: &str, v: &str) {
    let conn = db.lock().unwrap();
    if let Err(e) = conn.execute(
        "INSERT INTO meta(k,v) VALUES(?1,?2) ON CONFLICT(k) DO UPDATE SET v=?2",
        params![k, v],
    ) {
        LogRecord::new(
            "error",
            "sqlite",
            "META_WRITE_FAILED",
            format!("gagal menulis meta {}", k),
        )
        .cause(e.to_string())
        .emit();
    }
}

pub fn create_session(db: &Db, parent: Option<&str>, title: &str, agent: &str) -> String {
    let id = util::new_id("ses");
    let conn = db.lock().unwrap();
    if let Err(e) = conn.execute("INSERT INTO sessions(id,parent_id,title,agent,created_ms,updated_ms) VALUES(?1,?2,?3,?4,?5,?5)",
        params![id, parent, crate::log::redact(title), agent, util::now_ms()]) {
        LogRecord::new("error", "sqlite", "SESSION_CREATE_FAILED", "gagal membuat sesi").cause(e.to_string()).emit();
    }
    id
}
pub fn add_node(
    db: &Db,
    session: &str,
    parent: Option<&str>,
    kind: &str,
    content: &str,
    trust: &str,
    opaque: Option<&Value>,
) -> String {
    let id = util::new_id("node");
    let conn = db.lock().unwrap();
    if let Err(e) = conn.execute("INSERT INTO nodes(id,session_id,parent_id,kind,content,trust,opaque,created_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![id, session, parent, kind, crate::log::redact(content), trust,
                opaque.map(|v| crate::log::redact(&v.to_string())), util::now_ms()]) {
        LogRecord::new("error", "sqlite", "NODE_WRITE_FAILED", "gagal menulis node sesi").cause(e.to_string()).emit();
    }
    let _ = conn.execute(
        "UPDATE sessions SET updated_ms=?1 WHERE id=?2",
        params![util::now_ms(), session],
    );
    id
}
pub fn session_nodes(db: &Db, session: &str, limit: usize) -> Vec<Value> {
    let conn = db.lock().unwrap();
    let mut stmt = match conn.prepare("SELECT id,parent_id,kind,content,trust,opaque,created_ms FROM nodes WHERE session_id=?1 ORDER BY rowid DESC LIMIT ?2") {
        Ok(s) => s, Err(e) => { LogRecord::new("error", "sqlite", "NODE_READ_FAILED", "gagal membaca node").cause(e.to_string()).emit(); return vec![]; }
    };
    let rows = stmt.query_map(params![session, limit as i64], |r| {
        Ok(json!({"id": r.get::<_,String>(0)?, "parent_id": r.get::<_,Option<String>>(1)?,
            "kind": r.get::<_,String>(2)?, "content": r.get::<_,String>(3)?, "trust": r.get::<_,String>(4)?,
            "opaque": r.get::<_,Option<String>>(5)?, "created_ms": r.get::<_,i64>(6)?}))
    });
    let mut v: Vec<Value> = rows
        .map(|it| it.filter_map(|r| r.ok()).collect())
        .unwrap_or_default();
    v.reverse();
    v
}
pub fn list_sessions(db: &Db, limit: usize) -> Vec<Value> {
    let conn = db.lock().unwrap();
    let mut stmt = match conn.prepare("SELECT id,parent_id,title,agent,provider,model,created_ms,updated_ms,status FROM sessions ORDER BY updated_ms DESC LIMIT ?1") {
        Ok(s) => s, Err(_) => return vec![]
    };
    let rows = stmt.query_map(params![limit as i64], |r| Ok(json!({
        "id": r.get::<_,String>(0)?, "parent_id": r.get::<_,Option<String>>(1)?, "title": r.get::<_,Option<String>>(2)?,
        "agent": r.get::<_,String>(3)?, "provider": r.get::<_,Option<String>>(4)?, "model": r.get::<_,Option<String>>(5)?,
        "created_ms": r.get::<_,i64>(6)?, "updated_ms": r.get::<_,i64>(7)?, "status": r.get::<_,String>(8)? })));
    rows.map(|it| it.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}

pub fn create_task(db: &Db, session: &str, goal: &str) -> String {
    let id = util::new_id("task");
    let conn = db.lock().unwrap();
    if let Err(e) = conn.execute("INSERT INTO tasks(id,session_id,goal,status,created_ms,updated_ms,trace_id) VALUES(?1,?2,?3,'queued',?4,?4,?5)",
        params![id, session, crate::log::redact_goal(goal), util::now_ms(), crate::log::current_trace()]) {
        LogRecord::new("error", "sqlite", "TASK_CREATE_FAILED", "gagal membuat tugas").cause(e.to_string()).emit();
    }
    id
}
pub fn task_update(
    db: &Db,
    id: &str,
    status: &str,
    step: Option<i64>,
    result: Option<&str>,
    error: Option<&str>,
) {
    let conn = db.lock().unwrap();
    if let Err(e) = conn.execute("UPDATE tasks SET status=?1, step=COALESCE(?2,step), result=COALESCE(?3,result), error=COALESCE(?4,error), updated_ms=?5 WHERE id=?6",
        params![status, step, result, error, util::now_ms(), id]) {
        LogRecord::new("error", "sqlite", "TASK_UPDATE_FAILED", "gagal memperbarui tugas").cause(e.to_string()).task(id).emit();
    }
}
pub fn task_add_usage(db: &Db, id: &str, tin: i64, tout: i64, cost: f64) {
    let conn = db.lock().unwrap();
    let _ = conn.execute("UPDATE tasks SET tokens_in=tokens_in+?1, tokens_out=tokens_out+?2, cost=cost+?3 WHERE id=?4",
        params![tin, tout, cost, id]);
}
pub fn get_task(db: &Db, id: &str) -> Option<Value> {
    let conn = db.lock().unwrap();
    conn.query_row("SELECT id,session_id,goal,status,step,result,error,tokens_in,tokens_out,cost,trace_id,created_ms,updated_ms FROM tasks WHERE id=?1",
        params![id], |r| Ok(json!({"id":r.get::<_,String>(0)?,"session_id":r.get::<_,String>(1)?,"goal":r.get::<_,String>(2)?,
            "status":r.get::<_,String>(3)?,"step":r.get::<_,i64>(4)?,"result":r.get::<_,Option<String>>(5)?,
            "error":r.get::<_,Option<String>>(6)?,"tokens_in":r.get::<_,i64>(7)?,"tokens_out":r.get::<_,i64>(8)?,"cost":r.get::<_,f64>(9)?,
            "trace_id":r.get::<_,Option<String>>(10)?,"created_ms":r.get::<_,Option<i64>>(11)?,"updated_ms":r.get::<_,Option<i64>>(12)?}))).ok()
}

pub fn intent_begin(db: &Db, task: &str, tool: &str, args: &Value) -> (String, String) {
    let id = util::new_id("intent");
    let hash = util::sha256_hex(format!("{}:{}", tool, args).as_bytes());
    let conn = db.lock().unwrap();
    if let Err(e) = conn.execute("INSERT INTO intents(id,task_id,action_hash,tool,args,status,created_ms,updated_ms) VALUES(?1,?2,?3,?4,?5,'running',?6,?6)",
        params![id, task, hash, tool, crate::log::redact(&args.to_string()), util::now_ms()]) {
        LogRecord::new("error", "sqlite", "INTENT_WRITE_FAILED", "gagal menulis intent log sebelum aksi").cause(e.to_string()).task(task).emit();
    }
    (id, hash)
}
pub fn intent_finish(db: &Db, id: &str, status: &str, result: &str) {
    let conn = db.lock().unwrap();
    if let Err(e) = conn.execute(
        "UPDATE intents SET status=?1, result=?2, updated_ms=?3 WHERE id=?4",
        params![
            status,
            crate::log::redact(&util::truncate(result, 4000)),
            util::now_ms(),
            id
        ],
    ) {
        LogRecord::new(
            "error",
            "sqlite",
            "INTENT_FINISH_FAILED",
            "gagal mencatat hasil aksi; status dapat menjadi tidak diketahui",
        )
        .cause(e.to_string())
        .emit();
    }
}
pub fn unknown_intents(db: &Db) -> Vec<Value> {
    let conn = db.lock().unwrap();
    let mut stmt = match conn.prepare("SELECT id,task_id,tool,args,status FROM intents WHERE status='needs_reconciliation' ORDER BY created_ms DESC LIMIT 50") {
        Ok(s) => s, Err(_) => return vec![]
    };
    let rows = stmt.query_map([], |r| {
        Ok(
            json!({"id":r.get::<_,String>(0)?,"task_id":r.get::<_,String>(1)?,
        "tool":r.get::<_,String>(2)?,"args":r.get::<_,String>(3)?,"status":r.get::<_,String>(4)?}),
        )
    });
    rows.map(|it| it.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}

pub fn session_exists(db: &Db, id: &str) -> bool {
    let conn = db.lock().unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM sessions WHERE id=?1",
        params![id],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .unwrap_or(false)
}

/// Sesi CLI terakhir untuk di-resume: penanda eksplisit `cli_last_session`
/// bila sesinya masih ada, selain itu sesi "utama" terbaru (DB lama
/// sebelum penanda ada). Sesi Telegram/cron tidak ikut ter-resume.
pub fn cli_session_resume(db: &Db) -> Option<String> {
    if let Some(id) = meta_get(db, "cli_last_session") {
        if session_exists(db, &id) {
            return Some(id);
        }
    }
    let conn = db.lock().unwrap();
    conn.query_row(
        "SELECT id FROM sessions WHERE title='utama' ORDER BY updated_ms DESC LIMIT 1",
        [],
        |r| r.get::<_, String>(0),
    )
    .ok()
}
pub fn cli_session_remember(db: &Db, id: &str) {
    meta_set(db, "cli_last_session", id);
}
pub fn session_node_count(db: &Db, session: &str) -> i64 {
    let conn = db.lock().unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM nodes WHERE session_id=?1",
        params![session],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

// ---------- izin selamanya (approval_always:<hash>) ----------
// agent::record_always_approval hanya menyimpan hash+timestamp; label
// manusiawi disimpan terpisah oleh UI saat izin diberikan, supaya
// /permissions bisa menampilkan dan mencabutnya dengan masuk akal.
pub fn record_always_label(db: &Db, action_hash: &str, label: &str) {
    if action_hash.len() >= 16 && action_hash.chars().all(|c| c.is_ascii_hexdigit()) {
        let clean = crate::log::redact(label);
        let mut lines = clean.lines().map(|l| l.trim()).filter(|l| !l.is_empty());
        let first = lines.next().unwrap_or("");
        // Sertakan perintah persisnya bila ada, agar daftar terbaca.
        let command = clean
            .lines()
            .skip_while(|l| l.trim() != "perintah persis:")
            .nth(1)
            .map(|l| l.trim())
            .filter(|l| !l.is_empty());
        let text = match command {
            Some(cmd) => format!("{}: {}", first, cmd),
            None => first.to_string(),
        };
        meta_set(
            db,
            &format!("approval_always_label:{}", action_hash),
            &util::truncate(&text, 160),
        );
    }
}
pub fn list_always_approvals(db: &Db) -> Vec<Value> {
    let rows: Vec<(String, String)> = {
        let conn = db.lock().unwrap();
        let mut stmt = match conn
            .prepare("SELECT k,v FROM meta WHERE k LIKE 'approval_always:%' ORDER BY v DESC")
        {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        let mapped = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)));
        mapped
            .map(|it| it.filter_map(|r| r.ok()).collect())
            .unwrap_or_default()
    };
    rows.into_iter()
        .filter_map(|(k, v)| {
            let hash = k.strip_prefix("approval_always:")?.to_string();
            if hash.starts_with("label:") {
                return None;
            }
            let label =
                meta_get(db, &format!("approval_always_label:{}", hash)).unwrap_or_default();
            Some(json!({
                "hash": hash,
                "granted_ms": v.parse::<i64>().unwrap_or(0),
                "label": label,
            }))
        })
        .collect()
}
pub fn revoke_always_approval(db: &Db, action_hash: &str) -> bool {
    let removed = meta_delete(db, &format!("approval_always:{}", action_hash));
    meta_delete(db, &format!("approval_always_label:{}", action_hash));
    removed
}
/// Pilih hash dari selector /permissions: nomor urut daftar, prefix hash
/// unik (>=4), atau "all"/"semua". Ambigu/tidak ketemu = Err jujur.
pub fn resolve_always_selector(list: &[Value], selector: &str) -> Result<Vec<String>, String> {
    let sel = selector.trim().to_lowercase();
    if sel == "all" || sel == "semua" {
        return Ok(list
            .iter()
            .filter_map(|v| v["hash"].as_str().map(|h| h.to_string()))
            .collect());
    }
    if let Ok(n) = sel.parse::<usize>() {
        if n >= 1 && n <= list.len() {
            return Ok(vec![list[n - 1]["hash"].as_str().unwrap_or("").to_string()]);
        }
        return Err(format!("nomor {} di luar daftar (1-{})", n, list.len()));
    }
    if sel.len() < 4 || !sel.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("pakai nomor daftar, prefix hash, atau all".into());
    }
    let hits: Vec<String> = list
        .iter()
        .filter_map(|v| v["hash"].as_str())
        .filter(|h| h.starts_with(&sel))
        .map(|h| h.to_string())
        .collect();
    match hits.len() {
        1 => Ok(hits),
        0 => Err(format!("tidak ada izin dengan hash {}", sel)),
        _ => Err(format!("prefix {} ambigu ({} izin cocok)", sel, hits.len())),
    }
}

pub fn metric(db: &Db, name: &str, value: f64, labels: &Value) {
    let conn = db.lock().unwrap();
    let _ = conn.execute(
        "INSERT INTO metrics(id,ts_ms,name,value,labels) VALUES(?1,?2,?3,?4,?5)",
        params![
            util::new_id("met"),
            util::now_ms(),
            name,
            value,
            labels.to_string()
        ],
    );
}
pub fn integrity_check(db: &Db) -> Result<String, String> {
    let conn = db.lock().unwrap();
    conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
        .map_err(|e| {
            LogRecord::new(
                "error",
                "sqlite",
                "SQLITE_INTEGRITY_FAILED",
                "integrity_check gagal",
            )
            .cause(e.to_string())
            .emit();
            e.to_string()
        })
}
pub fn fts5_available(db: &Db) -> bool {
    let conn = db.lock().unwrap();
    conn.execute_batch("CREATE VIRTUAL TABLE IF NOT EXISTS temp.fts_probe USING fts5(x); DROP TABLE temp.fts_probe;").is_ok()
}
pub fn checkpoint(db: &Db) {
    let conn = db.lock().unwrap();
    if let Err(e) = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);") {
        LogRecord::new(
            "warn",
            "sqlite",
            "SQLITE_CHECKPOINT_FAILED",
            "checkpoint WAL gagal",
        )
        .cause(e.to_string())
        .emit();
    }
}

/// Pindah sesi via awalan id unik: tepat satu sesi cocok, selain itu
/// error jujur (tidak ada / ambigu), tidak pernah asal pilih.
pub fn resolve_session_prefix(db: &Db, prefix: &str) -> Result<String, String> {
    let prefix = prefix.trim();
    if prefix.len() < 4 {
        return Err(
            "awalan sesi terlalu pendek (min. 4 karakter); pakai /session untuk daftar".into(),
        );
    }
    let conn = db.lock().unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT id FROM sessions WHERE substr(id,1,?2)=?1 ORDER BY updated_ms DESC LIMIT 5",
        )
        .map_err(|e| e.to_string())?;
    let rows: Vec<String> = stmt
        .query_map(params![prefix, prefix.len() as i64], |r| {
            r.get::<_, String>(0)
        })
        .map(|it| it.filter_map(|r| r.ok()).collect())
        .unwrap_or_default();
    let exact: Vec<&String> = rows.iter().collect();
    match exact.len() {
        1 => Ok(exact[0].clone()),
        0 => Err(format!(
            "sesi '{}' tidak ditemukan; /session untuk daftar",
            prefix
        )),
        n => Err(format!(
            "awalan '{}' ambigu ({} sesi cocok); pakai awalan lebih panjang",
            prefix, n
        )),
    }
}
pub fn last_task_id(db: &Db, session: &str) -> Option<String> {
    let conn = db.lock().unwrap();
    conn.query_row(
        "SELECT id FROM tasks WHERE session_id=?1 ORDER BY created_ms DESC LIMIT 1",
        params![session],
        |r| r.get::<_, String>(0),
    )
    .ok()
}

/// Daftar sesi hanya dari himpunan yang diizinkan (mis. sesi milik satu
/// chat Telegram), urut terakhir diperbarui.
pub fn list_sessions_among(db: &Db, allowed: &[String]) -> Vec<Value> {
    if allowed.is_empty() {
        return vec![];
    }
    let conn = db.lock().unwrap();
    let placeholders = allowed.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT id,parent_id,title,agent,provider,model,created_ms,updated_ms,status          FROM sessions WHERE id IN ({}) ORDER BY updated_ms DESC",
        placeholders
    );
    let mut stmt = match conn.prepare(&sql) {
        Ok(s) => s,
        Err(_) => return vec![],
    };
    let rows = stmt.query_map(rusqlite::params_from_iter(allowed.iter()), |r| {
        Ok(json!({
            "id": r.get::<_,String>(0)?, "parent_id": r.get::<_,Option<String>>(1)?,
            "title": r.get::<_,Option<String>>(2)?, "agent": r.get::<_,String>(3)?,
            "provider": r.get::<_,Option<String>>(4)?, "model": r.get::<_,Option<String>>(5)?,
            "created_ms": r.get::<_,i64>(6)?, "updated_ms": r.get::<_,i64>(7)?,
            "status": r.get::<_,String>(8)? }))
    });
    rows.map(|it| it.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}
/// Resolve awalan sesi hanya di dalam himpunan yang diizinkan: sesi
/// chat lain / sesi CLI tidak bisa dipindah dari chat ini.
pub fn resolve_session_prefix_among(
    db: &Db,
    prefix: &str,
    allowed: &[String],
) -> Result<String, String> {
    let prefix = prefix.trim();
    if prefix.len() < 4 {
        return Err(
            "awalan sesi terlalu pendek (min. 4 karakter); pakai /session untuk daftar".into(),
        );
    }
    let _ = db;
    let matches: Vec<&String> = allowed.iter().filter(|id| id.starts_with(prefix)).collect();
    match matches.len() {
        1 => Ok(matches[0].clone()),
        0 => Err(format!(
            "sesi '{}' tidak ditemukan di chat ini; /session untuk daftar",
            prefix
        )),
        n => Err(format!(
            "awalan '{}' ambigu ({} sesi cocok); pakai awalan lebih panjang",
            prefix, n
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp_db(tag: &str) -> (Db, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("neko-store-test-{}-{}", tag, util::new_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        (open(&dir.join("state.sqlite")).unwrap(), dir)
    }
    #[test]
    fn resume_sesi_cli_terakhir() {
        let (db, dir) = temp_db("resume");
        assert_eq!(cli_session_resume(&db), None);
        let tg = create_session(&db, None, "telegram 123", "main");
        add_node(&db, &tg, None, "user", "halo", "user_instruction", None);
        assert_eq!(
            cli_session_resume(&db),
            None,
            "sesi telegram ikut ter-resume"
        );
        let utama = create_session(&db, None, "utama", "main");
        add_node(
            &db,
            &utama,
            None,
            "user",
            "ingat ini",
            "user_instruction",
            None,
        );
        assert_eq!(cli_session_resume(&db).as_deref(), Some(utama.as_str()));
        let baru = create_session(&db, None, "utama", "main");
        cli_session_remember(&db, &baru);
        assert_eq!(cli_session_resume(&db).as_deref(), Some(baru.as_str()));
        cli_session_remember(&db, "ses-sudah-dihapus");
        assert!(
            cli_session_resume(&db).is_some(),
            "penanda basi harus jatuh ke sesi utama terbaru"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn izin_selamanya_daftar_dan_cabut() {
        let (db, dir) = temp_db("always");
        let h1 = "a".repeat(64);
        let h2 = format!("aaaa{}", "b".repeat(60));
        meta_set(&db, &format!("approval_always:{}", h1), "1000");
        meta_set(&db, &format!("approval_always:{}", h2), "2000");
        record_always_label(&db, &h1, "Jalankan perintah\nperintah persis:\nrm x");
        let list = list_always_approvals(&db);
        assert_eq!(
            list.len(),
            2,
            "label ikut terdaftar sebagai izin: {:?}",
            list
        );
        assert!(
            list.iter()
                .any(|v| v["label"].as_str().unwrap_or("").contains("rm x")),
            "{:?}",
            list
        );
        // selector: nomor, prefix unik, ambigu, all
        assert_eq!(resolve_always_selector(&list, "1").unwrap().len(), 1);
        assert!(resolve_always_selector(&list, "9").is_err());
        assert!(
            resolve_always_selector(&list, "aa").is_err(),
            "prefix pendek diterima"
        );
        assert!(
            resolve_always_selector(&list, "aaaa").is_err(),
            "prefix ambigu diterima"
        );
        assert_eq!(
            resolve_always_selector(&list, "aaaab").unwrap(),
            vec![h2.clone()]
        );
        assert_eq!(resolve_always_selector(&list, "all").unwrap().len(), 2);
        assert!(revoke_always_approval(&db, &h1));
        assert!(!revoke_always_approval(&db, &h1));
        assert_eq!(list_always_approvals(&db).len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn kolom_claimed_ms_ada() {
        let (db, dir) = temp_db("claimcol");
        let conn = db.lock().unwrap();
        for table in ["cron_jobs", "queue"] {
            let mut stmt = conn
                .prepare(&format!("PRAGMA table_info({})", table))
                .unwrap();
            let cols: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .unwrap()
                .filter_map(|r| r.ok())
                .collect();
            assert!(
                cols.iter().any(|c| c == "claimed_ms"),
                "{}: {:?}",
                table,
                cols
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
