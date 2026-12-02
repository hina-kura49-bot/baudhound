//! Synthetic signal generation for tests and demos.

use crate::capture::{Capture, Channel};
use crate::uart::{Framing, Parity};

/// Small deterministic xorshift64* generator, so tests and demos are
/// reproducible without an external dependency.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `[0, 1)`.
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Uniform in `[-1, 1)`.
    pub fn symmetric(&mut self) -> f64 {
        self.next_f64() * 2.0 - 1.0
    }

    /// Uniform integer in `[0, n)`; `n` must be non-zero.
    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }
}

/// Parameters of a synthetic UART transmitter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UartSignal {
    pub baud: f64,
    pub framing: Framing,
    pub inverted: bool,
    /// Random displacement of each edge, as a fraction of a bit (uniform ±).
    pub jitter: f64,
    /// Relative clock error of the transmitter (0.02 = 2 % fast).
    pub skew: f64,
    /// Idle bits inserted after every byte.
    pub gap_bits: f64,
    /// Extra idle bits after every `\n`.
    pub line_gap_bits: f64,
}

impl Default for UartSignal {
    fn default() -> Self {
        Self {
            baud: 115_200.0,
            framing: Framing::F8N1,
            inverted: false,
            jitter: 0.0,
            skew: 0.0,
            gap_bits: 0.0,
            line_gap_bits: 0.0,
        }
    }
}

/// Converts toggle times (seconds) plus glitch positions (sample indices) to
/// a channel. Toggles that land on the same sample cancel.
fn toggles_to_channel(
    name: &str,
    initial: bool,
    times: &[f64],
    sr: f64,
    glitches: &[u64],
) -> Channel {
    let mut idx: Vec<u64> = times
        .iter()
        .map(|t| (t * sr).round().max(0.0) as u64)
        .collect();
    for &g in glitches {
        idx.push(g);
        idx.push(g + 1);
    }
    idx.sort_unstable();
    let mut edges: Vec<u64> = Vec::with_capacity(idx.len());
    for e in idx {
        if edges.last() == Some(&e) {
            edges.pop();
        } else {
            edges.push(e);
        }
    }
    let mut initial = initial;
    if edges.first() == Some(&0) {
        edges.remove(0);
        initial = !initial;
    }
    Channel::new(name, initial, edges)
}

/// Generates a UART line transmitting `data`, starting at `start_s` seconds.
/// `glitches` are sample indices where a one-sample spike is added.
/// Returns the channel and the time the last stop bit ends.
pub fn uart_channel(
    name: &str,
    data: &[u8],
    sig: &UartSignal,
    sr: f64,
    start_s: f64,
    glitches: &[u64],
    rng: &mut Rng,
) -> (Channel, f64) {
    let (times, end) = uart_toggles(data, sig, start_s, rng);
    let idle = !sig.inverted;
    (toggles_to_channel(name, idle, &times, sr, glitches), end)
}

fn uart_toggles(data: &[u8], sig: &UartSignal, start_s: f64, rng: &mut Rng) -> (Vec<f64>, f64) {
    let bit = 1.0 / (sig.baud * (1.0 + sig.skew));
    let f = sig.framing;
    let mut times = Vec::new();
    let mut cur = true; // logical mark (idle)
    let mut t = start_s;
    let mask = (1u16 << f.data_bits) - 1;
    for &byte in data {
        let v = u16::from(byte) & mask;
        let mut bits: Vec<bool> = Vec::with_capacity(12);
        bits.push(false);
        for k in 0..f.data_bits {
            bits.push(v >> k & 1 == 1);
        }
        if f.parity != Parity::None {
            bits.push(f.parity_bit(v));
        }
        bits.extend(std::iter::repeat_n(true, usize::from(f.stop_bits)));
        for b in bits {
            if b != cur {
                times.push(t + rng.symmetric() * sig.jitter * bit);
                cur = b;
            }
            t += bit;
        }
        t += sig.gap_bits * bit;
        if byte == b'\n' {
            t += sig.line_gap_bits * bit;
        }
    }
    // Jitter can reorder two edges that are very close; keep them sorted.
    times.sort_by(f64::total_cmp);
    (times, t)
}

