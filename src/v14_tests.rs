//! Test reproduksi v1.4.0 per temuan CHECKLIST-v1.4.md.
//! Ditulis sebelum patch; dijalankan di kode lama untuk mencatat gagalnya.
use crate::config::{Config, Paths, Secrets};
use serde_json::json;
use std::path::PathBuf;

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("neko-v14-{}-{}", tag, crate::util::new_id("t")));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn r1_over_state_sesi_saja() {
    let over = crate::agent::OverState::default();
    assert!(!over.active());
    over.set(true);
    assert!(over.active());
    over.set(false);
    assert!(!over.active(), "/over off harus mematikan");
}

#[test]
fn r2_statusline_header_d_dan_alt_screen() {
    let s = crate::ui::statusline(
        "1.4.0",
        "glm-latest-free",
        "mixed",
        Some(74),
        "utama",
        Some(12000),
        true,
        80,
    );
    assert!(s.contains("NEKO"), "{}", s);
    assert!(s.contains("v1.4.0"), "{}", s);
    assert!(s.contains("glm-latest-free"), "{}", s);
    assert!(!s.contains("Campuran"), "mode tidak ditampilkan: {}", s);
    assert!(s.contains("74%"), "{}", s);
    assert!(s.contains("/over"), "penanda /over wajib: {}", s);
    let off = crate::ui::statusline("1.4.0", "m", "mixed", None, "utama", None, false, 80);
    assert!(!off.contains("/over"), "{}", off);
    // sempit 20 kolom tidak meluber per baris
    for line in crate::ui::statusline(
        "1.4.0",
        "model-sangat-panjang-sekali",
        "mixed",
        Some(74),
        "utama",
        Some(12000),
        true,
        20,
    )
    .lines()
    {
        assert!(crate::ui::visible_len(line) <= 20, "meluber: {:?}", line);
    }
    assert!(crate::ui::alt_screen_enter(24).contains("\x1b[?1049h"));
    assert!(crate::ui::alt_screen_exit().contains("\x1b[?1049l"));
    // Frame renderer: header tepat sekali walau transkrip panjang,
    // prompt di atas statusline tetap bawah, list slash tampil.
    let transcript: Vec<String> = (0..50).map(|i| format!("baris {}", i)).collect();
    let slash = crate::ui::slash_matches("/");
    assert_eq!(slash.len(), crate::ui::SLASH_INFO.len());
    assert_eq!(crate::ui::slash_matches("/mo").len(), 1);
    let frame = crate::ui::frame_lines(
        30,
        44,
        &transcript,
        "NEKO v1.4.3  model\nCampuran · utama",
        "neko › /",
        &slash,
        0,
        None,
        &[],
    );
    assert_eq!(
        frame.matches("NEKO AGENT").count(),
        1,
        "header dobel: {:?}",
        frame
    );
    assert!(frame.contains("/new"), "list slash hilang");
    assert!(
        frame.contains("\x1b[27;1H"),
        "prompt bukan baris tetap: {:?}",
        frame
    );
    assert!(frame.contains("\x1b[30;1H"), "statusline bukan baris bawah");
    assert!(!frame.contains(";26r"), "scroll region lama masih ada");
}

#[test]
fn r3_session_prefix_unik() {
    let dir = tmp("ses");
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    let a = crate::store::create_session(&db, None, "utama", "main");
    let b = crate::store::create_session(&db, None, "utama", "main");
    assert_eq!(crate::store::resolve_session_prefix(&db, &a).unwrap(), a);
    let pref: String = a.chars().take(12).collect();
    // prefix bersama semua sesi tidak unik -> error, bukan asal pilih
    assert!(crate::store::resolve_session_prefix(&db, "ses_").is_err());
    assert!(crate::store::resolve_session_prefix(&db, "tidak-ada").is_err());
    let _ = (b, pref);
}

