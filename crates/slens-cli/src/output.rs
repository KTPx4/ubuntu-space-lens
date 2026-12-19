//! Human output: aligned tables, optional color. JSON output is handled by callers.

use serde_json::Value;
use slens_core::util::human_bytes;
use std::io::IsTerminal;

pub struct Out {
    pub json: bool,
    pub pretty: bool,
    pub color: bool,
}

impl Out {
    pub fn new(json: bool, no_color: bool, pretty: bool) -> Self {
        let color = !no_color && std::env::var_os("NO_COLOR").is_none() && std::io::stdout().is_terminal();
        Out { json, pretty, color }
    }

    pub fn print_json(&self, v: &Value) {
        let s = if self.pretty || std::io::stdout().is_terminal() { serde_json::to_string_pretty(v) } else { serde_json::to_string(v) };
        println!("{}", s.unwrap_or_default());
    }

    pub fn bold(&self, s: &str) -> String {
        if self.color { format!("\x1b[1m{s}\x1b[0m") } else { s.to_string() }
    }

    pub fn dim(&self, s: &str) -> String {
        if self.color { format!("\x1b[2m{s}\x1b[0m") } else { s.to_string() }
    }

    pub fn warn(&self, s: &str) -> String {
        if self.color { format!("\x1b[33m{s}\x1b[0m") } else { s.to_string() }
    }

    pub fn good(&self, s: &str) -> String {
        if self.color { format!("\x1b[32m{s}\x1b[0m") } else { s.to_string() }
    }

    pub fn bad(&self, s: &str) -> String {
        if self.color { format!("\x1b[31m{s}\x1b[0m") } else { s.to_string() }
    }

    /// Print a table. Column widths are computed from visible characters.
    pub fn table(&self, headers: &[&str], rows: &[Vec<String>], right: &[usize]) {
        let n = headers.len();
        let mut w: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
        for r in rows {
            for (i, c) in r.iter().enumerate().take(n) {
                w[i] = w[i].max(c.chars().count());
            }
        }
        let term = terminal_width();
        // Shrink the widest text column if the table overflows the terminal.
        let total: usize = w.iter().sum::<usize>() + 2 * (n.saturating_sub(1));
        if total > term
            && let Some((idx, _)) = w.iter().enumerate().filter(|(i, _)| !right.contains(i)).max_by_key(|(_, x)| **x)
        {
            let over = total - term;
            w[idx] = w[idx].saturating_sub(over).max(12);
        }
        let fmt_row = |cells: Vec<String>| -> String {
            let mut line = String::new();
            for (i, c) in cells.into_iter().enumerate().take(n) {
                let c: String =
                    if c.chars().count() > w[i] { c.chars().take(w[i].saturating_sub(1)).collect::<String>() + "…" } else { c };
                let pad = w[i].saturating_sub(c.chars().count());
                if right.contains(&i) {
                    line.push_str(&" ".repeat(pad));
                    line.push_str(&c);
                } else {
                    line.push_str(&c);
                    if i + 1 < n {
                        line.push_str(&" ".repeat(pad));
                    }
                }
                if i + 1 < n {
                    line.push_str("  ");
                }
            }
            line
        };
        println!("{}", self.bold(&fmt_row(headers.iter().map(|s| s.to_string()).collect())));
        for r in rows {
            println!("{}", fmt_row(r.clone()));
        }
    }
}

fn terminal_width() -> usize {
    // SAFETY: TIOCGWINSZ fills a winsize struct; failure leaves it zeroed.
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(1, libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_col > 0 {
            return ws.ws_col as usize;
        }
    }
    std::env::var("COLUMNS").ok().and_then(|c| c.parse().ok()).unwrap_or(160)
}

pub fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Null) | None => String::new(),
        Some(Value::Bool(b)) => {
            if *b {
                "yes".into()
            } else {
                "".into()
            }
        }
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(","),
        Some(x) => x.to_string(),
    }
}

pub fn bytes(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_u64).map(human_bytes).unwrap_or_else(|| "?".into())
}

/// `2026-12-19T04:00:00Z` -> `12d ago`
pub fn ago(v: &Value, k: &str) -> String {
    let Some(t) = v.get(k).and_then(Value::as_str).and_then(slens_core::model::ts_opt::parse) else { return "-".into() };
    let d = slens_core::util::now() - t;
    if d < 3600 {
        format!("{}m ago", d.max(0) / 60)
    } else if d < 86_400 {
        format!("{}h ago", d / 3600)
    } else {
        format!("{}d ago", d / 86_400)
    }
}

pub fn app_rows(items: &[Value]) -> Vec<Vec<String>> {
    items
        .iter()
        .map(|a| {
            let lu = if a.get("last_used_at").is_some_and(|x| !x.is_null()) {
                format!("{} ({})", ago(a, "last_used_at"), s(a, "last_used_source"))
            } else {
                "unknown".into()
            };
            vec![
                s(a, "id"),
                s(a, "display_name"),
                bytes(a, "total_bytes"),
                bytes(a, "size_on_disk"),
                bytes(a, "user_data_size"),
                lu,
                s(a, "tags"),
            ]
        })
        .collect()
}

pub const APP_HEADERS: &[&str] = &["ID", "NAME", "TOTAL", "FILES", "DATA", "LAST USED", "TAGS"];
