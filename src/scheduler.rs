//! Scheduler & power: cron jobs (interval / daily / once / 5-field cron),
//! adaptive heartbeat (battery + quiet hours), offline queue with retry,
//! retention cleanup, idle consolidation, wake-lock power leases, process
//! budget, Termux:Boot + job-scheduler watchdog install.
//! Wall-clock schedules use the configured timezone (default WIB,
//! Asia/Jakarta); `next_run` keeps the WIB default for old callers.
//! Daemon notifications (cron failure, learning promotion, update
//! available, heartbeat anomaly) go through ONE dedup path: `notify`.
use rusqlite::params;
use serde_json::{json, Value};
use std::path::PathBuf;

use crate::config::{Config, Paths, Secrets};
use crate::log::LogRecord;
use crate::store::Db;
use crate::util;

const WIB_OFFSET_MS: i64 = 7 * 3_600_000;

fn log_err(code: &str, msg: impl Into<String>, cause: impl Into<String>) {
    LogRecord::new("error", "scheduler", code, msg)
        .cause(cause)
        .emit();
}
fn log_warn(code: &str, msg: impl Into<String>) {
    LogRecord::new("warn", "scheduler", code, msg).emit();
}
fn log_info(code: &str, msg: impl Into<String>) {
    LogRecord::new("info", "scheduler", code, msg).emit();
}

// ---------- schedule parsing / next run ----------

fn parse_duration_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    let (num, mult) = if let Some(n) = s.strip_suffix('s') {
        (n, 1_000i64)
    } else if let Some(n) = s.strip_suffix('m') {
        (n, 60_000)
    } else if let Some(n) = s.strip_suffix('h') {
        (n, 3_600_000)
    } else if let Some(n) = s.strip_suffix('d') {
        (n, 86_400_000)
    } else {
        (s, 60_000)
    }; // bare number = minutes
    let v: i64 = num.trim().parse().ok()?;
    if v <= 0 {
        return None;
    }
    Some(v * mult)
}

fn cron_field_matches(field: &str, value: i64, min: i64, max: i64) -> Option<bool> {
    for part in field.split(',') {
        let part = part.trim();
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => (r, s.parse::<i64>().ok()?),
            None => (part, 1),
        };
        if step <= 0 {
            return None;
        }
        let (lo, hi) = if range == "*" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            (a.parse::<i64>().ok()?, b.parse::<i64>().ok()?)
        } else {
            let v: i64 = range.parse().ok()?;
            (v, v)
        };
        if lo < min || hi > max || lo > hi {
            return None;
        }
        if value >= lo && value <= hi && (value - lo) % step == 0 {
            return Some(true);
        }
    }
    Some(false)
}

/// Next run strictly after `from_ms` (except `once`, which returns its epoch).
/// Formats: "@every 30m" | "daily 08:00" | "once <epoch_s|ms>" | "*/15 8 * * 1-5".
pub fn next_run(from_ms: i64, schedule: &str) -> Option<i64> {
    next_run_tz(from_ms, schedule, WIB_OFFSET_MS)
}

