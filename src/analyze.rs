//! Per-channel classification and UART candidate ranking.

use serde::Serialize;

use crate::baud::{candidate_bauds, estimate_bit_ticks, snap};
use crate::capture::{Capture, Channel};
use crate::highlight::{Finding, find_interesting};
use crate::uart::{Decoded, Frame, Framing, UartConfig, decode};

/// Minimum score for a channel to be reported as UART.
pub const UART_THRESHOLD: f64 = 0.6;

/// Analysis knobs.
#[derive(Debug, Clone)]
pub struct AnalyzeOptions {
    /// Force this baud rate instead of estimating it.
    pub baud: Option<f64>,
    /// Force this frame format instead of trying the usual ones.
    pub framing: Option<Framing>,
    /// How many candidates to keep per channel.
    pub top: usize,
    /// Frames decoded per candidate while scoring (the winner is then
    /// decoded in full).
    pub score_frames: usize,
}

impl Default for AnalyzeOptions {
    fn default() -> Self {
        Self {
            baud: None,
            framing: None,
            top: 3,
            score_frames: 3000,
        }
    }
}

/// What a channel most likely is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    /// UART carrying the most traffic: the target's transmit line.
    UartTx,
    /// Another UART line with less traffic (often echoed keystrokes on the
    /// target's receive line).
    UartRx,
    /// Periodic signal: SPI SCK, I2C SCL, an oscillator, PWM...
    Clock,
    /// No activity, held high (an unused UART RX input is pulled up).
    IdleHigh,
    /// No activity, held low (often GND).
    IdleLow,
    /// Activity that is neither UART nor a clock.
    Unknown,
}

impl Role {
    pub fn label(self) -> &'static str {
        match self {
            Role::UartTx => "uart-tx",
            Role::UartRx => "uart-rx",
            Role::Clock => "clock",
            Role::IdleHigh => "idle-high",
            Role::IdleLow => "idle-low",
            Role::Unknown => "unknown",
        }
    }

    pub fn is_uart(self) -> bool {
        matches!(self, Role::UartTx | Role::UartRx)
    }
}

/// One scored decoding hypothesis.
#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    /// Baud rate used for decoding.
    pub baud: f64,
    /// The standard rate this matches, if any.
    pub standard: Option<u32>,
    pub framing: Framing,
    pub inverted: bool,
    pub frames: usize,
    pub framing_errors: usize,
    pub parity_errors: usize,
    /// Share of decoded bytes that are printable ASCII or common whitespace.
    pub printable_ratio: f64,
    /// Mean distance of in-frame edges from bit boundaries (bit periods).
    pub phase_error: Option<f64>,
    /// 0..1, higher is better.
    pub score: f64,
}

impl Candidate {
    pub fn error_rate(&self) -> f64 {
        if self.frames == 0 {
            1.0
        } else {
            (self.framing_errors + self.parity_errors) as f64 / self.frames as f64
        }
    }
}

/// Periodic-signal measurements.
#[derive(Debug, Clone, Serialize)]
pub struct ClockInfo {
    pub frequency_hz: f64,
    /// Fraction of a period spent high.
    pub duty: f64,
    /// True when the clock runs in bursts separated by idle gaps (SPI, I2C).
    pub bursty: bool,
    /// Fraction of pulses matching the typical width (1.0 = perfectly regular).
    pub regularity: f64,
}

/// Final UART verdict for a channel.
#[derive(Debug, Clone, Serialize)]
pub struct UartResult {
    #[serde(flatten)]
    pub best: Candidate,
    /// Baud rate measured from pulse widths (before snapping).
    pub measured_baud: Option<f64>,
    /// True when the measured rate is not close to any standard rate.
    pub nonstandard: bool,
    /// Bytes in the full decode.
    pub bytes: usize,
    /// Frames with framing or parity errors in the full decode.
    pub errors: usize,
}

/// Everything known about one channel.
#[derive(Debug, Clone, Serialize)]
pub struct ChannelReport {
    pub index: usize,
    pub name: String,
    pub role: Role,
    pub edges: usize,
    pub idle_high: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uart: Option<UartResult>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<Candidate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clock: Option<ClockInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<Finding>,
    /// Raw decoded values (not serialized; used for rendering).
    #[serde(skip)]
    pub frames: Vec<Frame>,
}

