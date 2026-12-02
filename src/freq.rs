//! Parsing and formatting of frequencies such as `1 MHz` or `24M`.

/// Parses a frequency like `1 MHz`, `500kHz`, `24M`, `1e6` or `115200`.
/// Suffixes are case-insensitive; `m` means mega (sample rates are never
/// milli-hertz).
pub fn parse_freq(s: &str) -> Option<f64> {
    let t: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let mut t = t.to_ascii_lowercase();
    if let Some(stripped) = t.strip_suffix("hz") {
        t = stripped.to_string();
    }
    let (num, mult) = match t.chars().last()? {
        'k' => (&t[..t.len() - 1], 1e3),
        'm' => (&t[..t.len() - 1], 1e6),
        'g' => (&t[..t.len() - 1], 1e9),
        _ => (&t[..], 1.0),
    };
    let v: f64 = num.parse().ok()?;
    let v = v * mult;
    (v.is_finite() && v > 0.0).then_some(v)
}

/// Formats a frequency in the style libsigrok uses, e.g. `1 MHz`, `500 kHz`.
pub fn format_freq(hz: f64) -> String {
    let (v, unit) = if hz >= 1e9 {
        (hz / 1e9, "GHz")
    } else if hz >= 1e6 {
        (hz / 1e6, "MHz")
    } else if hz >= 1e3 {
        (hz / 1e3, "kHz")
    } else {
        (hz, "Hz")
    };
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("{s} {unit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_spellings() {
        assert_eq!(parse_freq("1 MHz"), Some(1e6));
        assert_eq!(parse_freq("500 kHz"), Some(500e3));
        assert_eq!(parse_freq("24M"), Some(24e6));
        assert_eq!(parse_freq("1e6"), Some(1e6));
        assert_eq!(parse_freq("115200"), Some(115200.0));
        assert_eq!(parse_freq("12.5 MHz"), Some(12.5e6));
        assert_eq!(parse_freq("1GHz"), Some(1e9));
        assert_eq!(parse_freq("200 Hz"), Some(200.0));
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(parse_freq(""), None);
        assert_eq!(parse_freq("fast"), None);
        assert_eq!(parse_freq("-5"), None);
        assert_eq!(parse_freq("0"), None);
    }

    #[test]
    fn formats_round_trip() {
        for hz in [1e6, 500e3, 24e6, 12.5e6, 200.0, 1e9] {
            assert_eq!(parse_freq(&format_freq(hz)), Some(hz));
        }
        assert_eq!(format_freq(1e6), "1 MHz");
        assert_eq!(format_freq(250e3), "250 kHz");
    }
}