/// Seperti `next_run`, dengan offset zona waktu dari config.
pub fn next_run_tz(from_ms: i64, schedule: &str, offset_ms: i64) -> Option<i64> {
    let s = schedule.trim();
    if let Some(rest) = s.strip_prefix("@every") {
        let dur = parse_duration_ms(rest)?;
        return Some(from_ms + dur);
    }
    if let Some(rest) = s.strip_prefix("daily") {
        let (h, m) = parse_hhmm(rest.trim())?;
        let local = from_ms + offset_ms;
        let day_start = local.div_euclid(86_400_000) * 86_400_000;
        let mut target_local = day_start + (h * 60 + m) * 60_000;
        if target_local <= local {
            target_local += 86_400_000;
        }
        return Some(target_local - offset_ms);
    }
    if let Some(rest) = s.strip_prefix("once") {
        let v: i64 = rest.trim().parse().ok()?;
        // seconds vs milliseconds heuristic
        return Some(if v < 100_000_000_000 { v * 1000 } else { v });
    }
    // 5-field cron: minute hour day-of-month month day-of-week (0=Sunday)
    let fields: Vec<&str> = s.split_whitespace().collect();
    if fields.len() != 5 {
        return None;
    }
    // validate fields once
    for (f, min, max) in [
        (fields[0], 0, 59),
        (fields[1], 0, 23),
        (fields[2], 1, 31),
        (fields[3], 1, 12),
        (fields[4], 0, 7),
    ] {
        cron_field_matches(f, min, min, max)?;
    }
    let mut t = (from_ms.div_euclid(60_000) + 1) * 60_000; // next whole minute
    let limit = t + 366 * 86_400_000;
    while t <= limit {
        let local = t + offset_ms;
        let days = local.div_euclid(86_400_000);
        let tod_min = local.rem_euclid(86_400_000) / 60_000;
        let minute = tod_min % 60;
        let hour = tod_min / 60;
        let (_y, month, dom) = civil_from_days(days);
        let dow = (days + 4).rem_euclid(7); // 1970-01-01 = Thursday
        let ok = cron_field_matches(fields[0], minute, 0, 59).unwrap_or(false)
            && cron_field_matches(fields[1], hour, 0, 23).unwrap_or(false)
            && cron_field_matches(fields[2], dom as i64, 1, 31).unwrap_or(false)
            && cron_field_matches(fields[3], month as i64, 1, 12).unwrap_or(false)
            && (cron_field_matches(fields[4], dow, 0, 7).unwrap_or(false)
                || (dow == 0 && cron_field_matches(fields[4], 7, 0, 7).unwrap_or(false)));
        if ok {
            return Some(t);
        }
        t += 60_000;
    }
    None
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn parse_hhmm(s: &str) -> Option<(i64, i64)> {
    let (h, m) = s.split_once(':')?;
    let h: i64 = h.trim().parse().ok()?;
    let m: i64 = m.trim().parse().ok()?;
    if (0..24).contains(&h) && (0..60).contains(&m) {
        Some((h, m))
    } else {
        None
    }
}

fn in_quiet_hours(cfg: &Config, now_ms: i64) -> bool {
    let q = cfg.power.quiet_hours.trim();
    if q.is_empty() {
        return false;
    }
    let (start_s, end_s) = match q.split_once('-') {
        Some(v) => v,
        None => return false,
    };
    let (sh, sm) = match parse_hhmm(start_s) {
        Some(v) => v,
        None => return false,
    };
    let (eh, em) = match parse_hhmm(end_s) {
        Some(v) => v,
        None => return false,
    };
    let local_min = ((now_ms + cfg.timezone_offset_ms()).rem_euclid(86_400_000)) / 60_000;
    let start = sh * 60 + sm;
    let end = eh * 60 + em;
    if start <= end {
        local_min >= start && local_min < end
    } else {
        local_min >= start || local_min < end
    }
}

// ---------- cron CRUD ----------

pub fn add_cron(
    db: &Db,
    name: &str,
    schedule: &str,
    kind: &str,
    payload: &Value,
    missed_policy: &str,
) -> Result<String, String> {
    add_cron_tz(
        db,
        name,
        schedule,
        kind,
        payload,
        missed_policy,
        WIB_OFFSET_MS,
    )
}

/// Seperti `add_cron`, jadwal dinding dievaluasi di zona waktu config.
#[allow(clippy::too_many_arguments)]
pub fn add_cron_tz(
    db: &Db,
    name: &str,
    schedule: &str,
    kind: &str,
    payload: &Value,
    missed_policy: &str,
    offset_ms: i64,
) -> Result<String, String> {
    let policy = match missed_policy {
        "skip" | "coalesce" | "run-late" => missed_policy,
        other => {
            log_warn(
                "SCHEDULER_POLICY_INVALID",
                format!("missed_policy tidak dikenal '{}'; memakai coalesce", other),
            );
            "coalesce"
        }
    };
    let next = match next_run_tz(util::now_ms(), schedule, offset_ms) {
        Some(n) => n,
        None => {
            log_err(
                "SCHEDULER_SCHEDULE_INVALID",
                format!("jadwal tidak valid: {}", schedule),
                "format: @every 30m | daily 08:00 | once <epoch> | cron 5-field",
            );
            return Err(format!("jadwal tidak valid: {}", schedule));
        }
    };
    let id = util::new_id("cron");
    let conn = db.lock().unwrap();
    conn.execute(
        "INSERT INTO cron_jobs(id,name,schedule,kind,payload,enabled,missed_policy,next_run_ms,status) \
         VALUES(?1,?2,?3,?4,?5,1,?6,?7,'scheduled')",
        params![id, name, schedule, kind, crate::log::redact(&payload.to_string()), policy, next])
        .map_err(|e| { log_err("SCHEDULER_ADD_FAILED", "gagal menambah cron", e.to_string()); e.to_string() })?;
    log_info(
        "SCHEDULER_CRON_ADDED",
        format!(
            "cron '{}' ({}) berikutnya {}",
            name,
            schedule,
            util::fmt_time(next)
        ),
    );
    Ok(id)
}

pub fn list_cron(db: &Db) -> Vec<Value> {
    let conn = db.lock().unwrap();
    let mut out = vec![];
    match conn.prepare(
        "SELECT id,name,schedule,kind,payload,enabled,missed_policy,last_run_ms,next_run_ms,status \
         FROM cron_jobs ORDER BY next_run_ms") {
        Ok(mut stmt) => {
            if let Ok(it) = stmt.query_map([], |r| Ok(json!({
                "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?,
                "schedule": r.get::<_, String>(2)?, "kind": r.get::<_, String>(3)?,
                "payload": serde_json::from_str::<Value>(&r.get::<_, Option<String>>(4)?.unwrap_or_default())
                    .unwrap_or_else(|_| json!({})),
                "enabled": r.get::<_, i64>(5)? != 0,
                "missed_policy": r.get::<_, Option<String>>(6)?,
                "last_run_ms": r.get::<_, Option<i64>>(7)?,
                "next_run_ms": r.get::<_, Option<i64>>(8)?,
                "status": r.get::<_, Option<String>>(9)? }))) {
                out = it.filter_map(|r| r.ok()).collect();
            }
        }
        Err(e) => log_err("SCHEDULER_LIST_FAILED", "gagal membaca daftar cron", e.to_string()),
    }
    out
}

pub fn remove_cron(db: &Db, id: &str) -> bool {
    let conn = db.lock().unwrap();
    match conn.execute("DELETE FROM cron_jobs WHERE id=?1 OR name=?1", params![id]) {
        Ok(n) => {
            if n > 0 {
                log_info("SCHEDULER_CRON_REMOVED", format!("cron {} dihapus", id));
            }
            n > 0
        }
        Err(e) => {
            log_err(
                "SCHEDULER_REMOVE_FAILED",
                "gagal menghapus cron",
                e.to_string(),
            );
            false
        }
    }
}

pub fn enqueue(db: &Db, kind: &str, payload: &Value, priority: i64, expires_ms: i64) -> String {
    let id = util::new_id("queue");
    let conn = db.lock().unwrap();
    if let Err(e) = conn.execute(
        "INSERT INTO queue(id,kind,payload,priority,status,created_ms,expires_ms,attempts) \
         VALUES(?1,?2,?3,?4,'pending',?5,?6,0)",
        params![
            id,
            kind,
            crate::log::redact(&payload.to_string()),
            priority,
            util::now_ms(),
            if expires_ms > 0 {
                Some(expires_ms)
            } else {
                None
            }
        ],
    ) {
        log_err(
            "SCHEDULER_ENQUEUE_FAILED",
            "gagal memasukkan antrean offline",
            e.to_string(),
        );
    } else {
        log_info(
            "SCHEDULER_ENQUEUED",
            format!("antrean {} kind={} prioritas={}", id, kind, priority),
        );
    }
    id
}

// ---------- battery / power ----------

/// Battery via termux-battery-status when available; neutral default otherwise.
pub fn battery_status() -> Value {
    match std::process::Command::new("termux-battery-status").output() {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            match serde_json::from_str::<Value>(&text) {
                Ok(v) => json!({
                    "available": true,
                    "percent": v.get("percentage").and_then(|p| p.as_i64()).unwrap_or(100),
                    "charging": v.get("status").and_then(|s| s.as_str())
                        .map(|s| s.eq_ignore_ascii_case("CHARGING") || s.eq_ignore_ascii_case("FULL"))
                        .unwrap_or(false),
                    "temperature": v.get("temperature").cloned().unwrap_or(Value::Null),
                }),
                Err(e) => {
                    log_err(
                        "SCHEDULER_BATTERY_PARSE_FAILED",
                        "output termux-battery-status tidak valid",
                        e.to_string(),
                    );
                    json!({"available": false, "percent": 100, "charging": false})
                }
            }
        }
        _ => json!({"available": false, "percent": 100, "charging": false}),
    }
}

fn lease_path() -> PathBuf {
    Paths::new().home.join("power-lease.json")
}
fn read_lease() -> Value {
    std::fs::read_to_string(lease_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({"count": 0, "reasons": [], "expires_ms": 0}))
}
fn write_lease(v: &Value) {
    if let Err(e) = util::atomic_write(&lease_path(), v.to_string().as_bytes()) {
        log_err(
            "SCHEDULER_LEASE_WRITE_FAILED",
            "gagal menulis power lease",
            e.to_string(),
        );
    }
}
fn termux_cmd(cmd: &str) -> bool {
    match std::process::Command::new(cmd).output() {
        Ok(out) => out.status.success(),
        Err(_) => false, // Termux:API tidak terpasang; bukan error fatal
    }
}

/// Acquire a wake-lock lease (refcounted, 30-minute timeout). First lease
/// takes the Termux wake lock when available and config allows.
pub fn power_lease_acquire(cfg: &Config, reason: &str) -> Value {
    let now = util::now_ms();
    let mut lease = read_lease();
    if lease["expires_ms"].as_i64().unwrap_or(0) < now {
        if lease["count"].as_i64().unwrap_or(0) > 0 {
            log_warn(
                "SCHEDULER_LEASE_EXPIRED",
                "power lease kedaluwarsa; refcount direset",
            );
        }
        lease = json!({"count": 0, "reasons": [], "expires_ms": 0});
    }
    let count = lease["count"].as_i64().unwrap_or(0) + 1;
    let mut reasons: Vec<Value> = lease["reasons"].as_array().cloned().unwrap_or_default();
    reasons.push(json!({"reason": reason, "since_ms": now}));
    let mut wake_lock = false;
    if count == 1 && cfg.power.wake_lock != "never" {
        wake_lock = termux_cmd("termux-wake-lock");
        log_info(
            "SCHEDULER_WAKE_LOCK",
            format!("wake-lock diminta ({}) hasil={}", reason, wake_lock),
        );
    }
    let lease = json!({"count": count, "reasons": reasons, "expires_ms": now + 30 * 60_000});
    write_lease(&lease);
    json!({"count": count, "wake_lock": wake_lock, "expires_ms": lease["expires_ms"]})
}

pub fn power_lease_release(cfg: &Config, reason: &str) -> Value {
    let mut lease = read_lease();
    let count = (lease["count"].as_i64().unwrap_or(0) - 1).max(0);
    let mut reasons: Vec<Value> = lease["reasons"].as_array().cloned().unwrap_or_default();
    if let Some(pos) = reasons.iter().position(|r| r["reason"] == reason) {
        reasons.remove(pos);
    } else if !reasons.is_empty() {
        reasons.pop();
    }
    let mut wake_unlock = false;
    if count == 0 && cfg.power.wake_lock != "never" {
        wake_unlock = termux_cmd("termux-wake-unlock");
        log_info(
            "SCHEDULER_WAKE_UNLOCK",
            format!("wake-lock dilepas ({}) hasil={}", reason, wake_unlock),
        );
    }
    lease = json!({"count": count, "reasons": reasons,
                   "expires_ms": if count == 0 { 0 } else { lease["expires_ms"].as_i64().unwrap_or(0) }});
    write_lease(&lease);
    json!({"count": count, "wake_unlock": wake_unlock})
}

