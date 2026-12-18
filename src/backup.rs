//! Backup/restore/update.
//!
//! Format arsip: tar.gz (tar ustar ditulis manual, gzip via flate2) berisi
//! `manifest.json`, `config.toml`, `state.sqlite` (hasil VACUUM INTO yang
//! konsisten), dan folder `memory/`, `skills/`, `recipes/`, `artifacts/`.
//! Profil browser TIDAK pernah ikut. `secrets.toml` hanya ikut bila
//! include_secrets=true secara eksplisit.
//!
//! Enkripsi opsional passphrase (format NEKOENC1): salt+nonce acak 16 byte,
//! KDF = SHA-256 beriterasi 100.000x atas salt||passphrase menghasilkan dua
//! kunci turunan (enkripsi & MAC) lewat HMAC-SHA256; keystream =
//! HMAC-SHA256(enc_key, nonce||counter64) di-XOR ke plaintext; tag =
//! HMAC-SHA256(mac_key, header||ciphertext) (encrypt-then-MAC). Ini bukan
//! AEAD standar, tetapi terautentikasi dan terdokumentasi; passphrase salah
//! terdeteksi dari tag sebelum plaintext dipakai.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::config::{Config, Paths, Secrets};
use crate::log::LogRecord;
use crate::store::Db;
use crate::util;

const MAGIC: &[u8] = b"NEKOENC1";
const KDF_ITERS: u32 = 100_000;

fn err_log(code: &str, msg: impl Into<String>, cause: impl Into<String>) -> String {
    let cause = cause.into();
    LogRecord::new("error", "backup", code, msg)
        .cause(cause.clone())
        .hint("jalankan `neko doctor`; arsip lama tidak diubah")
        .emit();
    cause
}

// ---------- kripto sederhana ----------
fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize().into()
}
fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&sha256(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let ipad: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
    let opad: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
    let mut h = Sha256::new();
    h.update(&ipad);
    h.update(data);
    let inner: [u8; 32] = h.finalize().into();
    let mut h = Sha256::new();
    h.update(&opad);
    h.update(inner);
    h.finalize().into()
}
fn derive_keys(passphrase: &str, salt: &[u8]) -> ([u8; 32], [u8; 32]) {
    let mut cur = Vec::with_capacity(salt.len() + passphrase.len());
    cur.extend_from_slice(salt);
    cur.extend_from_slice(passphrase.as_bytes());
    let mut state = sha256(&cur);
    for _ in 1..KDF_ITERS {
        let mut buf = Vec::with_capacity(32 + salt.len());
        buf.extend_from_slice(&state);
        buf.extend_from_slice(salt);
        state = sha256(&buf);
    }
    (
        hmac_sha256(&state, b"neko-enc"),
        hmac_sha256(&state, b"neko-mac"),
    )
}
fn xor_stream(key: &[u8; 32], nonce: &[u8], data: &mut [u8]) {
    for (counter, chunk) in (0_u64..).zip(data.chunks_mut(32)) {
        let mut msg = Vec::with_capacity(nonce.len() + 8);
        msg.extend_from_slice(nonce);
        msg.extend_from_slice(&counter.to_be_bytes());
        let block = hmac_sha256(key, &msg);
        for (b, k) in chunk.iter_mut().zip(block.iter()) {
            *b ^= k;
        }
    }
}
fn encrypt(passphrase: &str, plaintext: &[u8]) -> Vec<u8> {
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 16];
    let _ = util::getrandom(&mut salt);
    let _ = util::getrandom(&mut nonce);
    let (enc_key, mac_key) = derive_keys(passphrase, &salt);
    let mut cipher = plaintext.to_vec();
    xor_stream(&enc_key, &nonce, &mut cipher);
    let mut out = Vec::with_capacity(MAGIC.len() + 32 + cipher.len() + 32);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&cipher);
    let tag = hmac_sha256(&mac_key, &out);
    out.extend_from_slice(&tag);
    out
}
fn decrypt(passphrase: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < MAGIC.len() + 32 + 32 || !data.starts_with(MAGIC) {
        return Err(err_log(
            "BACKUP_DECRYPT_FORMAT",
            "arsip terenkripsi tidak valid",
            "header NEKOENC1 tidak ditemukan",
        ));
    }
    let salt = &data[MAGIC.len()..MAGIC.len() + 16];
    let nonce = &data[MAGIC.len() + 16..MAGIC.len() + 32];
    let (body, tag) = data.split_at(data.len() - 32);
    let (enc_key, mac_key) = derive_keys(passphrase, salt);
    let expect = hmac_sha256(&mac_key, body);
    // perbandingan konstan-waktu sederhana
    let mut diff = 0u8;
    for (a, b) in expect.iter().zip(tag.iter()) {
        diff |= a ^ b;
    }
    if diff != 0 {
        return Err(err_log(
            "BACKUP_DECRYPT_TAG_MISMATCH",
            "passphrase salah atau arsip rusak (tag tidak cocok)",
            "HMAC tag mismatch",
        ));
    }
    let mut plain = body[MAGIC.len() + 32..].to_vec();
    xor_stream(&enc_key, nonce, &mut plain);
    Ok(plain)
}

// ---------- tar ustar manual ----------
fn tar_header(name: &str, size: usize) -> [u8; 512] {
    let mut h = [0u8; 512];
    let name_b = name.as_bytes();
    let n = name_b.len().min(100);
    h[..n].copy_from_slice(&name_b[..n]);
    let put = |h: &mut [u8; 512], off: usize, len: usize, val: &str| {
        let b = val.as_bytes();
        let m = b.len().min(len - 1);
        h[off..off + m].copy_from_slice(&b[..m]);
    };
    put(&mut h, 100, 8, "0000600");
    put(&mut h, 108, 8, "0000000");
    put(&mut h, 116, 8, "0000000");
    put(&mut h, 124, 12, &format!("{:011o}", size));
    put(&mut h, 136, 12, &format!("{:011o}", util::now_s().max(0)));
    h[156] = b'0'; // file biasa
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    for b in &mut h[148..156] {
        *b = b' ';
    }
    let sum: u32 = h.iter().map(|b| *b as u32).sum();
    put(&mut h, 148, 8, &format!("{:06o}\0 ", sum));
    h
}
fn tar_write(out: &mut Vec<u8>, name: &str, data: &[u8]) {
    out.extend_from_slice(&tar_header(name, data.len()));
    out.extend_from_slice(data);
    let pad = (512 - (data.len() % 512)) % 512;
    out.extend(std::iter::repeat_n(0u8, pad));
}
fn tar_parse(data: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut files = vec![];
    let mut off = 0usize;
    while off + 512 <= data.len() {
        let h = &data[off..off + 512];
        if h.iter().all(|b| *b == 0) {
            break;
        }
        let name = String::from_utf8_lossy(&h[..100])
            .trim_end_matches('\0')
            .trim()
            .to_string();
        let size_str = String::from_utf8_lossy(&h[124..136])
            .trim_end_matches('\0')
            .trim()
            .to_string();
        let size = usize::from_str_radix(size_str.trim(), 8).map_err(|e| {
            err_log(
                "BACKUP_TAR_INVALID",
                "header tar tidak valid",
                e.to_string(),
            )
        })?;
        let start = off + 512;
        if start + size > data.len() {
            return Err(err_log(
                "BACKUP_TAR_TRUNCATED",
                "arsip tar terpotong",
                format!(
                    "{} butuh {} byte, tersedia {}",
                    name,
                    size,
                    data.len() - start
                ),
            ));
        }
        match h[156] {
            b'0' | 0 => files.push((name, data[start..start + size].to_vec())),
            b'5' => {} // entri folder: tidak dibuat, tidak ditulis
            other => {
                return Err(err_log(
                    "BACKUP_TAR_LINK_REJECTED",
                    "arsip berisi entri non-file (symlink/hardlink/device) yang ditolak",
                    format!("{} tipe {}", name, other as char),
                ))
            }
        }
        off = start + size + ((512 - (size % 512)) % 512);
    }
    Ok(files)
}