/// Generates a clock of `freq` Hz between `start_s` and `end_s`. With
/// `burst = Some((cycles, idle_cycles))` it produces SPI-like bursts.
pub fn clock_channel(
    name: &str,
    freq: f64,
    sr: f64,
    start_s: f64,
    end_s: f64,
    burst: Option<(u32, u32)>,
) -> Channel {
    let period = 1.0 / freq;
    let mut times = Vec::new();
    let mut t = start_s;
    let mut cycle = 0u32;
    while t + period <= end_s {
        let in_burst = match burst {
            Some((on, off)) => cycle % (on + off) < on,
            None => true,
        };
        if in_burst {
            times.push(t);
            times.push(t + period / 2.0);
        }
        t += period;
        cycle += 1;
    }
    toggles_to_channel(name, false, &times, sr, &[])
}

/// Generates a channel with random, irregular toggles (a floating pin or an
/// unrelated data line).
pub fn noise_channel(name: &str, sr: f64, len: u64, toggles: usize, rng: &mut Rng) -> Channel {
    let mut times: Vec<f64> = (0..toggles)
        .map(|_| rng.below(len.max(1)) as f64 / sr)
        .collect();
    times.sort_by(f64::total_cmp);
    toggles_to_channel(name, false, &times, sr, &[])
}

/// A complete synthetic capture description.
#[derive(Debug, Clone)]
pub struct GenSpec {
    pub samplerate: f64,
    pub uart: UartSignal,
    /// Bytes sent by the target (its TX line).
    pub tx: Vec<u8>,
    /// Optional bytes typed into the target (its RX line).
    pub rx: Option<Vec<u8>>,
    /// Optional SPI-like bursty clock on an extra channel.
    pub clock_hz: Option<f64>,
    /// Add a channel with irregular random toggles.
    pub floating: bool,
    /// Number of one-sample glitches sprinkled on the TX line.
    pub glitches: usize,
    pub seed: u64,
    /// Idle time before the first byte, seconds.
    pub lead_in: f64,
}

impl Default for GenSpec {
    fn default() -> Self {
        Self {
            samplerate: 1_000_000.0,
            uart: UartSignal {
                line_gap_bits: 30.0,
                ..UartSignal::default()
            },
            tx: SAMPLE_BOOT_LOG.as_bytes().to_vec(),
            rx: None,
            clock_hz: None,
            floating: false,
            glitches: 0,
            seed: 1,
            lead_in: 0.002,
        }
    }
}

/// Builds a capture: `D0` is the target RX (idle, or `rx` keystrokes), `D1`
/// the target TX, then optional `D2` clock and `D3` floating channel.
pub fn generate(spec: &GenSpec) -> Capture {
    let sr = spec.samplerate;
    let mut rng = Rng::new(spec.seed);
    let (tx_times, tx_end) = uart_toggles(&spec.tx, &spec.uart, spec.lead_in, &mut rng);
    let mut end = tx_end;

    let rx = match &spec.rx {
        Some(keys) if !keys.is_empty() => {
            let sig = UartSignal {
                gap_bits: 400.0,
                ..spec.uart
            };
            let (times, rx_end) = uart_toggles(
                keys,
                &sig,
                spec.lead_in + (tx_end - spec.lead_in) * 0.5,
                &mut rng,
            );
            end = end.max(rx_end);
            toggles_to_channel("D0", !spec.uart.inverted, &times, sr, &[])
        }
        _ => Channel::constant("D0", !spec.uart.inverted),
    };
    end += spec.lead_in;
    let len = (end * sr).ceil() as u64 + 1;

    let glitches: Vec<u64> = (0..spec.glitches)
        .map(|_| rng.below(len.saturating_sub(2).max(1)))
        .collect();
    let tx = toggles_to_channel("D1", !spec.uart.inverted, &tx_times, sr, &glitches);

    let mut channels = vec![rx, tx];
    if let Some(hz) = spec.clock_hz {
        channels.push(clock_channel(
            "D2",
            hz,
            sr,
            spec.lead_in,
            end - spec.lead_in,
            Some((8, 4)),
        ));
    }
    if spec.floating {
        let name = format!("D{}", channels.len());
        let toggles = ((end * 2000.0) as usize).max(64);
        channels.push(noise_channel(&name, sr, len, toggles, &mut rng));
    }
    Capture {
        samplerate: sr,
        num_samples: len,
        channels,
    }
}

