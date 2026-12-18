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
            primary: (80, 250, 123),
            secondary: (80, 200, 255),
            accent: (241, 250, 140),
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
fn gradient(s: &str, a: (u8, u8, u8), b: (u8, u8, u8)) -> String {
    if !color_enabled() {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len().max(1);
    let mut out = String::new();
    for (i, ch) in chars.iter().enumerate() {
        if *ch == ' ' {
            out.push(' ');
            continue;
        }
        let t = i as f32 / n as f32;
        let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t) as u8;
        out.push_str(&format!(
            "\x1b[1;38;2;{};{};{}m{}",
            mix(a.0, b.0),
            mix(a.1, b.1),
            mix(a.2, b.2),
            ch
        ));
    }
    out.push_str("\x1b[0m");
    out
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
        n += 1;
    }
    n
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

const BANNER: &[&str] = &[
    "███╗   ██╗███████╗██╗  ██╗ ██████╗ ",
    "████╗  ██║██╔════╝██║ ██╔╝██╔═══██╗",
    "██╔██╗ ██║█████╗  █████╔╝ ██║   ██║",
    "██║╚██╗██║██╔══╝  ██╔═██╗ ██║   ██║",
    "██║ ╚████║███████╗██║  ██╗╚██████╔╝",
    "╚═╝  ╚═══╝╚══════╝╚═╝  ╚═╝ ╚═════╝ ",
];
pub fn banner(version: &str) -> String {
    let t = theme();
    let w = term_width();
    let mut out = String::new();
    if w >= 40 {
        for line in BANNER {
            out.push_str(&gradient(line, t.primary, t.secondary));
            out.push('\n');
        }
        out.push_str(&gradient("A G E N T", t.secondary, t.accent));
    } else {
        out.push_str(&gradient("NekoAgent", t.primary, t.secondary));
    }
    let ver = format!("v{}", version);
    let pad = w.saturating_sub(visible_len(&ver));
    out.push('\n');
    out.push_str(&format!("{}{}", " ".repeat(pad), gray(&ver)));
    out
}
fn pill(label: &str, value: &str) -> String {
    format!("{} {} {}", gray("│"), gray(label), cyan(value))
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
    let mut pills = format!(
        "{}{}{}",
        pill("model", model),
        pill("gateway", mode_id),
        pill("sesi", session)
    );
    if let Some(b) = battery {
        pills.push_str(&pill("baterai", &format!("{}%", b)));
    }
    if let Some(tk) = tokens {
        pills.push_str(&pill("token", &tk.to_string()));
    }
    if let Some(t) = task {
        pills.push_str(&pill("task", t));
    }
    format!(
        "{}\n{}\n{}",
        banner(version),
        pills,
        gray(&"─".repeat(term_width().min(72)))
    )
}
pub fn user_msg(name: &str, text: &str) -> String {
    format!(
        "\n{} {}\n{}",
        amber("▸"),
        amber(name),
        wrap(text, term_width(), "  ")
    )
}
pub fn neko_label() -> String {
    format!("\n{} {}", green("◆"), green("Neko"))
}
pub fn tool_card(ok: bool, label: &str, dur: Option<Duration>) -> String {
    let d = dur
        .map(|x| format!("  {}", gray(&format!("{:.1}s", x.as_secs_f32()))))
        .unwrap_or_default();
    if ok {
        format!("  {} {}{}", green("✓"), gray(label), d)
    } else {
        format!("  {} {}{}", red("✗"), gray(label), d)
    }
}
pub fn tool_running(label: &str) -> String {
    format!("  {} {}", cyan("◐"), cyan(label))
}
fn boxed(title: &str, body: &[String], color: fn(&str) -> String) -> String {
    let w = term_width().min(72);
    let inner = w.saturating_sub(4);
    let mut out = format!("{}\n", color(&format!("╭{}╮", "─".repeat(w - 2))));
    out.push_str(&format!("{} {} {}\n", color("│"), color(title), color("│")));
    for line in body {
        for wl in wrap(line, inner, "").lines() {
            let pad = inner.saturating_sub(visible_len(wl));
            out.push_str(&format!(
                "{} {}{}{}\n",
                color("│"),
                wl,
                " ".repeat(pad),
                color("│")
            ));
        }
    }
    out.push_str(&color(&format!("╰{}╯", "─".repeat(w - 2))));
    out
}
pub fn approval_box(action: &str, risk: &str) -> String {
    boxed(
        "PERLU IZIN",
        &[
            action.to_string(),
            format!("Risiko: {}", risk),
            "[1] Izinkan sekali".into(),
            "[2] Izinkan selamanya untuk perintah ini".into(),
            "[3] Tolak".into(),
        ],
        amber,
    )
}
pub fn error_box(code: &str, trace: &str, retry: Option<(u32, u32)>, message: &str) -> String {
    let retry_s = retry
        .map(|(a, b)| format!("  retry {}/{}", a, b))
        .unwrap_or_default();
    boxed(
        &format!("ERROR  {}", code),
        &[
            message.to_string(),
            format!("trace {}{}", trace, retry_s),
            "Detail: neko logs --errors".into(),
        ],
        red,
    )
}
pub fn prompt() -> String {
    format!("\n{} {} ", green("neko"), cyan("❯"))
}
pub fn footer() -> String {
    gray("/model  /status  /logs  /doctor  /exit   ↑ riwayat  Tab lengkapi")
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
pub struct MarkdownStream {
    buf: String,
    in_code: bool,
    pub printed_any: bool,
}
impl Default for MarkdownStream {
    fn default() -> Self {
        Self::new()
    }
}
impl MarkdownStream {
    pub fn new() -> Self {
        MarkdownStream {
            buf: String::new(),
            in_code: false,
            printed_any: false,
        }
    }
    pub fn push(&mut self, delta: &str) -> String {
        self.buf.push_str(delta);
        let mut out = String::new();
        while let Some(i) = self.buf.find('\n') {
            let line: String = self.buf.drain(..=i).collect();
            out.push_str(&self.render_line(line.trim_end_matches('\n')));
            out.push('\n');
            self.printed_any = true;
        }
        out
    }
    pub fn finish(&mut self) -> String {
        if self.buf.is_empty() {
            return String::new();
        }
        let line = std::mem::take(&mut self.buf);
        self.printed_any = true;
        format!("{}\n", self.render_line(&line))
    }
    fn render_line(&mut self, line: &str) -> String {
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
        inline_md(line)
    }
}
pub fn render_markdown(text: &str) -> String {
    let mut md = MarkdownStream::new();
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
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        self.start.elapsed()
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
        LineEditor {
            history: Vec::new(),
        }
    }
    pub fn read_line(&mut self, prompt_str: &str) -> Option<String> {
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
        self.read_raw(prompt_str)
    }
    fn read_raw(&mut self, prompt_str: &str) -> Option<String> {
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
            print!("{}", prompt_str);
            let _ = std::io::stdout().flush();
            let mut s = String::new();
            return match std::io::stdin().read_line(&mut s) {
                Ok(0) => None,
                Ok(_) => Some(s.trim().to_string()),
                Err(_) => None,
            };
        }
        let mut raw = orig;
        raw.c_lflag &= !(0x0002 | 0x0008); // ICANON | ECHO
        raw.c_cc[6] = 1; // VMIN
        raw.c_cc[5] = 0; // VTIME
        unsafe { tcsetattr(0, 0, &raw) };
        let mut buf = String::new();
        let mut hist_idx: Option<usize> = None;
        let mut saved = String::new();
        let redraw = |buf: &str| {
            print!("\r\x1b[K{}{}", prompt_str, buf);
            let _ = std::io::stdout().flush();
        };
        redraw(&buf);
        let stdin = std::io::stdin();
        let mut lock = stdin.lock();
        let mut byte = [0u8; 1];
        let result = loop {
            match lock.read(&mut byte) {
                Ok(0) | Err(_) => break None,
                Ok(_) => {}
            }
            match byte[0] {
                b'\n' | b'\r' => {
                    print!("\r\n");
                    break Some(buf.clone());
                }
                3 => {
                    print!("^C\r\n");
                    break Some(String::new());
                } // Ctrl-C: batalkan baris
                4 => {
                    if buf.is_empty() {
                        print!("\r\n");
                        break None;
                    }
                } // Ctrl-D
                127 | 8 => {
                    buf.pop();
                    redraw(&buf);
                }
                b'\t' => {
                    if let Some(c) = complete_slash(&buf) {
                        buf = c;
                        redraw(&buf);
                    } else if buf.starts_with('/') {
                        let opts: Vec<&&str> = SLASH_COMMANDS
                            .iter()
                            .filter(|c| c.starts_with(&buf))
                            .collect();
                        if !opts.is_empty() {
                            print!(
                                "\r\n{}\r\n",
                                opts.iter().map(|c| **c).collect::<Vec<_>>().join("  ")
                            );
                            redraw(&buf);
                        }
                    }
                }
                27 => {
                    let mut seq = [0u8; 2];
                    if lock.read(&mut seq).is_ok() && seq[0] == b'[' {
                        match seq[1] {
                            b'A' => {
                                // atas
                                if !self.history.is_empty() {
                                    let idx = match hist_idx {
                                        None => {
                                            saved = buf.clone();
                                            self.history.len() - 1
                                        }
                                        Some(0) => 0,
                                        Some(i) => i - 1,
                                    };
                                    hist_idx = Some(idx);
                                    buf = self.history[idx].clone();
                                    redraw(&buf);
                                }
                            }
                            b'B' => {
                                // bawah
                                if let Some(i) = hist_idx {
                                    if i + 1 < self.history.len() {
                                        hist_idx = Some(i + 1);
                                        buf = self.history[i + 1].clone();
                                    } else {
                                        hist_idx = None;
                                        buf = saved.clone();
                                    }
                                    redraw(&buf);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                b if b >= 0x20 => {
                    // UTF-8: baca byte lanjutan sesuai leading byte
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
                    if let Ok(s) = std::str::from_utf8(&bytes) {
                        buf.push_str(s);
                    }
                    hist_idx = None;
                    redraw(&buf);
                }
                _ => {}
            }
        };
        unsafe { tcsetattr(0, 0, &orig) };
        if let Some(ref s) = result {
            let t = s.trim();
            if !t.is_empty() && self.history.last().map(|h| h.as_str()) != Some(t) {
                self.history.push(t.to_string());
            }
        }
        result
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
    fn approval_tiga_pilihan() {
        let b = approval_box("rm -rf x", "tinggi");
        assert!(b.contains("Izinkan sekali"));
        assert!(b.contains("Izinkan selamanya"));
        assert!(b.contains("Tolak"));
    }
}
