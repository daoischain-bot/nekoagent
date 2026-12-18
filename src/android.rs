//! Deteksi Android/Termux dan jembatan Termux:API.
//! Semua fungsi aman dipanggil di non-Android (mengembalikan nilai kosong/false)
//! dan setiap kegagalan dicatat terstruktur komponen "android".
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Command;

use crate::log::LogRecord;

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    match Command::new(cmd).args(args).output() {
        Ok(o) if o.status.success() => {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        }
        Ok(o) => {
            LogRecord::new(
                "debug",
                "android",
                "ANDROID_CMD_FAILED",
                format!(
                    "perintah {} keluar dengan status {:?}",
                    cmd,
                    o.status.code()
                ),
            )
            .cause(String::from_utf8_lossy(&o.stderr).trim().to_string())
            .emit();
            None
        }
        Err(e) => {
            LogRecord::new(
                "debug",
                "android",
                "ANDROID_CMD_MISSING",
                format!("perintah {} tidak dapat dijalankan", cmd),
            )
            .cause(e.to_string())
            .emit();
            None
        }
    }
}

pub fn which(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        let p = PathBuf::from(name);
        return if p.exists() { Some(p) } else { None };
    }
    let path = std::env::var("PATH").unwrap_or_default();
    for dir in path.split(':') {
        if dir.is_empty() {
            continue;
        }
        let p = PathBuf::from(dir).join(name);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

pub fn is_termux() -> bool {
    std::env::var("TERMUX_VERSION").is_ok()
        || std::env::var("PREFIX")
            .map(|p| p.contains("com.termux"))
            .unwrap_or(false)
        || PathBuf::from("/data/data/com.termux/files/usr").exists()
}

fn getprop(key: &str) -> Option<String> {
    run("getprop", &[key])
}

fn battery_json() -> Option<Value> {
    let out = run("termux-battery-status", &[])?;
    match serde_json::from_str::<Value>(&out) {
        Ok(v) => Some(v),
        Err(e) => {
            LogRecord::new(
                "warn",
                "android",
                "ANDROID_BATTERY_PARSE_FAILED",
                "keluaran termux-battery-status tidak valid",
            )
            .cause(e.to_string())
            .hint("perbarui paket termux-api dan aplikasi Termux:API")
            .emit();
            None
        }
    }
}

fn battery_sysfs() -> (Option<u32>, Option<bool>) {
    for base in [
        "/sys/class/power_supply/battery",
        "/sys/class/power_supply/Battery",
    ] {
        let cap = std::fs::read_to_string(format!("{}/capacity", base))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok());
        let status = std::fs::read_to_string(format!("{}/status", base))
            .ok()
            .map(|s| s.trim().to_lowercase());
        if cap.is_some() || status.is_some() {
            let charging = status.map(|s| s.contains("charging") && !s.contains("discharging"));
            return (cap, charging);
        }
    }
    (None, None)
}

pub fn battery_percent() -> Option<u32> {
    if let Some(v) = battery_json() {
        if let Some(p) = v.get("percentage").and_then(|x| x.as_u64()) {
            return Some(p.min(100) as u32);
        }
    }
    battery_sysfs().0
}

pub fn is_charging() -> Option<bool> {
    if let Some(v) = battery_json() {
        if let Some(s) = v.get("status").and_then(|x| x.as_str()) {
            let s = s.to_uppercase();
            return Some(s == "CHARGING" || s == "FULL");
        }
        if let Some(p) = v.get("plugged").and_then(|x| x.as_str()) {
            return Some(!p.eq_ignore_ascii_case("UNPLUGGED"));
        }
    }
    battery_sysfs().1
}

fn storage_info() -> Value {
    let home = crate::util::home_dir();
    // df -k <path>: baris kedua, kolom 4 = tersedia (KB), kolom 2 = total (KB)
    if let Some(out) = run("df", &["-k", &home.to_string_lossy()]) {
        if let Some(line) = out.lines().nth(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() >= 4 {
                let total_kb: u64 = cols[1].parse().unwrap_or(0);
                let avail_kb: u64 = cols[3].parse().unwrap_or(0);
                return json!({
                    "path": home.to_string_lossy(),
                    "total_bytes": total_kb * 1024,
                    "available_bytes": avail_kb * 1024,
                });
            }
        }
    }
    json!({ "path": home.to_string_lossy(), "total_bytes": Value::Null, "available_bytes": Value::Null })
}

/// Petunjuk phantom-process killer Android 12+: proses anak Termux dapat
/// dibunuh bila melebihi batas (default 32). NekoAgent menjaga process budget,
/// tetapi pengguna mungkin perlu menonaktifkan monitor lewat ADB.
fn phantom_hint() -> Value {
    let sdk: u32 = getprop("ro.build.version.sdk")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    json!({
        "android_sdk": if sdk == 0 { Value::Null } else { json!(sdk) },
        "berisiko": sdk >= 31,
        "petunjuk": if sdk >= 31 {
            "Android 12+ membatasi phantom process. Bila gateway sering mati, jalankan dari komputer: \
             adb shell settings put global settings_enable_monitor_phantom_procs false \
             lalu adb shell device_config put activity_manager max_phantom_processes 2147483647. \
             Alternatif tanpa ADB: aktifkan Developer options > Disable child process restrictions (Android 14+)."
        } else { "tidak terdeteksi risiko phantom process" },
    })
}