/// A short, realistic-looking embedded Linux boot log used by `gen` and the
/// tests.
pub const SAMPLE_BOOT_LOG: &str = "\r
U-Boot SPL 2020.04 (Mar 12 2024 - 10:21:07 +0000)\r
DRAM: 128 MiB\r
Trying to boot from SPI\r
\r
\r
U-Boot 2020.04 (Mar 12 2024 - 10:21:07 +0000)\r
\r
CPU:   ARMv7 Processor rev 5 (v7l)\r
Model: Generic IPCam board\r
DRAM:  128 MiB\r
SF: Detected w25q128 with page size 256 Bytes, erase size 64 KiB, total 16 MiB\r
In:    serial\r
Out:   serial\r
Err:   serial\r
Net:   eth0: ethernet@10050000\r
Hit any key to stop autoboot:  1 \x08\x08\x08 0 \r
SF: 3145728 bytes @ 0x50000 Read: OK\r
## Booting kernel from Legacy Image at 82000000 ...\r
   Image Name:   Linux-4.9.84\r
   Verifying Checksum ... OK\r
   Loading Kernel Image\r
\r
Starting kernel ...\r
\r
[    0.000000] Booting Linux on physical CPU 0x0\r
[    0.000000] Linux version 4.9.84 (builder@buildhost) (gcc version 6.3.0) #1 SMP PREEMPT\r
[    0.000000] Kernel command line: console=ttyS0,115200 root=/dev/mtdblock3 rootfstype=squashfs init=/linuxrc mtdparts=sfc:320K(boot),3072K(kernel),10M(rootfs)\r
[    1.204312] VFS: Mounted root (squashfs filesystem) readonly on device 31:3.\r
[    1.311020] Freeing unused kernel memory: 1024K\r
\r
BusyBox v1.31.1 (2024-03-12 10:20:55 UTC) built-in shell (ash)\r
\r
ipcam login: ";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_is_deterministic_and_bounded() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        for _ in 0..100 {
            let x = a.next_f64();
            assert_eq!(x, b.next_f64());
            assert!((0.0..1.0).contains(&x));
            assert!(a.below(10) < 10);
            b.below(10);
        }
    }

    #[test]
    fn uart_channel_idles_at_correct_level() {
        let mut rng = Rng::new(1);
        let sig = UartSignal::default();
        let (ch, end) = uart_channel("x", b"A", &sig, 1e6, 0.001, &[], &mut rng);
        assert!(ch.initial);
        assert!(ch.final_level());
        assert!(end > 0.001);
        let inv = UartSignal {
            inverted: true,
            ..sig
        };
        let (ch, _) = uart_channel("x", b"A", &inv, 1e6, 0.001, &[], &mut rng);
        assert!(!ch.initial);
    }

    #[test]
    fn clock_channel_is_periodic() {
        let ch = clock_channel("c", 100_000.0, 1e6, 0.0, 0.001, None);
        let widths: Vec<u64> = ch.pulses().map(|p| p.1).collect();
        assert!(widths.len() > 150);
        assert!(widths.iter().all(|&w| w == 5));
    }

    #[test]
    fn generate_builds_expected_channels() {
        let spec = GenSpec {
            rx: Some(b"root\n".to_vec()),
            clock_hz: Some(250_000.0),
            floating: true,
            glitches: 5,
            ..GenSpec::default()
        };
        let cap = generate(&spec);
        assert_eq!(cap.channels.len(), 4);
        assert!(!cap.channels[0].edges.is_empty());
        assert!(cap.channels[1].edges.len() > 1000);
        assert!(cap.num_samples > cap.channels[1].edges.last().copied().unwrap());
    }
}