fn median(v: &mut [u64]) -> Option<u64> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    Some(v[v.len() / 2])
}

/// Detects periodic signals. Gaps (pulses much longer than typical) are
/// tolerated so bursty SPI/I2C clocks are recognised too.
pub fn detect_clock(ch: &Channel, samplerate: f64) -> Option<ClockInfo> {
    let pulses: Vec<(bool, u64)> = ch.pulses().take(200_000).collect();
    if pulses.len() < 16 {
        return None;
    }
    let mut highs: Vec<u64> = pulses.iter().filter(|p| p.0).map(|p| p.1).collect();
    let mut lows: Vec<u64> = pulses.iter().filter(|p| !p.0).map(|p| p.1).collect();
    let mh = median(&mut highs)? as f64;
    let ml = median(&mut lows)? as f64;
    let (mut regular, mut nongap) = (0usize, 0usize);
    for &(level, w) in &pulses {
        let m = if level { mh } else { ml };
        let w = w as f64;
        if w <= 3.0 * m + 1.0 {
            nongap += 1;
            if (w - m).abs() <= 0.2 * m + 1.0 {
                regular += 1;
            }
        }
    }
    let gaps = pulses.len() - nongap;
    let regularity = regular as f64 / nongap.max(1) as f64;
    if nongap < 16 || regularity < 0.9 || gaps as f64 > 0.3 * pulses.len() as f64 {
        return None;
    }
    Some(ClockInfo {
        frequency_hz: samplerate / (mh + ml),
        duty: mh / (mh + ml),
        bursty: gaps > 0,
        regularity,
    })
}

fn is_printable(v: u16) -> bool {
    matches!(v, 0x20..=0x7e | 0x09 | 0x0a | 0x0d | 0x1b | 0x08)
}

/// Scores one decode. Combines frame validity, bit-boundary alignment and
/// text plausibility, then penalises idle-polarity mismatch and tiny samples.
pub fn score(decoded: &Decoded, cfg: &UartConfig, idle_high: Option<bool>) -> f64 {
    let n = decoded.frames.len();
    if n == 0 {
        return 0.0;
    }
    let errors = decoded
        .frames
        .iter()
        .filter(|f| f.framing_error || f.parity_error)
        .count();
    let valid = 1.0 - errors as f64 / n as f64;
    let timing = match decoded.mean_phase_error() {
        Some(p) => (1.0 - p / 0.25).clamp(0.0, 1.0),
        None => 0.5,
    };
    let printable = decoded
        .frames
        .iter()
        .filter(|f| is_printable(f.value))
        .count() as f64
        / n as f64;
    let mut s = 0.45 * valid + 0.30 * timing + 0.25 * printable;
    if idle_high == Some(cfg.inverted) {
        s *= 0.6;
    }
    s * (n.min(8) as f64 / 8.0).sqrt()
}

fn build_candidate(
    ch: &Channel,
    cfg: UartConfig,
    samplerate: f64,
    idle_high: Option<bool>,
    limit: usize,
) -> Candidate {
    let d = decode(ch, &cfg, Some(limit));
    let baud = samplerate / cfg.bit_ticks;
    let n = d.frames.len();
    Candidate {
        baud,
        standard: snap(baud, 0.005),
        framing: cfg.framing,
        inverted: cfg.inverted,
        frames: n,
        framing_errors: d.framing_errors(),
        parity_errors: d.parity_errors(),
        printable_ratio: if n == 0 {
            0.0
        } else {
            d.frames.iter().filter(|f| is_printable(f.value)).count() as f64 / n as f64
        },
        phase_error: d.mean_phase_error(),
        score: score(&d, &cfg, idle_high),
    }
}

