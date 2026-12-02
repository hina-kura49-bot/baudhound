//! UART frame formats and an edge-driven UART decoder.

use std::fmt;
use std::str::FromStr;

use serde::{Serialize, Serializer};

use crate::capture::Channel;

/// Parity mode of a UART frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Parity {
    None,
    Even,
    Odd,
}

/// Data bits, parity and stop bits of a UART frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Framing {
    pub data_bits: u8,
    pub parity: Parity,
    pub stop_bits: u8,
}

impl Framing {
    pub const F8N1: Framing = Framing::new(8, Parity::None, 1);
    pub const F7E1: Framing = Framing::new(7, Parity::Even, 1);
    pub const F8E1: Framing = Framing::new(8, Parity::Even, 1);
    pub const F8O1: Framing = Framing::new(8, Parity::Odd, 1);
    pub const F8N2: Framing = Framing::new(8, Parity::None, 2);

    /// Framings tried during auto-detection, most common first. The order is
    /// also used as a tie-breaker.
    pub const CANDIDATES: [Framing; 5] = [
        Framing::F8N1,
        Framing::F7E1,
        Framing::F8E1,
        Framing::F8O1,
        Framing::F8N2,
    ];

    pub const fn new(data_bits: u8, parity: Parity, stop_bits: u8) -> Self {
        Self {
            data_bits,
            parity,
            stop_bits,
        }
    }

    /// Total bits per frame including the start bit.
    pub fn frame_bits(&self) -> u32 {
        1 + u32::from(self.data_bits)
            + u32::from(self.parity != Parity::None)
            + u32::from(self.stop_bits)
    }

    /// Computes the parity bit for `value` (only meaningful with parity).
    pub fn parity_bit(&self, value: u16) -> bool {
        let odd_ones = value.count_ones() % 2 == 1;
        match self.parity {
            Parity::Even => odd_ones,
            Parity::Odd => !odd_ones,
            Parity::None => false,
        }
    }
}

impl fmt::Display for Framing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let p = match self.parity {
            Parity::None => 'N',
            Parity::Even => 'E',
            Parity::Odd => 'O',
        };
        write!(f, "{}{}{}", self.data_bits, p, self.stop_bits)
    }
}

impl FromStr for Framing {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let b = s.trim().as_bytes();
        let err = || format!("invalid framing `{s}` (expected e.g. 8N1, 7E1, 8O2)");
        if b.len() != 3 {
            return Err(err());
        }
        let data_bits = match b[0] {
            c @ b'5'..=b'9' => c - b'0',
            _ => return Err(err()),
        };
        let parity = match b[1].to_ascii_uppercase() {
            b'N' => Parity::None,
            b'E' => Parity::Even,
            b'O' => Parity::Odd,
            _ => return Err(err()),
        };
        let stop_bits = match b[2] {
            b'1' => 1,
            b'2' => 2,
            _ => return Err(err()),
        };
        Ok(Framing::new(data_bits, parity, stop_bits))
    }
}

impl Serialize for Framing {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// Everything needed to decode one UART line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UartConfig {
    /// Bit period in capture ticks.
    pub bit_ticks: f64,
    pub framing: Framing,
    /// Inverted lines idle low and use high for a logical 0.
    pub inverted: bool,
}

/// One decoded UART frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Frame {
    /// Tick of the start-bit edge.
    pub start: u64,
    /// Data bits, LSB first on the wire.
    pub value: u16,
    pub framing_error: bool,
    pub parity_error: bool,
}

/// Decoder output: the frames plus bit-timing statistics.
#[derive(Debug, Clone, Default)]
pub struct Decoded {
    pub frames: Vec<Frame>,
    /// Sum of |distance of an in-frame edge from the nearest bit boundary|,
    /// in bit periods.
    pub phase_error_sum: f64,
    /// Number of in-frame edges that contributed to `phase_error_sum`.
    pub phase_samples: usize,
}

impl Decoded {
    pub fn framing_errors(&self) -> usize {
        self.frames.iter().filter(|f| f.framing_error).count()
    }

    pub fn parity_errors(&self) -> usize {
        self.frames.iter().filter(|f| f.parity_error).count()
    }