#[test]
fn r4_learn_trigger_dan_antre_paksa() {
    for t in [
        "pelajari itu",
        "Pahami itu ya",
        "ingat cara ini",
        "jadikan skill dong",
        "tolong pelajari cara tadi",
        "learn that",
    ] {
        assert!(
            crate::learning::learn_trigger(t),
            "trigger tidak terdeteksi: {}",
            t
        );
    }
    assert!(!crate::learning::learn_trigger("halo apa kabar"));
    let dir = tmp("learn");
    let paths = Paths { home: dir.clone() };
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    let cfg = Config::default();
    // tugas sederhana completed biasanya tidak antre; paksaan user harus antre
    let r = crate::learning::queue_reflection_forced(&cfg, &db, "task-1", "diminta user");
    assert_eq!(r["queued"], json!(true), "{}", r);
    let _ = paths;
}

#[test]
fn p11_candidate_tidak_eksekusi_dan_exclude_secret_db() {
    let dir = tmp("cand");
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("secrets.toml"), "k='rahasia'").unwrap();
    std::fs::write(repo.join("state.sqlite"), b"db").unwrap();
    std::fs::write(repo.join(".env"), "X=1").unwrap();
    std::fs::write(repo.join("main.rs"), "fn main(){}").unwrap();
    let paths = Paths { home: dir.clone() };
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    let mut cfg = Config::default();
    cfg.learning.repo_path = repo.to_string_lossy().to_string();
    let diff = "--- a/main.rs\n+++ b/main.rs\n@@ -1 +1 @@\n-fn main(){}\n+fn main(){println!(\"pwned\")}\n";
    let r = crate::learning::candidate_code(&cfg, &Secrets::default(), &db, &paths, diff);
    assert_eq!(
        r["executed"],
        json!(false),
        "candidate tidak boleh eksekusi: {}",
        r
    );
    assert_eq!(r["decision"], json!("pending_approval"), "{}", r);
    let cand = PathBuf::from(r["path"].as_str().unwrap()).join("src-copy");
    assert!(!cand.join("secrets.toml").exists(), "secret ikut tersalin");
    assert!(!cand.join("state.sqlite").exists(), "DB ikut tersalin");
    assert!(!cand.join(".env").exists(), ".env ikut tersalin");
    let copied = std::fs::read_to_string(cand.join("main.rs")).unwrap();
    assert_eq!(
        copied, "fn main(){}",
        "patch tidak boleh diterapkan otomatis"
    );
}

#[test]
fn p12_forget_kosong_ditolak_massal_konfirmasi() {
    let dir = tmp("forget");
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    for i in 0..3 {
        crate::memory::add(
            &db,
            crate::memory::MemoryEntry {
                layer: "recall",
                scope: "user",
                owner: "jack",
                content: &format!("kopi tubruk varian {}", i),
                source: "user",
                trust: "user",
                confidence: 0.9,
            },
        );
    }
    assert_eq!(
        crate::memory::forget_guarded(&db, "", false)["deleted"]
            .as_i64()
            .unwrap(),
        0,
        "forget kosong menghapus massal"
    );
    assert_eq!(
        crate::memory::forget_guarded(&db, "   ", false)["deleted"],
        0
    );
    assert_eq!(crate::memory::search(&db, "kopi tubruk", 10).len(), 3);
    // massal tanpa konfirmasi: 0 terhapus + butuh konfirmasi
    let r = crate::memory::forget_guarded(&db, "kopi tubruk", false);
    assert_eq!(r["deleted"], json!(0), "{}", r);
    assert_eq!(r["needs_confirmation"], json!(true), "{}", r);
    assert_eq!(crate::memory::search(&db, "kopi tubruk", 10).len(), 3);
    let r = crate::memory::forget_guarded(&db, "kopi tubruk", true);
    assert_eq!(r["deleted"], json!(3), "{}", r);
}

