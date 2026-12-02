//! Capture file loaders.

pub mod csv;
pub mod raw;
pub mod sr;

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::capture::Capture;

/// Input file format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// sigrok / PulseView session file (`.sr`, a zip archive).
    Sr,
    /// sigrok CSV export or Saleae Logic CSV export (detected from the header).
    Csv,
    /// Raw packed samples, one `unitsize`-byte word per sample.
    Raw,
}

impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Format::Sr => "sigrok .sr",
            Format::Csv => "csv",
            Format::Raw => "raw binary",
        }
    }
}

/// Options shared by all loaders.
#[derive(Debug, Clone, Default)]
pub struct LoadOptions {
    /// `None` = detect from extension and content.
    pub format: Option<Format>,
    /// Overrides (or supplies) the sample rate.
    pub samplerate: Option<f64>,
    /// Bytes per sample for raw input (1 = 8 channels).
    pub unitsize: Option<usize>,
}

/// Guesses the format from the extension, then from the first bytes.
pub fn detect_format(path: &Path, head: &[u8]) -> Format {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("sr") => return Format::Sr,
        Some("csv") | Some("txt") => return Format::Csv,
        Some("bin") | Some("raw") | Some("logic") => return Format::Raw,
        _ => {}
    }
    if head.starts_with(b"PK\x03\x04") {
        return Format::Sr;
    }
    let texty = !head.is_empty()
        && head
            .iter()
            .all(|&b| b.is_ascii_graphic() || b.is_ascii_whitespace());
    if texty { Format::Csv } else { Format::Raw }
}

/// Loads a capture, returning it with the format that was used.
pub fn load(path: &Path, opts: &LoadOptions) -> Result<(Capture, Format)> {
    let mut head = [0u8; 512];
    let n = {
        let mut f = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        f.read(&mut head)?
    };
    let format = opts
        .format
        .unwrap_or_else(|| detect_format(path, &head[..n]));
    let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let cap = match format {
        Format::Sr => sr::read_sr(BufReader::new(file), opts.samplerate),
        Format::Csv => csv::read_csv(BufReader::new(file), opts.samplerate),
        Format::Raw => {
            let Some(sr) = opts.samplerate else {
                bail!("raw input needs --samplerate");
            };
            raw::read_raw(BufReader::new(file), sr, opts.unitsize.unwrap_or(1))
        }
    }
    .with_context(|| format!("failed to read {} as {}", path.display(), format.label()))?;
    if cap.channels.is_empty() {
        bail!("{} contains no logic channels", path.display());
    }
    Ok((cap, format))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_by_extension_and_content() {
        assert_eq!(detect_format(Path::new("a.sr"), b""), Format::Sr);
        assert_eq!(detect_format(Path::new("a.CSV"), b""), Format::Csv);
        assert_eq!(detect_format(Path::new("a.bin"), b""), Format::Raw);
        assert_eq!(detect_format(Path::new("a"), b"PK\x03\x04rest"), Format::Sr);
        assert_eq!(
            detect_format(Path::new("a"), b"Time [s],Channel 0\n0,1\n"),
            Format::Csv
        );
        assert_eq!(detect_format(Path::new("a"), &[0, 1, 255, 3]), Format::Raw);
    }
}