/// Idle level of a serial line, if it is evident: a run longer than any run
/// that can occur inside a frame (12 bit periods) is idle time.
pub fn idle_hint(ch: &Channel, num_samples: u64, bit_ticks: f64) -> Option<bool> {
    let min = (12.0 * bit_ticks) as u64;
    let mut high = 0u64;
    let mut low = 0u64;
    let mut note = |level: bool, w: u64| {
        if level {
            high = high.max(w);
        } else {
            low = low.max(w);
        }
    };
    if let (Some(&first), Some(&last)) = (ch.edges.first(), ch.edges.last()) {
        note(ch.initial, first);
        note(ch.final_level(), num_samples.saturating_sub(last));
    }
    for (level, w) in ch.pulses() {
        note(level, w);
    }
    match (high >= min, low >= min) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        (true, true) => Some(high >= low),
        (false, false) => None,
    }
}

/// Small deterministic preferences used to break ties between candidates
/// that decode equally well: standard rates, common framings, normal polarity.
fn preference(c: &Candidate) -> f64 {
    let fi = Framing::CANDIDATES
        .iter()
        .position(|f| *f == c.framing)
        .unwrap_or(Framing::CANDIDATES.len());
    let mut p = 0.0;
    if c.standard.is_some() {
        p += 0.002;
    }
    p += 0.0004 * (Framing::CANDIDATES.len() - fi) as f64;
    if !c.inverted {
        p += 0.0001;
    }
    p
}

/// Start-to-start spacing check: back-to-back 8N1 frames are 10 bits apart,
/// 8N2 frames 11. If no frame ever follows 10 bits after the previous one
/// but many follow at 11, the transmitter uses two stop bits.
fn looks_like_two_stop_bits(frames: &[Frame], bit_ticks: f64) -> bool {
    let (mut d10, mut d11) = (0usize, 0usize);
    for w in frames.windows(2) {
        let d = ((w[1].start - w[0].start) as f64 / bit_ticks).round();
        if d == 10.0 {
            d10 += 1;
        } else if d == 11.0 {
            d11 += 1;
        }
    }
    d10 == 0 && d11 >= 3.max(frames.len() / 4)
}

/// Ranks UART hypotheses for one channel, best first.
pub fn uart_candidates(
    ch: &Channel,
    samplerate: f64,
    num_samples: u64,
    opts: &AnalyzeOptions,
) -> (Vec<Candidate>, Option<f64>) {
    let widths: Vec<u64> = ch.pulses().take(200_000).map(|p| p.1).collect();
    let bit = estimate_bit_ticks(&widths);
    let measured = bit.map(|b| samplerate / b);
    let bauds = match (opts.baud, bit) {
        (Some(b), _) => vec![b],
        (None, Some(bit)) => candidate_bauds(samplerate, bit),
        (None, None) => return (Vec::new(), None),
    };
    let framings: Vec<Framing> = match opts.framing {
        Some(f) => vec![f],
        None => Framing::CANDIDATES.to_vec(),
    };
    let mut cands = Vec::new();
    for &baud in &bauds {
        let bit_ticks = samplerate / baud;
        let idle = idle_hint(ch, num_samples, bit_ticks);
        if bit_ticks < 2.5 {
            // Fewer than ~3 samples per bit cannot be decoded reliably.
            continue;
        }
        for &framing in &framings {
            for inverted in [false, true] {
                let cfg = UartConfig {
                    bit_ticks,
                    framing,
                    inverted,
                };
                cands.push(build_candidate(
                    ch,
                    cfg,
                    samplerate,
                    idle,
                    opts.score_frames,
                ));
            }
        }
    }
    cands.sort_by(|a, b| (b.score + preference(b)).total_cmp(&(a.score + preference(a))));
    // Keep only the best of near-identical hypotheses (raw vs snapped rate).
    let mut kept: Vec<Candidate> = Vec::with_capacity(cands.len());
    for c in cands {
        let dup = kept.iter().any(|k| {
            k.framing == c.framing
                && k.inverted == c.inverted
                && (k.baud - c.baud).abs() / k.baud < 0.01
        });
        if !dup {
            kept.push(c);
        }
    }
    let mut cands = kept;
    // A transmitter a few percent off a standard rate decodes slightly better
    // at its exact rate, but users want the standard setting. Promote the
    // standard rate when it is nearly as good.
    if let Some(top) = cands.first()
        && top.standard.is_none()
        && let Some(pos) = cands.iter().position(|c| {
            c.standard.is_some()
                && c.framing == top.framing
                && c.inverted == top.inverted
                && c.score >= top.score - 0.15
                && c.error_rate() <= top.error_rate() + 0.02
        })
    {
        let c = cands.remove(pos);
        cands.insert(0, c);
    }
    (cands, measured)
}