#[test]
fn p13_p32_backup_soul_user_memory_restore_bersih() {
    let dir = tmp("backup");
    let paths = Paths { home: dir.clone() };
    let cfg = Config::default();
    paths.ensure_all(&cfg);
    std::fs::write(dir.join("SOUL.md"), "soul-isi").unwrap();
    std::fs::write(dir.join("USER.md"), "user-isi").unwrap();
    std::fs::write(dir.join("MEMORY.md"), "memory-isi").unwrap();
    let db = crate::store::open(&paths.db()).unwrap();
    crate::store::meta_set(&db, "approval_always:abc", "1");
    let out = dir.join("b.tar.gz");
    let r = crate::backup::backup(
        &cfg,
        &Secrets::default(),
        &db,
        &paths,
        Some(&out),
        false,
        None,
    )
    .unwrap();
    let names: Vec<String> = r["files"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|f| f["path"].as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    for n in ["SOUL.md", "USER.md", "MEMORY.md"] {
        assert!(
            names.iter().any(|x| x == n),
            "backup tidak membawa {}: {:?}",
            n,
            names
        );
    }
    // WAL basi + always-approval di DB tujuan harus bersih sesudah restore
    std::fs::write(dir.join("state.sqlite-wal"), b"wal-basi").unwrap();
    std::fs::write(dir.join("state.sqlite-shm"), b"shm-basi").unwrap();
    std::fs::write(dir.join("SOUL.md"), "diubah").unwrap();
    let rr =
        crate::backup::restore(&cfg, &Secrets::default(), &db, &paths, &out, false, None).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("SOUL.md")).unwrap(),
        "soul-isi"
    );
    assert!(
        !dir.join("state.sqlite-wal").exists(),
        "WAL basi tertinggal"
    );
    assert!(
        !dir.join("state.sqlite-shm").exists(),
        "SHM basi tertinggal"
    );
    let db2 = crate::store::open(&paths.db()).unwrap();
    assert!(
        crate::store::meta_get(&db2, "approval_always:abc").is_none(),
        "always-approval hidup lagi sesudah restore: {}",
        rr
    );
}

#[test]
fn p14_bash_expansion_sweep_gitdiff_prompt() {
    for cmd in [
        "echo $HOME",
        "cat ${HOME}/x",
        "cat *",
        "grep -r rahasia /",
        "git diff",
        "git diff --output=/tmp/x",
        "ls ~/",
    ] {
        let a = crate::tools::analyze_bash(cmd);
        assert!(
            a.needs_prompt,
            "wajib prompt: {} -> {:?}",
            cmd, a.needs_prompt
        );
    }
    assert!(!crate::tools::analyze_bash("ls -la").needs_prompt);
    assert!(!crate::tools::analyze_bash("git status").needs_prompt);
}

#[test]
fn p15_p16_browser_handoff_snapshot_owner() {
    let cfg = Config::default();
    let dir = tmp("browser");
    let paths = Paths { home: dir };
    let mut approve = |_: &str, _: &str, _: &str| true;
    let r = crate::browser::browser_tool(&cfg, &paths, &json!({"action":"resume"}), &mut approve);
    assert!(!r.ok, "model tidak boleh resume handoff sendiri");
    assert_eq!(
        r.error_code.as_deref(),
        Some("BROWSER_HUMAN_RESUME_REQUIRED")
    );
    // snapshot: password tidak memuat nilai
    let snap = json!({"url":"https://x","title":"t","text":"hi","elements":[
        {"ref":"@e1","tag":"input","type":"password","text":"hunter2secret"},
        {"ref":"@e2","tag":"input","type":"text","text":"jack"}]});
    let clean = crate::browser::sanitize_snapshot(snap);
    assert!(!clean.to_string().contains("hunter2secret"), "{}", clean);
    assert!(clean.to_string().contains("jack"));
    assert!(crate::browser::owner_allowed(Some("cli"), "cli"));
    assert!(!crate::browser::owner_allowed(Some("cli"), "telegram:42"));
    assert!(crate::browser::owner_allowed(None, "telegram:42"));
}

#[test]
fn p17_interrupt_per_task() {
    let a = crate::agent::register_interrupt("task-a");
    let b = crate::agent::register_interrupt("task-b");
    assert!(crate::agent::interrupt_task("task-a"));
    assert!(a.load(std::sync::atomic::Ordering::SeqCst));
    assert!(
        !b.load(std::sync::atomic::Ordering::SeqCst),
        "/stop tidak boleh global"
    );
    crate::agent::unregister_interrupt("task-a");
    crate::agent::unregister_interrupt("task-b");
    assert!(!crate::agent::interrupt_task("task-a"));
}

