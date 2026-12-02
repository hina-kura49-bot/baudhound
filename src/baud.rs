//! Baud-rate estimation from pulse widths.

/// Standard and commonly seen baud rates, ascending.
pub const STANDARD_BAUDS: &[u32] = &[
    300, 600, 1200, 1800, 2400, 4800, 9600, 14400, 19200, 28800, 31250, 38400, 57600, 74880, 76800,
    115200, 128000, 153600, 230400, 250000, 256000, 460800, 500000, 576000, 921600, 1000000,
    1152000, 1500000, 2000000, 2500000, 3000000, 3500000, 4000000,
];

/// Returns the standard baud rate closest to `baud` if it is within the
/// relative tolerance `tol` (e.g. `0.04` for 4 %).
pub fn snap(baud: f64, tol: f64) -> Option<u32> {
    STANDARD_BAUDS
        .iter()
        .copied()
        .map(|b| (b, (f64::from(b) - baud).abs() / f64::from(b)))
        .filter(|&(_, err)| err <= tol)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(b, _)| b)
}

/// Estimates the bit period (in ticks) from pulse widths.
///
/// 1. Find the shortest *populated* width cluster: the smallest width `w`
///    such that enough pulses fall in `[w, 1.35 w + 1]`. Requiring a minimum
///    population makes isolated glitches irrelevant.
/// 2. Refine like a GCD: every pulse shorter than a frame is an integer
///    multiple of the bit period, so `bit = sum(width) / sum(round(width / bit))`.
///    Long runs dominate the sum, which averages out jitter and sampling
///    quantisation.
pub fn estimate_bit_ticks(widths: &[u64]) -> Option<f64> {
    if widths.len() < 2 {
        return None;
    }
    let mut w: Vec<u64> = widths.iter().copied().filter(|&x| x > 0).collect();
    w.sort_unstable();
    // Drop glitches: pulses far shorter than the typical pulse. Genuine
    // UART pulses are 1..~10 bits, so the median is at most a few bits.
    if let Some(&median) = w.get(w.len() / 2) {
        let floor = median as f64 * 0.25;
        w.retain(|&x| x as f64 > floor);
    }
    let n = w.len();
    if n < 2 {
        return None;
    }
    let need = (n / 50).clamp(2, 50).min(n);
    let mut bit = None;
    for i in 0..n {
        let base = w[i] as f64;
        let hi = base * 1.35 + 1.0;
        let end = w.partition_point(|&x| (x as f64) <= hi);
        if end - i >= need {
            let cluster = &w[i..end];
            bit = Some(cluster.iter().sum::<u64>() as f64 / cluster.len() as f64);
            break;
        }
    }
    let mut bit = bit?;
    for _ in 0..4 {
        let (mut sw, mut sn) = (0.0, 0.0);
        for &x in &w {
            let r = x as f64 / bit;
            let k = r.round();
            if (1.0..=12.0).contains(&k) && (r - k).abs() < 0.3 {
                sw += x as f64;
                sn += k;
            }
        }
        if sn == 0.0 {
            break;
        }
        bit = sw / sn;
    }
    Some(bit)
}

/// Candidate baud rates to try for a measured bit period: the raw estimate,
/// the nearest standard rate, and the same for half and a third of the rate
/// (in case the line never showed a single-bit pulse). Duplicates within
/// 0.5 % are removed.
pub fn candidate_bauds(samplerate: f64, bit_ticks: f64) -> Vec<f64> {
    let est = samplerate / bit_ticks;
    let mut out: Vec<f64> = Vec::new();
    let mut push = |b: f64| {
        if b >= 50.0 && !out.iter().any(|&o| (o - b).abs() / o < 0.005) {
            out.push(b);
        }
    };
    for div in [1.0, 2.0, 3.0] {
        let b = est / div;
        if let Some(s) = snap(b, 0.05) {
            push(f64::from(s));
        }
        push(b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snaps_to_nearest_standard() {
        assert_eq!(snap(115_000.0, 0.03), Some(115_200));
        assert_eq!(snap(9_700.0, 0.03), Some(9_600));
        assert_eq!(snap(74_500.0, 0.03), Some(74_880));
        assert_eq!(snap(1_480_000.0, 0.03), Some(1_500_000));
        assert_eq!(snap(921_000.0, 0.03), Some(921_600));
        assert_eq!(snap(100_000.0, 0.03), None);
    }

    #[test]
    fn estimate_exact_multiples() {
        let widths = [10, 20, 10, 30, 10, 70, 20, 10];
        let b = estimate_bit_ticks(&widths).unwrap();
        assert!((b - 10.0).abs() < 0.01, "{b}");
    }

    #[test]
    fn estimate_ignores_rare_glitches() {
        let mut widths = vec![1u64, 2];
        for k in 0..200u64 {
            widths.push(52 * (1 + k % 4));
        }
        let b = estimate_bit_ticks(&widths).unwrap();
        assert!((b - 52.0).abs() < 0.5, "{b}");
    }

    #[test]
    fn estimate_handles_quantised_low_oversampling() {
        // 921600 baud at 4 MHz is ~4.34 samples per bit.
        let bit = 4_000_000.0 / 921_600.0;
        let mut widths = Vec::new();
        let mut t = 0.0f64;
        for k in 0..400u32 {
            let run = 1 + (k * 7 % 5);
            let a = t.round();
            t += f64::from(run) * bit;
            widths.push((t.round() - a) as u64);
        }
        let b = estimate_bit_ticks(&widths).unwrap();
        assert!((b - bit).abs() / bit < 0.01, "{b} vs {bit}");
    }

    #[test]
    fn estimate_survives_frequent_glitches() {
        // 15 % of pulses are one-sample glitches.
        let mut widths = Vec::new();
        for k in 0..400u64 {
            widths.push(17 * (1 + k % 5));
            if k % 6 == 0 {
                widths.push(1);
            }
        }
        let b = estimate_bit_ticks(&widths).unwrap();
        assert!((b - 17.0).abs() < 0.2, "{b}");
    }

    #[test]
    fn estimate_needs_data() {
        assert_eq!(estimate_bit_ticks(&[]), None);
        assert_eq!(estimate_bit_ticks(&[5]), None);
    }

    #[test]
    fn candidates_include_standard_and_raw() {
        let c = candidate_bauds(1e6, 1e6 / 114_000.0);
        assert!(c.contains(&115_200.0));
        assert!(c.iter().any(|&b| (b - 114_000.0).abs() < 1.0));
        assert!(c.contains(&57_600.0));
        assert!(c.contains(&38_400.0));
    }
}
