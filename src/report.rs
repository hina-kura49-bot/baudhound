//! Human-readable and JSON rendering of analysis results.

use std::fmt::Write as _;

use serde::Serialize;

use crate::analyze::{Candidate, ChannelReport, Role};
use crate::freq::format_freq;

/// Results for one input file.
#[derive(Debug, Clone, Serialize)]
pub struct FileReport {
    pub path: String,
    pub format: String,
    pub samplerate: f64,
    pub duration_s: f64,
    pub channels: Vec<ChannelReport>,
}

/// Rendering options for the text report.
#[derive(Debug, Clone)]
pub struct HumanOptions {
    pub color: bool,
    pub show_text: bool,
    /// Maximum characters of decoded text per channel; 0 = unlimited.
    pub max_text: usize,
}

struct Paint {
    on: bool,
}

impl Paint {
    fn wrap(&self, code: &str, s: &str) -> String {
        if self.on {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
    fn bold(&self, s: &str) -> String {
        self.wrap("1", s)
    }
    fn green(&self, s: &str) -> String {
        self.wrap("1;32", s)
    }
    fn yellow(&self, s: &str) -> String {
        self.wrap("1;33", s)
    }
    fn dim(&self, s: &str) -> String {
        self.wrap("2", s)
    }
}

/// Formats a baud rate, marking non-standard values.
pub fn baud_label(c: &Candidate) -> String {
    match c.standard {
        Some(s) => s.to_string(),
        None => format!("{:.0} (non-standard)", c.baud),
    }
}

fn polarity(inverted: bool) -> &'static str {
    if inverted { "inverted" } else { "normal" }
}

fn summary(r: &ChannelReport) -> String {
    match (r.role, &r.uart, &r.clock) {
        (Role::UartTx | Role::UartRx, Some(u), _) => {
            let mut s = format!(
                "{} {}{}, conf {:.0}%, {} bytes, {} errors",
                baud_label(&u.best),
                u.best.framing,
                if u.best.inverted { " inverted" } else { "" },
                u.best.score * 100.0,
                u.bytes,
                u.errors
            );
            if let Some(n) = &r.note {
                let _ = write!(s, " ({n})");
            }
            s
        }
        (Role::Clock, _, Some(c)) => format!(
            "~{}, duty {:.0}%: {}",
            format_freq(c.frequency_hz),
            c.duty * 100.0,
            r.note.as_deref().unwrap_or("")
        ),
        _ => {
            let n = r.note.as_deref().unwrap_or("");
            if r.edges > 0 {
                format!("{} edges: {n}", r.edges)
            } else {
                n.to_string()
            }
        }
    }
}

/// Renders the text report.
pub fn render_human(files: &[FileReport], opts: &HumanOptions) -> String {
    let p = Paint { on: opts.color };
    let mut out = String::new();
    for f in files {
        let _ = writeln!(
            out,
            "{} {} ({}): {} channel(s), {}, {:.3} s",
            p.bold("=="),
            p.bold(&f.path),
            f.format,
            f.channels.len(),
            format_freq(f.samplerate),
            f.duration_s
        );
        out.push('\n');
        let name_w = f
            .channels
            .iter()
            .map(|c| c.name.len())
            .max()
            .unwrap_or(4)
            .max(4);
        let _ = writeln!(
            out,
            "  {:<3} {:<name_w$}  {:<9}  SUMMARY",
            "CH", "NAME", "ROLE"
        );
        for r in &f.channels {
            let role = format!("{:<9}", r.role.label());
            let role = if r.role.is_uart() {
                p.green(&role)
            } else {
                role
            };
            let _ = writeln!(
                out,
                "  {:<3} {:<name_w$}  {}  {}",
                r.index,
                r.name,
                role,
                summary(r)
            );
        }

        for r in f.channels.iter().filter(|r| r.role.is_uart()) {
            let Some(u) = &r.uart else { continue };
            out.push('\n');
            let _ = writeln!(
                out,
                "{} {} ({}): {} baud {}, {} polarity",
                p.bold("--"),
                p.bold(&r.name),
                r.role.label(),
                baud_label(&u.best),
                u.best.framing,
                polarity(u.best.inverted)
            );
            let measured = u
                .measured_baud
                .map_or_else(|| "-".to_string(), |m| format!("{m:.0}"));
            let _ = writeln!(
                out,
                "   confidence {:.0}%   measured {} baud   bytes {}   errors {}",
                u.best.score * 100.0,
                measured,
                u.bytes,
                u.errors
            );
            if r.candidates.len() > 1 {
                let _ = writeln!(out, "   candidates:");
                for (i, c) in r.candidates.iter().enumerate() {
                    let _ = writeln!(
                        out,
                        "     {}. {:>8} {} {:<8} score {:>5.1}%  errors {:>5.1}%  printable {:>3.0}%",
                        i + 1,
                        format!("{:.0}", c.baud),
                        c.framing,
                        polarity(c.inverted),
                        c.score * 100.0,
                        c.error_rate() * 100.0,
                        c.printable_ratio * 100.0
                    );
                }
            }
            if !r.findings.is_empty() {
                let _ = writeln!(out, "   interesting:");
                for fi in &r.findings {
                    let _ = writeln!(
                        out,
                        "     {} line {}: {}",
                        p.yellow(&format!("[{}]", fi.tag)),
                        fi.line,
                        fi.text
                    );
                    let _ = writeln!(out, "       {}", p.dim(&format!("-> {}", fi.hint)));
                }
            }
            if opts.show_text
                && let Some(text) = &r.text
            {
                let _ = writeln!(out, "   decoded text:");
                let (shown, cut) = truncate(text, opts.max_text);
                let hl: Vec<usize> = r.findings.iter().map(|f| f.line).collect();
                for (n, line) in shown.lines().enumerate() {
                    let line = if hl.contains(&(n + 1)) {
                        p.yellow(line)
                    } else {
                        line.to_string()
                    };
                    let _ = writeln!(out, "   {} {}", p.dim("|"), line);
                }
                if cut {
                    let _ = writeln!(
                        out,
                        "   {}",
                        p.dim(&format!(
                            "... truncated at {} chars (use --max-text 0 for all)",
                            opts.max_text
                        ))
                    );
                }
            }
        }

        let hints = wiring_hints(&f.channels);
        if !hints.is_empty() {
            out.push('\n');
            let _ = writeln!(out, "{}", p.bold("Next steps:"));
            for h in hints {
                let _ = writeln!(out, "  - {h}");
            }
        }
        out.push('\n');
    }
    out
}

fn truncate(text: &str, max: usize) -> (&str, bool) {
    if max == 0 {
        return (text, false);
    }
    match text.char_indices().nth(max) {
        Some((i, _)) => (&text[..i], true),
        None => (text, false),
    }
}

/// Practical wiring advice derived from the channel roles.
pub fn wiring_hints(channels: &[ChannelReport]) -> Vec<String> {
    let mut hints = Vec::new();
    let Some(tx) = channels.iter().find(|r| r.role == Role::UartTx) else {
        if channels.iter().all(|r| r.edges == 0) {
            hints.push("no channel toggled: power-cycle the target during capture so the boot log is recorded".to_string());
        }
        return hints;
    };
    let u = tx.uart.as_ref().expect("uart-tx has uart result");
    let inv = if u.best.inverted {
        " (line is inverted: enable RX inversion on your adapter or use an inverting buffer)"
    } else {
        ""
    };
    hints.push(format!(
        "connect your USB-UART adapter RX to {} and GND to the target GND; terminal at {} {}{}, e.g. `picocom -b {:.0} /dev/ttyUSB0`",
        tx.name,
        baud_label(&u.best),
        u.best.framing,
        inv,
        u.best.baud
    ));
    let rx = channels
        .iter()
        .find(|r| r.role == Role::UartRx)
        .or_else(|| {
            let idle = if u.best.inverted {
                Role::IdleLow
            } else {
                Role::IdleHigh
            };
            channels.iter().find(|r| r.role == idle)
        });
    if let Some(rx) = rx {
        hints.push(format!(
            "target RX is probably {}: connect your adapter TX there to send keystrokes",
            rx.name
        ));
    }
    if tx.findings.iter().any(|f| f.tag == "uboot-autoboot") {
        hints.push(
            "U-Boot autoboot countdown seen: press a key during it to get the U-Boot prompt"
                .to_string(),
        );
    }
    hints.push(
        "match the adapter's logic level to the target (1.8 V / 3.3 V / 5 V) before connecting TX"
            .to_string(),
    );
    hints
}

#[derive(Serialize)]
struct JsonRoot<'a> {
    tool: &'static str,
    version: &'static str,
    files: &'a [FileReport],
}