fn collect_dir(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                collect_dir(base, &p, out);
            } else if let Ok(rel) = p.strip_prefix(base) {
                out.push((rel.to_string_lossy().replace('\\', "/"), p));
            }
        }
    }
}

fn schema_version(db: &Db) -> i64 {
    crate::store::meta_get(db, "schema_version")
        .and_then(|v| v.parse().ok())
        .unwrap_or(1)
}

// ---------- backup ----------
pub fn backup(
    cfg: &Config,
    secrets: &Secrets,
    db: &Db,
    paths: &Paths,
    out: Option<&Path>,
    include_secrets: bool,
    passphrase: Option<&str>,
) -> Result<Value, String> {
    paths.ensure_all(cfg);
    let stamp = util::now_ms();
    let default_out = paths.snapshots().join(format!(
        "neko-backup-{}.tar.gz{}",
        stamp,
        if passphrase.is_some() { ".enc" } else { "" }
    ));
    let out_path: PathBuf = out.map(|p| p.to_path_buf()).unwrap_or(default_out);
    if let Some(parent) = out_path.parent() {
        util::ensure_dir(parent).map_err(|e| {
            err_log(
                "BACKUP_MKDIR_FAILED",
                "gagal membuat folder backup",
                e.to_string(),
            )
        })?;
    }

    // Salinan DB konsisten lewat VACUUM INTO ke file sementara.
    let tmp_db = paths
        .snapshots()
        .join(format!(".vacuum-{}.sqlite", util::random_hex(6)));
    {
        let conn = db.lock().unwrap();
        let sql = format!(
            "VACUUM INTO '{}'",
            tmp_db.to_string_lossy().replace('\'', "''")
        );
        conn.execute_batch(&sql)
            .map_err(|e| err_log("BACKUP_VACUUM_FAILED", "VACUUM INTO gagal", e.to_string()))?;
    }
    let db_bytes = std::fs::read(&tmp_db).map_err(|e| {
        err_log(
            "BACKUP_READ_DB_FAILED",
            "gagal membaca salinan DB",
            e.to_string(),
        )
    })?;
    let _ = std::fs::remove_file(&tmp_db);
    // integrity_check atas salinan, bukan DB hidup
    {
        let tmp_check = paths
            .snapshots()
            .join(format!(".check-{}.sqlite", util::random_hex(6)));
        std::fs::write(&tmp_check, &db_bytes).map_err(|e| {
            err_log(
                "BACKUP_CHECK_WRITE_FAILED",
                "gagal menulis salinan untuk cek",
                e.to_string(),
            )
        })?;
        let check = rusqlite::Connection::open(&tmp_check)
            .and_then(|c| c.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)));
        let _ = std::fs::remove_file(&tmp_check);
        match check {
            Ok(ref s) if s == "ok" => {}
            Ok(s) => {
                return Err(err_log(
                    "BACKUP_INTEGRITY_FAILED",
                    "salinan DB tidak lulus integrity_check",
                    s,
                ))
            }
            Err(e) => {
                return Err(err_log(
                    "BACKUP_INTEGRITY_FAILED",
                    "integrity_check salinan gagal",
                    e.to_string(),
                ))
            }
        }
    }

    // Kumpulkan file: config + db + folder data (tanpa browser-profiles/logs).
    let mut entries: Vec<(String, Vec<u8>)> = vec![];
    match std::fs::read(paths.config()) {
        Ok(b) => entries.push(("config.toml".into(), b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            LogRecord::new(
                "warn",
                "backup",
                "BACKUP_NO_CONFIG",
                "config.toml belum ada; backup tanpa config",
            )
            .hint("jalankan `neko setup`")
            .emit();
        }
        Err(e) => {
            return Err(err_log(
                "BACKUP_READ_CONFIG_FAILED",
                "gagal membaca config.toml",
                e.to_string(),
            ))
        }
    }
    entries.push(("state.sqlite".into(), db_bytes));
    for name in ["SOUL.md", "USER.md", "MEMORY.md"] {
        if let Ok(b) = std::fs::read(paths.home.join(name)) {
            entries.push((name.into(), b));
        }
    }
    if let Ok(b) = std::fs::read(paths.home.join("prompts").join("learned.md")) {
        entries.push(("prompts/learned.md".into(), b));
    }
    if include_secrets {
        // hanya nama yang ada di secrets.toml; nilai lewat Secrets::get
        let mut text = String::new();
        for name in secrets.names() {
            if let Some(v) = secrets.get(&name) {
                text.push_str(&format!("{} = {:?}\n", name, v));
            }
        }
        entries.push(("secrets.toml".into(), text.into_bytes()));
        LogRecord::new(
            "warn",
            "backup",
            "BACKUP_INCLUDES_SECRETS",
            "backup menyertakan secrets.toml atas permintaan eksplisit",
        )
        .hint("simpan arsip di tempat aman; gunakan passphrase")
        .emit();
    }
    let mut artifact_names: Vec<String> = vec![];
    for sub in ["memory", "skills", "recipes", "artifacts"] {
        let mut found = vec![];
        collect_dir(&paths.home, &paths.home.join(sub), &mut found);
        found.sort();
        for (rel, p) in found {
            match std::fs::read(&p) {
                Ok(b) => {
                    if rel.starts_with("artifacts/") {
                        artifact_names.push(rel.clone());
                    }
                    entries.push((rel, b));
                }
                Err(e) => LogRecord::new(
                    "warn",
                    "backup",
                    "BACKUP_FILE_SKIPPED",
                    format!("file {} dilewati", rel),
                )
                .cause(e.to_string())
                .emit(),
            }
        }
    }

    let manifest = json!({
        "format": "neko-backup-1",
        "app_version": env!("CARGO_PKG_VERSION"),
        "schema_version": schema_version(db),
        "created_ms": stamp,
        "created_at": util::fmt_time(stamp),
        "include_secrets": include_secrets,
        "browser_profile_included": false,
        "encrypted": passphrase.is_some(),
        "artifacts": artifact_names,
        "files": entries.iter().map(|(name, data)| json!({
            "path": name, "size": data.len(), "sha256": util::sha256_hex(data),
        })).collect::<Vec<_>>(),
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap_or_default();

    let mut tar = Vec::new();
    tar_write(&mut tar, "manifest.json", &manifest_bytes);
    for (name, data) in &entries {
        tar_write(&mut tar, name, data);
    }
    tar.extend(std::iter::repeat_n(0u8, 1024));

    let mut gz = Vec::new();
    {
        let mut enc = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
        enc.write_all(&tar)
            .map_err(|e| err_log("BACKUP_GZIP_FAILED", "kompresi gzip gagal", e.to_string()))?;
        enc.finish()
            .map_err(|e| err_log("BACKUP_GZIP_FAILED", "kompresi gzip gagal", e.to_string()))?;
    }
    let final_bytes = match passphrase {
        Some(p) if !p.is_empty() => encrypt(p, &gz),
        _ => gz,
    };
    util::atomic_write(&out_path, &final_bytes).map_err(|e| {
        err_log(
            "BACKUP_WRITE_FAILED",
            "gagal menulis arsip backup",
            e.to_string(),
        )
    })?;
    util::set_mode(&out_path, 0o600);
    LogRecord::new(
        "info",
        "backup",
        "BACKUP_CREATED",
        format!(
            "backup dibuat: {} ({} file)",
            out_path.display(),
            entries.len() + 1
        ),
    )
    .emit();
    Ok(json!({
        "ok": true,
        "path": out_path.to_string_lossy(),
        "size": final_bytes.len(),
        "sha256": util::sha256_hex(&final_bytes),
        "manifest": manifest,
        "files": entries.iter().map(|(name, data)| json!({"path": name, "size": data.len()})).collect::<Vec<_>>(),
    }))
}

// ---------- restore ----------
fn safe_rel_path(name: &str) -> Option<PathBuf> {
    if name.starts_with('/') || name.contains("..") || name.contains('\\') {
        return None;
    }
    let p = PathBuf::from(name);
    if p.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir | std::path::Component::RootDir
        )
    }) {
        return None;
    }
    Some(p)
}

