//! sigrok session files (`.sr`), as saved by PulseView and `sigrok-cli -o`.
//!
//! A session is a zip archive holding a `version` file, an INI-style
//! `metadata` file and the logic data in `logic-1` (version 1) or chunks
//! `logic-1-1`, `logic-1-2`, ... (version 2). Each sample is `unitsize`
//! little-endian bytes; bit `n - 1` belongs to `probe<n>`.

use std::io::{Read, Seek};

use anyhow::{Context, Result, anyhow, bail};
use zip::ZipArchive;

use crate::capture::{Capture, Channel, EdgeBuilder};
use crate::freq::parse_freq;
use crate::input::raw::push_word;

/// Parsed `[device 1]` section of the metadata.
#[derive(Debug, Default)]
struct Metadata {
    capturefile: Option<String>,
    unitsize: usize,
    samplerate: Option<f64>,
    /// `(bit index, name)` pairs.
    probes: Vec<(usize, String)>,
}

fn parse_metadata(text: &str) -> Result<Metadata> {
    let mut md = Metadata {
        unitsize: 1,
        ..Metadata::default()
    };
    let mut section = String::new();
    let mut seen_device = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = s.trim().to_string();
            continue;
        }
        // Only the first device carries logic data in practice.
        if section != "device 1" {
            continue;
        }
        seen_device = true;
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "capturefile" => md.capturefile = Some(v.to_string()),
            "unitsize" => md.unitsize = v.parse().context("bad unitsize")?,
            "samplerate" => md.samplerate = parse_freq(v),
            _ => {
                if let Some(n) = k.strip_prefix("probe")
                    && let Ok(n) = n.parse::<usize>()
                    && n >= 1
                {
                    md.probes.push((n - 1, v.to_string()));
                }
            }
        }
    }
    if !seen_device {
        bail!("metadata has no [device 1] section");
    }
    if !(1..=8).contains(&md.unitsize) {
        bail!("unsupported unitsize {}", md.unitsize);
    }
    md.probes.sort();
    Ok(md)
}

/// Reads a `.sr` session. `samplerate` overrides the stored rate.
pub fn read_sr<R: Read + Seek>(reader: R, samplerate: Option<f64>) -> Result<Capture> {
    let mut zip = ZipArchive::new(reader).context("not a zip archive")?;
    let mut text = String::new();
    zip.by_name("metadata")
        .context("missing `metadata` entry")?
        .read_to_string(&mut text)?;
    let md = parse_metadata(&text)?;
    let samplerate = samplerate
        .or(md.samplerate)
        .ok_or_else(|| anyhow!("no samplerate in metadata; pass --samplerate"))?;
    let base = md
        .capturefile
        .clone()
        .unwrap_or_else(|| "logic-1".to_string());

    // Collect chunk names in numeric order.
    let mut chunks: Vec<(u64, String)> = Vec::new();
    let names: Vec<String> = zip
        .file_names()
        .map(|n| n.map(|c| c.into_owned()))
        .collect::<Result<_, _>>()
        .context("bad entry name in archive")?;
    for name in &names {
        let name = name.as_str();
        if name == base {
            chunks.push((0, name.to_string()));
        } else if let Some(rest) = name.strip_prefix(&base).and_then(|r| r.strip_prefix('-'))
            && let Ok(n) = rest.parse::<u64>()
        {
            chunks.push((n, name.to_string()));
        }
    }
    chunks.sort();
    if chunks.is_empty() {
        bail!("no logic data (`{base}*`) in archive");
    }

    let probes: Vec<(usize, String)> = if md.probes.is_empty() {
        (0..md.unitsize * 8).map(|i| (i, format!("D{i}"))).collect()
    } else {
        md.probes.clone()
    };
    let width = md.unitsize * 8;
    let mut all = vec![EdgeBuilder::default(); width];
    let mut idx: u64 = 0;
    let mut carry: Vec<u8> = Vec::new();
    let mut buf = Vec::new();
    for (_, name) in &chunks {
        buf.clear();
        zip.by_name(name)?.read_to_end(&mut buf)?;
        carry.extend_from_slice(&buf);
        let whole = carry.len() / md.unitsize * md.unitsize;
        for word in carry[..whole].chunks_exact(md.unitsize) {
            push_word(&mut all, word, idx);
            idx += 1;
        }
        carry.drain(..whole);
    }
    if idx == 0 {
        bail!("logic data is empty");
    }
    let mut all: Vec<Option<EdgeBuilder>> = all.into_iter().map(Some).collect();
    let channels: Vec<Channel> = probes
        .into_iter()
        .filter(|(bit, _)| *bit < width)
        .filter_map(|(bit, name)| all[bit].take().map(|b| b.finish(name)))
        .collect();
    Ok(Capture {
        samplerate,
        num_samples: idx,
        channels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;

    fn make_sr(metadata: &str, chunks: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let o = SimpleFileOptions::default();
        w.start_file("version", o).unwrap();
        w.write_all(b"2").unwrap();
        w.start_file("metadata", o).unwrap();
        w.write_all(metadata.as_bytes()).unwrap();
        for (name, data) in chunks {
            w.start_file(*name, o).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    const MD: &str = "[global]\nsigrok version=0.5.2\n\n[device 1]\ncapturefile=logic-1\ntotal probes=3\nsamplerate=2 MHz\ntotal analog=0\nprobe1=TX\nprobe3=CLK\nunitsize=1\n";

    #[test]
    fn reads_chunked_session_in_order() {
        // Chunk 10 must come after chunk 2 (numeric, not lexical order).
        let bytes = make_sr(
            MD,
            &[
                ("logic-1-10", &[0b101, 0b101][..]),
                ("logic-1-1", &[0b001, 0b000][..]),
                ("logic-1-2", &[0b100, 0b100][..]),
            ],
        );
        let cap = read_sr(Cursor::new(bytes), None).unwrap();
        assert_eq!(cap.samplerate, 2e6);
        assert_eq!(cap.num_samples, 6);
        let names: Vec<&str> = cap.channels.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["TX", "CLK"]);
        assert!(cap.channels[0].initial);
        assert_eq!(cap.channels[0].edges, vec![1, 4]);
        assert!(!cap.channels[1].initial);
        assert_eq!(cap.channels[1].edges, vec![2]);
    }

    #[test]
    fn reads_version1_single_file_and_overrides_rate() {
        let md = MD
            .replace("capturefile=logic-1\n", "")
            .replace("samplerate=2 MHz\n", "");
        let bytes = make_sr(&md, &[("logic-1", &[1, 0, 1][..])]);
        assert!(read_sr(Cursor::new(bytes.clone()), None).is_err());
        let cap = read_sr(Cursor::new(bytes), Some(1e6)).unwrap();
        assert_eq!(cap.samplerate, 1e6);
        assert_eq!(cap.channels[0].edges, vec![1, 2]);
    }

    #[test]
    fn rejects_broken_archives() {
        assert!(read_sr(Cursor::new(b"not a zip".to_vec()), None).is_err());
        let no_data = make_sr(MD, &[]);
        assert!(read_sr(Cursor::new(no_data), None).is_err());
        let bad_md = make_sr("[global]\n", &[("logic-1-1", &[0][..])]);
        assert!(read_sr(Cursor::new(bad_md), None).is_err());
    }
}
