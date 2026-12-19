//! Test reproduksi + regresi v1.4.1 per CHECKLIST-v1.4.1.md.
//! Probe perilaku lama dijalankan dulu di v1.4.0: F1/F5/F7/F11/F12/
//! F17/F18 gagal terbukti; sisanya dibaca dari kode lama + API baru
//! yang belum ada (compile gagal di kode lama).
use crate::config::{Config, Paths, Secrets};
use serde_json::json;
use std::path::PathBuf;

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("neko-v141-{}-{}", tag, crate::util::new_id("t")));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn f1_skill_review_tidak_aktif_sendiri() {
    let dir = tmp("skill");
    let paths = Paths { home: dir.clone() };
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    let sd = paths.skills().join("cek-x");
    std::fs::create_dir_all(&sd).unwrap();
    std::fs::write(
        sd.join("SKILL.md"),
        "---\nname: cek-x\ndescription: d\ntrigger: t\npermissions: workspace\n---\nIsi.\n",
    )
    .unwrap();
    assert_eq!(crate::skills::discover(&paths, &db)[0]["status"], "review");
    // Discover kedua (hash sama dengan pin hasil discover pertama)
    // TIDAK boleh mengaktifkan sendiri.
    assert_eq!(
        crate::skills::discover(&paths, &db)[0]["status"],
        "review",
        "discover kedua mengaktifkan sendiri"
    );
    assert_eq!(crate::skills::discover(&paths, &db)[0]["status"], "review");
    assert!(crate::skills::load_verified(&paths, &db, "cek-x").is_err());
    // Hanya approve eksplisit yang mengaktifkan.
    crate::skills::approve_review(&paths, &db, "cek-x").unwrap();
    assert_eq!(crate::skills::discover(&paths, &db)[0]["status"], "active");
    assert!(crate::skills::load_verified(&paths, &db, "cek-x").is_ok());
    // Hash berubah -> review lagi, dan kembali ke isi ter-pin pun tetap
    // review sampai approve eksplisit (tidak aktif sendiri).
    std::fs::write(
        sd.join("SKILL.md"),
        "---\nname: cek-x\ndescription: d\ntrigger: t\npermissions: workspace\n---\nBerubah.\n",
    )
    .unwrap();
    assert_eq!(crate::skills::discover(&paths, &db)[0]["status"], "review");
    std::fs::write(
        sd.join("SKILL.md"),
        "---\nname: cek-x\ndescription: d\ntrigger: t\npermissions: workspace\n---\nIsi.\n",
    )
    .unwrap();
    assert_eq!(
        crate::skills::discover(&paths, &db)[0]["status"],
        "review",
        "kembali ke hash pin mengaktifkan sendiri"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn f2_over_per_user_dan_session_per_chat() {
    // /over milik user, bukan chat: user lain di chat yang sama tidak ikut.
    let over = crate::telegram::UserOver::default();
    over.set(111, true);
    assert!(over.active(111));
    assert!(!over.active(222), "/over bocor ke user lain");
    over.set(111, false);
    assert!(!over.active(111));
    // /session Telegram hanya sesi chat itu.
    let dir = tmp("ses");
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    let mine = crate::store::create_session(&db, None, "telegram 42", "main");
    let other = crate::store::create_session(&db, None, "telegram 99", "main");
    let cli = crate::store::create_session(&db, None, "utama", "main");
    let allowed = vec![mine.clone()];
    assert_eq!(
        crate::store::resolve_session_prefix_among(&db, &mine, &allowed).unwrap(),
        mine
    );
    assert!(
        crate::store::resolve_session_prefix_among(&db, &other, &allowed).is_err(),
        "sesi chat lain bisa dipindah"
    );
    assert!(
        crate::store::resolve_session_prefix_among(&db, &cli, &allowed).is_err(),
        "sesi CLI bisa dipindah dari Telegram"
    );
    let listed = crate::store::list_sessions_among(&db, &allowed);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["id"], mine);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn f3_sigwinch_resize() {
    crate::ui::note_resize();
    assert!(crate::ui::take_resize(), "flag SIGWINCH tidak tercatat");
    assert!(!crate::ui::take_resize(), "flag resize tidak dibersihkan");
    // Frame alt-screen digambar utuh pada geometri baru, tanpa
    // scroll region yang membuat frame lama masuk transkrip.
    let frame = crate::ui::frame_lines(
        30,
        44,
        &["halo".to_string()],
        "NEKO v1.4.1\nCampuran · utama",
        "❯ ",
        &[],
        0,
        None,
        &[],
    );
    assert!(!frame.contains(";26r"), "scroll region lama: {:?}", frame);
    assert!(frame.contains("NEKO AGENT"), "{:?}", frame);
    assert!(frame.contains("Campuran"), "{:?}", frame);
    // read_line_from: EINTR (SIGWINCH) di tengah baris bukan EOF.
    struct Flaky {
        step: usize,
    }
    impl std::io::Read for Flaky {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.step += 1;
            match self.step {
                1 => {
                    buf[0] = b'a';
                    Ok(1)
                }
                2 => Err(std::io::Error::from(std::io::ErrorKind::Interrupted)),
                3 => {
                    buf[0] = b'b';
                    Ok(1)
                }
                _ => {
                    buf[0] = b'\n';
                    Ok(1)
                }
            }
        }
    }
    assert_eq!(
        crate::ui::read_line_from(&mut Flaky { step: 0 }).as_deref(),
        Some("ab"),
        "EINTR memutus baris setup/editor"
    );
}

#[test]
fn f4_learning_hasil_ke_chat() {
    let dir = tmp("learnchat");
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    let result = json!({"ran": true, "processed": 1, "results": [
        {"task_id": "t1", "decision": "promoted", "kind": "skill", "name": "cek-x"}]});
    let notice = crate::learning::chat_notice_for_result(&result)
        .expect("hasil learning harus jadi pesan chat");
    assert!(
        notice.contains("promoted") || notice.contains("dipromosikan"),
        "{}",
        notice
    );
    assert!(notice.contains("cek-x"), "{}", notice);
    // Antrean pemberitahuan chat durable: dicatat, diambil sekali.
    crate::learning::record_chat_notice(&db, &notice);
    let drained = crate::learning::drain_chat_notices(&db);
    assert_eq!(drained, vec![notice]);
    assert!(crate::learning::drain_chat_notices(&db).is_empty());
    // Tidak ada yang diproses = tidak ada pesan chat palsu.
    assert!(
        crate::learning::chat_notice_for_result(&json!({"ran": false, "reason": "baterai"}))
            .is_none()
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn f5_candidate_exclude_dan_repo_kosong() {
    for n in [
        "id_rsa",
        "id_rsa.pub",
        "id_ed25519",
        ".ssh",
        ".aws",
        "token.json",
        "auth.json",
        "artifacts",
        "credentials.json",
    ] {
        assert!(crate::skills::copy_excluded(n), "{} tidak ter-exclude", n);
    }
    // repo_path kosong (= home): salinan tidak boleh rekursi ke
    // artifacts/candidates miliknya sendiri dan tidak membawa secret.
    let dir = tmp("candhome");
    let paths = Paths { home: dir.clone() };
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    std::fs::write(dir.join("main.rs"), "fn main(){}").unwrap();
    std::fs::write(dir.join("id_rsa"), "PRIVATE").unwrap();
    std::fs::create_dir_all(dir.join(".ssh")).unwrap();
    std::fs::write(dir.join(".ssh/id_rsa"), "PRIVATE").unwrap();
    std::fs::write(dir.join("token.json"), "{}").unwrap();
    let cfg = Config::default(); // repo_path kosong
    let r = crate::learning::candidate_code(&cfg, &Secrets::default(), &db, &paths, "usul");
    assert_eq!(r["executed"], json!(false), "{}", r);
    let cand = PathBuf::from(r["path"].as_str().unwrap());
    let copied = cand.join("src-copy");
    assert!(copied.join("main.rs").exists());
    assert!(!copied.join("id_rsa").exists(), "id_rsa ikut tersalin");
    assert!(!copied.join(".ssh").exists(), ".ssh ikut tersalin");
    assert!(!copied.join("token.json").exists(), "token.json ikut");
    assert!(
        !copied.join("artifacts").exists(),
        "artifacts (dirinya sendiri) ikut tersalin rekursif"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn f6_restore_netralisasi_gagal_dan_flock() {
    // Netralisasi DB tanpa tabel wajib = error, bukan diabaikan.
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    assert!(
        crate::backup::neutralize_db(&conn).is_err(),
        "netralisasi gagal ditelan"
    );
    // Restore sungguhan saat gateway flock dipegang = ditolak,
    // keadaan asli utuh.
    let dir = tmp("restoreflock");
    let paths = Paths { home: dir.clone() };
    let mut cfg = Config::default();
    cfg.agent.display_name = "Asli".into();
    paths.ensure_all(&cfg);
    crate::config::save_config(&paths, &cfg).unwrap();
    let db = crate::store::open(&paths.db()).unwrap();
    let archive = dir.join("arsip.tar.gz");
    crate::backup::backup(
        &cfg,
        &Secrets::default(),
        &db,
        &paths,
        Some(&archive),
        false,
        None,
    )
    .unwrap();
    cfg.agent.display_name = "Berubah".into();
    crate::config::save_config(&paths, &cfg).unwrap();
    let _held = crate::try_gateway_lock(&dir.join("gateway.lock")).unwrap();
    let r = crate::backup::restore(
        &cfg,
        &Secrets::default(),
        &db,
        &paths,
        &archive,
        false,
        None,
    );
    assert!(r.is_err(), "restore jalan walau gateway flock dipegang");
    assert_eq!(
        crate::config::load_config(&paths).agent.display_name,
        "Berubah",
        "restore gagal harus rollback/utuh"
    );
    drop(_held);
    // Sesudah flock bebas restore jalan.
    let done = crate::backup::restore(
        &cfg,
        &Secrets::default(),
        &db,
        &paths,
        &archive,
        false,
        None,
    )
    .unwrap();
    assert_eq!(done["restart_required"], json!(true));
    assert_eq!(
        crate::config::load_config(&paths).agent.display_name,
        "Asli"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn f7_bash_file_luar_dan_environ_prompt() {
    for c in [
        "jq . /etc/passwd.json",
        "jq . ../data.json",
        "diff a.txt /home/x/b.txt",
        "sort ../secret.txt",
        "sort ~/data.txt",
        "awk 'BEGIN{print ENVIRON[\"HOME\"]}'",
        "awk '{print ENVIRON[\"PATH\"]}' data.txt",
    ] {
        assert!(
            crate::tools::analyze_bash(c).needs_prompt,
            "{} tanpa prompt",
            c
        );
    }
    // File workspace biasa tetap tanpa prompt.
    for c in [
        "jq . data.json",
        "diff a.txt b.txt",
        "sort data.txt",
        "awk '{print $1}' data.txt",
    ] {
        assert!(
            !crate::tools::analyze_bash(c).needs_prompt,
            "{} kena prompt berlebih",
            c
        );
    }
}

#[test]
fn f8_browser_status_owner_dan_resume_sesudah_new() {
    assert!(
        crate::browser::action_owner_gated("status"),
        "status tidak owner-gated"
    );
    // Identitas owner stabil per manusia/chat, bukan per sesi:
    // sesudah /new pemilik asli tetap pemilik.
    let before = crate::browser::owner_id("telegram", 42, "ses_lama");
    let after_new = crate::browser::owner_id("telegram", 42, "ses_baru");
    assert_eq!(before, after_new, "owner berubah sesudah /new");
    assert_ne!(before, crate::browser::owner_id("telegram", 99, "ses_lama"));
    assert_eq!(
        crate::browser::owner_id("cli", 0, "ses_a"),
        crate::browser::owner_id("cli", 0, "ses_b")
    );
    assert!(crate::browser::owner_allowed(Some(&before), &after_new));
}

#[test]
fn f9_interrupt_subagent_thread_lain_dan_stop_jujur() {
    // Flag parent diwarisi subagent di thread lain: /stop parent
    // memutus subagent.
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let child_flag = flag.clone();
    let (tx, rx) = std::sync::mpsc::channel::<bool>();
    let handle = std::thread::spawn(move || {
        let prev = crate::agent::adopt_interrupt(child_flag);
        // tunggu parent menyetel flag (maks ~2 dtk)
        let mut seen = false;
        for _ in 0..200 {
            if crate::agent::interrupt_requested() {
                seen = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        crate::agent::clear_adopted_interrupt(prev);
        let _ = tx.send(seen);
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    flag.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(rx.recv().unwrap(), "subagent thread lain tidak terputus");
    handle.join().unwrap();
    // Pesan /stop jujur: bedakan berjalan vs hanya antrean, dan
    // sebut batasnya (non-streaming tidak putus paksa).
    let running = crate::telegram::stop_reply(true, 1, 2);
    assert!(running.contains("streaming"), "{}", running);
    assert!(running.contains("tidak bisa diputus paksa"), "{}", running);
    let queued_only = crate::telegram::stop_reply(false, 0, 2);
    assert!(
        !queued_only.contains("tugas diinterupsi"),
        "{}",
        queued_only
    );
    assert!(queued_only.contains("antrean"), "{}", queued_only);
}

#[test]
fn f10_setup_probe_gagal_bukan_done() {
    assert!(
        !crate::setup::provider_step_done(true, true, false),
        "key+fetch ok tapi probe gagal = Done"
    );
    assert!(!crate::setup::provider_step_done(false, true, false));
    assert!(!crate::setup::provider_step_done(true, false, false));
    assert!(crate::setup::provider_step_done(true, false, true));
    assert!(
        crate::setup::provider_step_done(false, false, true),
        "lokal tanpa key probe lulus"
    );
}

#[test]
fn f11_redaksi_passphrase_spasi_dan_goal_polos() {
    for s in [
        "passphrase: kata sandi sangat panjang",
        "--passphrase kata sandi sangat panjang",
        "password: kuda besi terbang jauh",
    ] {
        let r = crate::log::redact(s);
        assert!(
            !r.contains("sandi") && !r.contains("terbang"),
            "bocor: {} -> {}",
            s,
            r
        );
    }
    // Secret polos di goal: dashboard/log memakai redact_goal.
    let g = crate::log::redact_goal("pakai abc123def456ghi789 sekarang");
    assert!(!g.contains("abc123def456"), "goal polos bocor: {}", g);
    let g2 = crate::log::redact_goal("tolong ringkas dokumen ini");
    assert_eq!(g2, "tolong ringkas dokumen ini");
    // Dashboard HTML + tasks_value goal tidak membawa secret polos.
    let dir = tmp("dashgoal");
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    {
        let conn = db.lock().unwrap();
        conn.execute(
            "INSERT INTO tasks(id,session_id,goal,status,created_ms,updated_ms,error) \
             VALUES('t1','s1','pakai abc123def456ghi789','failed',1,1,'x')",
            [],
        )
        .unwrap();
    }
    let v = crate::dashboard::tasks_value(&db, 5);
    assert!(!v.to_string().contains("abc123def456"), "{}", v);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn f12_memory_scope_precedence_dan_core_hash() {
    // Scope private/user tidak bocor ke owner lain; global bersama;
    // main tetap bisa membaca milik user/agent.
    assert!(!crate::memory::scope_allowed(
        "private",
        "user",
        "telegram:999"
    ));
    assert!(!crate::memory::scope_allowed(
        "user",
        "user",
        "telegram:999"
    ));
    assert!(crate::memory::scope_allowed(
        "global",
        "user",
        "telegram:999"
    ));
    assert!(crate::memory::scope_allowed("user", "user", "main"));
    assert!(crate::memory::scope_allowed(
        "private",
        "telegram:999",
        "telegram:999"
    ));
    assert!(!crate::memory::scope_allowed(
        "private",
        "main",
        "telegram:999"
    ));
    let dir = tmp("memscope");
    let paths = Paths { home: dir.clone() };
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    crate::memory::add(
        &db,
        crate::memory::MemoryEntry {
            layer: "recall",
            scope: "private",
            owner: "user",
            content: "rahasia kucing oren milik user",
            source: "test",
            trust: "user",
            confidence: 0.9,
        },
    );
    assert!(
        crate::memory::search_scoped(&db, "kucing oren", 5, "telegram:999").is_empty(),
        "memori private bocor lintas owner"
    );
    assert!(!crate::memory::search_scoped(&db, "kucing oren", 5, "main").is_empty());
    // Core hash berubah: tidak dimuat sampai approve eksplisit.
    std::fs::write(dir.join("SOUL.md"), "isi awal").unwrap();
    assert!(crate::memory::core_blocks(&db, &paths, &Config::default()).contains("isi awal"));
    std::fs::write(dir.join("SOUL.md"), "isi BERUBAH diam-diam").unwrap();
    let core = crate::memory::core_blocks(&db, &paths, &Config::default());
    assert!(
        !core.contains("BERUBAH"),
        "core berubah tetap dimuat: {}",
        core
    );
    // Tetap tidak dimuat pada panggilan berikutnya (hash tidak
    // diperbarui diam-diam).
    assert!(!crate::memory::core_blocks(&db, &paths, &Config::default()).contains("BERUBAH"));
    crate::memory::approve_core(&db, &paths).unwrap();
    assert!(crate::memory::core_blocks(&db, &paths, &Config::default()).contains("BERUBAH"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn f13_goal_dedup_hanya_turn_sama() {
    let dir = tmp("goal");
    let paths = Paths { home: dir.clone() };
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    let session = crate::store::create_session(&db, None, "utama", "main");
    // Turn lama: goal sama + jawaban.
    crate::store::add_node(
        &db,
        &session,
        None,
        "user",
        "halo dunia",
        "user_instruction",
        None,
    );
    crate::store::add_node(&db, &session, None, "assistant", "halo juga", "agent", None);
    // Turn baru (kemudian hari): goal sama persis, node baru ditambah
    // sebelum build_messages seperti run_task_inner.
    let node = crate::store::add_node(
        &db,
        &session,
        None,
        "user",
        "halo dunia",
        "user_instruction",
        None,
    );
    let ctx = crate::types::Ctx {
        home: dir.clone(),
        workspace: dir.clone(),
        session_id: session.clone(),
        task_id: "t".into(),
        agent_name: "main".into(),
        permission_mode: "workspace".into(),
        allowed_tools: vec![],
        channel: "cli".into(),
        telegram_chat_id: 0,
        depth: 0,
    };
    let msgs = crate::agent::build_messages(
        &Config::default(),
        &paths,
        &db,
        &ctx,
        &session,
        "halo dunia",
        Some(&node),
    );
    let user_goals = msgs
        .iter()
        .filter(|m| m.role == crate::types::Role::User && m.content == "halo dunia")
        .count();
    assert_eq!(
        user_goals, 2,
        "goal lama + goal turn ini harus dua-duanya masuk (dedup hanya turn sama)"
    );
    // Turn yang sama tidak dobel: tanpa node lama, goal hanya sekali.
    let session2 = crate::store::create_session(&db, None, "utama", "main");
    let node2 = crate::store::add_node(
        &db,
        &session2,
        None,
        "user",
        "tugas baru",
        "user_instruction",
        None,
    );
    let msgs2 = crate::agent::build_messages(
        &Config::default(),
        &paths,
        &db,
        &ctx,
        &session2,
        "tugas baru",
        Some(&node2),
    );
    assert_eq!(
        msgs2
            .iter()
            .filter(|m| m.role == crate::types::Role::User && m.content == "tugas baru")
            .count(),
        1,
        "goal turn sama dobel"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn f14_mcp_frozen_unfreeze_prune() {
    // Discover saat frozen: tidak approved=1 walau di allowed_tools.
    assert_eq!(crate::mcp::approved_after_discover(false, true, true), 0);
    assert_eq!(crate::mcp::approved_after_discover(false, true, false), 1);
    assert_eq!(crate::mcp::approved_after_discover(true, false, false), 0);
    let dir = tmp("mcp");
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    // Unfreeze tanpa review hash ditolak; hash salah ditolak; hash
    // persis yang dibekukan (sudah ditinjau) mem-pin + mencairkan.
    crate::store::meta_set(&db, "mcp_frozen:srv", "hashbaru123");
    crate::store::meta_set(&db, "mcp_hash:srv", "hashlama");
    assert!(crate::mcp::unfreeze_reviewed(&db, "srv", "").is_err());
    assert!(crate::mcp::unfreeze_reviewed(&db, "srv", "hashlain").is_err());
    assert!(
        crate::mcp::is_frozen(&db, "srv"),
        "unfreeze gagal ikut mencairkan"
    );
    crate::mcp::unfreeze_reviewed(&db, "srv", "hashbaru123").unwrap();
    assert!(!crate::mcp::is_frozen(&db, "srv"));
    assert_eq!(
        crate::store::meta_get(&db, "mcp_hash:srv").as_deref(),
        Some("hashbaru123"),
        "pin harus hash yang ditinjau, bukan kosong/pin bebas berikutnya"
    );
    // Tool hilang dari discover: row dibersihkan.
    {
        let conn = db.lock().unwrap();
        conn.execute(
            "INSERT INTO mcp_tools(server,tool,definition,hash,approved) VALUES('srv','ada','{}','h',1),('srv','hilang','{}','h',1)",
            [],
        )
        .unwrap();
    }
    let pruned = crate::mcp::prune_missing_tools(&db, "srv", &["ada".to_string()]);
    assert_eq!(pruned, 1);
    let conn = db.lock().unwrap();
    let left: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM mcp_tools WHERE server='srv'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 1);
    drop(conn);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn f15_scheduler_renewer_dan_finish_pemilik() {
    let dir = tmp("sched");
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    let id = crate::scheduler::add_cron(
        &db,
        "j",
        "@every 1h",
        "task",
        &json!({"goal": "x"}),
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
    // Renewer satu untuk semua runs: claimed terkini terbaca dan
    // finish hanya oleh pemilik claim itu.
    let renewer = crate::scheduler::LeaseRenewer::start(db.clone(), "cron_jobs", id.clone(), 1000);
    let current = renewer.stop_and_current();
    assert_eq!(current, 1000);
    assert!(
        !crate::scheduler::finish_cron(&db, &id, "scheduled", 999),
        "finish oleh bukan pemilik claim lolos"
    );
    assert!(crate::scheduler::finish_cron(&db, &id, "scheduled", 1000));
    // Queue renew_claim bekerja untuk tabel queue.
    let qid = crate::scheduler::enqueue(&db, "consolidate", &json!({}), 1, 0);
    {
        let conn = db.lock().unwrap();
        conn.execute(
            "UPDATE queue SET status='running', claimed_ms=2000 WHERE id=?1",
            rusqlite::params![qid],
        )
        .unwrap();
    }
    assert!(crate::scheduler::renew_claim(
        &db, "queue", &qid, 2000, 3000
    ));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn f16_doctor_status_bind_dan_flock() {
    let dir = tmp("bindflock");
    let paths = Paths { home: dir.clone() };
    // Flock probe: bebas -> gateway tidak jalan; dipegang -> jalan.
    assert!(!crate::gateway_flock_held(&paths));
    let held = crate::try_gateway_lock(&dir.join("gateway.lock")).unwrap();
    assert!(
        crate::gateway_flock_held(&paths),
        "flock probe tidak melihat gateway"
    );
    drop(held);
    assert!(!crate::gateway_flock_held(&paths));
    // Bind nyata: port bebas vs port terikat proses lain.
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    assert_eq!(crate::dashboard::bind_state(port), "bound");
    drop(listener);
    assert_eq!(crate::dashboard::bind_state(port), "free");
    // Status line jujur soal bind.
    let line = crate::dashboard_status_line_bound(true, true, "http://127.0.0.1:9", false);
    assert!(
        line.contains("belum terikat") || line.contains("tidak terikat"),
        "{}",
        line
    );
    let line2 = crate::dashboard_status_line_bound(true, true, "http://127.0.0.1:9", true);
    assert_eq!(line2, "http://127.0.0.1:9");
    // Doctor memuat cek dashboard + gateway flock.
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    let report = crate::doctor::doctor(&Config::default(), &Secrets::default(), &db, &paths, false);
    let names: Vec<&str> = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["name"].as_str())
        .collect();
    assert!(
        names.contains(&"dashboard_bind"),
        "doctor tanpa cek bind: {:?}",
        names
    );
    assert!(
        names.contains(&"gateway_flock"),
        "doctor tanpa cek flock: {:?}",
        names
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn f17_dashboard_tasks_error_diredaksi() {
    let dir = tmp("dasherr");
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    {
        let conn = db.lock().unwrap();
        conn.execute(
            "INSERT INTO tasks(id,session_id,goal,status,created_ms,updated_ms,error) \
             VALUES('t1','s1','g','failed',1,1,'gagal api_key=supersecret123 passphrase: kata sandi panjang')",
            [],
        )
        .unwrap();
    }
    let v = crate::dashboard::tasks_value(&db, 5);
    let s = v.to_string();
    assert!(!s.contains("supersecret123"), "error bocor: {}", s);
    assert!(!s.contains("sandi panjang"), "error bocor: {}", s);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn f18_forget_rantai_konfirmasi_dan_escape_like() {
    let dir = tmp("forget");
    let db = crate::store::open(&dir.join("state.sqlite")).unwrap();
    let aid = crate::memory::add(
        &db,
        crate::memory::MemoryEntry {
            layer: "recall",
            scope: "user",
            owner: "user",
            content: "rantai alpha satu",
            source: "t",
            trust: "user",
            confidence: 0.9,
        },
    );
    {
        let conn = db.lock().unwrap();
        conn.execute(
            "INSERT INTO memory(id,layer,scope,owner,content,source,trust,confidence,created_ms,updated_ms,status,supersedes,hash) \
             VALUES('m2','recall','user','user','rantai beta dua','t','user',0.9,1,1,'active',?1,'h2')",
            rusqlite::params![aid],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO memory(id,layer,scope,owner,content,source,trust,confidence,created_ms,updated_ms,status,supersedes,hash) \
             VALUES('m3','recall','user','user','rantai gamma tiga','t','user',0.9,1,1,'active','m2','h3')",
            [],
        )
        .unwrap();
    }
    // Satu seed tapi rantai supersedes = 3: massal, butuh konfirmasi.
    let r = crate::memory::forget_guarded(&db, &aid, false);
    assert_eq!(r["needs_confirmation"], json!(true), "{}", r);
    assert_eq!(r["matches"], json!(3), "{}", r);
    assert_eq!(r["deleted"], json!(0));
    let r = crate::memory::forget_guarded(&db, &aid, true);
    assert_eq!(r["deleted"], json!(3), "{}", r);
    // LIKE _: a_b hanya cocok literal a_b, bukan axb.
    crate::memory::add(
        &db,
        crate::memory::MemoryEntry {
            layer: "recall",
            scope: "user",
            owner: "user",
            content: "kode axb unik",
            source: "t",
            trust: "user",
            confidence: 0.9,
        },
    );
    let r2 = crate::memory::forget_guarded(&db, "a_b", true);
    assert_eq!(r2["deleted"], json!(0), "LIKE _ tidak di-escape: {}", r2);
    crate::memory::add(
        &db,
        crate::memory::MemoryEntry {
            layer: "recall",
            scope: "user",
            owner: "user",
            content: "kode a_b unik",
            source: "t",
            trust: "user",
            confidence: 0.9,
        },
    );
    let r3 = crate::memory::forget_guarded(&db, "a_b", true);
    assert_eq!(r3["deleted"], json!(1), "{}", r3);
    let _ = std::fs::remove_dir_all(dir);
}
