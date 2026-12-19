//! UI CLI modern: banner gradasi, pill status, kotak membulat, markdown,
//! spinner, kartu tool, diff berwarna, editor prompt riwayat + autocomplete.
//! Hormati NO_COLOR, non-TTY, dan layar HP sempit.
use std::io::{IsTerminal, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub struct Theme {
    pub primary: (u8, u8, u8),
    pub secondary: (u8, u8, u8),
    pub accent: (u8, u8, u8),
}
pub fn theme_by_name(name: &str) -> Theme {
    match name {
        "sakura" => Theme {
            primary: (255, 121, 198),
            secondary: (189, 147, 249),
            accent: (255, 184, 108),
        },
        "ocean" => Theme {
            primary: (80, 200, 255),
            secondary: (80, 120, 255),
            accent: (80, 255, 200),
        },
        "mono" => Theme {
            primary: (220, 220, 220),
            secondary: (160, 160, 160),
            accent: (255, 255, 255),
        },
        _ => Theme {
            primary: (255, 121, 198),
            secondary: (53, 199, 216),
            accent: (80, 250, 123),
        },
    }
}
static THEME: OnceLock<Theme> = OnceLock::new();
/// SIGWINCH: handler sinyal hanya menyetel flag ini (async-signal-safe);
/// editor/picker/alt-screen menggambar ulang pada geometri baru.
static RESIZE_PENDING: AtomicBool = AtomicBool::new(false);
pub fn note_resize() {
    RESIZE_PENDING.store(true, Ordering::SeqCst);
}
pub fn take_resize() -> bool {
    RESIZE_PENDING.swap(false, Ordering::SeqCst)
}
#[allow(dead_code)] // probe flag untuk pemanggil non-editor
pub fn resize_pending() -> bool {
    RESIZE_PENDING.load(Ordering::SeqCst)
}
pub fn set_theme(name: &str) {
    let _ = THEME.set(theme_by_name(name));
}
pub fn theme() -> Theme {
    *THEME.get_or_init(|| theme_by_name("neko"))
}

pub fn color_enabled() -> bool {
    std::env::var("NO_COLOR").is_err() && std::io::stdout().is_terminal()
}
/// Lebar terminal apa adanya: layar <30 kolom (HP sempit / split-screen)
/// dihormati, bukan diganti 72 yang meluber. Lantai 10 hanya agar geometri
/// kotak/editor tetap masuk akal di lebar absurd.
pub fn term_width_from(cols: Option<usize>, columns_env: Option<usize>) -> usize {
    cols.filter(|n| *n > 0)
        .or_else(|| columns_env.filter(|n| *n > 0))
        .map(|n| n.clamp(10, 100))
        .unwrap_or(72)
}
pub fn term_width() -> usize {
    #[repr(C)]
    struct Winsize {
        ws_row: u16,
        ws_col: u16,
        ws_xpixel: u16,
        ws_ypixel: u16,
    }
    let mut cols = None;
    // stdout bisa di-pipe sementara stdin/stderr masih terminal.
    for fd in [libc::STDOUT_FILENO, libc::STDIN_FILENO, libc::STDERR_FILENO] {
        let mut ws = Winsize {
            ws_row: 0,
            ws_col: 0,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let rc = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) };
        if rc == 0 && ws.ws_col > 0 {
            cols = Some(ws.ws_col as usize);
            break;
        }
    }
    let env = std::env::var("COLUMNS")
        .ok()
        .and_then(|c| c.parse::<usize>().ok());
    term_width_from(cols, env)
}
fn paint(code: &str, s: &str) -> String {
    if color_enabled() {
        format!("\x1b[{}m{}\x1b[0m", code, s)
    } else {
        s.to_string()
    }
}
fn rgb(c: (u8, u8, u8), s: &str, bold: bool) -> String {
    if color_enabled() {
        format!(
            "\x1b[{};38;2;{};{};{}m{}\x1b[0m",
            if bold { "1" } else { "0" },
            c.0,
            c.1,
            c.2,
            s
        )
    } else {
        s.to_string()
    }
}
pub fn green(s: &str) -> String {
    rgb(theme().primary, s, true)
}
pub fn amber(s: &str) -> String {
    paint("1;33", s)
}
pub fn red(s: &str) -> String {
    paint("1;31", s)
}
pub fn cyan(s: &str) -> String {
    rgb(theme().secondary, s, false)
}
pub fn gray(s: &str) -> String {
    paint("2", s)
}
pub fn char_width(c: char) -> usize {
    let u = c as u32;
    if u == 0 {
        return 0;
    }
    if (0x300..=0x36f).contains(&u) || u == 0x200d || u == 0xfe0f {
        return 0;
    }
    if (0x2600..=0x27bf).contains(&u) || u == 0x2b50 || u == 0x203c || u == 0x2049 {
        // ⚠ ⚡ ✅ ❌ ⭐ dan kawan-kawannya dirender terminal (Termux)
        // selebar 2 sel emoji. Dihitung 1 membuat baris tabel meluber,
        // wrap, lalu scroll menggeser frame TUI (screenshot v1.4.3).
        return 2;
    }
    if (0x1100..=0x115f).contains(&u)
        || (0x2e80..=0xa4cf).contains(&u)
        || (0xac00..=0xd7a3).contains(&u)
        || (0xf900..=0xfaff).contains(&u)
        || (0xfe30..=0xfe6f).contains(&u)
        || (0xff00..=0xff60).contains(&u)
        || (0x1f300..=0x1faff).contains(&u)
        || (0x20000..=0x3fffd).contains(&u)
    {
        2
    } else {
        1
    }
}
/// Saring teks eksternal (provider/web/model): buang escape ANSI/OSC dan
/// karakter kontrol selain tab/newline, supaya teks luar tidak bisa
/// menggerakkan kursor, membuka hyperlink OSC-8, atau membersihkan layar.
pub fn sanitize_external(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    for n in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&n) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    let mut prev = '\0';
                    for n in chars.by_ref() {
                        if n == '\x07' || (prev == '\x1b' && n == '\\') {
                            break;
                        }
                        prev = n;
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        if c == '\n' || c == '\t' || !c.is_control() {
            out.push(c);
        }
    }
    out
}
pub fn visible_len(s: &str) -> usize {
    sanitize_external(s).chars().map(char_width).sum()
}
/// Potong ke lebar tampil maksimum, sadar ANSI: escape tidak dihitung,
/// tidak terpotong di tengah, dan reset ditambah bila ada warna terbuka.
pub fn clip_ansi(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if visible_len(s) <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0usize;
    let mut chars = s.chars().peekable();
    let mut colored = false;
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            let mut seq = String::from(c);
            match chars.peek() {
                Some('[') => {
                    seq.push(chars.next().unwrap());
                    for n in chars.by_ref() {
                        seq.push(n);
                        if ('\x40'..='\x7e').contains(&n) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    seq.push(chars.next().unwrap());
                    let mut prev = '\0';
                    for n in chars.by_ref() {
                        seq.push(n);
                        if n == '\x07' || (prev == '\x1b' && n == '\\') {
                            break;
                        }
                        prev = n;
                    }
                }
                Some(_) => seq.push(chars.next().unwrap()),
                None => {}
            }
            if seq.ends_with('m') && seq != "\x1b[0m" {
                colored = true;
            }
            if seq == "\x1b[0m" {
                colored = false;
            }
            out.push_str(&seq);
            continue;
        }
        let w = char_width(c);
        if used + w > max.saturating_sub(1) {
            break;
        }
        used += w;
        out.push(c);
    }
    out.push('…');
    if colored {
        out.push_str("\x1b[0m");
    }
    out
}
pub fn ellipsize(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if visible_len(s) <= max {
        return s.to_string();
    }
    if s.contains('\x1b') {
        return clip_ansi(s, max);
    }
    if max == 1 {
        return "…".into();
    }
    let head_w = (max - 1) / 2;
    let tail_w = max - 1 - head_w;
    let mut head = String::new();
    let mut used = 0;
    for c in s.chars() {
        if used + char_width(c) > head_w {
            break;
        }
        used += char_width(c);
        head.push(c);
    }
    let mut tail_chars: Vec<char> = Vec::new();
    let mut used = 0;
    for c in s.chars().rev() {
        if used + char_width(c) > tail_w {
            break;
        }
        used += char_width(c);
        tail_chars.push(c);
    }
    tail_chars.reverse();
    format!("{}…{}", head, tail_chars.iter().collect::<String>())
}

pub fn wrap(s: &str, width: usize, indent: &str) -> String {
    // Kata utuh: kata tidak pernah dipecah di tengah. Kata yang lebih
    // panjang dari lebar baris menempati barisnya sendiri utuh (meluber
    // jujur) daripada terpotong jadi fragmen tak terbaca.
    let avail = width.saturating_sub(visible_len(indent)).max(1);
    let mut lines = Vec::new();
    for para in s.lines() {
        if para.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut cur = String::new();
        let mut cur_w = 0usize;
        for word in para.split_whitespace() {
            let ww = visible_len(word);
            if cur.is_empty() {
                cur = word.to_string();
                cur_w = ww;
            } else if cur_w + 1 + ww <= avail {
                cur.push(' ');
                cur.push_str(word);
                cur_w += 1 + ww;
            } else {
                lines.push(format!("{}{}", indent, cur));
                cur = word.to_string();
                cur_w = ww;
            }
        }
        if !cur.is_empty() {
            lines.push(format!("{}{}", indent, cur));
        }
    }
    lines.join("\n")
}

