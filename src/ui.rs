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
pub fn set_theme(name: &str) {
    let _ = THEME.set(theme_by_name(name));
}
pub fn theme() -> Theme {
    *THEME.get_or_init(|| theme_by_name("neko"))
}

pub fn color_enabled() -> bool {
    std::env::var("NO_COLOR").is_err() && std::io::stdout().is_terminal()
}
pub fn term_width() -> usize {
    #[repr(C)]
    struct Winsize {
        ws_row: u16,
        ws_col: u16,
        ws_xpixel: u16,
        ws_ypixel: u16,
    }
    let mut ws = Winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let rc = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) };
    if rc == 0 && ws.ws_col >= 30 {
        return (ws.ws_col as usize).min(100);
    }
    if let Ok(c) = std::env::var("COLUMNS") {
        if let Ok(n) = c.parse::<usize>() {
            if n >= 30 {
                return n.min(100);
            }
        }
    }
    72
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
    if u == 0x26a0 || u == 0x26a1 || u == 0x2b50 {
        // ⚠ ⚡ ⭐ dirender terminal (Termux) selebar 2 sel emoji.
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
pub fn visible_len(s: &str) -> usize {
    let mut n = 0;
    let mut esc = false;
    for c in s.chars() {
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
        n += char_width(c);
    }
    n
}
pub fn ellipsize(s: &str, max: usize) -> String {
    if visible_len(s) <= max {
        return s.to_string();
    }
    if max <= 1 {
        return "…".into();
    }
    let head = (max - 1) / 2;
    let tail = max - 1 - head;
    let chars: Vec<char> = s.chars().collect();
    format!(
        "{}…{}",
        chars[..head].iter().collect::<String>(),
        chars[chars.len() - tail..].iter().collect::<String>()
    )
}

pub fn wrap(s: &str, width: usize, indent: &str) -> String {
    let avail = width.saturating_sub(indent.chars().count()).max(10);
    let mut lines = Vec::new();
    for para in s.lines() {
        if para.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut cur = String::new();
        for word in para.split_whitespace() {
            if cur.is_empty() {
                if word.chars().count() > avail {
                    let mut rest = word;
                    while rest.chars().count() > avail {
                        let cut: String = rest.chars().take(avail).collect();
                        lines.push(format!("{}{}", indent, cut));
                        rest = &rest[cut.len()..];
                    }
                    cur = rest.to_string();
                } else {
                    cur = word.to_string();
                }
            } else if cur.chars().count() + 1 + word.chars().count() <= avail {
                cur.push(' ');
                cur.push_str(word);
            } else {
                lines.push(format!("{}{}", indent, cur));
                cur = word.to_string();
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
    let mode_id = match gateway_mode {
        "reliable" => "Andal",
        "battery_saver" => "Hemat",
        _ => "Campuran",
    };
    let w = term_width();
    let mut parts = vec![
        ellipsize(model, w.saturating_sub(24).max(8)),
        mode_id.to_string(),
    ];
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
    let max = term_width().saturating_sub(8 + d.len()).max(10);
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
pub fn tool_running(label: &str) -> String {
    format!(
        "  {} {} {}",
        gray("└"),
        cyan("◐"),
        cyan(&ellipsize(
            &crate::log::redact(label),
            term_width().saturating_sub(8).max(10)
        ))
    )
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
        out.push_str(&format!("\n{}", cyan(&format!("→ {}", a))));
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
                return rest.to_string();
            }
        }
    }
    model.to_string()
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

fn boxed(title: &str, body: &[String], color: fn(&str) -> String) -> String {
    // Geometri satu lebar w untuk semua baris: ╭─ judul ─╮ / │ isi │ / ╰─╯.
    let w = term_width().clamp(20, 72);
    let inner = w.saturating_sub(4);
    let pad = |s: &str| -> String {
        let gap = inner.saturating_sub(visible_len(s));
        format!("{}{}", s, " ".repeat(gap))
    };
    let mut out = String::new();
    let mut title_lines: Vec<String> = wrap(title, inner, "")
        .lines()
        .map(|l| l.to_string())
        .collect();
    if title_lines.is_empty() {
        title_lines.push(String::new());
    }
    for (i, tl) in title_lines.iter().enumerate() {
        if i == 0 {
            // "╭─ " + judul + " " + garis + "╮" == w persis.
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
        for wl in wrap(line, inner, "").lines() {
            out.push_str(&format!("{} {} {}\n", color("│"), pad(wl), color("│")));
        }
    }
    out.push_str(&color(&format!("╰{}╯", "─".repeat(w - 2))));
    out
}
pub fn approval_box(action: &str, risk: &str) -> String {
    boxed(
        "⚠ Agent mau menjalankan:",
        &[
            crate::log::redact(action),
            format!("Risiko: {}", risk),
            "[1] Sekali   [2] Selamanya   [3] Tolak".into(),
        ],
        amber,
    )
}
pub fn error_box(_code: &str, _trace: &str, _retry: Option<(u32, u32)>, message: &str) -> String {
    let clean = crate::log::redact(message);
    let first = strip_leading_icons(clean.lines().next().unwrap_or("Terjadi error."));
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
    if term_width() < 44 {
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
            width: width.max(10),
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
        let clean: String = text
            .chars()
            .filter(|c| *c == '\t' || !c.is_control())
            .collect();
        let plain = clean.replace("**", "").replace('`', "");
        let mut out = String::new();
        for word in plain.split_whitespace() {
            let mut rest = word;
            loop {
                let sep = if self.col > 0 { 1 } else { 0 };
                let avail = self.width.saturating_sub(self.col + sep);
                if visible_len(rest) <= avail {
                    if sep == 1 {
                        out.push(' ');
                        self.col += 1;
                    }
                    out.push_str(rest);
                    self.col += visible_len(rest);
                    break;
                }
                if avail >= 4 {
                    // Kata panjang dipecah di batas lebar.
                    if sep == 1 {
                        out.push(' ');
                        self.col += 1;
                    }
                    let mut taken = String::new();
                    let mut wsum = 0;
                    for c in rest.chars() {
                        if wsum + char_width(c) > avail {
                            break;
                        }
                        wsum += char_width(c);
                        taken.push(c);
                    }
                    out.push_str(&taken);
                    out.push('\n');
                    self.col = 0;
                    rest = &rest[taken.len()..];
                    if rest.is_empty() {
                        break;
                    }
                } else {
                    out.push('\n');
                    self.col = 0;
                }
            }
        }
        out
    }
    fn render_line(&mut self, line: &str) -> String {
        let clean: String = line
            .chars()
            .filter(|c| *c == '\t' || !c.is_control())
            .collect();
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
            return format!("{} {}", gray("│"), highlight_code(line));
        }
        if let Some(h) = t.strip_prefix("# ") {
            return green(h);
        }
        if let Some(h) = t.strip_prefix("## ") {
            return green(h);
        }
        if let Some(h) = t.strip_prefix("### ") {
            return cyan(h);
        }
        if t.starts_with("- ") || t.starts_with("* ") {
            return format!("  {} {}", cyan("•"), inline_md(&t[2..]));
        }
        if t.starts_with('|') {
            return cyan(line);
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
        let handle = if color_enabled() {
            let stop2 = stop.clone();
            let label = label.to_string();
            Some(std::thread::spawn(move || {
                let frames = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
                let mut i = 0;
                while !stop2.load(Ordering::SeqCst) {
                    print!(
                        "\r{} {} {:.1}s",
                        cyan(frames[i % frames.len()]),
                        gray(&label),
                        start.elapsed().as_secs_f32()
                    );
                    let _ = std::io::stdout().flush();
                    i += 1;
                    std::thread::sleep(Duration::from_millis(90));
                }
                print!("\r{}\r", " ".repeat(60));
                let _ = std::io::stdout().flush();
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
        LineEditor { history }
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
        println!();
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
        let redraw = |buf: &[char], cursor: usize, prev_rows: &mut usize| {
            let w = term_width().max(10);
            let text: String = buf.iter().collect();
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
        let stdin = std::io::stdin();
        let mut lock = stdin.lock();
        let mut paste = false;
        let result = loop {
            let Some(ev) = read_key(&mut lock) else {
                break None;
            };
            match ev {
                Key::Enter if !paste => {
                    print!("\r\n");
                    break Some(buf.iter().collect::<String>());
                }
                Key::Enter => {
                    buf.insert(cursor, '\n');
                    cursor += 1;
                }
                Key::CtrlC => {
                    print!("^C\r\n");
                    break Some(String::new());
                }
                Key::CtrlD => {
                    if buf.is_empty() {
                        print!("\r\n");
                        break None;
                    } else if cursor < buf.len() {
                        buf.remove(cursor);
                    }
                }
                Key::Backspace => {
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
                    if !self.history.is_empty() {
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
                    if let Some(i) = hist_idx {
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
                    if let Some(c) = complete_slash(&cur) {
                        buf = c.chars().collect();
                        cursor = buf.len();
                    } else if cur.starts_with('/') {
                        let opts: Vec<&&str> = SLASH_COMMANDS
                            .iter()
                            .filter(|c| c.starts_with(&cur))
                            .collect();
                        if !opts.is_empty() {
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
                    buf.insert(cursor, c);
                    cursor += 1;
                    if !paste {
                        hist_idx = None;
                    }
                }
                Key::Unknown => {}
            }
            redraw(&buf, cursor, &mut prev_rows);
        };
        print!("\x1b[?2004l");
        let _ = std::io::stdout().flush();
        if let Some(ref s) = result {
            let t = s.trim();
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
    if std::io::stdout().is_terminal() {
        print!("\r\x1b[K");
        let _ = std::io::stdout().flush();
    }
}

/// Matikan echo stdin selama operasi blocking (turn chat, fetch/probe
/// model): ketikan user saat menunggu tidak mengotori output, dan antrean
/// input dibuang saat selesai agar tidak bocor ke prompt berikutnya.
/// ISIG tetap nyala, Ctrl-C tetap menginterupsi.
pub struct NoEchoGuard {
    orig: Option<Termios>,
}
impl NoEchoGuard {
    pub fn enter() -> NoEchoGuard {
        if !std::io::stdin().is_terminal() {
            return NoEchoGuard { orig: None };
        }
        let mut orig = Termios {
            c_iflag: 0,
            c_oflag: 0,
            c_cflag: 0,
            c_lflag: 0,
            c_line: 0,
            c_cc: [0; 32],
            c_ispeed: 0,
            c_ospeed: 0,
        };
        if unsafe { tcgetattr(0, &mut orig) } != 0 {
            return NoEchoGuard { orig: None };
        }
        let mut quiet = orig;
        quiet.c_lflag &= !0x0008; // ECHO mati, ICANON + ISIG tetap
        unsafe { tcsetattr(0, 0, &quiet) };
        NoEchoGuard { orig: Some(orig) }
    }
}
impl Drop for NoEchoGuard {
    fn drop(&mut self) {
        if let Some(orig) = self.orig {
            // Buang ketikan yang mengantre selama operasi blocking.
            unsafe {
                tcflush(0, 0); // TCIFLUSH
                tcsetattr(0, 0, &orig);
            }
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
        let mut orig = Termios {
            c_iflag: 0,
            c_oflag: 0,
            c_cflag: 0,
            c_lflag: 0,
            c_line: 0,
            c_cc: [0; 32],
            c_ispeed: 0,
            c_ospeed: 0,
        };
        if unsafe { tcgetattr(0, &mut orig) } != 0 {
            return EchoGuard { orig: None };
        }
        let mut loud = orig;
        loud.c_lflag |= 0x0008 | 0x0002; // ECHO + ICANON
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
        }
    }
}
pub struct RawGuard {
    orig: Termios,
}
impl RawGuard {
    pub fn enter() -> Option<RawGuard> {
        let mut orig = Termios {
            c_iflag: 0,
            c_oflag: 0,
            c_cflag: 0,
            c_lflag: 0,
            c_line: 0,
            c_cc: [0; 32],
            c_ispeed: 0,
            c_ospeed: 0,
        };
        if unsafe { tcgetattr(0, &mut orig) } != 0 {
            return None;
        }
        let mut raw = orig;
        raw.c_lflag &= !(0x0002 | 0x0008);
        raw.c_cc[6] = 1;
        raw.c_cc[5] = 0;
        unsafe { tcsetattr(0, 0, &raw) };
        Some(RawGuard { orig })
    }
}
impl Drop for RawGuard {
    fn drop(&mut self) {
        unsafe { tcsetattr(0, 0, &self.orig) };
    }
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
    Char(char),
    Unknown,
}
fn read_key(lock: &mut impl Read) -> Option<Key> {
    let mut b = [0u8; 1];
    match lock.read(&mut b) {
        Ok(0) | Err(_) => return None,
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
        let mut s = String::new();
        if std::io::stdin().read_line(&mut s).is_err() {
            return None;
        }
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
    let stdin = std::io::stdin();
    let mut lock = stdin.lock();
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
        out.push_str(&format!("{}\r\n", cyan(&format!("Cari: {}", query))));
        let start = sel.saturating_sub(3);
        for (row, &mi) in hits.iter().enumerate().skip(start).take(8) {
            let m = &models[mi];
            let mark = if row == sel { ">" } else { " " };
            let aktif = if m == current { "  aktif" } else { "" };
            let line = format!(
                "{} {}  tool ✓{}",
                mark,
                ellipsize(
                    &display_model(profile, m),
                    term_width().saturating_sub(16).max(10)
                ),
                aktif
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
            gray(&format!(
                "{} model · ketik cari · ↑↓ pilih · Enter pakai · Esc batal",
                models.len()
            ))
        ));
        print!("{}", out);
        let _ = std::io::stdout().flush();
        prev_lines = 2 + hits.len().clamp(1, 8);
        let ev = read_key(&mut lock)?;
        match ev {
            Key::Enter => {
                if let Some(&mi) = hits.get(sel) {
                    println!();
                    return Some(models[mi].clone());
                }
            }
            Key::Up => sel = sel.saturating_sub(1),
            Key::Down => sel = (sel + 1).min(hits.len().saturating_sub(1)),
            Key::Backspace => {
                query.pop();
                sel = 0;
            }
            Key::CtrlC => {
                println!();
                return None;
            }
            Key::Char(c) => {
                query.push(c);
                sel = 0;
            }
            Key::Unknown => {
                println!();
                return None;
            }
            _ => {}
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
        assert!(h.contains("Campuran"));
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
}