pub fn detect() -> Value {
    let battery = battery_json();
    let (sys_pct, sys_charging) = battery_sysfs();
    let pct = battery
        .as_ref()
        .and_then(|v| v.get("percentage"))
        .and_then(|x| x.as_u64())
        .map(|p| p.min(100) as u32)
        .or(sys_pct);
    let charging = battery
        .as_ref()
        .and_then(|v| v.get("status"))
        .and_then(|x| x.as_str())
        .map(|s| {
            let s = s.to_uppercase();
            s == "CHARGING" || s == "FULL"
        })
        .or(sys_charging);
    json!({
        "termux": is_termux(),
        "termux_version": std::env::var("TERMUX_VERSION").ok(),
        "prefix": std::env::var("PREFIX").ok(),
        "android_version": getprop("ro.build.version.release"),
        "android_sdk": getprop("ro.build.version.sdk").and_then(|s| s.parse::<u32>().ok()),
        "manufacturer": getprop("ro.product.manufacturer"),
        "model": getprop("ro.product.model"),
        "arch": std::env::consts::ARCH,
        "os": std::env::consts::OS,
        "battery_percent": pct,
        "charging": charging,
        "battery_detail": battery,
        "termux_api": which("termux-battery-status").is_some(),
        "wake_lock_tersedia": which("termux-wake-lock").is_some(),
        "notification_tersedia": which("termux-notification").is_some(),
        "open_url_tersedia": which("termux-open-url").is_some()
            || which("xdg-open").is_some()
            || which("am").is_some(),
        "phantom": phantom_hint(),
        "storage": storage_info(),
    })
}

/// Notifikasi lewat Termux:API. Mengembalikan true bila terkirim.
pub fn notify(title: &str, body: &str) -> bool {
    if which("termux-notification").is_some() {
        match Command::new("termux-notification")
            .args(["--title", title, "--content", body, "--id", "nekoagent"])
            .output()
        {
            Ok(o) if o.status.success() => return true,
            Ok(o) => LogRecord::new(
                "warn",
                "android",
                "ANDROID_NOTIFY_FAILED",
                "termux-notification gagal",
            )
            .cause(String::from_utf8_lossy(&o.stderr).trim().to_string())
            .hint("pasang aplikasi Termux:API dan paket termux-api")
            .emit(),
            Err(e) => LogRecord::new(
                "warn",
                "android",
                "ANDROID_NOTIFY_FAILED",
                "termux-notification tidak dapat dijalankan",
            )
            .cause(e.to_string())
            .emit(),
        }
    }
    // Cadangan: catat saja, jangan pura-pura terkirim.
    LogRecord::new(
        "info",
        "android",
        "ANDROID_NOTIFY_FALLBACK",
        format!("notifikasi (tanpa Termux:API): {} — {}", title, body),
    )
    .emit();
    false
}

/// Buka URL http/https di browser bawaan. Mengembalikan true bila perintah jalan.
pub fn open_url(url: &str) -> bool {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        LogRecord::new(
            "error",
            "android",
            "ANDROID_OPEN_URL_REJECTED",
            "URL ditolak: hanya http/https yang boleh dibuka",
        )
        .field("url", crate::util::truncate(url, 200))
        .emit();
        return false;
    }
    let candidates: Vec<(&str, Vec<&str>)> = vec![
        ("termux-open-url", vec![url]),
        ("xdg-open", vec![url]),
        (
            "am",
            vec!["start", "-a", "android.intent.action.VIEW", "-d", url],
        ),
    ];
    for (cmd, args) in candidates {
        if which(cmd).is_none() {
            continue;
        }
        match Command::new(cmd).args(&args).output() {
            Ok(o) if o.status.success() => return true,
            Ok(o) => LogRecord::new(
                "warn",
                "android",
                "ANDROID_OPEN_URL_FAILED",
                format!("{} gagal membuka URL", cmd),
            )
            .cause(String::from_utf8_lossy(&o.stderr).trim().to_string())
            .emit(),
            Err(e) => LogRecord::new(
                "warn",
                "android",
                "ANDROID_OPEN_URL_FAILED",
                format!("{} tidak dapat dijalankan", cmd),
            )
            .cause(e.to_string())
            .emit(),
        }
    }
    LogRecord::new(
        "error",
        "android",
        "ANDROID_OPEN_URL_UNAVAILABLE",
        "tidak ada pembuka URL (termux-open-url/xdg-open/am)",
    )
    .hint("pkg install termux-api, lalu pasang aplikasi Termux:API")
    .emit();
    false
}

/// Ambil wake-lock Termux (best-effort). true bila perintah berhasil.
pub fn wake_lock(acquire: bool) -> bool {
    let cmd = if acquire {
        "termux-wake-lock"
    } else {
        "termux-wake-unlock"
    };
    if which(cmd).is_none() {
        LogRecord::new(
            "warn",
            "android",
            "ANDROID_WAKELOCK_UNAVAILABLE",
            format!("{} tidak tersedia; gateway dapat ditidurkan Android", cmd),
        )
        .hint("pkg install termux-api")
        .emit();
        return false;
    }
    match Command::new(cmd).output() {
        Ok(o) if o.status.success() => true,
        Ok(o) => {
            LogRecord::new(
                "warn",
                "android",
                "ANDROID_WAKELOCK_FAILED",
                format!("{} gagal", cmd),
            )
            .cause(String::from_utf8_lossy(&o.stderr).trim().to_string())
            .emit();
            false
        }
        Err(e) => {
            LogRecord::new(
                "warn",
                "android",
                "ANDROID_WAKELOCK_FAILED",
                format!("{} tidak dapat dijalankan", cmd),
            )
            .cause(e.to_string())
            .emit();
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detect_mengembalikan_objek() {
        let v = detect();
        assert!(v.is_object());
        assert!(v.get("termux").is_some());
        assert!(v.get("phantom").is_some());
    }
    #[test]
    fn open_url_menolak_skema_asing() {
        assert!(!open_url("file:///etc/passwd"));
        assert!(!open_url("javascript:alert(1)"));
    }
}