/// Count direct child processes via /proc; compare against the budget
/// (Android phantom-process killer protection).
pub fn process_budget_ok(cfg: &Config) -> bool {
    let my_pid = std::process::id() as i64;
    let mut children = 0usize;
    match std::fs::read_dir("/proc") {
        Ok(rd) => {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if !name.chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                if let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) {
                    // fields after comm (in parens): state ppid ...
                    if let Some(close) = stat.rfind(')') {
                        let rest: Vec<&str> = stat[close + 1..].split_whitespace().collect();
                        if rest.len() >= 2 {
                            if let Ok(ppid) = rest[1].parse::<i64>() {
                                if ppid == my_pid {
                                    children += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        Err(e) => {
            log_warn(
                "SCHEDULER_PROC_UNAVAILABLE",
                format!("/proc tidak bisa dibaca: {}", e),
            );
            return true;
        }
    }
    let ok = children < cfg.power.process_budget;
    if !ok {
        log_warn(
            "SCHEDULER_PROCESS_BUDGET_EXCEEDED",
            format!(
                "proses anak {} mencapai budget {}",
                children, cfg.power.process_budget
            ),
        );
    }
    ok
}

// ---------- notifikasi daemon: satu jalur + dedup ----------

/// Satu-satunya jalur notifikasi daemon. Mengirim ke Telegram (chat pertama
/// di allowlist) dan/atau notifikasi Android sesuai config, dengan dedup
/// per `dedup_key` selama `cooldown_ms` (0 = hanya sekali selamanya untuk
/// kunci itu, mis. per versi update / per ledger promosi).
/// Sukses rutin TIDAK memanggil ini — hanya kegagalan, promosi learning,
/// update tersedia, dan anomali heartbeat.
pub fn notify(
    cfg: &Config,
    secrets: &Secrets,
    db: &Db,
    title: &str,
    body: &str,
    dedup_key: &str,
    cooldown_ms: i64,
) -> Value {
    if !cfg.notifications.enabled {
        return json!({"sent": false, "reason": "notifikasi nonaktif"});
    }
    let now = util::now_ms();
    let meta_key = format!("notify:{}", &util::sha256_hex(dedup_key.as_bytes())[..24]);
    if let Some(prev) = crate::store::meta_get(db, &meta_key).and_then(|v| v.parse::<i64>().ok()) {
        if cooldown_ms <= 0 || now - prev < cooldown_ms {
            return json!({"sent": false, "reason": "dedup", "last_ms": prev});
        }
    }
    // Catat dulu supaya kegagalan kirim tidak jadi spam tiap tick.
    crate::store::meta_set(db, &meta_key, &now.to_string());
    let text = format!("{}\n{}", title, body);
    let mut telegram_sent = false;
    let mut android_sent = false;
    if cfg.notifications.telegram && cfg.telegram.enabled {
        if let Some(chat_id) = cfg.telegram.allowlist.first() {
            match crate::telegram::send_message(cfg, secrets, *chat_id, &text) {
                Ok(_) => telegram_sent = true,
                Err(e) => log_warn(
                    "SCHEDULER_NOTIFY_TELEGRAM_FAILED",
                    format!("notifikasi Telegram gagal: {}", e),
                ),
            }
        }
    }
    if cfg.notifications.android {
        android_sent = crate::android::notify(title, body);
    }
    log_info(
        "SCHEDULER_NOTIFY",
        format!(
            "notifikasi '{}' telegram={} android={}",
            title, telegram_sent, android_sent
        ),
    );
    json!({"sent": telegram_sent || android_sent,
           "telegram": telegram_sent, "android": android_sent})
}

// ---------- execution ----------

fn execute_job(
    cfg: &Config,
    secrets: &Secrets,
    db: &Db,
    paths: &Paths,
    kind: &str,
    payload: &Value,
    channel: &str,
) -> (bool, String) {
    // Propagate the caller's trace when the payload carries one (queue/cron
    // enqueue), otherwise start a fresh trace for this job.
    match payload.get("trace_id").and_then(|t| t.as_str()) {
        Some(t) if !t.is_empty() => crate::log::set_trace(t),
        _ => {
            crate::log::new_trace();
        }
    }
    match kind {
        "agent_task" | "task" | "prompt" | "task_retry" => {
            let goal = payload
                .get("goal")
                .and_then(|g| g.as_str())
                .or_else(|| payload.get("prompt").and_then(|g| g.as_str()))
                .unwrap_or("");
            if goal.is_empty() {
                log_err(
                    "SCHEDULER_JOB_NO_GOAL",
                    "job agent_task tanpa goal/prompt",
                    payload.to_string(),
                );
                return (false, "goal kosong".into());
            }
            let r = crate::agent::run_task_simple(cfg, secrets, db, paths, goal, channel);
            (r.ok, r.output)
        }
        "recipe" => {
            let name = payload.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let params = payload.get("params").cloned().unwrap_or_else(|| json!({}));
            let r = crate::skills::run_recipe(cfg, secrets, db, paths, name, &params);
            (r.ok, r.output)
        }
        "consolidate" => (true, crate::memory::consolidate(db, cfg).to_string()),
        "eval" => {
            let suite = payload
                .get("suite")
                .and_then(|s| s.as_str())
                .unwrap_or("all");
            let r = crate::learning::run_eval(cfg, secrets, db, paths, suite);
            (r["failed"].as_u64().unwrap_or(1) == 0, r.to_string())
        }
        "curator" => (true, crate::skills::curator(db, paths).to_string()),
        "create_tool" => {
            let name = payload.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let script = payload.get("script").and_then(|n| n.as_str()).unwrap_or("");
            if name.is_empty() || script.is_empty() {
                log_err(
                    "SCHEDULER_JOB_NO_TOOL",
                    "job create_tool tanpa name/script",
                    payload.to_string(),
                );
                return (false, "name/script kosong".into());
            }
            let r = crate::learning::create_tool(cfg, secrets, db, paths, name, script);
            (r["decision"] == "pending_approval", r.to_string())
        }
        "candidate_code" => {
            let description = payload
                .get("description")
                .and_then(|n| n.as_str())
                .unwrap_or("");
            if description.is_empty() {
                log_err(
                    "SCHEDULER_JOB_NO_DESCRIPTION",
                    "job candidate_code tanpa description",
                    payload.to_string(),
                );
                return (false, "description kosong".into());
            }
            let r = crate::learning::candidate_code(cfg, secrets, db, paths, description);
            (r["decision"] != "failed", r.to_string())
        }
        "boot_watchdog" => {
            let r = install_boot_watchdog(paths);
            let failed = r["actions"]
                .as_array()
                .map(|a| a.iter().any(|x| x["action"] == "failed"))
                .unwrap_or(true);
            (!failed, r.to_string())
        }
        other => {
            log_err(
                "SCHEDULER_JOB_KIND_UNKNOWN",
                format!("jenis job tidak dikenal: {}", other),
                payload.to_string(),
            );
            (false, format!("kind tidak dikenal: {}", other))
        }
    }
}

/// Log penundaan heartbeat hanya saat alasan berubah atau tiap 6 jam,
/// supaya tick berkala tidak membanjiri log dengan baris yang sama.
fn heartbeat_deferred_log(db: &Db, reason: &str, now: i64, msg: String) {
    let prev = crate::store::meta_get(db, "heartbeat_deferred").unwrap_or_default();
    let (prev_reason, prev_ts) = prev
        .rsplit_once(':')
        .map(|(r, t)| (r.to_string(), t.parse::<i64>().unwrap_or(0)))
        .unwrap_or_default();
    if prev_reason != reason || now - prev_ts > 6 * 3_600_000 {
        log_info("SCHEDULER_HEARTBEAT_DEFERRED", msg);
        crate::store::meta_set(db, "heartbeat_deferred", &format!("{}:{}", reason, now));
    }
}

fn heartbeat(cfg: &Config, secrets: &Secrets, db: &Db, paths: &Paths, now: i64) -> Value {
    if !cfg.features.heartbeat {
        return json!({"ran": false, "reason": "heartbeat nonaktif"});
    }
    let last: i64 = crate::store::meta_get(db, "last_heartbeat_ms")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let interval_ms = (cfg.power.heartbeat_interval_seconds as i64) * 1000;
    if now - last < interval_ms {
        return json!({"ran": false, "reason": "belum waktunya", "next_ms": last + interval_ms});
    }
    if in_quiet_hours(cfg, now) {
        heartbeat_deferred_log(
            db,
            "quiet_hours",
            now,
            "heartbeat ditunda: jam tenang".into(),
        );
        return json!({"ran": false, "reason": "quiet_hours"});
    }
    let battery = battery_status();
    let pct = battery["percent"].as_i64().unwrap_or(100);
    let charging = battery["charging"].as_bool().unwrap_or(false);
    if !charging && pct < cfg.power.heartbeat_min_battery as i64 {
        heartbeat_deferred_log(
            db,
            "low_battery",
            now,
            format!(
                "heartbeat ditunda: baterai {}% di bawah ambang {}%",
                pct, cfg.power.heartbeat_min_battery
            ),
        );
        return json!({"ran": false, "reason": "low_battery", "battery": battery});
    }
    // Jalan lagi: reset penanda penundaan.
    crate::store::meta_set(db, "heartbeat_deferred", "");
    // Deterministic checklist (no model call): unknown intents, due cron,
    // pending queue, integrity, process budget, stale lease.
    let (unknown, due, pending) = {
        let conn = db.lock().unwrap();
        let q = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
        (
            q("SELECT COUNT(*) FROM intents WHERE status='needs_reconciliation'"),
            q(&format!(
                "SELECT COUNT(*) FROM cron_jobs WHERE enabled=1 AND next_run_ms<={}",
                now
            )),
            q("SELECT COUNT(*) FROM queue WHERE status='pending'"),
        )
    };
    let integrity = crate::store::integrity_check(db).unwrap_or_else(|e| format!("error: {}", e));
    let lease = read_lease();
    let lease_expired =
        lease["count"].as_i64().unwrap_or(0) > 0 && lease["expires_ms"].as_i64().unwrap_or(0) < now;
    if lease_expired {
        log_warn(
            "SCHEDULER_LEASE_EXPIRED",
            "power lease kedaluwarsa saat heartbeat; dilepas paksa",
        );
        power_lease_release(cfg, "expired");
        write_lease(&json!({"count": 0, "reasons": [], "expires_ms": 0}));
    }
    let report = json!({
        "ran": true, "battery": battery, "unknown_intents": unknown,
        "due_cron": due, "pending_queue": pending, "integrity": integrity,
        "process_budget_ok": process_budget_ok(cfg),
        "skills_review": ({
            let conn = db.lock().unwrap();
            conn.query_row("SELECT COUNT(*) FROM skills WHERE status='review'", [], |r| r.get::<_, i64>(0)).unwrap_or(0)
        }),
    });
    crate::store::meta_set(db, "last_heartbeat_ms", &now.to_string());
    crate::store::event(
        db,
        None,
        None,
        "heartbeat",
        "scheduler",
        &format!(
            "heartbeat: unknown={} due={} pending={} baterai={}%",
            unknown, due, pending, pct
        ),
        &report,
    );
    // Sukses rutin senyap: log ringkas saja, tanpa notifikasi. Anomali
    // (aksi tidak diketahui / database tidak sehat) baru diumumkan, dedup 6 jam.
    log_info(
        "SCHEDULER_HEARTBEAT",
        format!(
            "heartbeat: unknown={} due={} pending={} baterai={}%",
            unknown, due, pending, pct
        ),
    );
    if unknown > 0 || integrity != "ok" {
        notify(
            cfg,
            secrets,
            db,
            "NekoAgent: perlu perhatian",
            &format!(
                "{} aksi hasil tidak diketahui; database: {}. Periksa `neko status`.",
                unknown, integrity
            ),
            "heartbeat-anomaly",
            6 * 3_600_000,
        );
    }
    let _ = paths;
    report
}

fn retention_cleanup(cfg: &Config, db: &Db, now: i64) -> Value {
    let mut counts = json!({});
    let jobs = [
        (
            "events",
            format!(
                "DELETE FROM events WHERE ts_ms < {}",
                now - cfg.retention.event_days * 86_400_000
            ),
        ),
        (
            "trajectories",
            format!(
                "DELETE FROM trajectories WHERE ts_ms < {}",
                now - cfg.retention.trajectory_days * 86_400_000
            ),
        ),
        (
            "metrics",
            format!(
                "DELETE FROM metrics WHERE ts_ms < {}",
                now - cfg.retention.event_days * 86_400_000
            ),
        ),
        (
            "queue_done",
            "DELETE FROM queue WHERE status IN ('done','expired','failed')".to_string(),
        ),
        (
            "capability_cache",
            format!(
                "DELETE FROM capability_cache WHERE expires_ms IS NOT NULL AND expires_ms < {}",
                now
            ),
        ),
    ];
    let expired: Vec<(String, String)> = {
        let conn = db.lock().unwrap();
        for (name, sql) in jobs {
            match conn.execute(&sql, []) {
                Ok(n) => counts[name] = json!(n),
                Err(e) => log_err(
                    "SCHEDULER_RETENTION_FAILED",
                    format!("retention {} gagal", name),
                    e.to_string(),
                ),
            }
        }
        conn.prepare("SELECT id,path FROM artifacts WHERE expires_ms IS NOT NULL AND expires_ms<?1")
            .and_then(|mut s| {
                s.query_map(params![now], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map(|it| it.filter_map(|r| r.ok()).collect())
            })
            .unwrap_or_default()
    };
    // Hapus file TANPA memegang lock DB (I/O lambat tidak memblokir claim/chat).
    let mut artifact_files = 0usize;
    for (_, path) in &expired {
        if std::fs::remove_file(path).is_ok() {
            artifact_files += 1;
        }
    }
    if !expired.is_empty() {
        let conn = db.lock().unwrap();
        for (id, _) in &expired {
            let _ = conn.execute("DELETE FROM artifacts WHERE id=?1", params![id]);
        }
    }
    counts["artifact_files"] = json!(artifact_files);
    counts
}

/// Cek update berkala (daemon): hanya memeriksa, tidak memasang. Versi baru
/// diumumkan sekali per versi lewat jalur notifikasi dedup; sudah terbaru
/// senyap. Kegagalan jaringan cukup dilog (dicoba lagi interval berikut).
fn periodic_update_check(
    cfg: &Config,
    secrets: &Secrets,
    db: &Db,
    paths: &Paths,
    now: i64,
) -> Value {
    if cfg.update.channel_url.is_empty()
        || cfg.update.pinned_signer_pubkey.is_empty()
        || cfg.update.check_interval_hours == 0
    {
        return json!({"checked": false, "reason": "channel update belum diatur / cek berkala mati"});
    }
    let last: i64 = crate::store::meta_get(db, "last_update_check_ms")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let interval_ms = (cfg.update.check_interval_hours as i64) * 3_600_000;
    if now - last < interval_ms {
        return json!({"checked": false, "reason": "belum waktunya", "next_ms": last + interval_ms});
    }
    // Catat sebelum memeriksa: kegagalan tidak memicu cek ulang tiap tick.
    crate::store::meta_set(db, "last_update_check_ms", &now.to_string());
    match crate::backup::update(cfg, secrets, db, paths, &["--check".to_string()]) {
        Ok(v) => {
            let status = v["status"].as_str().unwrap_or("");
            let version = v["version"].as_str().unwrap_or("").to_string();
            if status == "tersedia" && !version.is_empty() {
                log_info(
                    "SCHEDULER_UPDATE_AVAILABLE",
                    format!("update tersedia: versi {}", version),
                );
                notify(
                    cfg,
                    secrets,
                    db,
                    "NekoAgent: update tersedia",
                    &format!(
                        "Versi {} tersedia (sekarang {}). Pasang dengan `neko update`.",
                        version,
                        v["current"].as_str().unwrap_or("?")
                    ),
                    &format!("update-available:{}", version),
                    0, // sekali per versi
                );
            } else {
                log_info("SCHEDULER_UPDATE_CHECK", "cek update: sudah versi terbaru");
            }
            json!({"checked": true, "status": status, "version": version})
        }
        Err(e) => {
            log_warn(
                "SCHEDULER_UPDATE_CHECK_FAILED",
                format!("cek update berkala gagal: {}", util::truncate(&e, 300)),
            );
            json!({"checked": true, "error": util::truncate(&e, 300)})
        }
    }
}

// ---------- claim transaksional non-blocking ----------
// Dua tick/proses yang bersamaan tidak boleh menjalankan job yang sama:
// pemenang ditentukan satu UPDATE bersyarat (status/next_run/attempts
// persis seperti yang dibaca). Claim tidak memblokir: mutex DB di-try_lock
// dan busy_timeout SQLite dimatikan sesaat, jadi DB yang sedang dipegang
// thread/proses lain menghasilkan Busy (job dilewati tick ini), bukan
// antre menunggu. Lock tidak pernah dipegang selama job berjalan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Claim {
    Won,
    Lost,
    Busy,
}
fn claim_update(db: &Db, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Claim {
    let conn = match db.try_lock() {
        Ok(c) => c,
        Err(_) => return Claim::Busy,
    };
    let _ = conn.execute_batch("PRAGMA busy_timeout=0;");
    let result = conn.execute(sql, params);
    let _ = conn.execute_batch("PRAGMA busy_timeout=5000;");
    match result {
        Ok(1) => Claim::Won,
        Ok(_) => Claim::Lost,
        Err(e) => {
            let busy = e.to_string().to_lowercase().contains("busy")
                || e.to_string().to_lowercase().contains("locked");
            if busy {
                Claim::Busy
            } else {
                log_err("SCHEDULER_CLAIM_FAILED", "claim job gagal", e.to_string());
                Claim::Lost
            }
        }
    }
}
#[allow(clippy::too_many_arguments)]
fn claim_cron(
    db: &Db,
    id: &str,
    scheduled_for: i64,
    next: Option<i64>,
    is_once: bool,
    now: i64,
    run: bool,
) -> Claim {
    claim_update(
        db,
        "UPDATE cron_jobs SET status=?1, claimed_ms=?2, last_run_ms=?3, next_run_ms=?4, enabled=?5 \
         WHERE id=?6 AND enabled=1 AND next_run_ms=?7 AND COALESCE(status,'')!='running'",
        &[
            &if run { "running" } else if is_once { "done" } else { "scheduled" },
            &if run { Some(now) } else { None },
            &now,
            &next,
            &if is_once { 0i64 } else { 1i64 },
            &id,
            &scheduled_for,
        ],
    )
}
/// Perpanjang lease claim job yang masih jalan: hanya pemilik claim
/// (claimed_ms persis) yang bisa memperbarui, claim basi tidak bisa.
pub fn renew_claim(db: &Db, table: &str, id: &str, claimed_ms: i64, now: i64) -> bool {
    if !matches!(table, "cron_jobs" | "queue") {
        return false;
    }
    let conn = db.lock().unwrap();
    conn.execute(
        &format!(
            "UPDATE {} SET claimed_ms=?1 WHERE id=?2 AND status='running' AND claimed_ms=?3",
            table
        ),
        params![now, id, claimed_ms],
    )
    .map(|n| n == 1)
    .unwrap_or(false)
}
/// Thread perpanjang lease selama job jalan (cron/queue/power), supaya
/// job panjang tidak dianggap basi dan diduplikasi tick lain.
pub struct LeaseRenewer {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    claimed: std::sync::Arc<std::sync::atomic::AtomicI64>,
    handle: Option<std::thread::JoinHandle<()>>,
}
impl LeaseRenewer {
    pub fn start(db: Db, table: &'static str, id: String, claimed_ms: i64) -> LeaseRenewer {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop2 = stop.clone();
        let claimed = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(claimed_ms));
        let claimed2 = claimed.clone();
        let handle = std::thread::spawn(move || {
            while !stop2.load(std::sync::atomic::Ordering::SeqCst) {
                // Tidur terputus-putus agar stop_and_current tidak
                // menunggu 60 detik.
                for _ in 0..600 {
                    if stop2.load(std::sync::atomic::Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                if stop2.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                let now = util::now_ms();
                let cur = claimed2.load(std::sync::atomic::Ordering::SeqCst);
                if renew_claim(&db, table, &id, cur, now) {
                    claimed2.store(now, std::sync::atomic::Ordering::SeqCst);
                } else {
                    break;
                }
            }
        });
        LeaseRenewer {
            stop,
            claimed,
            handle: Some(handle),
        }
    }
    /// Hentikan renewer dan kembalikan claimed_ms terkini (pemilik
    /// claim untuk finish yang terverifikasi).
    pub fn stop_and_current(mut self) -> i64 {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        self.claimed.load(std::sync::atomic::Ordering::SeqCst)
    }
}
impl Drop for LeaseRenewer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        // Tidak join: thread tidur maks 60 dtk lalu berhenti sendiri;
        // join di sini akan menahan tick.
        let _ = self.handle.take();
    }
}
/// Perpanjang power lease yang masih dipegang (count>0).
pub fn power_lease_renew() -> bool {
    let mut lease = read_lease();
    if lease["count"].as_i64().unwrap_or(0) <= 0 {
        return false;
    }
    lease["expires_ms"] = json!(util::now_ms() + 30 * 60_000);
    write_lease(&lease);
    true
}
/// Selesaikan cron hanya oleh pemilik claim (claimed_ms persis):
/// pekerja basi tidak boleh menimpa claim pekerja baru.
pub(crate) fn finish_cron(db: &Db, id: &str, status: &str, claimed_ms: i64) -> bool {
    let conn = db.lock().unwrap();
    match conn.execute(
        "UPDATE cron_jobs SET status=?1, claimed_ms=NULL WHERE id=?2 AND status='running' AND claimed_ms=?3",
        params![status, id, claimed_ms],
    ) {
        Ok(1) => true,
        Ok(_) => {
            log_warn(
                "SCHEDULER_CRON_FINISH_NOT_OWNER",
                format!("finish cron {} ditolak: bukan pemilik claim", id),
            );
            false
        }
        Err(e) => {
            log_err(
                "SCHEDULER_CRON_UPDATE_FAILED",
                "gagal memperbarui status cron",
                e.to_string(),
            );
            false
        }
    }
}
fn claim_queue(db: &Db, id: &str, attempts: i64, now: i64) -> Claim {
    claim_update(
        db,
        "UPDATE queue SET status='running', claimed_ms=?1, attempts=attempts+1 \
         WHERE id=?2 AND status='pending' AND attempts=?3",
        &[&now, &id, &attempts],
    )
}
/// Pulihkan claim basi (pekerja/proses mati di tengah job): queue kembali
/// pending, cron kembali terjadwal due sekarang. Lease jauh di atas durasi
/// job wajar agar job yang masih jalan tidak diduplikasi.
fn recover_stale_claims(db: &Db, now: i64) {
    let conn = db.lock().unwrap();
    match conn.execute(
        "UPDATE queue SET status='pending', claimed_ms=NULL \
         WHERE status='running' AND (claimed_ms IS NULL OR claimed_ms<?1)",
        params![now - 30 * 60_000],
    ) {
        Ok(n) if n > 0 => log_warn(
            "SCHEDULER_CLAIM_RECOVERED",
            format!("{} antrean claim basi dikembalikan pending", n),
        ),
        _ => {}
    }
    match conn.execute(
        "UPDATE cron_jobs SET status='scheduled', claimed_ms=NULL, next_run_ms=?1, enabled=1 \
         WHERE status='running' AND claimed_ms IS NOT NULL AND claimed_ms<?2",
        params![now, now - 6 * 3_600_000],
    ) {
        Ok(n) if n > 0 => log_warn(
            "SCHEDULER_CLAIM_RECOVERED",
            format!("{} cron claim basi dijadwalkan ulang", n),
        ),
        _ => {}
    }
}

/// One scheduler tick: due cron (missed policy), heartbeat, offline queue
/// retry, retention cleanup, idle consolidation.
pub fn tick(cfg: &Config, secrets: &Secrets, db: &Db, paths: &Paths) -> Value {
    let now = util::now_ms();
    let mut summary = json!({"ts_ms": now, "cron_ran": [], "cron_skipped": [],
        "cron_claim_lost": [], "queue_ran": [], "queue_claim_lost": [],
        "heartbeat": null, "retention": null, "consolidation": null,
        "boot_watchdog": null, "update_check": null});
    power_lease_renew();
    recover_stale_claims(db, now);
    // Learning latar: hanya saat idle/charging (gerbang di learning).
    summary["learning"] = crate::learning::process_queued_reflections(cfg, secrets, db, paths, 3);

    // --- boot watchdog: (re)install at most daily, real installs only ---
    // tick runs in the gateway thread, so this covers gateway start; the
    // home guard keeps tests/temp homes from writing ~/.termux/boot.
    if paths.home == util::home_dir() {
        let last_watchdog: i64 = crate::store::meta_get(db, "last_watchdog_install_ms")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if now - last_watchdog > 86_400_000 {
            summary["boot_watchdog"] = install_boot_watchdog(paths);
            crate::store::meta_set(db, "last_watchdog_install_ms", &now.to_string());
        }
    }

    // --- due cron jobs ---
    if cfg.features.cron {
        let due: Vec<Value> = list_cron(db)
            .into_iter()
            .filter(|j| j["enabled"].as_bool().unwrap_or(false))
            .filter(|j| j["next_run_ms"].as_i64().map(|n| n <= now).unwrap_or(false))
            .collect();
        for job in due {
            let id = job["id"].as_str().unwrap_or("").to_string();
            let name = job["name"].as_str().unwrap_or("").to_string();
            let schedule = job["schedule"].as_str().unwrap_or("").to_string();
            let kind = job["kind"].as_str().unwrap_or("").to_string();
            let payload = job["payload"].clone();
            let policy = job["missed_policy"]
                .as_str()
                .unwrap_or("coalesce")
                .to_string();
            let scheduled_for = job["next_run_ms"].as_i64().unwrap_or(now);
            let late_ms = now - scheduled_for;
            let grace_ms = 120_000;
            let is_once = schedule.trim_start().starts_with("once");

            // How many times to run + where next_run lands.
            let (runs, mut next) = if late_ms <= grace_ms {
                (
                    1usize,
                    next_run_tz(now, &schedule, cfg.timezone_offset_ms()),
                )
            } else {
                match policy.as_str() {
                    "skip" => (0, next_run_tz(now, &schedule, cfg.timezone_offset_ms())),
                    "run-late" => {
                        // Run each missed occurrence, capped at 3.
                        let mut count = 1usize;
                        let mut cursor = scheduled_for;
                        while count < 3 {
                            match next_run_tz(cursor, &schedule, cfg.timezone_offset_ms()) {
                                Some(n) if n <= now => {
                                    count += 1;
                                    cursor = n;
                                }
                                _ => break,
                            }
                        }
                        (count, next_run_tz(now, &schedule, cfg.timezone_offset_ms()))
                    }
                    _ => (1, next_run_tz(now, &schedule, cfg.timezone_offset_ms())), // coalesce
                }
            };
            if is_once {
                next = None;
            }
            if runs > 0 && !process_budget_ok(cfg) {
                // Belum di-claim: tetap due untuk tick berikutnya.
                log_warn(
                    "SCHEDULER_CRON_DEFERRED",
                    format!("cron '{}' ditunda: process budget penuh", name),
                );
                summary["cron_skipped"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"id": id, "name": name, "reason": "process_budget"}));
                continue;
            }
            match claim_cron(db, &id, scheduled_for, next, is_once, now, runs > 0) {
                Claim::Won => {}
                claim => {
                    log_warn(
                        "SCHEDULER_CLAIM_LOST",
                        format!("cron '{}' tidak di-claim ({:?}); tick/proses lain menang atau DB sibuk", name, claim),
                    );
                    summary["cron_claim_lost"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"id": id, "name": name, "claim": format!("{:?}", claim)}));
                    continue;
                }
            }
            if runs == 0 {
                log_warn(
                    "SCHEDULER_CRON_SKIPPED",
                    format!("cron '{}' terlewat {}ms, policy skip", name, late_ms),
                );
                summary["cron_skipped"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"id": id, "name": name, "late_ms": late_ms}));
            }
            let mut last_ok = true;
            let mut last_out = String::new();
            // Satu renewer untuk seluruh runs (run-late runs>1):
            // renewer per run dengan claimed awal akan gagal renew
            // sesudah run pertama memperbarui claimed_ms.
            let renewer = if runs > 0 {
                Some(LeaseRenewer::start(
                    db.clone(),
                    "cron_jobs",
                    id.clone(),
                    now,
                ))
            } else {
                None
            };
            for i in 0..runs {
                if !process_budget_ok(cfg) {
                    log_warn(
                        "SCHEDULER_CRON_DEFERRED",
                        format!("cron '{}' ditunda: process budget penuh", name),
                    );
                    last_ok = false;
                    break;
                }
                let _lease = power_lease_acquire(cfg, &format!("cron:{}", name));
                let (ok, out) = execute_job(cfg, secrets, db, paths, &kind, &payload, "cron");
                power_lease_release(cfg, &format!("cron:{}", name));
                last_ok = ok;
                last_out = out;
                if ok {
                    log_info(
                        "SCHEDULER_CRON_RAN",
                        format!("cron '{}' jalan ({}/{})", name, i + 1, runs),
                    );
                } else {
                    log_err(
                        "SCHEDULER_CRON_FAILED",
                        format!("cron '{}' gagal", name),
                        last_out.clone(),
                    );
                    break;
                }
            }
            if runs > 0 {
                let claimed = renewer.map(|r| r.stop_and_current()).unwrap_or(now);
                finish_cron(
                    db,
                    &id,
                    if is_once {
                        "done"
                    } else if last_ok {
                        "scheduled"
                    } else {
                        "error"
                    },
                    claimed,
                );
            }
            if runs > 0 && !last_ok {
                // Kegagalan diumumkan (dedup 1 jam per job); sukses rutin senyap
                // kecuali payload meminta notify=true.
                notify(
                    cfg,
                    secrets,
                    db,
                    "NekoAgent: jadwal gagal",
                    &format!("Cron '{}' gagal: {}", name, util::truncate(&last_out, 300)),
                    &format!("cron-failed:{}", id),
                    3_600_000,
                );
            } else if runs > 0
                && payload
                    .get("notify")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            {
                notify(
                    cfg,
                    secrets,
                    db,
                    &format!("NekoAgent: {}", name),
                    &util::truncate(&last_out, 500),
                    &format!("cron-done:{}:{}", id, scheduled_for),
                    0,
                );
            }
            if runs > 0 {
                summary["cron_ran"].as_array_mut().unwrap().push(json!({
                    "id": id, "name": name, "runs": runs, "ok": last_ok,
                    "late_ms": late_ms, "output": util::truncate(&last_out, 500)}));
            }
        }
    }

    // --- cek update berkala ---
    summary["update_check"] = periodic_update_check(cfg, secrets, db, paths, now);

    // --- heartbeat ---
    summary["heartbeat"] = heartbeat(cfg, secrets, db, paths, now);

    // --- offline queue retry (exponential-ish backoff via payload marker) ---
    {
        let conn = db.lock().unwrap();
        let _ = conn.execute(
            "UPDATE queue SET status='expired' WHERE status='pending' AND expires_ms IS NOT NULL AND expires_ms<?1",
            params![now]);
    }
    let pending: Vec<Value> = {
        let conn = db.lock().unwrap();
        let mut v = vec![];
        if let Ok(mut stmt) = conn.prepare(
            "SELECT id,kind,payload,attempts FROM queue WHERE status='pending' AND attempts<5 \
             AND kind NOT IN ('telegram_task','transcription') \
             ORDER BY priority ASC, created_ms ASC LIMIT 10",
        ) {
            if let Ok(it) = stmt.query_map([], |r| Ok(json!({
                "id": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?,
                "payload": serde_json::from_str::<Value>(&r.get::<_, Option<String>>(2)?.unwrap_or_default())
                    .unwrap_or_else(|_| json!({})),
                "attempts": r.get::<_, i64>(3)? }))) {
                v = it.filter_map(|r| r.ok()).collect();
            }
        }
        v
    };
    for item in pending {
        let payload = &item["payload"];
        if payload
            .get("_next_attempt_ms")
            .and_then(|v| v.as_i64())
            .map(|t| t > now)
            .unwrap_or(false)
        {
            continue;
        }
        let id = item["id"].as_str().unwrap_or("").to_string();
        let kind = item["kind"].as_str().unwrap_or("").to_string();
        let attempts = item["attempts"].as_i64().unwrap_or(0);
        match claim_queue(db, &id, attempts, now) {
            Claim::Won => {}
            claim => {
                summary["queue_claim_lost"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"id": id, "kind": kind, "claim": format!("{:?}", claim)}));
                continue;
            }
        }
        // Queue job panjang juga diperpanjang lease-nya, sama
        // seperti cron, agar tidak dianggap basi dan diduplikasi.
        let renewer = LeaseRenewer::start(db.clone(), "queue", id.clone(), now);
        let (ok, out) = execute_job(cfg, secrets, db, paths, &kind, payload, "queue");
        let claimed = renewer.stop_and_current();
        let conn = db.lock().unwrap();
        if ok {
            let _ = conn.execute(
                "UPDATE queue SET status='done', claimed_ms=NULL WHERE id=?1 AND status='running' AND claimed_ms=?2",
                params![id, claimed],
            );
            log_info("SCHEDULER_QUEUE_DONE", format!("antrean {} selesai", id));
        } else {
            let backoff_ms = (1i64 << attempts.min(6)) * 60_000; // 1m,2m,4m,...
            let mut p = payload.clone();
            p["_next_attempt_ms"] = json!(now + backoff_ms);
            // attempts sudah naik saat claim; gagal = kembali pending
            // dengan backoff, atau exhausted bila percobaan habis.
            let _ = conn.execute(
                "UPDATE queue SET status=?1, claimed_ms=NULL, last_error=?2, payload=?3 WHERE id=?4 AND status='running' AND claimed_ms=?5",
                params![
                    if attempts + 1 >= 5 { "failed" } else { "pending" },
                    util::truncate(&out, 500),
                    p.to_string(),
                    id,
                    claimed
                ],
            );
            if attempts + 1 >= 5 {
                log_err(
                    "SCHEDULER_QUEUE_EXHAUSTED",
                    format!("antrean {} menyerah setelah {} percobaan", id, attempts + 1),
                    out.clone(),
                );
                notify(
                    cfg,
                    secrets,
                    db,
                    "NekoAgent: tugas antrean gagal",
                    &format!(
                        "Antrean {} ({}) gagal {}x: {}",
                        id,
                        kind,
                        attempts + 1,
                        util::truncate(&out, 300)
                    ),
                    &format!("queue-exhausted:{}", id),
                    0,
                );
            } else {
                log_info(
                    "SCHEDULER_QUEUE_RETRY",
                    format!(
                        "antrean {} gagal (percobaan {}), retry dalam {}ms",
                        id,
                        attempts + 1,
                        backoff_ms
                    ),
                );
            }
        }
        summary["queue_ran"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id": id, "kind": kind, "ok": ok}));
    }

    // --- retention + idle consolidation (throttled to 6h) ---
    let last_maint: i64 = crate::store::meta_get(db, "last_maintenance_ms")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if now - last_maint > 6 * 3_600_000 {
        summary["retention"] = retention_cleanup(cfg, db, now);
        let running: i64 = {
            let conn = db.lock().unwrap();
            conn.query_row("SELECT COUNT(*) FROM tasks WHERE status IN ('running','executing_tools','calling_model')",
                [], |r| r.get(0)).unwrap_or(0)
        };
        if running == 0 && cfg.memory.consolidation {
            summary["consolidation"] = crate::memory::consolidate(db, cfg);
        }
        crate::store::meta_set(db, "last_maintenance_ms", &now.to_string());
        crate::store::checkpoint(db);
    }
    summary
}