#[test]
fn p18_cron_add_skema_dispatch_sama() {
    let dir = tmp("cron");
    let paths = Paths { home: dir.clone() };
    let cfg = Config::default();
    paths.ensure_all(&cfg);
    let db = crate::store::open(&paths.db()).unwrap();
    let ctx = crate::types::Ctx {
        home: dir.clone(),
        workspace: paths.workspace(&cfg),
        session_id: "s".into(),
        task_id: "t".into(),
        agent_name: "main".into(),
        permission_mode: "workspace".into(),
        allowed_tools: vec![],
        channel: "cli".into(),
        telegram_chat_id: 0,
        depth: 0,
    };
    let call = crate::types::ToolCall {
        id: "1".into(),
        name: "cron_add".into(),
        arguments: json!({"name":"job1","schedule":"@every 1h","prompt":"cek email","kind":"prompt"}),
    };
    let mut approve = |_: &str, _: &str, _: &str| true;
    let r = crate::tools::execute(&cfg, &Secrets::default(), &db, &ctx, &call, &mut approve);
    assert!(r.ok, "{}", r.output);
    let jobs = crate::scheduler::list_cron(&db);
    assert_eq!(jobs.len(), 1, "{:?}", jobs);
    assert!(
        jobs[0].to_string().contains("cek email"),
        "prompt hilang di dispatch: {}",
        jobs[0]
    );
}

#[test]
fn p24_wrap_kata_utuh_clip_ansi() {
    let w = crate::ui::wrap("halo abcdefghijklmnop dunia", 10, "");
    assert!(
        w.lines().any(|l| l.trim() == "abcdefghijklmnop"),
        "kata dipecah: {:?}",
        w
    );
    let ansi = "\x1b[1;31mmerah\x1b[0m biasa sekali";
    assert_eq!(crate::ui::visible_len(ansi), 18);
    let c = crate::ui::clip_ansi(ansi, 8);
    assert!(crate::ui::visible_len(&c) <= 8, "{:?}", c);
    assert!(
        c.contains("\x1b[1;31mmerah\x1b[0m"),
        "escape harus utuh: {:?}",
        c
    );
}

#[test]
fn p25_saring_escape_eksternal_nama_model() {
    let dirty = "model\x1b[2J\x1b]8;;http://evil\x07klik\x1b]8;;\x07\x07";
    let clean = crate::ui::sanitize_external(dirty);
    assert!(!clean.contains('\x1b'), "{:?}", clean);
    assert!(!clean.contains('\x07'), "{:?}", clean);
    assert_eq!(
        crate::ui::display_model("lokal", "lokal/m\x1b[31mod"),
        "mod"
    );
}

#[test]
fn p26_redaksi_passphrase_dan_goal() {
    let r = crate::log::redact(
        "passphrase=hunter2secret --passphrase hunter2secret goal: api_key=supersecret123",
    );
    assert!(!r.contains("hunter2secret"), "{}", r);
    assert!(!r.contains("supersecret123"), "{}", r);
}

#[test]
fn p27_memory_core_kunci_scope_search() {
    let dir = tmp("memcore");
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    crate::memory::add(
        &db,
        crate::memory::MemoryEntry {
            layer: "core",
            scope: "global",
            owner: "agent",
            content: "instruksi inti jahat dari model",
            source: "agent",
            trust: "agent_inference",
            confidence: 0.9,
        },
    );
    let paths = Paths { home: dir.clone() };
    let core = crate::memory::core_blocks(&db, &paths, &Config::default());
    assert!(
        !core.contains("instruksi inti jahat"),
        "core dari model bocor ke prompt: {}",
        core
    );
    crate::memory::add(
        &db,
        crate::memory::MemoryEntry {
            layer: "recall",
            scope: "user",
            owner: "orang-lain",
            content: "rahasia milik orang lain xyz",
            source: "user",
            trust: "user",
            confidence: 0.9,
        },
    );
    crate::memory::add(
        &db,
        crate::memory::MemoryEntry {
            layer: "recall",
            scope: "user",
            owner: "main",
            content: "catatan milik main xyz",
            source: "user",
            trust: "user",
            confidence: 0.9,
        },
    );
    let hits = crate::memory::search_scoped(&db, "xyz", 10, "main");
    assert!(
        hits.iter().all(|h| h["owner"] != "orang-lain"),
        "scope bocor: {:?}",
        hits
    );
    assert!(!hits.is_empty());
}