pub fn banner(version: &str) -> String {
    let t = theme();
    format!(
        "{}\n{}  {}\n{}",
        rgb(t.primary, "NEKO", true),
        rgb(t.secondary, "AGENT", true),
        rgb(t.accent, &format!("v{}", version), false),
        gray(&"─".repeat(term_width().min(72)))
    )
}
pub fn header(
    version: &str,
    model: &str,
    gateway_mode: &str,
    battery: Option<u32>,
    session: &str,
    task: Option<&str>,
) -> String {
    header_tokens(version, model, gateway_mode, battery, session, task, None)
}
pub fn header_tokens(
    version: &str,
    model: &str,
    gateway_mode: &str,
    battery: Option<u32>,
    session: &str,
    task: Option<&str>,
    tokens: Option<u64>,
) -> String {
    let _ = gateway_mode; // mode gateway tidak ditampilkan (Jack)
    let w = term_width();
    let mut parts = vec![ellipsize(model, w.saturating_sub(24).clamp(4, w))];
    if let Some(b) = battery {
        parts.push(format!("{}%", b));
    }
    if w >= 56 {
        parts.push(session.to_string());
    }
    if w >= 64 {
        if let Some(tk) = tokens {
            parts.push(format!("{} token", tk));
        }
    }
    if w >= 64 {
        if let Some(t) = task {
            parts.push(t.to_string());
        }
    }
    let mut status = parts.join(" · ");
    if visible_len(&status) > w {
        status = ellipsize(&status, w);
    }
    format!("{}\n{}", banner(version), gray(&status))
}
pub fn user_msg(_name: &str, text: &str) -> String {
    format!(
        "\n{} {}",
        amber("›"),
        amber(wrap(text, term_width(), "  ").trim_start())
    )
}
pub fn neko_label() -> String {
    format!("\n{} ", paint("1", "●"))
}
pub fn tool_card(ok: bool, label: &str, dur: Option<Duration>) -> String {
    let d = dur
        .map(|x| format!("  {:.1}s", x.as_secs_f32()))
        .unwrap_or_default();
    let clean = crate::log::redact(label);
    let max = term_width().saturating_sub(8 + d.len()).max(1);
    let shown = ellipsize(clean.lines().next().unwrap_or(""), max);
    if ok {
        format!(
            "  {} {} {}{}",
            gray("└"),
            green("✓"),
            green(&shown),
            gray(&d)
        )
    } else {
        format!("  {} {} {}{}", gray("└"), red("✗"), red(&shown), gray(&d))
    }
}
pub fn notify_ok(msg: &str, action: Option<&str>) -> String {
    notify("✓", msg, action, green)
}
pub fn notify_warn(msg: &str, action: Option<&str>) -> String {
    notify("⚠", msg, action, amber)
}
pub fn notify_err(msg: &str, action: Option<&str>) -> String {
    notify("✗", msg, action, red)
}
pub fn notify_skip(msg: &str, action: Option<&str>) -> String {
    notify("○", msg, action, gray)
}
fn notify(icon: &str, msg: &str, action: Option<&str>, color: fn(&str) -> String) -> String {
    let msg = strip_leading_icons(msg);
    // Wrap, jangan potong elipsis: info penting tidak boleh hilang.
    let wrapped = wrap(msg, term_width(), "  ");
    let mut lines = wrapped.lines();
    let first = lines.next().unwrap_or("").trim_start();
    let mut out = color(&format!("{} {}", icon, first));
    for line in lines {
        out.push_str(&format!("\n{}", color(line)));
    }
    if let Some(a) = action {
        out.push_str(&format!(
            "\n{}",
            cyan(&wrap(&format!("→ {}", a), term_width(), "  "))
        ));
    }
    out
}
/// Nama model untuk ditampilkan: prefix profil (`lokal/…`) dibuang,
/// id asli tetap dipakai ke provider. Vendor (`~recursive/…`) dipertahankan.
pub fn display_model(profile: &str, model: &str) -> String {
    if !profile.is_empty() {
        if let Some(rest) = model
            .strip_prefix(profile)
            .and_then(|r| r.strip_prefix('/'))
        {
            if !rest.is_empty() {
                return sanitize_external(rest);
            }
        }
    }
    sanitize_external(model)
}

/// Buang ikon status di awal pesan (✗ ⚠ ✓ ○ ● ›) supaya pemberitahuan
/// tidak berikon dobel bila pesan provider sudah membawa ikon sendiri.
fn strip_leading_icons(s: &str) -> &str {
    let mut rest = s.trim_start();
    loop {
        let mut chars = rest.chars();
        match chars.next() {
            Some(c) if "✗⚠✓○●›◆→".contains(c) => {
                rest = chars.as_str().trim_start();
            }
            _ => return rest,
        }
    }
}