// ---------- boot watchdog ----------

/// Install Termux:Boot script + termux-job-scheduler watchdog. Idempotent:
/// identical content is left untouched.
pub fn install_boot_watchdog(paths: &Paths) -> Value {
    let home = paths
        .home
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let boot_dir = home.join(".termux").join("boot");
    let watchdog = paths.home.join("watchdog.sh");
    let watchdog_body = format!(
        "#!/data/data/com.termux/files/usr/bin/sh\n\
         # NekoAgent watchdog: restart gateway bila mati. Idempotent.\n\
         NEKO_HOME=\"{home}\"\n\
         export NEKO_HOME\n\
         if pgrep -f \"neko gateway\" >/dev/null 2>&1; then exit 0; fi\n\
         mkdir -p \"$NEKO_HOME/logs\"\n\
         nohup neko gateway >> \"$NEKO_HOME/logs/gateway.log\" 2>&1 &\n\
         echo \"$(date) watchdog: gateway (re)started\" >> \"$NEKO_HOME/logs/watchdog.log\"\n",
        home = paths.home.display()
    );
    let boot_body = format!(
        "#!/data/data/com.termux/files/usr/bin/sh\n\
         # NekoAgent Termux:Boot: ambil wake-lock lalu jalankan watchdog.\n\
         termux-wake-lock 2>/dev/null\n\
         exec sh \"{}\"\n",
        watchdog.display()
    );
    let mut actions = vec![];
    for (path, body, label) in [
        (watchdog.clone(), watchdog_body, "watchdog"),
        (boot_dir.join("nekoagent.sh"), boot_body, "boot"),
    ] {
        let existing = std::fs::read_to_string(&path).unwrap_or_default();
        if existing == body {
            actions.push(json!({"file": path.to_string_lossy(), "action": "unchanged"}));
            continue;
        }
        match util::atomic_write(&path, body.as_bytes()) {
            Ok(_) => {
                util::set_mode(&path, 0o700);
                log_info(
                    "SCHEDULER_WATCHDOG_INSTALLED",
                    format!("{} ditulis: {}", label, path.display()),
                );
                actions.push(json!({"file": path.to_string_lossy(), "action": "written"}));
            }
            Err(e) => {
                log_err(
                    "SCHEDULER_WATCHDOG_WRITE_FAILED",
                    format!("gagal menulis {}", label),
                    e.to_string(),
                );
                actions.push(json!({"file": path.to_string_lossy(), "action": "failed", "error": e.to_string()}));
            }
        }
    }
    // Register periodic watchdog with termux-job-scheduler when available.
    let job = match std::process::Command::new("termux-job-scheduler")
        .args([
            "--script",
            &watchdog.to_string_lossy(),
            "--period-ms",
            "900000",
            "--persisted",
            "true",
        ])
        .output()
    {
        Ok(out) if out.status.success() => json!({"registered": true}),
        Ok(out) => {
            let msg = String::from_utf8_lossy(&out.stderr).to_string();
            log_warn(
                "SCHEDULER_JOB_SCHEDULER_FAILED",
                format!("termux-job-scheduler gagal: {}", msg),
            );
            json!({"registered": false, "error": msg})
        }
        Err(_) => {
            json!({"registered": false, "error": "termux-job-scheduler tidak tersedia (Termux:API belum terpasang)"})
        }
    };
    json!({"actions": actions, "job_scheduler": job,
           "note": "Termux:Boot harus terpasang dan dibuka sekali agar script boot berjalan"})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cron_next_run_formats() {
        let now = 1_767_225_600_000i64; // fixed instant
        assert_eq!(next_run(now, "@every 30m"), Some(now + 30 * 60_000));
        assert_eq!(next_run(now, "@every 2h"), Some(now + 2 * 3_600_000));
        assert_eq!(next_run(now, "once 1767225600"), Some(1_767_225_600_000));
        // daily 08:00 WIB: result is 08:00 WIB and strictly after now
        let d = next_run(now, "daily 08:00").unwrap();
        assert!(d > now && d - now <= 86_400_000);
        assert_eq!((d + WIB_OFFSET_MS).rem_euclid(86_400_000), 8 * 3_600_000);
        // 5-field cron: every 15 minutes at minute boundary
        let c = next_run(now, "*/15 * * * *").unwrap();
        assert!(c > now && c - now <= 15 * 60_000);
        assert_eq!(((c + WIB_OFFSET_MS) / 60_000) % 15, 0);
        // weekday 08:30
        let w = next_run(now, "30 8 * * 1-5").unwrap();
        assert_eq!(
            (w + WIB_OFFSET_MS).rem_euclid(86_400_000),
            (8 * 60 + 30) * 60_000
        );
        // invalid schedules
        assert_eq!(next_run(now, "besok pagi"), None);
        assert_eq!(next_run(now, "99 * * * *"), None);
        assert_eq!(next_run(now, "daily 25:00"), None);
    }
    #[test]
    fn cron_crud_and_tick_skip_policy() {
        let dir = std::env::temp_dir().join(format!("neko-sched-test-{}", util::new_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths { home: dir.clone() };
        let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
        let cfg = Config::default();
        let secrets = Secrets::default();
        let id = add_cron(
            &db,
            "ringkas",
            "@every 1h",
            "consolidate",
            &json!({}),
            "skip",
        )
        .unwrap();
        assert_eq!(list_cron(&db).len(), 1);
        // Force it overdue beyond grace -> skip policy must not run it.
        {
            let conn = db.lock().unwrap();
            conn.execute(
                "UPDATE cron_jobs SET next_run_ms=?1 WHERE id=?2",
                params![util::now_ms() - 3_600_000, id],
            )
            .unwrap();
        }
        let summary = tick(&cfg, &secrets, &db, &paths);
        assert_eq!(summary["cron_skipped"].as_array().unwrap().len(), 1);
        assert!(summary["cron_ran"].as_array().unwrap().is_empty());
        assert!(remove_cron(&db, &id));
        assert!(list_cron(&db).is_empty());
        assert!(add_cron(&db, "x", "jadwal-ngawur", "consolidate", &json!({}), "skip").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn notify_dedup_satu_jalur() {
        let dir = std::env::temp_dir().join(format!("neko-sched-test-{}", util::new_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
        let mut cfg = Config::default();
        cfg.notifications.android = false; // jangan panggil Termux:API di tes
        cfg.notifications.telegram = false;
        let secrets = Secrets::default();
        let first = notify(&cfg, &secrets, &db, "judul", "isi", "kunci-1", 3_600_000);
        assert_eq!(first["sent"], false); // tidak ada kanal, tapi tercatat
        let second = notify(&cfg, &secrets, &db, "judul", "isi", "kunci-1", 3_600_000);
        assert_eq!(second["reason"], "dedup");
        // kunci lain tidak ikut terdedup; cooldown 0 = sekali selamanya
        let third = notify(
            &cfg,
            &secrets,
            &db,
            "judul",
            "isi",
            "update-available:9.9.9",
            0,
        );
        assert_ne!(third["reason"], "dedup");
        let fourth = notify(
            &cfg,
            &secrets,
            &db,
            "judul",
            "isi",
            "update-available:9.9.9",
            0,
        );
        assert_eq!(fourth["reason"], "dedup");
        // notifikasi mati = senyap total
        cfg.notifications.enabled = false;
        let off = notify(&cfg, &secrets, &db, "j", "i", "kunci-2", 0);
        assert_eq!(off["sent"], false);
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn update_check_belum_diatur_senyap() {
        let dir = std::env::temp_dir().join(format!("neko-sched-test-{}", util::new_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths { home: dir.clone() };
        let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
        let cfg = Config::default(); // channel kosong
        let v = periodic_update_check(&cfg, &Secrets::default(), &db, &paths, util::now_ms());
        assert_eq!(v["checked"], false);
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn queue_enqueue_and_process_budget() {
        let dir = std::env::temp_dir().join(format!("neko-sched-test-{}", util::new_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
        let id = enqueue(&db, "consolidate", &json!({}), 1, 0);
        assert!(!id.is_empty());
        let cfg = Config::default();
        assert!(process_budget_ok(&cfg));
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn claim_cron_dan_queue_satu_pemenang_nonblocking() {
        let dir = std::env::temp_dir().join(format!("neko-sched-test-{}", util::new_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
        let id = add_cron(
            &db,
            "sekali",
            "@every 1h",
            "consolidate",
            &json!({}),
            "coalesce",
        )
        .unwrap();
        let scheduled = list_cron(&db)[0]["next_run_ms"].as_i64().unwrap();
        let now = util::now_ms();
        assert_eq!(
            claim_cron(&db, &id, scheduled, Some(now + 3_600_000), false, now, true),
            Claim::Won
        );
        assert_eq!(
            claim_cron(&db, &id, scheduled, Some(now + 3_600_000), false, now, true),
            Claim::Lost,
            "tick kedua ikut menjalankan cron yang sama"
        );
        finish_cron(&db, &id, "scheduled", now);
        // DB sedang dipegang: claim Busy seketika, bukan menunggu.
        {
            let _held = db.lock().unwrap();
            assert_eq!(claim_queue(&db, "q-x", 0, now), Claim::Busy);
        }
        let qid = enqueue(&db, "consolidate", &json!({}), 1, 0);
        assert_eq!(claim_queue(&db, &qid, 0, now), Claim::Won);
        assert_eq!(claim_queue(&db, &qid, 0, now), Claim::Lost);
        // Claim basi dipulihkan.
        recover_stale_claims(&db, now + 31 * 60_000);
        assert_eq!(claim_queue(&db, &qid, 1, now), Claim::Won);
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn tick_tidak_mencuri_queue_telegram() {
        let dir = std::env::temp_dir().join(format!("neko-sched-test-{}", util::new_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths { home: dir.clone() };
        let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
        {
            let conn = db.lock().unwrap();
            conn.execute(
                "INSERT INTO queue(id,kind,payload,status,created_ms,attempts) VALUES('q-tg','telegram_task','{}','pending',?1,0)",
                params![util::now_ms()],
            ).unwrap();
        }
        let summary = tick(&Config::default(), &Secrets::default(), &db, &paths);
        assert!(
            summary["queue_ran"].as_array().unwrap().is_empty(),
            "{:?}",
            summary
        );
        let conn = db.lock().unwrap();
        let status: String = conn
            .query_row("SELECT status FROM queue WHERE id='q-tg'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(status, "pending");
        let _ = std::fs::remove_dir_all(dir);
    }
}