/// Renders decoded frames as text. Printable ASCII, newlines and tabs are
/// kept, carriage returns and ANSI colour sequences dropped, backspaces
/// applied, framing-error bytes shown as U+FFFD and other bytes as `\xNN`.
pub fn render_text(frames: &[Frame]) -> String {
    let mut s = String::new();
    let mut i = 0;
    while i < frames.len() {
        let f = frames[i];
        i += 1;
        if f.framing_error && f.value == 0 {
            // Break condition or line held low.
            continue;
        }
        if f.framing_error || f.parity_error {
            s.push('\u{FFFD}');
            continue;
        }
        match f.value {
            0x1b => {
                // Skip CSI sequences such as ESC [ 1 ; 32 m.
                if frames.get(i).map(|f| f.value) == Some(u16::from(b'[')) {
                    i += 1;
                    while let Some(n) = frames.get(i) {
                        i += 1;
                        if (0x40..=0x7e).contains(&n.value) {
                            break;
                        }
                    }
                }
            }
            0x0d => {}
            0x08 => {
                if !s.ends_with('\n') {
                    s.pop();
                }
            }
            0x0a => s.push('\n'),
            0x09 => s.push('\t'),
            v @ 0x20..=0x7e => s.push(char::from(v as u8)),
            v => s.push_str(&format!("\\x{v:02x}")),
        }
    }
    s
}

/// Analyses one channel.
pub fn analyze_channel(
    ch: &Channel,
    index: usize,
    samplerate: f64,
    num_samples: u64,
    opts: &AnalyzeOptions,
) -> ChannelReport {
    let idle_high = ch.dominant_level(num_samples);
    let mut rep = ChannelReport {
        index,
        name: ch.name.clone(),
        role: if idle_high {
            Role::IdleHigh
        } else {
            Role::IdleLow
        },
        edges: ch.edges.len(),
        idle_high,
        note: None,
        uart: None,
        candidates: Vec::new(),
        clock: None,
        text: None,
        findings: Vec::new(),
        frames: Vec::new(),
    };
    if ch.edges.is_empty() {
        return rep;
    }
    if opts.baud.is_none()
        && let Some(clock) = detect_clock(ch, samplerate)
    {
        rep.role = Role::Clock;
        rep.clock = Some(clock);
        return rep;
    }
    let (cands, measured) = uart_candidates(ch, samplerate, num_samples, opts);
    let Some(best) = cands.first().cloned() else {
        rep.role = Role::Unknown;
        rep.note = Some(format!("only {} edges, too few to analyse", ch.edges.len()));
        return rep;
    };
    rep.candidates = cands.into_iter().take(opts.top.max(1)).collect();
    if best.score < UART_THRESHOLD || best.frames < 3 {
        rep.role = Role::Unknown;
        rep.note = Some(if ch.edges.len() < 8 {
            format!("only {} edges", ch.edges.len())
        } else {
            "irregular activity that does not decode as UART".to_string()
        });
        return rep;
    }

    let mut best = best;
    let mut cfg = UartConfig {
        bit_ticks: samplerate / best.baud,
        framing: best.framing,
        inverted: best.inverted,
    };
    let mut full = decode(ch, &cfg, None);
    if opts.framing.is_none()
        && best.framing == Framing::F8N1
        && looks_like_two_stop_bits(&full.frames, cfg.bit_ticks)
    {
        cfg.framing = Framing::F8N2;
        best.framing = Framing::F8N2;
        full = decode(ch, &cfg, None);
        if let Some(c) = rep.candidates.first_mut() {
            c.framing = Framing::F8N2;
        }
    }
    let errors = full
        .frames
        .iter()
        .filter(|f| f.framing_error || f.parity_error)
        .count();
    let text = render_text(&full.frames);
    rep.findings = find_interesting(&text);
    rep.text = Some(text);
    rep.role = Role::UartRx; // promoted to TX by `assign_roles`
    rep.uart = Some(UartResult {
        nonstandard: measured.is_some_and(|m| snap(m, 0.03).is_none()),
        measured_baud: measured,
        bytes: full.frames.len(),
        errors,
        best,
    });
    rep.frames = full.frames;
    rep
}

