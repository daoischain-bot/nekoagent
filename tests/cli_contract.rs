// CLI contract integration tests: headless JSON/exit codes, logs filter,
// setup skip-all, gateway socket. No network, isolated NEKO_HOME per test.
use std::io::{Read, Write};
use std::process::{Command, Stdio};

fn home() -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "neko-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn neko(home: &std::path::Path, args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_neko"))
        .args(args)
        .env("NEKO_HOME", home)
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

#[test]
fn skip_all_then_run_without_provider_exit2_json() {
    let h = home();
    let (code, out) = neko(&h, &["setup", "--skip-all"]);
    assert_eq!(code, 0, "{}", out);
    let (code, out) = neko(&h, &["run", "halo", "--json"]);
    assert_eq!(code, 2, "{}", out);
    assert!(out.contains("PROVIDER_NOT_CONFIGURED"), "{}", out);
    assert!(out.contains("trace_id"), "{}", out);
    // error must be in structured log, filterable
    let (code, out) = neko(&h, &["logs", "--errors", "--component", "agent"]);
    assert_eq!(code, 0);
    assert!(out.contains("PROVIDER_NOT_CONFIGURED"), "{}", out);
    assert!(!out.contains("\x1b["), "NO_COLOR dilanggar: {}", out);
}

#[test]
fn stdin_pipe_and_version() {
    let h = home();
    let (code, out) = neko(&h, &["version"]);
    assert_eq!(code, 0);
    assert!(
        out.contains(&format!("neko {}", env!("CARGO_PKG_VERSION"))),
        "{}",
        out
    );
    neko(&h, &["setup", "--skip-all"]);
    let mut child = Command::new(env!("CARGO_BIN_EXE_neko"))
        .args(["run", "--json"])
        .env("NEKO_HOME", &h)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"tugas dari stdin")
        .unwrap();
    let mut s = String::new();
    child.stdout.take().unwrap().read_to_string(&mut s).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(2));
    assert!(s.contains("PROVIDER_NOT_CONFIGURED"), "{}", s);
}

#[test]
fn gateway_socket_status() {
    let h = home();
    neko(&h, &["setup", "--skip-all"]);
    let (code, out) = neko(&h, &["gateway", "start"]);
    assert_eq!(code, 0, "{}", out);
    std::thread::sleep(std::time::Duration::from_millis(800));
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let mut s = UnixStream::connect(h.join("gateway.sock")).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        s.write_all(b"{\"op\":\"status\"}\n").unwrap();
        let mut buf = String::new();
        std::io::BufReader::new(s).read_line(&mut buf).unwrap();
        assert!(buf.contains("\"ok\":true"), "{}", buf);
    }
    let (code, _) = neko(&h, &["gateway", "stop"]);
    assert_eq!(code, 0);
}
use std::io::BufRead;