/// Tujuan restore yang sah. Di luar ini ditolak walau manifest menyebutnya:
/// arsip hasil backup tidak pernah berisi logs/, updates/, browser-profiles/,
/// atau file lepas lain di home.
fn restore_dest_allowed(name: &str) -> bool {
    matches!(
        name,
        "config.toml"
            | "state.sqlite"
            | "secrets.toml"
            | "SOUL.md"
            | "USER.md"
            | "MEMORY.md"
            | "prompts/learned.md"
    ) || ["memory/", "skills/", "recipes/", "artifacts/"]
        .iter()
        .any(|prefix| name.starts_with(prefix) && name.len() > prefix.len())
}

/// Validasi ketat arsip vs manifest SEBELUM apa pun ditulis (termasuk
/// dry-run): setiap file arsip harus terdaftar di manifest dengan hash dan
/// ukuran cocok, tidak ada duplikat, tidak ada file di luar manifest,
/// dan tujuannya masuk allowlist.
fn validate_restore_files(manifest: &Value, files: &[(String, Vec<u8>)]) -> Result<usize, String> {
    use std::collections::BTreeMap;
    let list = manifest["files"].as_array().ok_or_else(|| {
        err_log(
            "RESTORE_MANIFEST_INVALID",
            "manifest.files harus array",
            "format tidak dikenal",
        )
    })?;
    let mut expected: BTreeMap<String, (String, u64)> = BTreeMap::new();
    for f in list {
        let name = f["path"].as_str().unwrap_or("");
        let sha = f["sha256"].as_str().unwrap_or("");
        let size = f["size"].as_u64();
        if name.is_empty() || sha.len() != 64 || size.is_none() {
            return Err(err_log(
                "RESTORE_MANIFEST_INVALID",
                "entri manifest.files wajib berisi path, size, sha256",
                f.to_string(),
            ));
        }
        if name == "manifest.json" || safe_rel_path(name).is_none() {
            return Err(err_log(
                "RESTORE_UNSAFE_PATH",
                format!("path manifest tidak aman: {}", name),
                "path di luar home atau manifest itu sendiri",
            ));
        }
        if !restore_dest_allowed(name) {
            return Err(err_log(
                "RESTORE_DEST_NOT_ALLOWED",
                format!("tujuan restore tidak diizinkan: {}", name),
                "hanya config.toml, state.sqlite, secrets.toml, memory/, skills/, recipes/, artifacts/",
            ));
        }
        if expected
            .insert(name.to_string(), (sha.to_string(), size.unwrap()))
            .is_some()
        {
            return Err(err_log(
                "RESTORE_DUPLICATE_ENTRY",
                format!("entri manifest duplikat: {}", name),
                "manifest tidak konsisten",
            ));
        }
    }
    if !expected.contains_key("state.sqlite") {
        return Err(err_log(
            "RESTORE_FILE_MISSING",
            "state.sqlite tidak ada di manifest",
            "arsip backup selalu berisi state.sqlite",
        ));
    }
    let include_secrets = manifest["include_secrets"].as_bool().unwrap_or(false);
    if include_secrets != expected.contains_key("secrets.toml") {
        return Err(err_log(
            "RESTORE_MANIFEST_INVALID",
            "include_secrets manifest tidak konsisten dengan daftar file",
            format!("include_secrets={}", include_secrets),
        ));
    }
    let mut seen: BTreeMap<String, ()> = BTreeMap::new();
    let mut verified = 0usize;
    for (name, data) in files {
        if name == "manifest.json" {
            if seen.insert(name.clone(), ()).is_some() {
                return Err(err_log(
                    "RESTORE_DUPLICATE_ENTRY",
                    "manifest.json duplikat di arsip",
                    "arsip tidak konsisten",
                ));
            }
            continue;
        }
        if seen.insert(name.clone(), ()).is_some() {
            return Err(err_log(
                "RESTORE_DUPLICATE_ENTRY",
                format!("file duplikat di arsip: {}", name),
                "arsip tidak konsisten",
            ));
        }
        // File di luar manifest ditolak mentah-mentah, bukan ditulis diam-diam.
        let (sha, size) = expected.get(name).ok_or_else(|| {
            err_log(
                "RESTORE_FILE_NOT_IN_MANIFEST",
                format!("file {} tidak terdaftar di manifest; restore ditolak", name),
                "arsip mungkin diubah",
            )
        })?;
        if data.len() as u64 != *size || util::sha256_hex(data) != *sha {
            return Err(err_log(
                "RESTORE_HASH_MISMATCH",
                format!("hash/ukuran {} tidak cocok; arsip rusak/diubah", name),
                "sha256 mismatch",
            ));
        }
        verified += 1;
    }
    if verified != expected.len() {
        let missing: Vec<&String> = expected.keys().filter(|k| !seen.contains_key(*k)).collect();
        return Err(err_log(
            "RESTORE_FILE_MISSING",
            format!("file manifest hilang dari arsip: {:?}", missing),
            "manifest tidak terpenuhi",
        ));
    }
    Ok(verified)
}