    /// Mean edge phase error in bit periods (0 = perfect, ~0.25 = random).
    pub fn mean_phase_error(&self) -> Option<f64> {
        (self.phase_samples > 0).then(|| self.phase_error_sum / self.phase_samples as f64)
    }
}

/// Samples the line around `t` (three points, majority vote) so that a
/// single-sample glitch cannot flip a bit.
fn sample(ch: &Channel, t: f64, delta: f64) -> bool {
    let at = |x: f64| ch.level_at(x.max(0.0) as u64);
    let votes = u8::from(at(t - delta)) + u8::from(at(t)) + u8::from(at(t + delta));
    votes >= 2
}

/// Decodes UART frames from a channel.
///
/// The decoder works like a hardware receiver: it waits for an idle-to-active
/// edge, checks the start bit in its middle, samples every following bit in
/// its centre, verifies parity and stop bits, and then resumes searching from
/// the middle of the last stop bit. `limit` stops after that many frames.
pub fn decode(ch: &Channel, cfg: &UartConfig, limit: Option<usize>) -> Decoded {
    let mut out = Decoded::default();
    let bit = cfg.bit_ticks;
    if bit.is_nan() || bit < 1.0 {
        return out;
    }
    let idle = !cfg.inverted;
    let active = !idle;
    let f = cfg.framing;
    let nbits = f64::from(f.frame_bits());
    let delta = (bit / 6.0).floor();
    let edges = &ch.edges;
    let mut i = 0usize;

    while i < edges.len() {
        if ch.level_after(i) != active {
            i += 1;
            continue;
        }
        // The real transition happened somewhere in (e - 1, e].
        let t0 = edges[i] as f64 - 0.5;
        if sample(ch, t0 + 0.5 * bit, delta) != active {
            // Too short to be a start bit: a glitch.
            i += 1;
            continue;
        }
        let at_bit = |k: f64| sample(ch, t0 + (k + 0.5) * bit, delta) == idle;
        let mut value: u16 = 0;
        for k in 0..f.data_bits {
            if at_bit(1.0 + f64::from(k)) {
                value |= 1 << k;
            }
        }
        let mut pos = 1.0 + f64::from(f.data_bits);
        let mut parity_error = false;
        if f.parity != Parity::None {
            parity_error = at_bit(pos) != f.parity_bit(value);
            pos += 1.0;
        }
        let mut framing_error = false;
        for _ in 0..f.stop_bits {
            if !at_bit(pos) {
                framing_error = true;
            }
            pos += 1.0;
        }

        // Every edge inside the frame should sit on a bit boundary.
        let end = t0 + (nbits - 0.5) * bit;
        let mut j = i + 1;
        while j < edges.len() && (edges[j] as f64 - 0.5) < end {
            let p = (edges[j] as f64 - 0.5 - t0) / bit;
            out.phase_error_sum += (p - p.round()).abs();
            out.phase_samples += 1;
            j += 1;
        }

        out.frames.push(Frame {
            start: edges[i],
            value,
            framing_error,
            parity_error,
        });
        if limit.is_some_and(|l| out.frames.len() >= l) {
            break;
        }
        let resume = t0 + (nbits - 0.5) * bit;
        let next = edges.partition_point(|&e| (e as f64) <= resume);
        i = next.max(i + 1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::{Rng, UartSignal, uart_channel};

    fn cfg(bit: f64, framing: Framing, inverted: bool) -> UartConfig {
        UartConfig {
            bit_ticks: bit,
            framing,
            inverted,
        }
    }

    #[test]
    fn framing_parse_and_display() {
        for s in ["8N1", "7E1", "8E1", "8O1", "8N2"] {
            assert_eq!(s.parse::<Framing>().unwrap().to_string(), s);
        }
        assert_eq!("8n1".parse::<Framing>().unwrap(), Framing::F8N1);
        assert!("8X1".parse::<Framing>().is_err());
        assert!("4N1".parse::<Framing>().is_err());
        assert!("8N3".parse::<Framing>().is_err());
        assert_eq!(Framing::F8N1.frame_bits(), 10);
        assert_eq!(Framing::F7E1.frame_bits(), 10);
        assert_eq!(Framing::F8E1.frame_bits(), 11);
        assert_eq!(Framing::F8N2.frame_bits(), 11);
    }

    #[test]
    fn parity_bit_matches_definition() {
        let e = Framing::F8E1;
        let o = Framing::F8O1;
        assert!(!e.parity_bit(0x00));
        assert!(e.parity_bit(0x01));
        assert!(o.parity_bit(0x00));
        assert!(!o.parity_bit(0x01));
        assert!(o.parity_bit(0x03));
    }

    fn roundtrip(framing: Framing, inverted: bool) {
        let data = b"Hello, UART! 0123456789 ~\x7f";
        let sr = 1_000_000.0;
        let baud = 115_200.0;
        let sig = UartSignal {
            baud,
            framing,
            inverted,
            ..UartSignal::default()
        };
        let mut rng = Rng::new(7);
        let (ch, _) = uart_channel("D0", data, &sig, sr, 0.001, &[], &mut rng);
        let mask = (1u16 << framing.data_bits) - 1;
        let d = decode(&ch, &cfg(sr / baud, framing, inverted), None);
        let got: Vec<u16> = d.frames.iter().map(|f| f.value).collect();
        let want: Vec<u16> = data.iter().map(|&b| u16::from(b) & mask).collect();
        assert_eq!(got, want, "framing {framing} inverted {inverted}");
        assert_eq!(d.framing_errors(), 0);
        assert_eq!(d.parity_errors(), 0);
        assert!(d.mean_phase_error().unwrap() < 0.1);
    }

    #[test]
    fn decodes_every_framing_both_polarities() {
        for f in Framing::CANDIDATES {
            roundtrip(f, false);
            roundtrip(f, true);
        }
    }

    #[test]
    fn wrong_framing_produces_errors() {
        let data = b"The quick brown fox jumps over the lazy dog";
        let sr = 1_000_000.0;
        let sig = UartSignal {
            baud: 115_200.0,
            framing: Framing::F8E1,
            ..UartSignal::default()
        };
        let mut rng = Rng::new(1);
        let (ch, _) = uart_channel("D0", data, &sig, sr, 0.001, &[], &mut rng);
        let d = decode(&ch, &cfg(sr / 115_200.0, Framing::F8N1, false), None);
        assert!(d.framing_errors() > d.frames.len() / 5);
    }

    #[test]
    fn wrong_baud_has_large_phase_error() {
        let data = b"The quick brown fox jumps over the lazy dog";
        let sr = 4_000_000.0;
        let sig = UartSignal {
            baud: 115_200.0,
            ..UartSignal::default()
        };
        let mut rng = Rng::new(1);
        let (ch, _) = uart_channel("D0", data, &sig, sr, 0.001, &[], &mut rng);
        let good = decode(&ch, &cfg(sr / 115_200.0, Framing::F8N1, false), None);
        let bad = decode(&ch, &cfg(sr / 76_800.0, Framing::F8N1, false), None);
        assert!(good.mean_phase_error().unwrap() < 0.05);
        assert!(bad.mean_phase_error().unwrap() > 0.12);
    }

    #[test]
    fn single_sample_glitches_are_ignored() {
        let data = b"glitchy line";
        let sr = 2_000_000.0;
        let sig = UartSignal::default();
        let mut rng = Rng::new(3);
        // Glitches in idle time and inside frames.
        let glitches = [500, 1700, 2105, 3333, 5000];
        let (ch, _) = uart_channel("D0", data, &sig, sr, 0.0005, &glitches, &mut rng);
        let d = decode(&ch, &cfg(sr / sig.baud, Framing::F8N1, false), None);
        let text: Vec<u8> = d.frames.iter().map(|f| f.value as u8).collect();
        assert_eq!(text, data);
    }

    #[test]
    fn limit_stops_early_and_empty_channel_is_fine() {
        let sig = UartSignal::default();
        let mut rng = Rng::new(3);
        let (ch, _) = uart_channel("D0", b"abcdef", &sig, 1e6, 0.0001, &[], &mut rng);
        let d = decode(&ch, &cfg(1e6 / sig.baud, Framing::F8N1, false), Some(2));
        assert_eq!(d.frames.len(), 2);
        let empty = Channel::constant("x", true);
        assert!(
            decode(&empty, &cfg(8.0, Framing::F8N1, false), None)
                .frames
                .is_empty()
        );
        assert!(
            decode(&ch, &cfg(0.5, Framing::F8N1, false), None)
                .frames
                .is_empty()
        );
    }
}