/// Labels the busiest UART as TX, adds cross-channel notes.
fn assign_roles(reports: &mut [ChannelReport]) {
    let tx = reports
        .iter()
        .enumerate()
        .filter(|(_, r)| r.role.is_uart())
        .max_by_key(|(_, r)| r.uart.as_ref().map_or(0, |u| u.bytes))
        .map(|(i, _)| i);
    let clock = reports
        .iter()
        .find(|r| r.role == Role::Clock)
        .map(|r| r.name.clone());
    let tx_inverted = tx
        .and_then(|i| reports[i].uart.as_ref())
        .is_some_and(|u| u.best.inverted);
    for (i, r) in reports.iter_mut().enumerate() {
        match r.role {
            Role::UartRx if Some(i) == tx => r.role = Role::UartTx,
            Role::UartRx => {
                r.note = Some(
                    "less traffic than the main UART: likely the target's RX (your keystrokes)"
                        .into(),
                );
            }
            Role::IdleHigh if tx.is_some() && !tx_inverted => {
                r.note = Some(
                    "no activity, idle high: could be the target's RX input (pulled up)".into(),
                );
            }
            Role::IdleLow if tx_inverted => {
                r.note = Some(
                    "no activity, idle low like the inverted TX: could be the target's RX input"
                        .into(),
                );
            }
            Role::IdleHigh => r.note = Some("no activity".into()),
            Role::IdleLow => r.note = Some("no activity, held low (GND or unused)".into()),
            Role::Clock => {
                let c = r.clock.as_ref().expect("clock role has clock info");
                r.note = Some(if c.bursty {
                    "bursty clock: SPI SCK or I2C SCL?".into()
                } else {
                    "continuous clock or PWM".into()
                });
            }
            Role::Unknown => {
                if let (Some(c), Some(note)) = (&clock, r.note.as_mut()) {
                    note.push_str(&format!("; a clock is on {c}, so this may be SPI/I2C data"));
                }
            }
            Role::UartTx => {}
        }
    }
}