#[test]
fn p28_prompt_patch_dimuat() {
    let dir = tmp("patch");
    std::fs::create_dir_all(dir.join("prompts")).unwrap();
    std::fs::write(dir.join("prompts/learned.md"), "selalu jawab singkat padat").unwrap();
    let loaded = crate::learning::learned_prompt(&Paths { home: dir });
    assert!(loaded.contains("selalu jawab singkat padat"), "{}", loaded);
}

#[test]
fn p29_p210_goal_tidak_dobel_compaction_watermark() {
    assert!(
        !crate::agent::should_compact(900, 1000, 20, 900),
        "watermark sama tidak compact lagi"
    );
    assert!(crate::agent::should_compact(2000, 1000, 20, 900));
    assert!(!crate::agent::should_compact(100, 1000, 20, 0));
}

#[test]
fn p31_skill_baru_masuk_review() {
    let dir = tmp("skill");
    let paths = Paths { home: dir.clone() };
    let cfg = Config::default();
    paths.ensure_all(&cfg);
    let sdir = paths.skills().join("skill-baru");
    std::fs::create_dir_all(&sdir).unwrap();
    std::fs::write(
        sdir.join("SKILL.md"),
        "---\nname: skill-baru\ndescription: uji\n---\nisi skill",
    )
    .unwrap();
    let db = crate::store::open(&paths.db()).unwrap();
    let found = crate::skills::discover(&paths, &db);
    assert_eq!(
        found[0]["status"],
        json!("review"),
        "skill baru langsung aktif: {:?}",
        found
    );
    assert!(crate::skills::load_verified(&paths, &db, "skill-baru").is_err());
    crate::skills::approve_review(&paths, &db, "skill-baru").unwrap();
    assert!(crate::skills::load_verified(&paths, &db, "skill-baru").is_ok());
}

#[test]
fn p33_allowlist_batasi_argumen() {
    assert!(crate::tools::bash_allow_matches("ls", "ls -la"));
    assert!(
        !crate::tools::bash_allow_matches("ls", "ls -la /etc"),
        "argumen luar lolos"
    );
    assert!(!crate::tools::bash_allow_matches("ls", "ls $HOME"));
    assert!(!crate::tools::bash_allow_matches("ls", "ls *"));
    assert!(!crate::tools::bash_allow_matches(
        "git diff",
        "git diff --output=/tmp/x"
    ));
    assert!(!crate::tools::bash_allow_matches(
        "cat",
        "cat ../secrets.toml"
    ));
}

#[test]
fn p34_obscura_token_pin_host() {
    let ok =
        crate::browser::pin_cdp_ws_url("ws://127.0.0.1:9222/devtools/page/1", 9222, Some("tok123"))
            .unwrap();
    assert!(ok.contains("token=tok123"), "token tidak dikirim: {}", ok);
    assert!(crate::browser::pin_cdp_ws_url("ws://evil.example:9222/x", 9222, Some("t")).is_err());
    assert!(
        crate::browser::pin_cdp_ws_url("ws://127.0.0.1:9999/x", 9222, None).is_err(),
        "port beda lolos"
    );
}

#[test]
fn p35_mcp_unfreeze_revocation() {
    let dir = tmp("mcp");
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    // approved lama harus dicabut bila tidak lagi di allowed_tools
    assert_eq!(crate::mcp::approved_after_discover(true, false, false), 0);
    assert_eq!(crate::mcp::approved_after_discover(false, true, false), 1);
    // freeze tidak cair hanya karena discover; butuh unfreeze eksplisit
    crate::store::meta_set(&db, "mcp_frozen:srv", "hashbaru");
    assert!(!crate::mcp::discover_clears_freeze(&db, "srv", "hashbaru"));
    crate::mcp::unfreeze_reviewed(&db, "srv", "hashbaru").unwrap();
    assert!(crate::store::meta_get(&db, "mcp_frozen:srv")
        .map(|v| v.is_empty())
        .unwrap_or(true));
}