/// Tolak menulis lewat symlink yang sudah ada di home (escape tujuan).
fn reject_symlink_ancestors(home: &Path, rel: &Path) -> Result<(), String> {
    let mut cur = home.to_path_buf();
    let comps: Vec<_> = rel.components().collect();
    for (i, comp) in comps.iter().enumerate() {
        cur.push(comp.as_os_str());
        if let Ok(meta) = std::fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() {
                return Err(err_log(
                    "RESTORE_SYMLINK_DENIED",
                    format!("tujuan restore melewati symlink: {}", cur.display()),
                    "hapus symlink itu manual bila memang disengaja",
                ));
            }
            if i + 1 < comps.len() && !meta.is_dir() {
                return Err(err_log(
                    "RESTORE_DEST_NOT_DIR",
                    format!("tujuan restore bukan folder: {}", cur.display()),
                    "struktur home tidak konsisten",
                ));
            }
        }
    }
    Ok(())
}

/// Netralkan DB arsip di staging: approval/always-approval/queue/
/// inbox/cron lama tidak hidup lagi. Kegagalan SQL apa pun = error
/// (restore gagal, rollback), tidak pernah ditelan sebagai warn.
pub(crate) fn neutralize_db(conn: &rusqlite::Connection) -> Result<Value, String> {
    let now = util::now_ms();
    let mut neutralized = json!({});
    let mut run = |sql: &str, key: &str| -> Result<(), String> {
        match conn.execute(sql, rusqlite::params![now]) {
            Ok(n) => {
                neutralized[key] = json!(n);
                Ok(())
            }
            Err(e) => Err(format!("gagal menetralkan {}: {}", key, e)),
        }
    };
    run(
        "UPDATE approvals SET status='expired' WHERE status='pending' AND ?1 IS NOT NULL",
        "approvals_expired",
    )?;
    run(
        "DELETE FROM meta WHERE k LIKE 'approval_always:%' AND ?1 IS NOT NULL",
        "always_approvals_deleted",
    )?;
    run(
        "DELETE FROM meta WHERE k LIKE 'approval_always_label:%' AND ?1 IS NOT NULL",
        "always_labels_deleted",
    )?;
    run(
        "UPDATE queue SET status='paused_restore' WHERE status='pending' AND ?1 IS NOT NULL",
        "queue_paused",
    )?;
    run(
        "UPDATE intents SET status='needs_reconciliation', updated_ms=?1 WHERE status='running'",
        "intents_unknown",
    )?;
    run("UPDATE telegram_inbox SET status='skipped_restore', processed_ms=?1 WHERE status='pending'", "telegram_inbox_skipped")?;
    run("UPDATE tasks SET status='paused', updated_ms=?1 WHERE status IN ('running','executing_tools','calling_model')", "tasks_paused")?;
    run("UPDATE cron_jobs SET enabled=0, status='paused_restore' WHERE enabled=1 AND ?1 IS NOT NULL", "cron_paused")?;
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .map_err(|e| format!("wal_checkpoint DB arsip gagal: {}", e))?;
    Ok(neutralized)
}

