//! CSV exports from sigrok and Saleae Logic.
//!
//! Two layouts are handled by one parser:
//!
//! * **Sample rows** (sigrok `-O csv`): optional `;` comment lines carrying
//!   `Samplerate:` and `Channels (...)`, an optional header row of channel
//!   names, then one row of `0`/`1` values per sample.
//! * **Timestamped rows** (Saleae Logic 1/2 digital export, sigrok with
//!   `time=true`): the first column is a time in seconds (`Time [s]`). Each
//!   row is the level from that time on, so transition-only exports work.
//!   Times are converted to ticks of `--samplerate`, or of 1 ns by default.

use std::io::BufRead;

use anyhow::{Context, Result, bail};

use crate::capture::{Capture, EdgeBuilder};
use crate::freq::parse_freq;

/// Tick rate used for timestamped CSVs when no sample rate is known.
pub const DEFAULT_TIMESTAMP_RATE: f64 = 1e9;

fn parse_level(field: &str) -> Option<bool> {
    let v: f64 = field.trim().parse().ok()?;
    Some(v > 0.5)
}

/// Reads a CSV capture.
pub fn read_csv<R: BufRead>(r: R, samplerate: Option<f64>) -> Result<Capture> {
    let mut comment_rate: Option<f64> = None;
    let mut comment_names: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut has_time = false;
    let mut builders: Vec<EdgeBuilder> = Vec::new();
    let mut started = false;
    let mut rate = 0.0;
    let mut t_first: Option<f64> = None;
    let mut idx: u64 = 0;
    let mut last_tick: u64 = 0;

    for (lineno, line) in r.lines().enumerate() {
        let line = line?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(c) = line.strip_prefix(';') {
            let c = c.trim();
            let lower = c.to_ascii_lowercase();
            if let Some(v) = lower.strip_prefix("samplerate:") {
                comment_rate = parse_freq(v);
            } else if lower.starts_with("channels")
                && let Some((_, list)) = c.split_once(':')
            {
                comment_names = list.split(',').map(|s| s.trim().to_string()).collect();
            }
            continue;
        }
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();

        if !started {
            started = true;
            let numeric = fields.iter().all(|f| f.parse::<f64>().is_ok());
            if !numeric {
                // Header row.
                has_time = fields[0].to_ascii_lowercase().starts_with("time");
                let skip = usize::from(has_time);
                names = fields[skip..].iter().map(|s| s.to_string()).collect();
                builders = vec![EdgeBuilder::default(); names.len()];
                rate = samplerate.or(comment_rate).unwrap_or(if has_time {
                    DEFAULT_TIMESTAMP_RATE
                } else {
                    0.0
                });
                if rate <= 0.0 {
                    bail!("sample rate unknown (no `; Samplerate:` comment); pass --samplerate");
                }
                continue;
            }
            // No header: channel names from the comment, or D0..Dn.
            names = (0..fields.len())
                .map(|i| {
                    comment_names
                        .get(i)
                        .cloned()
                        .unwrap_or_else(|| format!("D{i}"))
                })
                .collect();
            builders = vec![EdgeBuilder::default(); names.len()];
            rate = match samplerate.or(comment_rate) {
                Some(r) => r,
                None => {
                    bail!("sample rate unknown (no `; Samplerate:` comment); pass --samplerate")
                }
            };
        }

        let skip = usize::from(has_time);
        let tick = if has_time {
            let t: f64 = fields[0]
                .parse()
                .with_context(|| format!("line {}: bad time `{}`", lineno + 1, fields[0]))?;
            let t0 = *t_first.get_or_insert(t);
            let tick = ((t - t0) * rate).round().max(0.0) as u64;
            // Out-of-order or rounding back-steps are clamped.
            tick.max(last_tick)
        } else {
            idx
        };
        for (i, b) in builders.iter_mut().enumerate() {
            let Some(field) = fields.get(skip + i) else {
                continue;
            };
            let level = parse_level(field)
                .with_context(|| format!("line {}: bad value `{field}`", lineno + 1))?;
            b.push(tick, level);
        }
        last_tick = tick;
        idx += 1;
    }
    if idx == 0 {
        bail!("no data rows");
    }
    let num_samples = if has_time { last_tick + 1 } else { idx };
    let channels = builders
        .into_iter()
        .zip(names)
        .map(|(b, n)| b.finish(n))
        .collect();
    Ok(Capture {
        samplerate: rate,
        num_samples,
        channels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_sigrok_sample_rows_with_comments() {
        let csv = "; CSV generated by libsigrok\n; Channels (2/8): D0, D1\n; Samplerate: 1 MHz\n1,0\n1,0\n0,1\n1,1\n";
        let cap = read_csv(csv.as_bytes(), None).unwrap();
        assert_eq!(cap.samplerate, 1e6);
        assert_eq!(cap.num_samples, 4);
        assert_eq!(cap.channels[0].name, "D0");
        assert_eq!(cap.channels[0].edges, vec![2, 3]);
        assert_eq!(cap.channels[1].edges, vec![2]);
    }

    #[test]
    fn reads_header_row_and_requires_rate() {
        let csv = "TX,RX\n1,1\n0,1\n";
        assert!(read_csv(csv.as_bytes(), None).is_err());
        let cap = read_csv(csv.as_bytes(), Some(4e6)).unwrap();
        assert_eq!(cap.channels[0].name, "TX");
        assert_eq!(cap.channels[0].edges, vec![1]);
    }

    #[test]
    fn reads_saleae_transitions_with_negative_start() {
        let csv =
            "Time [s],Channel 0,Channel 1\n-0.000010000,1,0\n0.000000000,0,0\n0.000005000,1,1\n";
        let cap = read_csv(csv.as_bytes(), None).unwrap();
        assert_eq!(cap.samplerate, 1e9);
        assert_eq!(cap.channels[0].name, "Channel 0");
        assert_eq!(cap.channels[0].edges, vec![10_000, 15_000]);
        assert_eq!(cap.channels[1].edges, vec![15_000]);
        assert_eq!(cap.num_samples, 15_001);

        let cap = read_csv(csv.as_bytes(), Some(1e6)).unwrap();
        assert_eq!(cap.channels[0].edges, vec![10, 15]);
    }

    #[test]
    fn reads_saleae_logic1_header() {
        let csv = "Time[s], Channel 0\n0.0, 1\n0.001, 0\n";
        let cap = read_csv(csv.as_bytes(), Some(1e6)).unwrap();
        assert_eq!(cap.channels[0].edges, vec![1000]);
    }

    #[test]
    fn reports_bad_values() {
        assert!(read_csv("; Samplerate: 1 MHz\n1,x\n".as_bytes(), None).is_err());
        assert!(read_csv("; only comments\n".as_bytes(), Some(1e6)).is_err());
    }
}