/// Wrap yang memecah token lebih panjang dari lebar baris (path panjang
/// di kotak approval): tidak ada baris yang meluber keluar bingkai.
pub fn wrap_hard(s: &str, width: usize) -> String {
    let width = width.max(1);
    let mut out: Vec<String> = Vec::new();
    for para in s.lines() {
        if para.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut cur = String::new();
        let mut cur_w = 0usize;
        for word in para.split_whitespace() {
            let mut rest: Vec<char> = word.chars().collect();
            loop {
                let rest_w: usize = rest.iter().map(|c| char_width(*c)).sum();
                let sep = if cur.is_empty() { 0 } else { 1 };
                if cur_w + sep + rest_w <= width {
                    if sep == 1 {
                        cur.push(' ');
                        cur_w += 1;
                    }
                    cur.extend(rest.iter());
                    cur_w += rest_w;
                    break;
                }
                let avail = width.saturating_sub(cur_w + sep);
                if avail == 0 {
                    out.push(std::mem::take(&mut cur));
                    cur_w = 0;
                    continue;
                }
                if sep == 1 {
                    cur.push(' ');
                }
                let mut taken = 0usize;
                let mut n = 0usize;
                while n < rest.len() && taken + char_width(rest[n]) <= avail {
                    taken += char_width(rest[n]);
                    n += 1;
                }
                if n == 0 {
                    n = 1;
                }
                cur.extend(rest[..n].iter());
                out.push(std::mem::take(&mut cur));
                cur_w = 0;
                rest = rest[n..].to_vec();
                if rest.is_empty() {
                    break;
                }
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out.join("\n")
}

fn boxed(title: &str, body: &[String], color: fn(&str) -> String) -> String {
    boxed_width(title, body, color, term_width())
}
fn boxed_width(title: &str, body: &[String], color: fn(&str) -> String, width: usize) -> String {
    // Geometri satu lebar w untuk semua baris: ╭─ judul ─╮ / │ isi │ / ╰─╯.
    // Lebar <30 dihormati (lantai 10), tidak dipaksa 20.
    let w = width.clamp(10, 72);
    let inner = w.saturating_sub(4);
    let pad = |s: &str| -> String {
        let gap = inner.saturating_sub(visible_len(s));
        format!("{}{}", s, " ".repeat(gap))
    };
    let mut out = String::new();
    // Baris judul pertama muat di "╭─ … ─╮": judul maks w-5.
    let mut title_lines: Vec<String> = wrap(title, w.saturating_sub(5).max(1), "")
        .lines()
        .map(|l| l.to_string())
        .collect();
    if title_lines.is_empty() {
        title_lines.push(String::new());
    }
    for (i, tl) in title_lines.iter().enumerate() {
        if i == 0 {
            let dashes = w.saturating_sub(5 + visible_len(tl));
            out.push_str(&format!(
                "{}\n",
                color(&format!("╭─ {} {}╮", tl, "─".repeat(dashes)))
            ));
        } else {
            out.push_str(&format!(
                "{} {} {}\n",
                color("│"),
                color(&pad(tl)),
                color("│")
            ));
        }
    }
    for line in body {
        for wl in wrap_hard(line, inner).lines() {
            out.push_str(&format!("{} {} {}\n", color("│"), pad(wl), color("│")));
        }
    }
    out.push_str(&color(&format!("╰{}╯", "─".repeat(w - 2))));
    out
}

/// Ringkasan approval: buang boilerplate agent (catatan redaksi/hash),
/// baris kosong, dan potong tengah bila sangat panjang — pemotongan
/// dinyatakan eksplisit, awal+akhir aksi tetap terlihat.
pub fn compact_approval(action: &str, max_chars: usize) -> String {
    let clean = crate::log::redact(action);
    let mut lines: Vec<String> = Vec::new();
    for line in clean.lines() {
        let t = line.trim();
        if t.is_empty()
            || t.contains("Rahasia di dalam aksi disamarkan")
            || t.contains("hash persetujuan mencakup")
            || t.contains("hash mencakup seluruh aksi")
        {
            continue;
        }
        lines.push(t.to_string());
    }
    if lines.is_empty() {
        lines.push("(aksi tanpa rincian)".into());
    }
    let joined = lines.join("\n");
    let max_chars = max_chars.max(60);
    if joined.chars().count() <= max_chars {
        return joined;
    }
    let note = format!(
        "\n…[{} karakter di tengah tidak ditampilkan; tolak bila ragu]…\n",
        joined.chars().count() - max_chars
    );
    let budget = max_chars.saturating_sub(note.chars().count()).max(20);
    let head_n = budget * 2 / 3;
    let tail_n = budget - head_n;
    let head: String = joined.chars().take(head_n).collect();
    let tail: String = joined
        .chars()
        .skip(joined.chars().count() - tail_n)
        .collect();
    format!("{}{}{}", head.trim_end(), note, tail.trim_start())
}
pub fn approval_box(action: &str, risk: &str) -> String {
    boxed(
        "⚠ Perlu persetujuan",
        &[
            compact_approval(action, 500),
            format!("Risiko: {}", risk),
            "[1] Sekali  [2] Selamanya*  [3] Tolak".into(),
            "*hanya aksi persis ini".into(),
        ],
        amber,
    )
}
pub fn error_box(_code: &str, _trace: &str, _retry: Option<(u32, u32)>, message: &str) -> String {
    let clean = crate::log::redact(message);
    let first = strip_leading_icons(
        clean
            .lines()
            .map(|l| l.trim())
            .find(|l| !l.is_empty())
            .unwrap_or("Terjadi error."),
    );
    let hint = if first.to_lowercase().contains("rate limit") {
        "Tunggu sebentar, atau /model"
    } else {
        "Detail: neko logs --errors"
    };
    format!(
        "{}\n{}",
        boxed(&format!("✗ {}", first), &[], red),
        cyan(&format!("→ {}", hint))
    )
}
pub fn prompt() -> String {
    format!("{} {} ", green("neko"), green("›"))
}
pub fn footer() -> String {
    let w = term_width();
    if w < 24 {
        gray("/model  /exit")
    } else if w < 44 {
        gray("/model  /status  /exit")
    } else {
        gray("/model  /status  /logs  /exit")
    }
}

// ---------- markdown ----------
fn inline_md(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    loop {
        if let Some(i) = rest.find("**") {
            if let Some(j) = rest[i + 2..].find("**") {
                out.push_str(&rest[..i]);
                out.push_str(&paint("1", &rest[i + 2..i + 2 + j]));
                rest = &rest[i + 2 + j + 2..];
                continue;
            }
        }
        if let Some(i) = rest.find('`') {
            if let Some(j) = rest[i + 1..].find('`') {
                out.push_str(&rest[..i]);
                out.push_str(&cyan(&rest[i + 1..i + 1 + j]));
                rest = &rest[i + 1 + j + 1..];
                continue;
            }
        }
        out.push_str(rest);
        break;
    }
    out
}
fn highlight_code(line: &str) -> String {
    if !color_enabled() {
        return line.to_string();
    }
    let t = line.trim_start();
    if t.starts_with("//") || t.starts_with('#') {
        return gray(line);
    }
    if t.starts_with('+') && !t.starts_with("++") {
        return green(line);
    }
    if t.starts_with('-') && !t.starts_with("--") {
        return red(line);
    }
    let keywords = [
        "fn ", "let ", "mut ", "pub ", "struct ", "impl ", "return", "if ", "else", "for ",
        "while ", "def ", "class ", "import ", "from ", "const ", "async ", "await", "match ",
        "use ",
    ];
    let mut out = line.to_string();
    for kw in keywords {
        if out.contains(kw) {
            out = out.replacen(kw, &format!("\x1b[1;35m{}\x1b[0m", kw), 1);
            break;
        }
    }
    out
}
pub fn render_diff(diff: &str) -> String {
    diff.lines()
        .map(|l| {
            if l.starts_with('+') && !l.starts_with("++") {
                green(l)
            } else if l.starts_with('-') && !l.starts_with("--") {
                red(l)
            } else if l.starts_with("@@") {
                cyan(l)
            } else {
                gray(l)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}
/// Renderer streaming: token disusun jadi kalimat utuh dan kata yang
/// sudah lengkap tampil progresif dengan wrap, tidak menunggu newline
/// dan tidak memecah per chunk. Baris terstruktur (judul/list/kode/tabel)
/// tetap menunggu baris lengkap agar markdown-nya benar.
pub struct MarkdownStream {
    buf: String,
    in_code: bool,
    pub printed_any: bool,
    width: usize,
    col: usize,
    line_started: bool,
    batch: bool,
}
impl Default for MarkdownStream {
    fn default() -> Self {
        Self::new()
    }
}
impl MarkdownStream {
    pub fn new() -> Self {
        Self::with_width(term_width())
    }
    pub fn with_width(width: usize) -> Self {
        MarkdownStream {
            buf: String::new(),
            in_code: false,
            printed_any: false,
            width: width.max(1),
            col: 0,
            line_started: false,
            batch: false,
        }
    }
    fn batch() -> Self {
        let mut md = Self::new();
        md.batch = true;
        md
    }
    pub fn push(&mut self, delta: &str) -> String {
        self.buf.push_str(delta);
        let mut out = String::new();
        while let Some(i) = self.buf.find('\n') {
            let line: String = self.buf.drain(..=i).collect();
            out.push_str(&self.finish_line(line.trim_end_matches('\n')));
        }
        if !self.batch {
            out.push_str(&self.emit_partial_words());
        }
        if !out.is_empty() {
            self.printed_any = true;
        }
        out
    }
    pub fn finish(&mut self) -> String {
        if self.buf.is_empty() && !self.line_started {
            return String::new();
        }
        let line = std::mem::take(&mut self.buf);
        self.printed_any = true;
        self.finish_line(&line)
    }
    fn finish_line(&mut self, line: &str) -> String {
        if self.line_started {
            // Sisa baris yang sebagian sudah tampil progresif.
            let mut out = self.emit_words(line);
            out.push('\n');
            self.col = 0;
            self.line_started = false;
            return out;
        }
        format!("{}\n", self.render_line(line))
    }
    fn structured_start(&self) -> bool {
        if self.in_code {
            return true;
        }
        let t = self.buf.trim_start();
        if t.is_empty() {
            return true;
        }
        let first = t.chars().next().unwrap();
        if "#-*|>`".contains(first) {
            return true;
        }
        // Daftar bernomor "1. …" menunggu baris lengkap.
        let digits: usize = t.chars().take_while(|c| c.is_ascii_digit()).count();
        digits > 0 && t[digits..].starts_with(". ")
    }
    fn emit_partial_words(&mut self) -> String {
        if self.structured_start() {
            return String::new();
        }
        let Some(last_space) = self.buf.rfind(' ') else {
            return String::new();
        };
        if last_space == 0 {
            return String::new();
        }
        let segment: String = self.buf.drain(..last_space).collect();
        // Buang spasi pemisah; kata berikutnya masih di buf.
        self.buf.drain(..1);
        self.line_started = true;
        self.emit_words(&segment)
    }
    /// Cetak kata-kata dengan wrap sesuai kolom berjalan.
    fn emit_words(&mut self, text: &str) -> String {
        let clean = sanitize_external(text);
        let plain = clean.replace("**", "").replace('`', "");
        let mut out = String::new();
        for word in plain.split_whitespace() {
            let ww = visible_len(word);
            if self.col == 0 {
                out.push_str(word);
                self.col = ww;
            } else if self.col + 1 + ww <= self.width {
                out.push(' ');
                out.push_str(word);
                self.col += 1 + ww;
            } else {
                out.push('\n');
                out.push_str(word);
                self.col = ww;
            }
        }
        out
    }
    fn render_line(&mut self, line: &str) -> String {
        let clean = sanitize_external(line);
        let line = clean.as_str();
        let t = line.trim_start();
        if t.starts_with("```") {
            self.in_code = !self.in_code;
            let lang = t.trim_start_matches('`');
            return if self.in_code {
                gray(&format!("╭─ {}", lang))
            } else {
                gray("╰─")
            };
        }
        if self.in_code {
            let room = self.width.saturating_sub(2).max(1);
            return wrap(line, room, "")
                .lines()
                .map(|l| format!("{} {}", gray("│"), highlight_code(l)))
                .collect::<Vec<_>>()
                .join("\n");
        }
        if let Some(h) = t.strip_prefix("# ") {
            return green(&wrap(h, self.width, ""));
        }
        if let Some(h) = t.strip_prefix("## ") {
            return green(&wrap(h, self.width, ""));
        }
        if let Some(h) = t.strip_prefix("### ") {
            return cyan(&wrap(h, self.width, ""));
        }
        if t.starts_with("- ") || t.starts_with("* ") {
            let body = wrap(&inline_md(&t[2..]), self.width.saturating_sub(4).max(1), "");
            return body
                .lines()
                .enumerate()
                .map(|(i, l)| {
                    if i == 0 {
                        format!("  {} {}", cyan("•"), l)
                    } else {
                        format!("    {}", l)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
        }
        if t.starts_with('|') {
            return cyan(&wrap_hard(line, self.width));
        }
        if t.starts_with('+') || t.starts_with('-') && t.len() > 1 && t.as_bytes()[1] == b' ' {
            return render_diff(line);
        }
        wrap(&inline_md(line), self.width, "")
    }
}
pub fn render_markdown(text: &str) -> String {
    let mut md = MarkdownStream::batch();
    let mut out = md.push(text);
    out.push_str(&md.finish());
    out.trim_end_matches('\n').to_string()
}

// ---------- spinner ----------
pub struct Spinner {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    start: Instant,
}
impl Spinner {
    pub fn start(label: &str) -> Spinner {
        let stop = Arc::new(AtomicBool::new(false));
        let start = Instant::now();
        let handle = if std::io::stdout().is_terminal() {
            let stop2 = stop.clone();
            let label = ellipsize(label, term_width().saturating_sub(12).max(8));
            Some(std::thread::spawn(move || {
                let frames = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
                let mut i = 0;
                while !stop2.load(Ordering::SeqCst) {
                    if tui_active() {
                        if let Ok(mut t) = TUI.lock() {
                            t.spinner = Some(format!(
                                "{} {} {:.1}s",
                                frames[i % frames.len()],
                                label,
                                start.elapsed().as_secs_f32()
                            ));
                        }
                        redraw_tui(None);
                    } else {
                        print!(
                            "\r{} {} {:.1}s",
                            cyan(frames[i % frames.len()]),
                            gray(&label),
                            start.elapsed().as_secs_f32()
                        );
                        let _ = std::io::stdout().flush();
                    }
                    i += 1;
                    std::thread::sleep(Duration::from_millis(90));
                }
                if tui_active() {
                    if let Ok(mut t) = TUI.lock() {
                        t.spinner = None;
                    }
                    redraw_tui(None);
                } else {
                    print!("\r\x1b[K");
                    let _ = std::io::stdout().flush();
                }
            }))
        } else {
            None
        };
        Spinner {
            stop,
            handle,
            start,
        }
    }
    pub fn stop(mut self) -> Duration {
        self.shutdown();
        self.start.elapsed()
    }
    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
impl Drop for Spinner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------- editor prompt: riwayat + autocomplete slash ----------
pub const SLASH_COMMANDS: &[&str] = &[
    "/new",
    "/status",
    "/model",
    "/stop",
    "/retry",
    "/logs",
    "/doctor",
    "/settings",
    "/skills",
    "/memory",
    "/cron",
    "/permissions",
    "/over",
    "/session",
    "/learn",
    "/browser",
    "/exit",
];
pub fn complete_slash(input: &str) -> Option<String> {
    if !input.starts_with('/') || input.contains(' ') {
        return None;
    }
    let matches: Vec<&&str> = SLASH_COMMANDS
        .iter()
        .filter(|c| c.starts_with(input))
        .collect();
    if matches.len() == 1 {
        return Some(matches[0].to_string());
    }
    if matches.is_empty() {
        return None;
    }
    // prefix bersama terpanjang
    let mut prefix = matches[0].to_string();
    for m in &matches[1..] {
        while !m.starts_with(&prefix) {
            prefix.pop();
        }
    }
    if prefix.len() > input.len() {
        Some(prefix)
    } else {
        None
    }
}
pub struct LineEditor {
    pub history: Vec<String>,
    ctrl_c_armed: bool,
    pub alt_screen: bool,
    /// Statusline terakhir (untuk digambar ulang saat SIGWINCH).
    pub status: String,
}

/// Aksi Ctrl-C di editor: pertama membatalkan baris / mengosongkan,
/// kedua beruntun di baris kosong keluar dari chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CtrlCAction {
    CancelLine,
    Exit,
}
pub fn ctrl_c_editor_action(buf_empty: bool, armed: bool) -> CtrlCAction {
    if buf_empty && armed {
        CtrlCAction::Exit
    } else {
        CtrlCAction::CancelLine
    }
}

/// Redraw editor: selama bracketed paste tidak redraw per karakter
/// (sekali di PasteEnd); paste tanpa bracket dideteksi dari input yang
/// masih mengantre di stdin, redraw ditunda sampai antrean habis.
pub fn should_redraw(paste: bool, paste_just_ended: bool, input_ready: bool) -> bool {
    if paste && !paste_just_ended {
        return false;
    }
    !input_ready
}
impl Default for LineEditor {
    fn default() -> Self {
        Self::new()
    }
}

impl LineEditor {
    pub fn new() -> Self {
        let mut history = Vec::new();
        if let Some(path) = history_path() {
            if let Ok(text) = std::fs::read_to_string(&path) {
                history = text
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(|l| l.to_string())
                    .collect();
                if history.len() > 500 {
                    history.drain(..history.len() - 500);
                }
            }
        }
        LineEditor {
            history,
            ctrl_c_armed: false,
            alt_screen: false,
            status: String::new(),
        }
    }
    fn save_history(&self) {
        if let Some(path) = history_path() {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let text = self
                .history
                .iter()
                .rev()
                .take(500)
                .rev()
                .cloned()
                .collect::<Vec<_>>()
                .join("\n");
            let _ = std::fs::write(&path, text + "\n");
            crate::util::set_mode(&path, 0o600);
        }
    }
    pub fn read_line(&mut self, prompt_str: &str) -> Option<String> {
        // Prompt tidak boleh mengandung newline: baris kosong dicetak sekali.
        let prompt_str = prompt_str.trim_start_matches('\n');
        if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
            print!("{}", prompt_str);
            let _ = std::io::stdout().flush();
            let mut s = String::new();
            return match std::io::stdin().read_line(&mut s) {
                Ok(0) => None,
                Ok(_) => Some(s.trim_end_matches(['\n', '\r']).to_string()),
                Err(_) => None,
            };
        }
        if !self.alt_screen {
            println!();
        }
        self.read_raw(prompt_str)
    }
    fn read_raw(&mut self, prompt_str: &str) -> Option<String> {
        let Some(_guard) = RawGuard::enter() else {
            print!("{}", prompt_str);
            let _ = std::io::stdout().flush();
            let mut s = String::new();
            return match std::io::stdin().read_line(&mut s) {
                Ok(0) => None,
                Ok(_) => Some(s.trim().to_string()),
                Err(_) => None,
            };
        };
        print!("\x1b[?2004h");
        let mut buf: Vec<char> = Vec::new();
        let mut cursor = 0usize;
        let mut hist_idx: Option<usize> = None;
        let mut saved = String::new();
        let mut prev_rows = 1usize;
        let alt = self.alt_screen;
        if alt {
            tui_set_status(&self.status);
        }
        let slash_sel = std::cell::Cell::new(0usize);
        let redraw = |buf: &[char], cursor: usize, prev_rows: &mut usize| {
            if alt {
                redraw_tui(Some((prompt_str, buf, cursor, slash_sel.get())));
                *prev_rows = 1;
                return;
            }
            let w = term_width();
            let text: String = buf
                .iter()
                .map(|c| match c {
                    '\n' => '⏎',
                    '\t' => ' ',
                    c => *c,
                })
                .collect();
            let total = visible_len(prompt_str) + visible_len(&text);
            let rows = (total / w) + 1;
            print!("\r");
            if *prev_rows > 1 {
                print!("\x1b[{}A", *prev_rows - 1);
            }
            print!("\x1b[J{}{}", prompt_str, text);
            // posisi kursor
            let cur = visible_len(prompt_str)
                + buf[..cursor].iter().map(|c| char_width(*c)).sum::<usize>();
            let cur_row = cur / w;
            let cur_col = cur % w;
            let end_row = total / w;
            if end_row > cur_row {
                print!("\x1b[{}A", end_row - cur_row);
            }
            print!("\r");
            if cur_col > 0 {
                print!("\x1b[{}C", cur_col);
            }
            let _ = std::io::stdout().flush();
            *prev_rows = rows;
        };
        redraw(&buf, cursor, &mut prev_rows);
        let mut lock = stdin_unbuffered();
        let mut paste = false;
        let result = loop {
            let Some(ev) = read_key(&mut lock) else {
                break None;
            };
            if ev != Key::CtrlC {
                self.ctrl_c_armed = false;
            }
            let paste_just_ended = ev == Key::PasteEnd;
            if ev == Key::Resize {
                // Geometri berubah: gambar ulang frame alt-screen +
                // statusline + prompt pada ukuran baru, buffer utuh.
                if self.alt_screen {
                    tui_set_status(&self.status);
                    print!("\x1b[2J");
                    let _ = std::io::stdout().flush();
                }
                prev_rows = 1;
                redraw(&buf, cursor, &mut prev_rows);
                continue;
            }
            match ev {
                Key::Enter if !paste => {
                    let cur: String = buf.iter().collect();
                    let matches = slash_matches(&cur);
                    let exact = SLASH_COMMANDS.contains(&cur.as_str());
                    if self.alt_screen && !matches.is_empty() && !exact {
                        // Enter pada awalan slash melengkapi pilihan list,
                        // bukan mengirim perintah setengah jadi.
                        let sel = slash_sel.get().min(matches.len() - 1);
                        buf = matches[sel].0.chars().collect();
                        cursor = buf.len();
                        redraw(&buf, cursor, &mut prev_rows);
                        continue;
                    }
                    if !self.alt_screen {
                        print!("\r\n");
                    }
                    let _ = std::io::stdout().flush();
                    break Some(cur);
                }
                Key::Enter => {
                    buf.insert(cursor, '\n');
                    cursor += 1;
                }
                Key::CtrlC => match ctrl_c_editor_action(buf.is_empty(), self.ctrl_c_armed) {
                    CtrlCAction::Exit => {
                        if !self.alt_screen {
                            print!("^C\r\n");
                        }
                        self.ctrl_c_armed = false;
                        break None;
                    }
                    CtrlCAction::CancelLine => {
                        if !self.alt_screen {
                            print!("^C\r\n");
                            if buf.is_empty() {
                                print!("Ctrl-C sekali lagi untuk keluar.\r\n");
                            }
                        }
                        self.ctrl_c_armed = true;
                        break Some(String::new());
                    }
                },
                Key::CtrlD => {
                    if buf.is_empty() {
                        print!("\r\n");
                        break None;
                    } else if cursor < buf.len() {
                        buf.remove(cursor);
                    }
                }
                Key::Backspace => {
                    slash_sel.set(0);
                    if cursor > 0 {
                        cursor -= 1;
                        buf.remove(cursor);
                    }
                }
                Key::Delete => {
                    if cursor < buf.len() {
                        buf.remove(cursor);
                    }
                }
                Key::Left => cursor = cursor.saturating_sub(1),
                Key::Right => cursor = (cursor + 1).min(buf.len()),
                Key::Home => cursor = 0,
                Key::End => cursor = buf.len(),
                Key::CtrlA => cursor = 0,
                Key::CtrlE => cursor = buf.len(),
                Key::CtrlU => {
                    buf.drain(..cursor);
                    cursor = 0;
                }
                Key::CtrlK => {
                    buf.truncate(cursor);
                }
                Key::CtrlW => {
                    while cursor > 0 && buf[cursor - 1] == ' ' {
                        cursor -= 1;
                        buf.remove(cursor);
                    }
                    while cursor > 0 && buf[cursor - 1] != ' ' {
                        cursor -= 1;
                        buf.remove(cursor);
                    }
                }
                Key::Up => {
                    let cur: String = buf.iter().collect();
                    let matches = slash_matches(&cur);
                    if self.alt_screen && !matches.is_empty() {
                        slash_sel.set(slash_sel.get().saturating_sub(1));
                    } else if !self.history.is_empty() {
                        let idx = match hist_idx {
                            None => {
                                saved = buf.iter().collect();
                                self.history.len() - 1
                            }
                            Some(0) => 0,
                            Some(i) => i - 1,
                        };
                        hist_idx = Some(idx);
                        buf = self.history[idx].chars().collect();
                        cursor = buf.len();
                    }
                }
                Key::Down => {
                    let cur: String = buf.iter().collect();
                    let matches = slash_matches(&cur);
                    if self.alt_screen && !matches.is_empty() {
                        slash_sel.set((slash_sel.get() + 1).min(matches.len() - 1));
                    } else if let Some(i) = hist_idx {
                        if i + 1 < self.history.len() {
                            hist_idx = Some(i + 1);
                            buf = self.history[i + 1].chars().collect();
                        } else {
                            hist_idx = None;
                            buf = saved.chars().collect();
                        }
                        cursor = buf.len();
                    }
                }
                Key::Tab => {
                    let cur: String = buf.iter().collect();
                    let matches = slash_matches(&cur);
                    if self.alt_screen && !matches.is_empty() {
                        let sel = slash_sel.get().min(matches.len() - 1);
                        buf = matches[sel].0.chars().collect();
                        cursor = buf.len();
                    } else if let Some(c) = complete_slash(&cur) {
                        buf = c.chars().collect();
                        cursor = buf.len();
                    } else if cur.starts_with('/') {
                        let opts: Vec<&&str> = SLASH_COMMANDS
                            .iter()
                            .filter(|c| c.starts_with(&cur))
                            .collect();
                        if !opts.is_empty() && !self.alt_screen {
                            print!(
                                "\r\n{}\r\n",
                                opts.iter().map(|c| **c).collect::<Vec<_>>().join("  ")
                            );
                            prev_rows = 1;
                        }
                    }
                }
                Key::PasteStart => paste = true,
                Key::PasteEnd => paste = false,
                Key::Char(c) => {
                    slash_sel.set(0);
                    buf.insert(cursor, c);
                    cursor += 1;
                    if !paste {
                        hist_idx = None;
                    }
                }
                Key::Escape | Key::Unknown | Key::Resize => {}
            }
            // Di TUI redraw tidak boleh tertunda antrean input: ketikan
            // yang tidak digambar ulang tampil sebagai echo di blank
            // bawah statusline (screenshot v1.4.3).
            if self.alt_screen || should_redraw(paste, paste_just_ended, stdin_ready(0)) {
                redraw(&buf, cursor, &mut prev_rows);
            }
        };
        print!("\x1b[?2004l");
        let _ = std::io::stdout().flush();
        if let Some(ref s) = result {
            let t = s.trim().replace('\n', " ");
            let t = t.trim();
            if !t.is_empty() && self.history.last().map(|h| h.as_str()) != Some(t) {
                self.history.push(t.to_string());
                self.save_history();
            }
        }
        result
    }
}
fn history_path() -> Option<std::path::PathBuf> {
    if let Ok(h) = std::env::var("NEKO_HOME") {
        if !h.is_empty() {
            return Some(std::path::PathBuf::from(h).join("history"));
        }
    }
    std::env::var("HOME")
        .ok()
        .map(|h| std::path::PathBuf::from(h).join(".nekoagent/history"))
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Termios {
    c_iflag: u32,
    c_oflag: u32,
    c_cflag: u32,
    c_lflag: u32,
    c_line: u8,
    c_cc: [u8; 32],
    c_ispeed: u32,
    c_ospeed: u32,
}
extern "C" {
    fn tcgetattr(fd: i32, t: *mut Termios) -> i32;
    fn tcsetattr(fd: i32, act: i32, t: *const Termios) -> i32;
    fn tcflush(fd: i32, action: i32) -> i32;
}

/// Bersihkan baris terminal berjalan sebelum mencetak pemberitahuan,
/// supaya sisa teks tidak menimpa baris baru ("halModel aktif: …").
pub fn clear_line() {
    if tui_active() {
        redraw_tui(None);
        return;
    }
    if std::io::stdout().is_terminal() {
        print!("\r\x1b[K");
        let _ = std::io::stdout().flush();
    }
}

// --- registry termios untuk handler sinyal ---
// Guard terluar mencatat keadaan terminal yang harus dipulihkan; handler
// Ctrl-C/SIGTERM di main memanggil restore_terminal() sebelum _exit,
// supaya proses yang dipaksa keluar tidak meninggalkan terminal raw /
// echo mati. Penyimpanan atomik agar aman dibaca dari handler sinyal.
use std::sync::atomic::AtomicUsize;
static TERM_DEPTH: AtomicUsize = AtomicUsize::new(0);
static TERM_SAVED: AtomicBool = AtomicBool::new(false);
static TERM_FIELDS: [std::sync::atomic::AtomicU32; 15] = [
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
    std::sync::atomic::AtomicU32::new(0),
];
fn termios_fields(t: &Termios) -> [u32; 15] {
    let mut f = [0u32; 15];
    f[0] = t.c_iflag;
    f[1] = t.c_oflag;
    f[2] = t.c_cflag;
    f[3] = t.c_lflag;
    f[4] = t.c_line as u32;
    for i in 0..8 {
        f[5 + i] = u32::from_le_bytes([
            t.c_cc[i * 4],
            t.c_cc[i * 4 + 1],
            t.c_cc[i * 4 + 2],
            t.c_cc[i * 4 + 3],
        ]);
    }
    f[13] = t.c_ispeed;
    f[14] = t.c_ospeed;
    f
}
fn termios_from_fields(f: [u32; 15]) -> Termios {
    let mut cc = [0u8; 32];
    for i in 0..8 {
        cc[i * 4..i * 4 + 4].copy_from_slice(&f[5 + i].to_le_bytes());
    }
    Termios {
        c_iflag: f[0],
        c_oflag: f[1],
        c_cflag: f[2],
        c_lflag: f[3],
        c_line: f[4] as u8,
        c_cc: cc,
        c_ispeed: f[13],
        c_ospeed: f[14],
    }
}
fn term_register(restore_to: &Termios) {
    if TERM_DEPTH.fetch_add(1, Ordering::SeqCst) == 0 {
        for (slot, v) in TERM_FIELDS.iter().zip(termios_fields(restore_to)) {
            slot.store(v, Ordering::SeqCst);
        }
        TERM_SAVED.store(true, Ordering::SeqCst);
    }
}
fn term_unregister() {
    if TERM_DEPTH.fetch_sub(1, Ordering::SeqCst) == 1 {
        TERM_SAVED.store(false, Ordering::SeqCst);
    }
}
/// Pulihkan terminal ke keadaan sebelum guard terluar. Aman dipanggil
/// dari handler sinyal (tcsetattr/write/isatty async-signal-safe).
pub fn restore_terminal() {
    if TERM_SAVED.load(Ordering::SeqCst) {
        let mut f = [0u32; 15];
        for (i, slot) in TERM_FIELDS.iter().enumerate() {
            f[i] = slot.load(Ordering::SeqCst);
        }
        let t = termios_from_fields(f);
        unsafe { tcsetattr(0, 0, &t) };
    }
    unsafe {
        if libc::isatty(1) == 1 {
            // Matikan bracketed paste + baris baru bersih.
            let msg = b"\x1b[?2004l\x1b[?7h\x1b[r\x1b[?1049l\r\n";
            libc::write(1, msg.as_ptr() as *const libc::c_void, msg.len());
        }
    }
}
fn blank_termios() -> Termios {
    Termios {
        c_iflag: 0,
        c_oflag: 0,
        c_cflag: 0,
        c_lflag: 0,
        c_line: 0,
        c_cc: [0; 32],
        c_ispeed: 0,
        c_ospeed: 0,
    }
}

/// Matikan echo stdin selama operasi blocking (turn chat, fetch/probe
/// model): ketikan user saat menunggu tidak mengotori output, dan antrean
/// input dibuang saat selesai agar tidak bocor ke prompt berikutnya.
/// ISIG tetap nyala, Ctrl-C tetap menginterupsi.
pub struct NoEchoGuard {
    orig: Option<Termios>,
    keep_queue: bool,
}
impl NoEchoGuard {
    pub fn enter() -> NoEchoGuard {
        Self::enter_inner(false)
    }
    /// Setup: antrean paste TIDAK dibuang, baris berikutnya yang sudah
    /// ter-paste tetap terbaca jalur input yang sama.
    pub fn enter_keep_queue() -> NoEchoGuard {
        Self::enter_inner(true)
    }
    fn enter_inner(keep_queue: bool) -> NoEchoGuard {
        if !std::io::stdin().is_terminal() {
            return NoEchoGuard {
                orig: None,
                keep_queue,
            };
        }
        let mut orig = blank_termios();
        if unsafe { tcgetattr(0, &mut orig) } != 0 {
            return NoEchoGuard {
                orig: None,
                keep_queue,
            };
        }
        term_register(&orig);
        let mut quiet = orig;
        quiet.c_lflag &= !0x0008; // ECHO mati, ICANON + ISIG tetap
        unsafe { tcsetattr(0, 0, &quiet) };
        NoEchoGuard {
            orig: Some(orig),
            keep_queue,
        }
    }
}
impl Drop for NoEchoGuard {
    fn drop(&mut self) {
        if let Some(orig) = self.orig {
            unsafe {
                if !self.keep_queue {
                    // Buang ketikan yang mengantre selama operasi blocking.
                    tcflush(0, 0); // TCIFLUSH
                }
                tcsetattr(0, 0, &orig);
            }
            term_unregister();
        }
    }
}

/// Nyalakan echo sementara di dalam NoEchoGuard (prompt approval),
/// kembalikan keadaan sebelumnya dan buang antrean sesudahnya.
pub struct EchoGuard {
    orig: Option<Termios>,
}
impl EchoGuard {
    pub fn enter() -> EchoGuard {
        if !std::io::stdin().is_terminal() {
            return EchoGuard { orig: None };
        }
        let mut orig = blank_termios();
        if unsafe { tcgetattr(0, &mut orig) } != 0 {
            return EchoGuard { orig: None };
        }
        term_register(&orig);
        let mut loud = orig;
        loud.c_lflag |= 0x0001 | 0x0008 | 0x0002; // ISIG + ECHO + ICANON
        unsafe {
            tcflush(0, 0);
            tcsetattr(0, 0, &loud);
        }
        EchoGuard { orig: Some(orig) }
    }
}
impl Drop for EchoGuard {
    fn drop(&mut self) {
        if let Some(orig) = self.orig {
            unsafe {
                tcflush(0, 0);
                tcsetattr(0, 0, &orig);
            }
            term_unregister();
        }
    }
}
pub struct RawGuard {
    orig: Termios,
}
impl RawGuard {
    pub fn enter() -> Option<RawGuard> {
        let mut orig = blank_termios();
        if unsafe { tcgetattr(0, &mut orig) } != 0 {
            return None;
        }
        // Pulihkan ke keadaan sane (echo+canonical+ISIG) walau terminal
        // masuk dalam keadaan raw rusak dari proses sebelumnya.
        let mut restore = orig;
        restore.c_lflag |= 0x0001 | 0x0002 | 0x0008; // ISIG|ICANON|ECHO
        restore.c_oflag |= 0x0001; // OPOST
        restore.c_iflag |= 0x0100; // ICRNL
        term_register(&restore);
        let mut raw = orig;
        // ISIG mati: Ctrl-C dibaca sebagai byte 3 dan ditangani editor/
        // picker sendiri (batal), bukan SIGINT yang _exit meninggalkan
        // terminal raw tanpa echo.
        raw.c_lflag &= !(0x0001 | 0x0002 | 0x0008 | 0x8000); // ISIG|ICANON|ECHO|IEXTEN
        raw.c_iflag &= !(0x0400 | 0x0100); // IXON|ICRNL
        raw.c_oflag &= !0x0001; // OPOST: \r\n ditulis eksplisit
        raw.c_cc[6] = 1; // VMIN
        raw.c_cc[5] = 0; // VTIME
        unsafe { tcsetattr(0, 0, &raw) };
        Some(RawGuard { orig: restore })
    }
}
impl Drop for RawGuard {
    fn drop(&mut self) {
        unsafe { tcsetattr(0, 0, &self.orig) };
        term_unregister();
    }
}

/// Stdin tanpa buffer userspace: StdinLock (BufReader) menelan paste
/// ke buffer-nya sehingga poll fd terlihat kosong, bracketed paste
/// tidak dikenali, dan redraw terjadi per karakter.
fn stdin_unbuffered() -> std::fs::File {
    use std::os::unix::io::FromRawFd;
    let fd = unsafe { libc::dup(0) };
    if fd < 0 {
        // Fallback: fd 0 langsung (jangan tutup dua kali tidak masalah
        // untuk sisa umur proses editor).
        return unsafe { std::fs::File::from_raw_fd(0) };
    }
    unsafe { std::fs::File::from_raw_fd(fd) }
}

/// Ada input mengantre di stdin? (poll, tidak memblokir lama)
pub fn stdin_ready(timeout_ms: i32) -> bool {
    let mut pfd = libc::pollfd {
        fd: 0,
        events: libc::POLLIN,
        revents: 0,
    };
    let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
    rc > 0 && (pfd.revents & libc::POLLIN) != 0
}
#[derive(PartialEq)]
enum Key {
    Enter,
    CtrlC,
    CtrlD,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Tab,
    CtrlA,
    CtrlE,
    CtrlU,
    CtrlK,
    CtrlW,
    PasteStart,
    PasteEnd,
    Resize,
    Escape,
    Char(char),
    Unknown,
}
fn read_key(lock: &mut impl Read) -> Option<Key> {
    let mut b = [0u8; 1];
    match lock.read(&mut b) {
        Ok(0) => return None,
        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
            // SIGWINCH (tanpa SA_RESTART) memutus read: bukan EOF.
            let _ = take_resize();
            return Some(Key::Resize);
        }
        Err(_) => return None,
        Ok(_) => {}
    }
    Some(match b[0] {
        b'\n' | b'\r' => Key::Enter,
        3 => Key::CtrlC,
        4 => Key::CtrlD,
        1 => Key::CtrlA,
        5 => Key::CtrlE,
        21 => Key::CtrlU,
        11 => Key::CtrlK,
        23 => Key::CtrlW,
        127 | 8 => Key::Backspace,
        b'\t' => Key::Tab,
        27 => {
            // Esc sendirian (picker batal) tidak boleh menggantung
            // menunggu byte berikutnya.
            if !stdin_ready(30) {
                return Some(Key::Escape);
            }
            let mut seq = [0u8; 1];
            if lock.read(&mut seq).is_err() {
                return Some(Key::Unknown);
            }
            if seq[0] == b'O' {
                let mut c = [0u8; 1];
                let _ = lock.read(&mut c);
                return Some(match c[0] {
                    b'H' => Key::Home,
                    b'F' => Key::End,
                    b'A' => Key::Up,
                    b'B' => Key::Down,
                    b'C' => Key::Right,
                    b'D' => Key::Left,
                    _ => Key::Unknown,
                });
            }
            if seq[0] != b'[' {
                return Some(Key::Unknown);
            }
            let mut params = String::new();
            loop {
                let mut c = [0u8; 1];
                if lock.read(&mut c).is_err() {
                    break;
                }
                if (0x40..=0x7e).contains(&c[0]) {
                    return Some(match (params.as_str(), c[0]) {
                        ("200", b'~') => Key::PasteStart,
                        ("201", b'~') => Key::PasteEnd,
                        ("3", b'~') => Key::Delete,
                        ("1", b'~') | ("7", b'~') => Key::Home,
                        ("4", b'~') | ("8", b'~') => Key::End,
                        (_, b'A') => Key::Up,
                        (_, b'B') => Key::Down,
                        (_, b'C') => Key::Right,
                        (_, b'D') => Key::Left,
                        (_, b'H') => Key::Home,
                        (_, b'F') => Key::End,
                        _ => Key::Unknown,
                    });
                }
                params.push(c[0] as char);
                if params.len() > 8 {
                    break;
                }
            }
            Key::Unknown
        }
        b if b >= 0x20 => {
            let mut bytes = vec![b];
            let need = if b >= 0xF0 {
                3
            } else if b >= 0xE0 {
                2
            } else if b >= 0xC0 {
                1
            } else {
                0
            };
            for _ in 0..need {
                let mut cb = [0u8; 1];
                if lock.read(&mut cb).is_ok() {
                    bytes.push(cb[0]);
                }
            }
            match std::str::from_utf8(&bytes) {
                Ok(s) => s.chars().next().map(Key::Char).unwrap_or(Key::Unknown),
                Err(_) => Key::Unknown,
            }
        }
        _ => Key::Unknown,
    })
}

/// Config khusus fetch daftar model: timeout pendek + tanpa retry,
/// supaya picker tidak menggantung menit-menitan di provider lambat.
/// Config asli tidak diubah.
pub fn model_fetch_cfg(p: &crate::config::ProviderCfg) -> crate::config::ProviderCfg {
    let mut c = p.clone();
    c.timeout_seconds = c.timeout_seconds.clamp(3, 8);
    c.max_retries = 0;
    c
}
/// Ambil daftar model dengan spinner + echo mati. Gagal/kosong adalah
/// urusan pemanggil: tawarkan ketik model manual.
pub fn fetch_models(
    p: &crate::config::ProviderCfg,
    api_key: Option<&str>,
) -> Result<Vec<String>, crate::types::ProviderError> {
    let cfg = model_fetch_cfg(p);
    let fetched = {
        let _quiet = NoEchoGuard::enter_keep_queue();
        let spinner = Spinner::start("mengambil daftar model");
        let r = crate::provider::list_models(&cfg, api_key, &[]);
        drop(spinner);
        r
    };
    clear_line();
    fetched
}

/// Satu baris picker. Tanpa klaim kemampuan: daftar model dari provider
/// tidak membuktikan tool-calling model itu (probe yang membuktikan).
pub fn model_picker_line(selected: bool, display: &str, active: bool, width: usize) -> String {
    let aktif = if active { "  aktif" } else { "" };
    let room = width.saturating_sub(2 + visible_len(aktif)).max(1);
    format!(
        "{} {}{}",
        if selected { ">" } else { " " },
        ellipsize(display, room),
        aktif
    )
}

/// Pilih model: ketik untuk cari, panah pilih, Enter pakai, Esc batal.
/// Non-TTY: terima nomor/nama/filter dari satu baris.
pub fn pick_model(models: &[String], current: &str, profile: &str) -> Option<String> {
    if models.is_empty() {
        return None;
    }
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        for (i, m) in models.iter().take(20).enumerate() {
            println!(
                "  {}. {}{}",
                i + 1,
                display_model(profile, m),
                if m == current { " (aktif)" } else { "" }
            );
        }
        if models.len() > 20 {
            println!("  … {} model lain, ketik nama/filter", models.len() - 20);
        }
        print!("Pilih model utama: ");
        let _ = std::io::stdout().flush();
        let s = read_line_unbuffered()?;
        let v = s.trim();
        if v.is_empty() {
            return if current.is_empty() {
                Some(models[0].clone())
            } else {
                Some(current.to_string())
            };
        }
        if let Ok(n) = v.parse::<usize>() {
            if n >= 1 && n <= models.len() {
                return Some(models[n - 1].clone());
            }
        }
        if let Some(m) = models.iter().find(|m| m.as_str() == v) {
            return Some(m.clone());
        }
        let hits: Vec<&String> = models
            .iter()
            .filter(|m| m.to_lowercase().contains(&v.to_lowercase()))
            .collect();
        if hits.len() == 1 {
            return Some(hits[0].clone());
        }
        return Some(v.to_string());
    }
    let _guard = RawGuard::enter()?;
    let mut query = String::new();
    let mut sel = models.iter().position(|m| m == current).unwrap_or(0);
    let mut prev_lines = 0usize;
    let mut lock = stdin_unbuffered();
    loop {
        let hits: Vec<usize> = models
            .iter()
            .enumerate()
            .filter(|(_, m)| query.is_empty() || m.to_lowercase().contains(&query.to_lowercase()))
            .map(|(i, _)| i)
            .collect();
        if sel >= hits.len() {
            sel = hits.len().saturating_sub(1);
        }
        let mut out = String::new();
        if prev_lines > 0 {
            out.push_str(&format!("\x1b[{}A", prev_lines));
        }
        out.push_str("\x1b[J");
        out.push_str(&format!(
            "{}\r\n",
            cyan(&ellipsize(&format!("Cari: {}", query), term_width()))
        ));
        let start = sel.saturating_sub(3);
        for (row, &mi) in hits.iter().enumerate().skip(start).take(8) {
            let m = &models[mi];
            let line = model_picker_line(
                row == sel,
                &display_model(profile, m),
                m == current,
                term_width(),
            );
            out.push_str(&format!(
                "{}\r\n",
                if row == sel { green(&line) } else { line }
            ));
        }
        if hits.is_empty() {
            out.push_str("  tidak ada model cocok\r\n");
        }
        out.push_str(&format!(
            "{}\r\n",
            gray(&ellipsize(
                &format!(
                    "{} model · ketik cari · ↑↓ pilih · Enter pakai · Esc batal",
                    models.len()
                ),
                term_width(),
            ))
        ));
        if tui_active() {
            // Picker sebagai overlay frame, bukan cetakan bebas yang
            // menimpa prompt/statusline.
            let mut lines: Vec<String> = vec![cyan(&ellipsize(
                &format!("Cari model: {}", query),
                term_width(),
            ))];
            let start = sel.saturating_sub(3);
            for (row, &mi) in hits.iter().enumerate().skip(start).take(6) {
                let m = &models[mi];
                let line = model_picker_line(
                    row == sel,
                    &display_model(profile, m),
                    m == current,
                    term_width(),
                );
                lines.push(if row == sel { green(&line) } else { line });
            }
            if hits.is_empty() {
                lines.push("  tidak ada model cocok".to_string());
            }
            lines.push(gray(&ellipsize(
                &format!(
                    "{} model · ketik cari · ↑↓ pilih · Enter pakai · Esc batal",
                    models.len()
                ),
                term_width(),
            )));
            tui_set_overlay(lines);
        } else {
            print!("{}", out);
            let _ = std::io::stdout().flush();
        }
        prev_lines = 2 + hits.len().clamp(1, 8);
        let ev = read_key(&mut lock)?;
        if ev == Key::Resize {
            prev_lines = 1;
            continue;
        }
        match ev {
            Key::Enter => {
                if let Some(&mi) = hits.get(sel) {
                    if tui_active() {
                        tui_clear_overlay();
                        redraw_tui(None);
                    } else {
                        print!("\r\n");
                    }
                    return Some(models[mi].clone());
                }
            }
            Key::Up => sel = sel.saturating_sub(1),
            Key::Down => sel = (sel + 1).min(hits.len().saturating_sub(1)),
            Key::Backspace => {
                query.pop();
                sel = 0;
            }
            Key::CtrlC | Key::Escape => {
                if tui_active() {
                    tui_clear_overlay();
                    redraw_tui(None);
                } else {
                    print!("\r\n");
                }
                return None;
            }
            Key::Char(c) => {
                query.push(c);
                sel = 0;
            }
            Key::Unknown => {}
            _ => {}
        }
    }
}

/// Baca satu baris dari reader apa adanya (byte demi byte, tanpa buffer
/// userspace yang menelan paste): paste multi-baris terbaca berurutan
/// oleh jalur yang sama, tidak menggantung menunggu input baru.
pub fn read_line_from(r: &mut impl Read) -> Option<String> {
    let mut buf: Vec<u8> = Vec::new();
    let mut b = [0u8; 1];
    loop {
        match r.read(&mut b) {
            Ok(0) => {
                if buf.is_empty() {
                    return None;
                }
                break;
            }
            Ok(_) => {
                if b[0] == b'\n' {
                    break;
                }
                buf.push(b[0]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                // SIGWINCH di tengah baris bukan EOF: lanjut membaca.
                let _ = take_resize();
                continue;
            }
            Err(_) => {
                if buf.is_empty() {
                    return None;
                }
                break;
            }
        }
    }
    Some(
        String::from_utf8_lossy(&buf)
            .trim_end_matches('\r')
            .to_string(),
    )
}
/// Satu jalur input interaktif: fd stdin langsung tanpa BufReader.
/// Setup, picker, approval, dan editor semua membaca dari fd yang sama
/// tanpa buffer tersembunyi yang menelan paste satu sama lain.
pub fn read_line_unbuffered() -> Option<String> {
    let mut f = stdin_unbuffered();
    read_line_from(&mut f)
}

pub fn term_size() -> (usize, usize) {
    #[repr(C)]
    struct Winsize {
        ws_row: u16,
        ws_col: u16,
        ws_xpixel: u16,
        ws_ypixel: u16,
    }
    for fd in [libc::STDOUT_FILENO, libc::STDIN_FILENO, libc::STDERR_FILENO] {
        let mut ws = Winsize {
            ws_row: 0,
            ws_col: 0,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let rc = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) };
        if rc == 0 && ws.ws_col > 0 && ws.ws_row > 0 {
            return (ws.ws_col as usize, ws.ws_row as usize);
        }
    }
    (term_width(), 24)
}

/// Statusline Header D (acuan design/header-D-statusline.png): dua baris
/// di bawah prompt. Baris 1: NEKO vX.Y.Z pink + model cyan. Baris 2:
/// sesi · baterai · token · penanda /over amber bila aktif.
/// NO_COLOR/non-TTY: tanpa escape. Lebar sempit: dipotong per baris.
#[allow(clippy::too_many_arguments)]
pub fn statusline(
    version: &str,
    model: &str,
    gateway_mode: &str,
    battery: Option<u32>,
    session: &str,
    tokens: Option<u64>,
    over: bool,
    width: usize,
) -> String {
    let w = width.max(10);
    let _ = gateway_mode; // mode gateway tidak ditampilkan (Jack)
    let model = sanitize_external(model);
    let left = format!("NEKO v{}", version);
    let line1_plain = if visible_len(&left) + 2 + visible_len(&model) <= w {
        format!("{}  {}", left, model)
    } else {
        ellipsize(&format!("{}  {}", left, model), w)
    };
    let line1 = if color_enabled() {
        // warnai NEKO+versi pink, model cyan, sisanya apa adanya
        let t = theme();
        match line1_plain.split_once("  ") {
            Some((a, b)) => format!(
                "{}  {}",
                rgb(t.primary, a, true),
                rgb(t.secondary, b, false)
            ),
            None => rgb(t.primary, &line1_plain, true),
        }
    } else {
        line1_plain
    };
    let mut parts = vec![sanitize_external(session)];
    if let Some(b) = battery {
        parts.push(format!("{}%", b));
    }
    if let Some(tk) = tokens {
        parts.push(if tk >= 1000 {
            format!("{}k tok", tk / 1000)
        } else {
            format!("{} tok", tk)
        });
    }
    if over {
        parts.push("/over".to_string());
    }
    let mut line2_plain = parts.join(" · ");
    if visible_len(&line2_plain) > w {
        // /over tidak boleh hilang terpotong: dahulukan penanda itu.
        if over {
            let base = ellipsize(
                &parts[..parts.len() - 1].join(" · "),
                w.saturating_sub(8).max(1),
            );
            line2_plain = format!("{} · /over", base.trim_end_matches('…'));
            if visible_len(&line2_plain) > w {
                line2_plain = ellipsize(&line2_plain, w);
            }
        } else {
            line2_plain = ellipsize(&line2_plain, w);
        }
    }
    let line2 = if color_enabled() {
        if over {
            match line2_plain.rsplit_once("/over") {
                Some((a, b)) => format!("{}{}{}", gray(a), amber("/over"), b),
                None => gray(&line2_plain),
            }
        } else {
            gray(&line2_plain)
        }
    } else {
        line2_plain
    };
    format!("{}\n{}", line1, line2)
}

// ---------- TUI frame renderer (pemilik transkrip) ----------
// Frame lama digambar absolut sementara transkrip dicetak bebas ke
// scroll region. Resize/keyboard di Termux membuat frame lama masuk
// transkrip dan tercetak berulang tiap turn. Renderer ini memiliki
// transkrip di memori dan menggambar ulang frame utuh tiap perubahan:
// header sekali di atas, transkrip scroll di tengah, prompt di atas
// statusline tetap di bawah. Tidak ada scroll region.
pub struct TuiState {
    pub active: bool,
    pub transcript: Vec<String>,
    pub partial: bool,
    pub status: String,
    pub spinner: Option<String>,
    pub overlay: Vec<String>,
}
static TUI: std::sync::Mutex<TuiState> = std::sync::Mutex::new(TuiState {
    active: false,
    transcript: Vec::new(),
    partial: false,
    status: String::new(),
    spinner: None,
    overlay: Vec::new(),
});
pub fn tui_active() -> bool {
    TUI.lock().map(|t| t.active).unwrap_or(false)
}
pub fn tui_set_status(status: &str) {
    if let Ok(mut t) = TUI.lock() {
        t.status = status.to_string();
    }
}
pub fn tui_status() -> String {
    TUI.lock().map(|t| t.status.clone()).unwrap_or_default()
}
pub fn tui_set_overlay(lines: Vec<String>) {
    if let Ok(mut t) = TUI.lock() {
        t.overlay = lines;
    }
    redraw_tui(None);
}
pub fn tui_clear_overlay() {
    if let Ok(mut t) = TUI.lock() {
        t.overlay.clear();
    }
}
fn tui_append(text: &str, newline: bool) {
    if let Ok(mut t) = TUI.lock() {
        let mut first = true;
        for part in text.split('\n') {
            if first && t.partial {
                if let Some(last) = t.transcript.last_mut() {
                    last.push_str(part);
                } else {
                    t.transcript.push(part.to_string());
                }
            } else {
                t.transcript.push(part.to_string());
            }
            first = false;
            t.partial = true;
        }
        if newline {
            t.partial = false;
        }
        if t.transcript.len() > 800 {
            let drop = t.transcript.len() - 800;
            t.transcript.drain(..drop);
        }
    }
}
/// Cetak satu baris/blok ke transkrip TUI, atau stdout biasa di luar TUI.
pub fn out_line(s: String) {
    if tui_active() {
        tui_append(&s, true);
        redraw_tui(None);
    } else {
        println!("{}", s);
    }
}
/// Cetak potongan streaming tanpa newline penutup.
pub fn out_str(s: &str) {
    if tui_active() {
        if !s.is_empty() {
            tui_append(s, false);
            redraw_tui(None);
        }
    } else {
        print!("{}", s);
        let _ = std::io::stdout().flush();
    }
}
#[macro_export]
macro_rules! outln {
    () => { $crate::ui::out_line(String::new()) };
    ($($t:tt)*) => { $crate::ui::out_line(format!($($t)*)) };
}
#[macro_export]
macro_rules! out {
    ($($t:tt)*) => { $crate::ui::out_str(&format!($($t)*)) };
}

pub const SLASH_INFO: &[(&str, &str)] = &[
    ("/new", "sesi baru"),
    ("/status", "status agent"),
    ("/model", "pilih model"),
    ("/stop", "hentikan tugas"),
    ("/retry", "ulang tugas terakhir"),
    ("/logs", "log error"),
    ("/doctor", "cek kesehatan"),
    ("/settings", "pengaturan"),
    ("/skills", "daftar skill"),
    ("/memory", "memori"),
    ("/cron", "jadwal"),
    ("/permissions", "izin selamanya"),
    ("/over", "tanpa minta izin"),
    ("/session", "daftar/pindah sesi"),
    ("/learn", "pelajari tugas terakhir"),
    ("/browser", "browser resume"),
    ("/exit", "keluar"),
];
/// Perintah yang cocok dengan awalan yang sedang diketik ("/" = semua).
pub fn slash_matches(input: &str) -> Vec<(&'static str, &'static str)> {
    if !input.starts_with('/') || input.contains(' ') {
        return Vec::new();
    }
    SLASH_INFO
        .iter()
        .copied()
        .filter(|(c, _)| c.starts_with(input))
        .collect()
}
fn wrap_ansi_line(s: &str, width: usize) -> Vec<String> {
    if visible_len(s) <= width {
        return vec![s.to_string()];
    }
    // Pecah per kata bila bisa; token panjang dipecah paksa per sel.
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in s.split(' ') {
        if visible_len(word) > width {
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
            }
            let mut rest = word;
            while visible_len(rest) > width {
                // potong width sel pertama, sadar ANSI lewat clip tanpa elipsis
                let mut used = 0usize;
                let mut cut = rest.len();
                let mut chars = rest.char_indices().peekable();
                while let Some((i, c)) = chars.next() {
                    if c == '\x1b' {
                        for (_, n) in chars.by_ref() {
                            if ('\x40'..='\x7e').contains(&n) {
                                break;
                            }
                        }
                        continue;
                    }
                    if used + char_width(c) > width {
                        cut = i;
                        break;
                    }
                    used += char_width(c);
                }
                lines.push(rest[..cut].to_string());
                rest = &rest[cut..];
            }
            cur = rest.to_string();
        } else if cur.is_empty() {
            cur = word.to_string();
        } else if visible_len(&cur) + 1 + visible_len(word) <= width {
            cur.push(' ');
            cur.push_str(word);
        } else {
            lines.push(cur);
            cur = word.to_string();
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}
/// Bangun frame utuh. Murni untuk test: header tepat sekali, prompt di
/// atas statusline tetap bawah, list slash di atas pemisah prompt.
#[allow(clippy::too_many_arguments)]
pub fn frame_lines(
    rows: usize,
    width: usize,
    transcript: &[String],
    status: &str,
    prompt_line: &str,
    slash: &[(&str, &str)],
    slash_sel: usize,
    spinner: Option<&str>,
    overlay: &[String],
) -> String {
    let rows = rows.max(10);
    let w = width.max(10);
    let title = " NEKO AGENT ";
    let dashes = w.saturating_sub(visible_len(title) + 2);
    let header = gray(&ellipsize(&format!("──{}{}", title, "─".repeat(dashes)), w));
    let sep = gray(&"─".repeat(w));
    let mut sl = status.lines();
    let s1 = sl.next().unwrap_or("");
    let s2 = sl.next().unwrap_or("");
    // Baris tetap bawah: sep, prompt, sep, status1, status2 = 5.
    let fixed = 6usize; // header + 5 bawah
    let mut extra: Vec<String> = Vec::new();
    if !overlay.is_empty() {
        extra = overlay.iter().take(8).cloned().collect();
    } else if !slash.is_empty() {
        let show = slash.len().min(6);
        let start = slash_sel.saturating_sub(show - 1).min(slash.len() - show);
        for (i, (cmd, desc)) in slash.iter().enumerate().skip(start).take(show) {
            let line = format!("{}  {}", cmd, desc);
            extra.push(if i == slash_sel {
                green(&format!("› {}", ellipsize(&line, w.saturating_sub(2))))
            } else {
                gray(&format!("  {}", ellipsize(&line, w.saturating_sub(2))))
            });
        }
    }
    if let Some(sp) = spinner {
        extra.push(cyan(&ellipsize(sp, w)));
    }
    let room = rows.saturating_sub(fixed + extra.len()).max(1);
    let mut wrapped: Vec<String> = Vec::new();
    for line in transcript {
        wrapped.extend(wrap_ansi_line(line, w));
    }
    let tail: Vec<&String> = wrapped.iter().rev().take(room).collect();
    let mut out = String::from("\x1b[H");
    let mut row = 1usize;
    let put = |out: &mut String, row: usize, content: &str| {
        out.push_str(&format!(
            "\x1b[{};1H\x1b[K{}",
            row,
            clip_ansi(content, w.saturating_sub(1).max(1))
        ));
    };
    put(&mut out, row, &header);
    row += 1;
    let blank = room - tail.len();
    for _ in 0..blank {
        put(&mut out, row, "");
        row += 1;
    }
    for line in tail.iter().rev() {
        put(&mut out, row, line);
        row += 1;
    }
    for line in &extra {
        put(&mut out, row, line);
        row += 1;
    }
    put(&mut out, rows - 4, &sep);
    put(&mut out, rows - 3, prompt_line);
    put(&mut out, rows - 2, &sep);
    put(&mut out, rows - 1, s1);
    put(&mut out, rows, s2);
    out
}
/// Gambar ulang frame. editor = (prompt, buffer, kursor, pilihan slash).
pub fn redraw_tui(editor: Option<(&str, &[char], usize, usize)>) {
    let (w, rows) = term_size();
    static LAST_SIZE: std::sync::Mutex<(usize, usize)> = std::sync::Mutex::new((0, 0));
    if let Ok(mut last) = LAST_SIZE.lock() {
        if *last != (0, 0) && *last != (w, rows) {
            // Ukuran berubah (keyboard Termux): sisa frame lama di
            // luar geometri baru harus dibersihkan, bukan ditinggal.
            print!("\x1b[2J");
        }
        *last = (w, rows);
    }
    let (transcript, status, spinner, overlay) = match TUI.lock() {
        Ok(t) => {
            if !t.active {
                return;
            }
            (
                t.transcript.clone(),
                t.status.clone(),
                t.spinner.clone(),
                t.overlay.clone(),
            )
        }
        Err(_) => return,
    };
    let (prompt_line, slash, sel, cursor_col) = match editor {
        Some((prompt_str, buf, cursor, sel)) => {
            let text: String = buf
                .iter()
                .map(|c| if *c == '\n' { '⏎' } else { *c })
                .collect();
            let slash = slash_matches(&text);
            let prompt_w = visible_len(prompt_str);
            let avail = w.saturating_sub(prompt_w).max(1);
            let chars: Vec<char> = text.chars().collect();
            let cur_w: usize = chars[..cursor.min(chars.len())]
                .iter()
                .map(|c| char_width(*c))
                .sum();
            let mut start = 0usize;
            let mut start_w = 0usize;
            while cur_w - start_w >= avail && start < chars.len() {
                start_w += char_width(chars[start]);
                start += 1;
            }
            let shown: String = chars[start..].iter().collect();
            (
                format!("{}{}", prompt_str, ellipsize(&shown, avail)),
                slash,
                sel,
                prompt_w + (cur_w - start_w) + 1,
            )
        }
        None => (prompt(), Vec::new(), 0, visible_len(&prompt()) + 1),
    };
    let frame = frame_lines(
        rows,
        w,
        &transcript,
        &status,
        &prompt_line,
        &slash,
        sel,
        spinner.as_deref(),
        &overlay,
    );
    print!("{}\x1b[{};{}H", frame, rows.max(10) - 3, cursor_col.min(w));
    let _ = std::io::stdout().flush();
}

/// Masuk TUI full-screen: alternate screen (riwayat shell utuh, kembali
/// saat keluar), garis atas penanda NEKO AGENT, area scroll chat di
/// tengah (baris 2..rows-4), garis pemisah + prompt + statusline 2 baris
/// tetap di bawah. rows minimal 8 agar geometri masuk akal.
pub fn alt_screen_enter(rows: usize) -> String {
    let rows = rows.max(8);
    let w = term_width();
    let title = " NEKO AGENT ";
    let dashes = w.saturating_sub(visible_len(title) + 2);
    let top = format!("──{}{}", title, "─".repeat(dashes));
    let _ = (rows, top);
    // ?7l: autowrap mati selama TUI, baris selebar layar tidak bisa
    // wrap+scroll menggeser frame. Dipulihkan saat keluar.
    "\x1b[?1049h\x1b[?7l\x1b[2J\x1b[H".to_string()
}
pub fn alt_screen_exit() -> String {
    // reset scroll region, keluar alternate screen: riwayat shell kembali
    "\x1b[?7h\x1b[r\x1b[?1049l".to_string()
}
pub struct AltScreen {
    active: bool,
}
impl AltScreen {
    pub fn enter() -> AltScreen {
        if std::io::stdout().is_terminal() && std::io::stdin().is_terminal() {
            let (_, rows) = term_size();
            if rows >= 8 {
                print!("{}", alt_screen_enter(rows));
                if let Ok(mut t) = TUI.lock() {
                    t.active = true;
                    t.transcript.clear();
                    t.partial = false;
                    t.spinner = None;
                    t.overlay.clear();
                }
                redraw_tui(None);
                return AltScreen { active: true };
            }
        }
        AltScreen { active: false }
    }
    pub fn active(&self) -> bool {
        self.active
    }
    /// Kursor ke baris prompt tetap (di atas statusline, dipisah garis).
    pub fn goto_prompt(&self) {
        if self.active {
            redraw_tui(None);
        }
    }
    /// Kursor kembali ke dasar area scroll chat.
    pub fn goto_scroll_bottom(&self) {
        if self.active {
            redraw_tui(None);
        }
    }
    /// Gambar ulang frame bila SIGWINCH tercatat; true bila digambar.
    pub fn redraw_if_resized(&self, prompt_str: &str, status: &str) -> bool {
        if self.active && take_resize() {
            let _ = prompt_str;
            tui_set_status(status);
            print!("\x1b[2J");
            redraw_tui(None);
            return true;
        }
        false
    }
    pub fn draw(&self, prompt_str: &str, status: &str) {
        if self.active {
            let _ = prompt_str;
            tui_set_status(status);
            redraw_tui(None);
        }
    }
}
impl Drop for AltScreen {
    fn drop(&mut self) {
        if self.active {
            if let Ok(mut t) = TUI.lock() {
                t.active = false;
                t.spinner = None;
                t.overlay.clear();
            }
            print!("{}", alt_screen_exit());
            let _ = std::io::stdout().flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn banner_dan_pill() {
        let h = header("1.1.0", "model-x", "mixed", Some(80), "utama", None);
        assert!(h.contains("model-x"));
        assert!(!h.contains("Campuran"), "mode gateway tidak ditampilkan");
        assert!(h.contains("v1.1.0"));
        assert!(h.contains("NEKO"));
    }
    #[test]
    fn markdown_render() {
        let out =
            render_markdown("# Judul\n- satu\n**tebal** dan `kode`\n```rust\nfn main() {}\n```");
        assert!(out.contains("Judul"));
        assert!(out.contains("satu"));
        assert!(out.contains("fn main()"));
    }
    #[test]
    fn diff_warna_tanpa_warna_tetap_terbaca() {
        let out = render_diff("+baru\n-lama\n@@ -1 +1 @@");
        assert!(out.contains("+baru") && out.contains("-lama"));
    }
    #[test]
    fn autocomplete_slash() {
        assert_eq!(complete_slash("/mo").as_deref(), Some("/model"));
        assert_eq!(complete_slash("/s"), None);
        assert_eq!(complete_slash("halo"), None);
    }
    #[test]
    fn error_box_ikon_tunggal_dan_bingkai_rata() {
        // Reproduksi screenshot v1.2.0: pesan provider sudah berikon ⚠,
        // kotak menambah ✗ jadi dobel dan bingkai meleset.
        let out = error_box(
            "PROVIDER_HTTP_404",
            "trace-x",
            None,
            "⚠ HTTP 404: Custom provider openrouter nonaktif",
        );
        let plain: String = {
            let mut s = String::new();
            let mut esc = false;
            for c in out.chars() {
                if esc {
                    if c == 'm' {
                        esc = false;
                    }
                    continue;
                }
                if c == '\x1b' {
                    esc = true;
                    continue;
                }
                s.push(c);
            }
            s
        };
        assert_eq!(plain.matches('✗').count(), 1, "ikon dobel: {}", plain);
        assert!(!plain.contains('⚠'), "ikon sisa: {}", plain);
        let box_lines: Vec<&str> = plain
            .lines()
            .filter(|l| l.starts_with('╭') || l.starts_with('│') || l.starts_with('╰'))
            .collect();
        assert!(box_lines.len() >= 2, "kotak tidak utuh: {}", plain);
        let w = visible_len(box_lines[0]);
        for l in &box_lines {
            assert_eq!(visible_len(l), w, "bingkai meleset: {:?}", box_lines);
        }
    }
    #[test]
    fn streaming_token_menyusun_kalimat_utuh() {
        // Reproduksi screenshot: potongan streaming tidak boleh jadi
        // baris sendiri-sendiri; token menyusun kalimat dan tampil
        // progresif sebelum baris selesai.
        let mut md = MarkdownStream::with_width(72);
        let mut out = String::new();
        for chunk in ["Halo", " dunia", "!", " Apa", " kabar", "?"] {
            out.push_str(&md.push(chunk));
        }
        assert!(
            out.contains("Halo"),
            "tidak progresif, semua ditahan: {:?}",
            out
        );
        out.push_str(&md.finish());
        assert_eq!(out, "Halo dunia! Apa kabar?\n");
    }
    #[test]
    fn streaming_wrap_tidak_memecah_per_chunk() {
        let mut md = MarkdownStream::with_width(20);
        let mut out = String::new();
        for chunk in [
            "satu ", "dua ", "tiga ", "empat ", "lima ", "enam ", "tujuh",
        ] {
            out.push_str(&md.push(chunk));
        }
        out.push_str(&md.finish());
        for line in out.lines() {
            assert!(visible_len(line) <= 20, "baris kepanjangan: {:?}", out);
        }
        assert_eq!(
            out.split_whitespace().collect::<Vec<_>>(),
            vec!["satu", "dua", "tiga", "empat", "lima", "enam", "tujuh"]
        );
        assert!(out.lines().count() < 7, "per chunk jadi baris: {:?}", out);
    }
    #[test]
    fn nama_model_tanpa_prefix_profil() {
        assert_eq!(
            display_model("lokal", "lokal/~recursive/flint-latest:free"),
            "~recursive/flint-latest:free"
        );
        assert_eq!(
            display_model("utama", "deepseek/deepseek-v3"),
            "deepseek/deepseek-v3"
        );
        assert_eq!(display_model("lokal", "lokal"), "lokal");
    }
    #[test]
    fn approval_tiga_pilihan() {
        let b = approval_box("rm -rf x", "tinggi");
        assert!(b.contains("Sekali"));
        assert!(b.contains("Selamanya"));
        assert!(b.contains("Tolak"));
    }
    #[test]
    fn lebar_di_bawah_30_dihormati() {
        // Reproduksi: ws_col 24 dulu diganti 72 -> semua baris meluber.
        assert_eq!(term_width_from(Some(24), None), 24);
        assert_eq!(term_width_from(Some(20), Some(80)), 20);
        assert_eq!(term_width_from(None, Some(24)), 24);
        assert_eq!(term_width_from(Some(0), Some(0)), 72);
        assert_eq!(term_width_from(Some(200), None), 100);
        for line in wrap("kata yang sangatpanjangsekali untuk layar sempit", 24, "  ").lines() {
            assert!(visible_len(line) <= 24, "meluber: {:?}", line);
        }
        let b = boxed_width(
            "⚠ Perlu persetujuan",
            &["isi kotak yang panjang sekali".into()],
            amber,
            20,
        );
        for line in b.lines() {
            assert_eq!(visible_len(line), 20, "kotak meleset di lebar 20: {:?}", b);
        }
        let mut md = MarkdownStream::with_width(20);
        let mut out = md.push("# Judul yang panjang sekali\n- item daftar yang panjang sekali\n| tabel | panjang sekali |\n```\nbaris kode yang panjang sekali\n```\n");
        out.push_str(&md.finish());
        for line in out.lines() {
            assert!(visible_len(line) <= 20, "markdown meluber: {:?}", out);
        }
    }
    #[test]
    fn paste_redraw_sekali_dan_ctrl_c_kedua_keluar() {
        assert!(
            !should_redraw(true, false, false),
            "redraw per karakter paste"
        );
        assert!(
            should_redraw(false, true, false),
            "redraw sekali di akhir paste"
        );
        assert!(
            !should_redraw(false, false, true),
            "antrean paste tanpa bracket"
        );
        assert!(should_redraw(false, false, false));
        assert_eq!(ctrl_c_editor_action(false, false), CtrlCAction::CancelLine);
        assert_eq!(ctrl_c_editor_action(true, false), CtrlCAction::CancelLine);
        assert_eq!(ctrl_c_editor_action(true, true), CtrlCAction::Exit);
        assert_eq!(ctrl_c_editor_action(false, true), CtrlCAction::CancelLine);
    }
    #[test]
    fn termios_registry_roundtrip() {
        let mut t = blank_termios();
        t.c_iflag = 0x1234;
        t.c_lflag = 0x8a3b;
        t.c_cc[6] = 1;
        t.c_cc[31] = 0xff;
        t.c_ospeed = 38400;
        let back = termios_from_fields(termios_fields(&t));
        assert_eq!(back.c_iflag, t.c_iflag);
        assert_eq!(back.c_lflag, t.c_lflag);
        assert_eq!(back.c_cc, t.c_cc);
        assert_eq!(back.c_ospeed, t.c_ospeed);
    }
    #[test]
    fn picker_tanpa_klaim_tool_dan_fetch_timeout_pendek() {
        let line = model_picker_line(true, "model-x", true, 24);
        assert!(!line.contains("tool"), "klaim tool palsu: {}", line);
        assert!(visible_len(&line) <= 24);
        let p = crate::config::ProviderCfg {
            timeout_seconds: 180,
            max_retries: 2,
            ..Default::default()
        };
        let c = model_fetch_cfg(&p);
        assert!(
            c.timeout_seconds <= 8,
            "fetch model menggantung: {}",
            c.timeout_seconds
        );
        assert_eq!(c.max_retries, 0);
        assert_eq!(p.timeout_seconds, 180, "config asli ikut berubah");
    }
    #[test]
    fn approval_ringkas_tanpa_boilerplate() {
        let action = format!(
            "Jalankan perintah\nTool: bash\nperintah persis:\n{}\n(Rahasia di dalam aksi disamarkan; hash persetujuan mencakup aksi utuh.)",
            "echo halo; ".repeat(200)
        );
        let out = compact_approval(&action, 500);
        assert!(
            out.chars().count() <= 560,
            "tidak ringkas: {}",
            out.chars().count()
        );
        assert!(!out.contains("Rahasia di dalam aksi"));
        assert!(
            out.contains("tidak ditampilkan"),
            "pemotongan diam-diam: {}",
            out
        );
        assert!(out.contains("Jalankan perintah"));
    }
    #[test]
    fn kotak_approval_path_panjang_tidak_meluber() {
        let b = approval_box(
            "bash (destruktif): rm -rf /data/data/com.termux/files/home/.nekoagent/skills/pelajaran-tai && ls -la /data/data/com.termux/files/home/.nekoagent/skills/",
            "tinggi",
        );
        for line in b.lines() {
            assert!(
                visible_len(line) <= term_width().clamp(10, 72),
                "baris meluber {}: {line}",
                visible_len(line)
            );
        }
        let hard = wrap_hard("/data/data/com.termux/files/home/.nekoagent/skills/", 20);
        assert!(hard.lines().all(|l| visible_len(l) <= 20));
    }

    #[test]
    fn emoji_lebar_dua_dan_tabel_tidak_meluber() {
        // Screenshot v1.4.3: ✅/❌ dihitung 1 sel, baris tabel meluber,
        // wrap+scroll menggeser frame, prompt loncat ke blank bawah.
        assert_eq!(char_width('✅'), 2);
        assert_eq!(char_width('❌'), 2);
        let md = render_markdown("| `skill_list` | ✅ berfungsi → `[]` (skill kosong) |");
        for line in md.lines() {
            assert!(visible_len(line) <= term_width(), "tabel meluber: {line}");
        }
        let sl = statusline(
            "1.4.4",
            "model-x",
            "mixed",
            Some(60),
            "ses_abc",
            Some(1000),
            false,
            44,
        );
        assert!(!sl.contains("Campuran"), "mode tampil: {sl}");
        assert!(
            alt_screen_enter(30).contains("?7l"),
            "autowrap harus mati di TUI"
        );
        assert!(
            alt_screen_exit().contains("?7h"),
            "autowrap dipulihkan saat keluar"
        );
        let frame = frame_lines(
            30,
            44,
            &["x".repeat(200)],
            &sl,
            "neko › ",
            &[],
            0,
            None,
            &[],
        );
        for part in frame.split("\x1b[K").skip(1) {
            let content: String = part.chars().take_while(|c| *c != '\x1b').collect();
            assert!(
                visible_len(&content) <= 43,
                "frame menulis kolom terakhir: {content}"
            );
        }
    }
}