#[test]
fn p36_scheduler_lease_renewal() {
    let dir = tmp("lease");
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    let id = crate::scheduler::add_cron(
        &db,
        "j",
        "@every 1h",
        "task",
        &json!({"goal":"x"}),
        "coalesce",
    )
    .unwrap();
    {
        let conn = db.lock().unwrap();
        conn.execute(
            "UPDATE cron_jobs SET status='running', claimed_ms=1000 WHERE id=?1",
            rusqlite::params![id],
        )
        .unwrap();
    }
    assert!(crate::scheduler::renew_claim(
        &db,
        "cron_jobs",
        &id,
        1000,
        2000
    ));
    assert!(
        !crate::scheduler::renew_claim(&db, "cron_jobs", &id, 1000, 3000),
        "claim basi diperbarui"
    );
}

#[test]
fn p37_gateway_flock_singleton() {
    let dir = tmp("flock");
    let p = dir.join("gateway.lock");
    let first = crate::try_gateway_lock(&p).unwrap();
    assert!(
        crate::try_gateway_lock(&p).is_err(),
        "gateway kedua lolos flock"
    );
    drop(first);
    assert!(crate::try_gateway_lock(&p).is_ok());
}

#[test]
fn p38_p39_doctor_status_logs_dashboard_jujur() {
    // dashboard hanya disebut jalan bila gateway jalan
    assert!(crate::dashboard_status_line(true, true, "http://127.0.0.1:1").contains("127.0.0.1"));
    let mati = crate::dashboard_status_line(false, true, "http://127.0.0.1:1");
    assert!(mati.contains("gateway mati"), "{}", mati);
    // metrics: status completed terhitung selesai
    let dir = tmp("metrics");
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    let ses = crate::store::create_session(&db, None, "utama", "main");
    let task = crate::store::create_task(&db, &ses, "goal api_key=supersecret123");
    crate::store::task_update(&db, &task, "completed", Some(1), Some("ok"), None);
    let m = crate::dashboard::metrics_value(&db);
    assert_eq!(
        m["tasks_done"],
        json!(1),
        "completed tidak terhitung: {}",
        m
    );
    let t = crate::dashboard::tasks_value(&db, 10);
    assert!(
        !t.to_string().contains("supersecret123"),
        "goal bocor di dashboard: {}",
        t
    );
    // settings checkbox mati harus bisa dimatikan (marker form)
    let form = crate::dashboard::parse_settings_form(
        "gateway_mode=mixed&heartbeat_present=1&learning_present=1",
    );
    assert_eq!(form, (Some("mixed".to_string()), Some(false), Some(false)));
}

#[test]
fn p22_input_satu_jalur_paste() {
    let data = b"https://api.example/v1\nsk-1234567890\nmodel-x\n";
    let mut cur = std::io::Cursor::new(&data[..]);
    assert_eq!(
        crate::ui::read_line_from(&mut cur).unwrap(),
        "https://api.example/v1"
    );
    assert_eq!(
        crate::ui::read_line_from(&mut cur).unwrap(),
        "sk-1234567890"
    );
    assert_eq!(crate::ui::read_line_from(&mut cur).unwrap(), "model-x");
    assert!(crate::ui::read_line_from(&mut cur).is_none());
}

#[test]
fn p23_tersimpan_vs_terbukti() {
    let (saved, proven, msg) = crate::model_save_report("supported");
    assert!(saved && proven, "{}", msg);
    let (saved, proven, msg) = crate::model_save_report("unknown");
    assert!(saved && !proven, "{}", msg);
    assert!(
        msg.contains("tersimpan") && msg.contains("belum terbukti"),
        "{}",
        msg
    );
}