/// Renders the JSON report.
pub fn render_json(files: &[FileReport]) -> String {
    let root = JsonRoot {
        tool: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        files,
    };
    serde_json::to_string_pretty(&root).expect("report serializes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyze::{AnalyzeOptions, analyze_capture};
    use crate::synth::{GenSpec, generate};

    fn report() -> Vec<FileReport> {
        let cap = generate(&GenSpec {
            clock_hz: Some(100_000.0),
            ..GenSpec::default()
        });
        vec![FileReport {
            path: "demo.sr".into(),
            format: "sigrok .sr".into(),
            samplerate: cap.samplerate,
            duration_s: cap.duration(),
            channels: analyze_capture(&cap, &AnalyzeOptions::default(), None),
        }]
    }

    #[test]
    fn human_report_mentions_key_facts() {
        let s = render_human(
            &report(),
            &HumanOptions {
                color: false,
                show_text: true,
                max_text: 0,
            },
        );
        assert!(s.contains("uart-tx"), "{s}");
        assert!(s.contains("115200 8N1"));
        assert!(s.contains("[uboot-autoboot]"));
        assert!(s.contains("clock"));
        assert!(s.contains("picocom -b 115200"));
        assert!(s.contains("| ipcam login:"));
        assert!(!s.contains('\x1b'));
    }

    #[test]
    fn human_report_truncates_and_colors() {
        let s = render_human(
            &report(),
            &HumanOptions {
                color: true,
                show_text: true,
                max_text: 50,
            },
        );
        assert!(s.contains("truncated at 50 chars"));
        assert!(s.contains("\x1b[1;32m"));
    }

    #[test]
    fn json_report_is_valid() {
        let s = render_json(&report());
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["tool"], "baudhound");
        let ch = &v["files"][0]["channels"][1];
        assert_eq!(ch["role"], "uart-tx");
        assert_eq!(ch["uart"]["standard"], 115200);
        assert_eq!(ch["uart"]["framing"], "8N1");
        assert!(ch["text"].as_str().unwrap().contains("Starting kernel"));
        assert_eq!(v["files"][0]["channels"][2]["role"], "clock");
    }

    #[test]
    fn hint_for_silent_capture() {
        let h = wiring_hints(&[]);
        assert!(h[0].contains("power-cycle"));
    }
}