/// Analyses every channel of a capture. `only` restricts to channel indices.
pub fn analyze_capture(
    cap: &Capture,
    opts: &AnalyzeOptions,
    only: Option<&[usize]>,
) -> Vec<ChannelReport> {
    let mut reports: Vec<ChannelReport> = cap
        .channels
        .iter()
        .enumerate()
        .filter(|(i, _)| only.is_none_or(|o| o.contains(i)))
        .map(|(i, ch)| analyze_channel(ch, i, cap.samplerate, cap.num_samples, opts))
        .collect();
    assign_roles(&mut reports);
    reports
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::{
        GenSpec, Rng, UartSignal, clock_channel, generate, noise_channel, uart_channel,
    };

    const TEXT: &[u8] = b"U-Boot 2020.04 (Mar 12 2024)\r\nDRAM:  128 MiB\r\nHit any key to stop autoboot:  0\r\nStarting kernel ...\r\n";

    fn analyze_signal(sig: UartSignal, sr: f64, glitches: usize, seed: u64) -> ChannelReport {
        let mut rng = Rng::new(seed);
        let (probe, _) = uart_channel("x", TEXT, &sig, sr, 0.001, &[], &mut rng);
        let len = probe.edges.last().unwrap() + (sr * 0.001) as u64;
        let g: Vec<u64> = (0..glitches).map(|_| rng.below(len - 2)).collect();
        let (ch, _) = uart_channel("x", TEXT, &sig, sr, 0.001, &g, &mut Rng::new(seed));
        analyze_channel(&ch, 0, sr, len, &AnalyzeOptions::default())
    }

    fn assert_detects(sig: UartSignal, sr: f64) {
        let r = analyze_signal(sig, sr, 0, 9);
        let u = r.uart.as_ref().unwrap_or_else(|| {
            panic!(
                "no UART found for {sig:?} at {sr}: {:?}",
                r.candidates.first()
            )
        });
        assert_eq!(
            u.best.framing, sig.framing,
            "{sig:?} at {sr}: {:?}",
            r.candidates
        );
        assert_eq!(u.best.inverted, sig.inverted, "{sig:?}");
        let rel = (u.best.baud - sig.baud).abs() / sig.baud;
        assert!(rel < 0.01, "baud {} vs {}", u.best.baud, sig.baud);
        assert_eq!(u.errors, 0, "{sig:?}");
        assert!(
            r.text.as_deref().unwrap().contains("Hit any key"),
            "{sig:?}"
        );
    }

    #[test]
    fn detects_standard_bauds_8n1() {
        for (baud, sr) in [
            (300.0, 100_000.0),
            (9600.0, 1e6),
            (57600.0, 1e6),
            (74880.0, 1e6),
            (115200.0, 1e6),
            (230400.0, 4e6),
            (250000.0, 4e6),
            (460800.0, 8e6),
            (921600.0, 8e6),
            (1_500_000.0, 24e6),
            (3_000_000.0, 24e6),
            (4_000_000.0, 50e6),
        ] {
            assert_detects(
                UartSignal {
                    baud,
                    ..UartSignal::default()
                },
                sr,
            );
        }
    }

    #[test]
    fn detects_low_oversampling() {
        // ~4.3 samples per bit.
        assert_detects(
            UartSignal {
                baud: 921_600.0,
                ..UartSignal::default()
            },
            4e6,
        );
    }

    #[test]
    fn detects_every_framing() {
        for framing in Framing::CANDIDATES {
            assert_detects(
                UartSignal {
                    framing,
                    ..UartSignal::default()
                },
                2e6,
            );
        }
    }

    #[test]
    fn detects_inverted_lines() {
        for framing in [Framing::F8N1, Framing::F7E1, Framing::F8O1] {
            assert_detects(
                UartSignal {
                    framing,
                    inverted: true,
                    ..UartSignal::default()
                },
                1e6,
            );
        }
    }

    #[test]
    fn tolerates_jitter_and_clock_skew() {
        assert_detects(
            UartSignal {
                jitter: 0.12,
                skew: 0.015,
                ..UartSignal::default()
            },
            2e6,
        );
        assert_detects(
            UartSignal {
                baud: 57600.0,
                jitter: 0.10,
                skew: -0.02,
                ..UartSignal::default()
            },
            1e6,
        );
    }

    #[test]
    fn tolerates_glitch_noise() {
        let r = analyze_signal(UartSignal::default(), 2e6, 40, 4);
        let u = r.uart.expect("uart");
        assert_eq!(u.best.standard, Some(115_200));
        assert_eq!(u.best.framing, Framing::F8N1);
        assert!(r.text.unwrap().contains("Starting kernel"));
    }

    #[test]
    fn reports_nonstandard_baud() {
        let r = analyze_signal(
            UartSignal {
                baud: 100_000.0,
                ..UartSignal::default()
            },
            2e6,
            0,
            2,
        );
        let u = r.uart.expect("uart");
        assert!(u.nonstandard);
        assert!((u.best.baud - 100_000.0).abs() < 1000.0, "{}", u.best.baud);
        assert_eq!(u.best.standard, None);
        assert!(r.text.unwrap().contains("Starting kernel"));
    }

    #[test]
    fn detects_two_stop_bits_with_back_to_back_frames() {
        let r = analyze_signal(
            UartSignal {
                framing: Framing::F8N2,
                ..UartSignal::default()
            },
            1e6,
            0,
            1,
        );
        assert_eq!(r.uart.unwrap().best.framing, Framing::F8N2);
    }

    #[test]
    fn classifies_clock_and_noise_and_idle() {
        let sr = 4e6;
        let clk = clock_channel("c", 500_000.0, sr, 0.0, 0.01, Some((8, 4)));
        let r = analyze_channel(&clk, 0, sr, 40_000, &AnalyzeOptions::default());
        assert_eq!(r.role, Role::Clock);
        let c = r.clock.unwrap();
        assert!(c.bursty);
        assert!((c.frequency_hz - 500_000.0).abs() < 1.0);

        let cont = clock_channel("c", 1_000_000.0, sr, 0.0, 0.01, None);
        let r = analyze_channel(&cont, 0, sr, 40_000, &AnalyzeOptions::default());
        assert_eq!(r.role, Role::Clock);
        assert!(!r.clock.unwrap().bursty);

        let mut rng = Rng::new(5);
        let noise = noise_channel("n", sr, 400_000, 3000, &mut rng);
        let r = analyze_channel(&noise, 0, sr, 400_000, &AnalyzeOptions::default());
        assert_eq!(r.role, Role::Unknown, "{:?}", r.candidates.first());

        let idle = Channel::constant("i", true);
        assert_eq!(
            analyze_channel(&idle, 0, sr, 10, &AnalyzeOptions::default()).role,
            Role::IdleHigh
        );
        let gnd = Channel::constant("g", false);
        assert_eq!(
            analyze_channel(&gnd, 0, sr, 10, &AnalyzeOptions::default()).role,
            Role::IdleLow
        );
    }

    #[test]
    fn full_capture_assigns_tx_and_rx() {
        let spec = GenSpec {
            rx: Some(b"root\n".to_vec()),
            clock_hz: Some(250_000.0),
            floating: true,
            glitches: 10,
            ..GenSpec::default()
        };
        let cap = generate(&spec);
        let reps = analyze_capture(&cap, &AnalyzeOptions::default(), None);
        let roles: Vec<Role> = reps.iter().map(|r| r.role).collect();
        assert_eq!(
            roles,
            vec![Role::UartRx, Role::UartTx, Role::Clock, Role::Unknown]
        );
        assert_eq!(reps[0].text.as_deref(), Some("root\n"));
        let tags: Vec<&str> = reps[1].findings.iter().map(|f| f.tag).collect();
        for t in [
            "uboot-autoboot",
            "kernel-start",
            "kernel-cmdline",
            "login-prompt",
        ] {
            assert!(tags.contains(&t), "missing {t} in {tags:?}");
        }
        assert!(reps[3].note.as_deref().unwrap().contains("SPI/I2C"));
    }

    #[test]
    fn idle_rx_gets_hint_note() {
        let cap = generate(&GenSpec::default());
        let reps = analyze_capture(&cap, &AnalyzeOptions::default(), Some(&[0, 1]));
        assert_eq!(reps[0].role, Role::IdleHigh);
        assert!(reps[0].note.as_deref().unwrap().contains("RX"));
        assert_eq!(reps[1].role, Role::UartTx);
    }

    #[test]
    fn forced_baud_and_framing_are_respected() {
        let cap = generate(&GenSpec::default());
        let opts = AnalyzeOptions {
            baud: Some(115_200.0),
            framing: Some(Framing::F8N1),
            ..AnalyzeOptions::default()
        };
        let r = analyze_channel(&cap.channels[1], 1, cap.samplerate, cap.num_samples, &opts);
        assert_eq!(r.candidates.len(), 2);
        assert_eq!(r.uart.unwrap().best.baud, 115_200.0);
    }

    #[test]
    fn render_text_cleans_control_sequences() {
        let mk = |v: &[u8]| -> Vec<Frame> {
            v.iter()
                .map(|&b| Frame {
                    start: 0,
                    value: u16::from(b),
                    framing_error: false,
                    parity_error: false,
                })
                .collect()
        };
        assert_eq!(
            render_text(&mk(b"a\r\nb\x1b[1;32mc\x1b[0m\tz\x01")),
            "a\nbc\tz\\x01"
        );
        assert_eq!(render_text(&mk(b"10\x08\x089")), "9");
        let mut f = mk(b"ab");
        f[1].framing_error = true;
        assert_eq!(render_text(&f), "a\u{FFFD}");
    }
}
