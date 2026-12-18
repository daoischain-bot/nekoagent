//! CLI UI per mockup: ringkas, wrap HP sempit, warna hemat, NO_COLOR + non-TTY dihormati.
use std::io::IsTerminal;

pub fn color_enabled() -> bool {
    std::env::var("NO_COLOR").is_err() && std::io::stdout().is_terminal()
}
pub fn term_width() -> usize {
    // Lebar terminal nyata (Termux HP sempit) via TIOCGWINSZ, lalu COLUMNS.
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
pub fn green(s: &str) -> String {
    paint("1;32", s)
}
pub fn amber(s: &str) -> String {
    paint("1;33", s)
}
pub fn red(s: &str) -> String {
    paint("1;31", s)
}
pub fn cyan(s: &str) -> String {
    paint("36", s)
}
pub fn gray(s: &str) -> String {
    paint("2", s)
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
                    // hard split long token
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

pub fn header(
    version: &str,
    model: &str,
    gateway_mode: &str,
    battery: Option<u32>,
    session: &str,
    task: Option<&str>,
) -> String {
    let w = term_width();
    let mode_id = match gateway_mode {
        "reliable" => "Andal",
        "battery_saver" => "Hemat",
        _ => "Campuran",
    };
    let bat = battery
        .map(|b| format!("  baterai {}%", b))
        .unwrap_or_default();
    let task_s = task.map(|t| format!("  task {}", t)).unwrap_or_default();
    format!(
        "{}  {}  {}\n{}  {}\n{}\n{}",
        green("NekoAgent"),
        gray(&format!("v{}", version)),
        gray("Termux ARM64"),
        gray("model"),
        cyan(model),
        gray(&format!("gateway {}{}", mode_id, bat)),
        gray(&format!("session {}{}", session, task_s)),
    ) + &format!("\n{}", gray(&"─".repeat(w.min(72))))
}
pub fn user_msg(name: &str, text: &str) -> String {
    format!("\n{}\n{}", amber(name), wrap(text, term_width(), ""))
}
pub fn neko_label() -> String {
    format!("\n{}", green("Neko"))
}
pub fn tool_line(ok: bool, label: &str) -> String {
    if ok {
        success_line(&gray(label))
    } else {
        format!("{} {}", red("✗"), gray(label))
    }
}
pub fn tool_running(label: &str) -> String {
    format!("{} {}", cyan("◐"), cyan(label))
}

fn boxed(title: &str, body: &[String], color: fn(&str) -> String) -> String {
    let w = term_width().min(72);
    let inner = w.saturating_sub(4);
    let mut out = format!("{}\n", color(&format!("╭{}╮", "─".repeat(w - 2))));
    out.push_str(&format!("{} {} {}\n", color("│"), color(title), color("│")));
    for line in body {
        for wl in wrap(line, inner, "").lines() {
            let pad = inner.saturating_sub(wl.chars().count());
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
        "PERLU APPROVAL",
        &[
            format!("Jalankan: {}", action),
            format!("Risiko: {}", risk),
            format!("{}    {}", "[y] Setujui", "[n] Tolak"),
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
    format!("\n{} {} ", green("neko"), green(">"))
}
pub fn footer() -> String {
    gray("/status  /model  /logs  /doctor  /exit")
}
pub fn success_line(s: &str) -> String {
    format!("{} {}", green("✓"), s)
}