pub fn restore(
    cfg: &Config,
    secrets: &Secrets,
    db: &Db,
    paths: &Paths,
    archive: &Path,
    dry_run: bool,
    passphrase: Option<&str>,
) -> Result<Value, String> {
    let raw = std::fs::read(archive).map_err(|e| {
        err_log(
            "RESTORE_READ_FAILED",
            format!("gagal membaca arsip {}", archive.display()),
            e.to_string(),
        )
    })?;
    let gz = if raw.starts_with(MAGIC) {
        match passphrase {
            Some(p) if !p.is_empty() => decrypt(p, &raw)?,
            _ => {
                return Err(err_log(
                    "RESTORE_PASSPHRASE_REQUIRED",
                    "arsip terenkripsi; passphrase wajib",
                    "passphrase tidak diberikan",
                ))
            }
        }
    } else {
        raw
    };
    let mut tar = Vec::new();
    flate2::read::GzDecoder::new(&gz[..])
        .read_to_end(&mut tar)
        .map_err(|e| {
            err_log(
                "RESTORE_GUNZIP_FAILED",
                "arsip bukan tar.gz yang valid",
                e.to_string(),
            )
        })?;
    let files = tar_parse(&tar)?;
    let manifest_data = files
        .iter()
        .find(|(n, _)| n == "manifest.json")
        .map(|(_, d)| d.clone())
        .ok_or_else(|| {
            err_log(
                "RESTORE_NO_MANIFEST",
                "manifest.json tidak ada di arsip",
                "format tidak dikenal",
            )
        })?;
    let manifest: Value = serde_json::from_slice(&manifest_data).map_err(|e| {
        err_log(
            "RESTORE_MANIFEST_INVALID",
            "manifest.json tidak valid",
            e.to_string(),
        )
    })?;
    if manifest["format"] != "neko-backup-1" {
        return Err(err_log(
            "RESTORE_FORMAT_UNKNOWN",
            "format backup tidak dikenal",
            manifest["format"].to_string(),
        ));
    }
    // Validasi ketat: file di luar manifest, duplikat, tujuan di luar
    // allowlist, dan hash/ukuran tidak cocok semuanya menolak restore
    // sebelum snapshot/penulisan apa pun (dry-run pun menolak).
    let verified = validate_restore_files(&manifest, &files)?;
    let archive_schema = manifest["schema_version"].as_i64().unwrap_or(1);
    let current_schema = schema_version(db);
    if archive_schema > current_schema {
        return Err(err_log(
            "RESTORE_SCHEMA_TOO_NEW",
            format!(
                "skema arsip v{} lebih baru dari aplikasi v{}; perbarui aplikasi dulu",
                archive_schema, current_schema
            ),
            "schema incompatibility",
        ));
    }
    let has_secrets = files.iter().any(|(n, _)| n == "secrets.toml");
    let report = json!({
        "ok": true, "dry_run": dry_run, "archive": archive.to_string_lossy(),
        "manifest": manifest, "files_verified": verified,
        "schema_archive": archive_schema, "schema_current": current_schema,
        "include_secrets": has_secrets,
    });
    if dry_run {
        LogRecord::new(
            "info",
            "backup",
            "RESTORE_DRY_RUN_OK",
            format!(
                "dry-run restore {} lulus ({} file terverifikasi)",
                archive.display(),
                verified
            ),
        )
        .emit();
        return Ok(report);
    }

    // Restore sungguhan mengambil gateway flock: gateway yang jalan
    // memegang DB/config lama, restore di bawahnya = keadaan campur.
    // Flock dipegang sampai restore selesai (drop di akhir fungsi).
    let _gateway_lock = match crate::try_gateway_lock(&paths.home.join("gateway.lock")) {
        Ok(f) => f,
        Err(e) => {
            return Err(err_log(
                "RESTORE_GATEWAY_RUNNING",
                "gateway masih jalan (flock gateway.lock dipegang); hentikan gateway dulu: neko gateway stop",
                e.to_string(),
            ))
        }
    };
    // Pra-cek tujuan symlink sebelum menulis apa pun (tanpa partial write).
    for (name, _) in &files {
        if name == "manifest.json" || name == "secrets.toml" {
            continue;
        }
        let rel = safe_rel_path(name).ok_or_else(|| {
            err_log(
                "RESTORE_UNSAFE_PATH",
                format!("path arsip tidak aman: {}", name),
                "validasi manifest lolos tapi path tidak aman",
            )
        })?;
        reject_symlink_ancestors(&paths.home, &rel)?;
    }

    // Snapshot keadaan saat ini dulu, agar restore bisa dibatalkan manual.
    let snapshot = paths
        .snapshots()
        .join(format!("pre-restore-{}.tar.gz", util::now_ms()));
    let snap = backup(cfg, secrets, db, paths, Some(&snapshot), false, None).map_err(|e| {
        err_log(
            "RESTORE_SNAPSHOT_FAILED",
            "snapshot pra-restore gagal; restore dibatalkan",
            e,
        )
    })?;

    paths.ensure_all(cfg);
    // --- staging: semua file ditulis + DB divalidasi/dinetralkan di
    // staging dulu. Gagal di tahap ini = keadaan asli tidak tersentuh.
    let staging = paths
        .home
        .join(format!(".restore-staging-{}", util::random_hex(6)));
    let staged_root = staging.join("files");
    let rollback_root = staging.join("rollback");
    let cleanup = |staging: &Path| {
        let _ = std::fs::remove_dir_all(staging);
    };
    let mut written: Vec<String> = vec![];
    let mut secrets_pending: Option<String> = None;
    for (name, data) in &files {
        if name == "manifest.json" {
            continue;
        }
        let rel = safe_rel_path(name).unwrap();
        let dest = if name == "secrets.toml" {
            staged_root.join("secrets.restored.toml")
        } else {
            staged_root.join(&rel)
        };
        if let Some(parent) = dest.parent() {
            let _ = util::ensure_dir(parent);
        }
        if let Err(e) = util::atomic_write(&dest, data) {
            cleanup(&staging);
            return Err(err_log(
                "RESTORE_WRITE_FAILED",
                format!("gagal menulis staging {}", name),
                e.to_string(),
            ));
        }
        written.push(name.clone());
    }
    // Netralkan + integrity di DB staging SEBELUM swap.
    let mut neutralized = json!({});
    {
        let staged_db = staged_root.join("state.sqlite");
        let conn = match rusqlite::Connection::open(&staged_db) {
            Ok(c) => c,
            Err(e) => {
                cleanup(&staging);
                return Err(err_log(
                    "RESTORE_INTEGRITY_FAILED",
                    "DB arsip tidak bisa dibuka; restore dibatalkan, keadaan asli utuh",
                    e.to_string(),
                ));
            }
        };
        match conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)) {
            Ok(ref v) if v == "ok" => {}
            Ok(v) => {
                cleanup(&staging);
                return Err(err_log(
                    "RESTORE_INTEGRITY_FAILED",
                    "DB arsip tidak lulus integrity_check; restore dibatalkan, keadaan asli utuh",
                    v,
                ));
            }
            Err(e) => {
                cleanup(&staging);
                return Err(err_log(
                    "RESTORE_INTEGRITY_FAILED",
                    "integrity_check DB arsip gagal; restore dibatalkan",
                    e.to_string(),
                ));
            }
        }
        match neutralize_db(&conn) {
            Ok(n) => neutralized = n,
            Err(e) => {
                drop(conn);
                cleanup(&staging);
                return Err(err_log(
                    "RESTORE_NEUTRALIZE_FAILED",
                    "netralisasi DB arsip gagal; restore dibatalkan, keadaan asli utuh (rollback)",
                    e,
                ));
            }
        }
    }
    // WAL/SHM staging tidak ikut swap.
    let _ = std::fs::remove_file(staged_root.join("state.sqlite-wal"));
    let _ = std::fs::remove_file(staged_root.join("state.sqlite-shm"));
    // --- swap dengan rollback: file lama dipindah ke rollback/, file
    // staging dipindah ke tujuan. Gagal di tengah = pulihkan semua.
    let _db_guard = db.lock().unwrap();
    // WAL/SHM DB lama dibuang agar tidak replay menimpa DB hasil restore.
    let _ = std::fs::remove_file(paths.home.join("state.sqlite-wal"));
    let _ = std::fs::remove_file(paths.home.join("state.sqlite-shm"));
    let mut swapped: Vec<(PathBuf, Option<PathBuf>)> = vec![];
    let mut swap_err: Option<String> = None;
    for name in &written {
        let (src, dest) = if name == "secrets.toml" {
            (
                staged_root.join("secrets.restored.toml"),
                paths.home.join("secrets.restored.toml"),
            )
        } else {
            let rel = safe_rel_path(name).unwrap();
            (staged_root.join(&rel), paths.home.join(&rel))
        };
        if let Some(parent) = dest.parent() {
            let _ = util::ensure_dir(parent);
        }
        let backup_path = if dest.exists() {
            let bp = rollback_root.join(
                safe_rel_path(name).unwrap_or_else(|| PathBuf::from("secrets.restored.toml")),
            );
            if let Some(parent) = bp.parent() {
                let _ = util::ensure_dir(parent);
            }
            match std::fs::rename(&dest, &bp).or_else(|_| std::fs::copy(&dest, &bp).map(|_| ())) {
                Ok(()) => Some(bp),
                Err(e) => {
                    swap_err = Some(format!("gagal mencadangkan {}: {}", name, e));
                    break;
                }
            }
        } else {
            None
        };
        match std::fs::rename(&src, &dest).or_else(|_| std::fs::copy(&src, &dest).map(|_| ())) {
            Ok(()) => {
                if name == "config.toml" || name == "secrets.toml" {
                    util::set_mode(&dest, 0o600);
                }
                if name == "secrets.toml" {
                    secrets_pending = Some(dest.to_string_lossy().to_string());
                }
                swapped.push((dest, backup_path));
            }
            Err(e) => {
                // kembalikan file ini bila sempat dicadangkan
                if let Some(bp) = &backup_path {
                    let _ = std::fs::rename(bp, &dest);
                }
                swap_err = Some(format!("gagal swap {}: {}", name, e));
                break;
            }
        }
    }
    if let Some(e) = swap_err {
        for (dest, backup_path) in swapped.iter().rev() {
            let _ = std::fs::remove_file(dest);
            if let Some(bp) = backup_path {
                let _ = std::fs::rename(bp, dest).or_else(|_| std::fs::copy(bp, dest).map(|_| ()));
            }
        }
        let _ = std::fs::remove_file(paths.home.join("state.sqlite-wal"));
        let _ = std::fs::remove_file(paths.home.join("state.sqlite-shm"));
        drop(_db_guard);
        cleanup(&staging);
        return Err(err_log(
            "RESTORE_SWAP_FAILED",
            "swap restore gagal; keadaan asli dipulihkan (rollback)",
            e,
        ));
    }
    let _ = std::fs::remove_file(paths.home.join("state.sqlite-wal"));
    let _ = std::fs::remove_file(paths.home.join("state.sqlite-shm"));
    drop(_db_guard);
    cleanup(&staging);
    // Config/secrets di memori pemanggil sengaja tidak diganti diam-diam;
    // restart_required=true agar proses memuat ulang dari disk.
    LogRecord::new(
        "warn",
        "backup",
        "RESTORE_DONE_RESTART_REQUIRED",
        "restore selesai; restart proses agar DB/config baru dipakai penuh",
    )
    .field("snapshot", snap["path"].as_str().unwrap_or(""))
    .emit();
    let mut out = report;
    out["written"] = json!(written);
    out["snapshot"] = snap["path"].clone();
    let cron_paused = neutralized["cron_paused"].as_i64().unwrap_or(0);
    out["neutralized"] = neutralized;
    out["secrets_pending"] = json!(secrets_pending);
    out["restart_required"] = json!(true);
    if cron_paused > 0 {
        out["cron_hint"] = json!("semua cron dari arsip dipause (enabled=0, status=paused_restore) agar tidak langsung jalan setelah restore; tinjau daftar cron lalu aktifkan lagi yang memang diinginkan");
    }
    if secrets_pending.is_some() {
        out["hint"] = json!("secrets dari arsip disimpan di secrets.restored.toml (0600), tidak menimpa secrets.toml aktif; periksa lalu ganti manual bila yakin");
    }
    Ok(out)
}

// ---------- update ----------
pub fn compare_version(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |s: &str| -> Vec<u64> {
        s.trim()
            .trim_start_matches('v')
            .split(['.', '-'])
            .map(|p| {
                p.chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse::<u64>()
                    .unwrap_or(0)
            })
            .collect()
    };
    let (va, vb) = (parse(a), parse(b));
    for i in 0..va.len().max(vb.len()) {
        let (x, y) = (
            va.get(i).copied().unwrap_or(0),
            vb.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return x.cmp(&y);
        }
    }
    std::cmp::Ordering::Equal
}
pub fn is_downgrade(current: &str, candidate: &str) -> bool {
    compare_version(candidate, current) == std::cmp::Ordering::Less
}

/// Payload yang ditandatangani signer rilis: "versi\nurl\nsha256".
pub fn release_signing_payload(version: &str, url: &str, sha256: &str) -> String {
    format!("{}\n{}\n{}", version, url, sha256)
}

fn http_get_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(60))
        .build();
    let resp = agent.get(url).call().map_err(|e| {
        err_log(
            "UPDATE_HTTP_FAILED",
            format!("gagal mengunduh {}", url),
            e.to_string(),
        )
    })?;
    let mut buf = Vec::new();
    resp.into_reader()
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| err_log("UPDATE_READ_FAILED", "gagal membaca unduhan", e.to_string()))?;
    if buf.len() > max_bytes {
        return Err(err_log(
            "UPDATE_TOO_LARGE",
            "unduhan melebihi batas ukuran",
            format!("> {} byte", max_bytes),
        ));
    }
    Ok(buf)
}

pub fn update(
    cfg: &Config,
    secrets: &Secrets,
    db: &Db,
    paths: &Paths,
    args: &[String],
) -> Result<Value, String> {
    let check_only = args.iter().any(|a| a == "--check");
    let allow_downgrade =
        cfg.update.allow_downgrade || args.iter().any(|a| a == "--allow-downgrade");
    let channel = args
        .windows(2)
        .find(|w| w[0] == "--channel")
        .map(|w| w[1].clone())
        .unwrap_or_else(|| cfg.update.channel_url.clone());
    if channel.is_empty() {
        return Err(err_log("UPDATE_CHANNEL_NOT_SET",
            "channel update belum diatur; tidak ada yang diperiksa",
            "isi [update] channel_url dan pinned_signer_pubkey di config.toml, atau jalankan `neko setup` langkah memory"));
    }
    if cfg.update.pinned_signer_pubkey.is_empty() {
        return Err(err_log(
            "UPDATE_SIGNER_NOT_PINNED",
            "pinned_signer_pubkey kosong; update tanpa verifikasi tanda tangan ditolak",
            "isi [update] pinned_signer_pubkey (base64 public key ed25519 signer rilis)",
        ));
    }
    let manifest_bytes = http_get_bytes(&channel, 1_000_000)?;
    let manifest: Value = serde_json::from_slice(&manifest_bytes).map_err(|e| {
        err_log(
            "UPDATE_MANIFEST_INVALID",
            "manifest rilis bukan JSON valid",
            e.to_string(),
        )
    })?;
    let version = manifest["version"].as_str().unwrap_or("").to_string();
    let url = manifest["url"].as_str().unwrap_or("").to_string();
    let sha = manifest["sha256"].as_str().unwrap_or("").to_lowercase();
    let signature = manifest["signature"].as_str().unwrap_or("").to_string();
    if version.is_empty() || url.is_empty() || sha.len() != 64 || signature.is_empty() {
        return Err(err_log(
            "UPDATE_MANIFEST_INCOMPLETE",
            "manifest rilis wajib berisi version, url, sha256, signature",
            manifest.to_string(),
        ));
    }
    // verifikasi tanda tangan ed25519 terhadap signer yang dipin
    {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let pubkey_bytes = STANDARD
            .decode(cfg.update.pinned_signer_pubkey.trim())
            .map_err(|e| {
                err_log(
                    "UPDATE_PUBKEY_INVALID",
                    "pinned_signer_pubkey bukan base64 valid",
                    e.to_string(),
                )
            })?;
        let pubkey_arr: [u8; 32] = pubkey_bytes.try_into().map_err(|_| {
            err_log(
                "UPDATE_PUBKEY_INVALID",
                "pinned_signer_pubkey harus 32 byte",
                "panjang salah",
            )
        })?;
        let verifying = ed25519_dalek::VerifyingKey::from_bytes(&pubkey_arr).map_err(|e| {
            err_log(
                "UPDATE_PUBKEY_INVALID",
                "pinned_signer_pubkey tidak valid",
                e.to_string(),
            )
        })?;
        let sig_bytes = STANDARD.decode(signature.trim()).map_err(|e| {
            err_log(
                "UPDATE_SIGNATURE_INVALID",
                "signature manifest bukan base64 valid",
                e.to_string(),
            )
        })?;
        let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| {
            err_log(
                "UPDATE_SIGNATURE_INVALID",
                "signature harus 64 byte",
                "panjang salah",
            )
        })?;
        let sig = ed25519_dalek::Signature::from_bytes(&sig_arr);
        use ed25519_dalek::Verifier;
        verifying
            .verify(
                release_signing_payload(&version, &url, &sha).as_bytes(),
                &sig,
            )
            .map_err(|e| {
                err_log(
                    "UPDATE_SIGNATURE_MISMATCH",
                    "tanda tangan rilis tidak cocok dengan signer yang dipin; update ditolak",
                    e.to_string(),
                )
            })?;
    }
    let current = env!("CARGO_PKG_VERSION");
    if is_downgrade(current, &version) && !allow_downgrade {
        return Err(err_log(
            "UPDATE_DOWNGRADE_BLOCKED",
            format!(
                "versi rilis {} lebih lama dari terpasang {}; downgrade ditolak",
                version, current
            ),
            "gunakan --allow-downgrade hanya bila memang disengaja",
        ));
    }
    if compare_version(&version, current) == std::cmp::Ordering::Equal {
        return Ok(
            json!({ "ok": true, "status": "terbaru", "current": current, "version": version }),
        );
    }
    if check_only {
        return Ok(
            json!({ "ok": true, "status": "tersedia", "current": current,
            "version": version, "url": url, "notes": manifest["notes"] }),
        );
    }

    // unduh ke temp, verifikasi checksum
    let updates_dir = paths.home.join("updates");
    util::ensure_dir(&updates_dir).map_err(|e| {
        err_log(
            "UPDATE_MKDIR_FAILED",
            "gagal membuat folder updates",
            e.to_string(),
        )
    })?;
    let staged = updates_dir.join(format!("neko-{}-{}", version, util::random_hex(4)));
    let bytes = http_get_bytes(&url, 200_000_000)?;
    if util::sha256_hex(&bytes) != sha {
        return Err(err_log(
            "UPDATE_CHECKSUM_MISMATCH",
            "checksum binary unduhan tidak cocok dengan manifest; update dibatalkan",
            "sha256 mismatch",
        ));
    }
    util::atomic_write(&staged, &bytes).map_err(|e| {
        err_log(
            "UPDATE_STAGE_FAILED",
            "gagal menulis binary sementara",
            e.to_string(),
        )
    })?;
    util::set_mode(&staged, 0o755);

    // health check binary baru sebelum dipasang
    let health = |bin: &Path| -> Result<String, String> {
        match std::process::Command::new(bin).arg("version").output() {
            Ok(o) if o.status.success() => {
                Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
            }
            Ok(o) => Err(format!(
                "exit {:?}: {}",
                o.status.code(),
                String::from_utf8_lossy(&o.stderr).trim()
            )),
            Err(e) => Err(e.to_string()),
        }
    };
    if let Err(e) = health(&staged) {
        let _ = std::fs::remove_file(&staged);
        return Err(err_log(
            "UPDATE_HEALTH_FAILED",
            "binary baru gagal `neko version`; tidak dipasang",
            e,
        ));
    }

    // backup sebelum migrasi/pasang
    let pre = paths
        .snapshots()
        .join(format!("pre-update-{}-{}.tar.gz", version, util::now_ms()));
    let snap = backup(cfg, secrets, db, paths, Some(&pre), false, None).map_err(|e| {
        err_log(
            "UPDATE_BACKUP_FAILED",
            "backup pra-update gagal; update dibatalkan",
            e,
        )
    })?;

    // pasang atomik: stage di folder exe yang sama, simpan binary lama, rename
    let exe = std::env::current_exe().map_err(|e| {
        err_log(
            "UPDATE_EXE_UNKNOWN",
            "tidak tahu path binary saat ini",
            e.to_string(),
        )
    })?;
    let exe_dir = exe
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let new_in_place = exe_dir.join(format!(".neko.new-{}", util::random_hex(4)));
    std::fs::copy(&staged, &new_in_place).map_err(|e| {
        err_log(
            "UPDATE_INSTALL_FAILED",
            "gagal menyalin binary baru ke folder tujuan",
            e.to_string(),
        )
    })?;
    util::set_mode(&new_in_place, 0o755);
    let old_backup = exe.with_extension("old");
    let _ = std::fs::remove_file(&old_backup);
    // rename exe lama dulu (aman di Unix walau sedang berjalan), lalu rename baru
    if let Err(e) = std::fs::rename(&exe, &old_backup) {
        let _ = std::fs::remove_file(&new_in_place);
        return Err(err_log(
            "UPDATE_INSTALL_FAILED",
            "gagal memindahkan binary lama",
            e.to_string(),
        ));
    }
    if let Err(e) = std::fs::rename(&new_in_place, &exe) {
        let _ = std::fs::rename(&old_backup, &exe); // rollback
        return Err(err_log(
            "UPDATE_INSTALL_FAILED",
            "gagal memasang binary baru; binary lama dipulihkan",
            e.to_string(),
        ));
    }
    match health(&exe) {
        Ok(out) => {
            let _ = std::fs::remove_file(&staged);
            LogRecord::new(
                "info",
                "backup",
                "UPDATE_INSTALLED",
                format!("update ke {} terpasang ({})", version, out),
            )
            .field("backup", snap["path"].as_str().unwrap_or(""))
            .emit();
            Ok(
                json!({ "ok": true, "status": "terpasang", "current": current, "version": version,
                "version_output": out, "backup": snap["path"], "old_binary": old_backup.to_string_lossy(),
                "restart_required": true }),
            )
        }
        Err(e) => {
            // rollback binary lama
            let _ = std::fs::remove_file(&exe);
            let _ = std::fs::rename(&old_backup, &exe);
            Err(err_log(
                "UPDATE_ROLLBACK",
                "binary baru gagal health check setelah pasang; binary lama dipulihkan",
                e,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{save_config, Config, Secrets};

    fn temp_paths(tag: &str) -> Paths {
        Paths {
            home: std::env::temp_dir().join(format!(
                "neko-backup-test-{}-{}",
                tag,
                util::random_hex(6)
            )),
        }
    }

    #[test]
    fn backup_restore_round_trip() {
        let paths = temp_paths("roundtrip");
        let mut cfg = Config::default();
        cfg.agent.display_name = "NekoUji".into();
        paths.ensure_all(&cfg);
        save_config(&paths, &cfg).unwrap();
        let mut secrets = Secrets::default();
        secrets.set("NEKO_PROVIDER_KEY", "sk-rahasia-uji-123");
        secrets.save(&paths).unwrap();
        let db = crate::store::open(&paths.db()).unwrap();
        // approval pending lama: tidak boleh hidup lagi setelah restore
        {
            let conn = db.lock().unwrap();
            conn.execute("INSERT INTO approvals(nonce,task_id,action_hash,tool,summary,status,created_ms,expires_ms) \
                          VALUES('n1','t1','h','shell','uji','pending',0,9999999999999)", []).unwrap();
            conn.execute("INSERT INTO cron_jobs(id,name,schedule,kind,payload,enabled,missed_policy,next_run_ms,status) \
                          VALUES('c1','uji','@every 1m','task','{}',1,'coalesce',0,'scheduled')", []).unwrap();
        }
        let archive = paths.home.join("arsip.tar.gz.enc");
        let made = backup(
            &cfg,
            &secrets,
            &db,
            &paths,
            Some(&archive),
            true,
            Some("pass-uji"),
        )
        .unwrap();
        assert_eq!(made["manifest"]["include_secrets"], true);
        assert_eq!(made["manifest"]["browser_profile_included"], false);

        // ubah keadaan, lalu restore
        cfg.agent.display_name = "Berubah".into();
        save_config(&paths, &cfg).unwrap();
        let dry = restore(
            &cfg,
            &secrets,
            &db,
            &paths,
            &archive,
            true,
            Some("pass-uji"),
        )
        .unwrap();
        assert_eq!(dry["dry_run"], true);
        assert!(restore(&cfg, &secrets, &db, &paths, &archive, true, Some("salah")).is_err());

        let done = restore(
            &cfg,
            &secrets,
            &db,
            &paths,
            &archive,
            false,
            Some("pass-uji"),
        )
        .unwrap();
        assert_eq!(done["restart_required"], true);
        assert_eq!(
            crate::config::load_config(&paths).agent.display_name,
            "NekoUji"
        );
        // secrets tidak menimpa diam-diam
        assert!(paths.home.join("secrets.restored.toml").exists());
        // approval lama kedaluwarsa di DB hasil restore
        let conn = rusqlite::Connection::open(paths.db()).unwrap();
        let status: String = conn
            .query_row("SELECT status FROM approvals WHERE nonce='n1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "expired");
        // cron dari arsip dipause, tidak langsung jalan setelah restore
        let (enabled, cron_status): (i64, String) = conn
            .query_row(
                "SELECT enabled,status FROM cron_jobs WHERE id='c1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(enabled, 0);
        assert_eq!(cron_status, "paused_restore");
        assert!(done["neutralized"]["cron_paused"].as_i64().unwrap_or(0) >= 1);
        let _ = std::fs::remove_dir_all(&paths.home);
    }

    fn craft_archive(
        dir: &Path,
        name: &str,
        manifest_files: &[(&str, &[u8])],
        tar_files: &[(&str, &[u8])],
    ) -> PathBuf {
        let manifest = json!({
            "format": "neko-backup-1",
            "app_version": "1.0.0",
            "schema_version": 1,
            "created_ms": 0,
            "include_secrets": manifest_files.iter().any(|(n, _)| *n == "secrets.toml"),
            "browser_profile_included": false,
            "encrypted": false,
            "files": manifest_files.iter().map(|(n, d)| json!({
                "path": n, "size": d.len(), "sha256": util::sha256_hex(d),
            })).collect::<Vec<_>>(),
        });
        let mut tar = Vec::new();
        tar_write(
            &mut tar,
            "manifest.json",
            &serde_json::to_vec_pretty(&manifest).unwrap(),
        );
        for (n, d) in tar_files {
            tar_write(&mut tar, n, d);
        }
        tar.extend(std::iter::repeat_n(0u8, 1024));
        let mut gz = Vec::new();
        {
            let mut enc = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
            enc.write_all(&tar).unwrap();
            enc.finish().unwrap();
        }
        let out = dir.join(name);
        std::fs::write(&out, gz).unwrap();
        out
    }

    #[test]
    fn restore_rejects_files_outside_manifest() {
        let paths = temp_paths("outside-manifest");
        let cfg = Config::default();
        let secrets = Secrets::default();
        paths.ensure_all(&cfg);
        save_config(&paths, &cfg).unwrap();
        let db = crate::store::open(&paths.db()).unwrap();
        let db_bytes: &[u8] = b"sqlite-palsu";

        // file ekstra di tar yang tidak ada di manifest: tolak, jangan tulis
        let archive = craft_archive(
            &paths.home,
            "extra.tar.gz",
            &[("state.sqlite", db_bytes)],
            &[("state.sqlite", db_bytes), ("memory/evil.txt", b"jahat")],
        );
        let e = restore(&cfg, &secrets, &db, &paths, &archive, true, None).unwrap_err();
        assert!(e.contains("arsip mungkin diubah"), "{}", e);
        assert!(restore(&cfg, &secrets, &db, &paths, &archive, false, None).is_err());
        assert!(!paths.home.join("memory/evil.txt").exists());

        // tujuan di luar allowlist walau manifest menyebutnya: tolak
        for dest in [
            "logs/evil.txt",
            "browser-profiles/p/Default/Cookies",
            "updates/neko",
            "evil.sh",
        ] {
            let archive = craft_archive(
                &paths.home,
                "dest.tar.gz",
                &[("state.sqlite", db_bytes), (dest, b"x")],
                &[("state.sqlite", db_bytes), (dest, b"x")],
            );
            let e = restore(&cfg, &secrets, &db, &paths, &archive, true, None).unwrap_err();
            assert!(
                e.contains("hanya config.toml") || e.contains("path di luar home"),
                "{} -> {}",
                dest,
                e
            );
        }

        // duplikat di tar: tolak
        let archive = craft_archive(
            &paths.home,
            "dup.tar.gz",
            &[("state.sqlite", db_bytes)],
            &[("state.sqlite", db_bytes), ("state.sqlite", db_bytes)],
        );
        assert!(restore(&cfg, &secrets, &db, &paths, &archive, true, None).is_err());

        // hash tidak cocok: tolak
        let archive = craft_archive(
            &paths.home,
            "hash.tar.gz",
            &[("state.sqlite", db_bytes)],
            &[("state.sqlite", b"berbeda!")],
        );
        assert!(restore(&cfg, &secrets, &db, &paths, &archive, true, None).is_err());
        let _ = std::fs::remove_dir_all(&paths.home);
    }

    #[test]
    fn update_anti_downgrade_dan_channel_kosong() {
        assert!(is_downgrade("1.0.0", "0.9.9"));
        assert!(!is_downgrade("1.0.0", "1.0.0"));
        assert!(!is_downgrade("1.0.0", "1.2.0"));
        assert_eq!(compare_version("v2.0", "2.0.0"), std::cmp::Ordering::Equal);
        let paths = temp_paths("update");
        let cfg = Config::default();
        let secrets = Secrets::default();
        paths.ensure_all(&cfg);
        let db = crate::store::open(&paths.db()).unwrap();
        let e = update(&cfg, &secrets, &db, &paths, &[]).unwrap_err();
        assert!(e.contains("channel_url"), "hint harus jelas: {}", e);
        let _ = std::fs::remove_dir_all(&paths.home);
    }
}
