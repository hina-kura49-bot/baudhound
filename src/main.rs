//! Command-line entry point.

#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io::{BufWriter, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};

use baudhound::analyze::{AnalyzeOptions, analyze_capture};
use baudhound::export::{OutFormat, write_raw, write_saleae_csv, write_sigrok_csv, write_sr};
use baudhound::freq::{format_freq, parse_freq};
use baudhound::input::{Format, LoadOptions, load};
use baudhound::report::{FileReport, HumanOptions, render_human, render_json};
use baudhound::synth::{GenSpec, SAMPLE_BOOT_LOG, UartSignal, generate};
use baudhound::uart::Framing;

/// Find UART pins, baud rate and frame format in logic-analyzer captures.
///
/// Run `baudhound <capture>...` to analyse captures, or `baudhound gen` to
/// create a synthetic one.
#[derive(Parser, Debug)]
#[command(version, about, args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    scan: ScanArgs,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Analyse capture files (the default when no subcommand is given).
    Scan(ScanArgs),
    /// Synthesize a capture with a UART boot log, for tests and demos.
    Gen(GenArgs),
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum InFormat {
    Auto,
    Sr,
    Csv,
    Raw,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ColorMode {
    Auto,
    Always,
    Never,
}

#[derive(Args, Debug)]
struct ScanArgs {
    /// Capture files: sigrok .sr, sigrok/Saleae CSV, or raw binary.
    files: Vec<PathBuf>,
    /// Input format.
    #[arg(short, long, value_enum, default_value_t = InFormat::Auto)]
    format: InFormat,
    /// Sample rate, e.g. 24M or "1 MHz" (required for raw; overrides files).
    #[arg(short, long, value_parser = parse_rate)]
    samplerate: Option<f64>,
    /// Bytes per sample for raw input (1 = 8 channels, 2 = 16 channels).
    #[arg(long, default_value_t = 1)]
    unitsize: usize,
    /// Only analyse these channels (index or name; repeatable).
    #[arg(short, long = "channel")]
    channels: Vec<String>,
    /// Skip estimation and decode at this baud rate.
    #[arg(short, long)]
    baud: Option<f64>,
    /// Skip framing detection and use this format (e.g. 8N1, 7E1).
    #[arg(long)]
    framing: Option<Framing>,
    /// Number of ranked candidates to show per UART channel.
    #[arg(long, default_value_t = 3)]
    top: usize,
    /// Print machine-readable JSON instead of the text report.
    #[arg(long)]
    json: bool,
    /// Do not print decoded text.
    #[arg(long)]
    no_text: bool,
    /// Maximum decoded characters to print per channel (0 = unlimited).
    #[arg(long, default_value_t = 8000)]
    max_text: usize,
    /// Colorize output.
    #[arg(long, value_enum, default_value_t = ColorMode::Auto)]
    color: ColorMode,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum GenFormat {
    Sr,
    SigrokCsv,
    SaleaeCsv,
    Raw,
}

#[derive(Args, Debug)]
struct GenArgs {
    /// Output file. Format follows the extension (.sr, .csv, .bin) unless
    /// --format is given.
    #[arg(short, long)]
    output: PathBuf,
    /// Output format.
    #[arg(short, long, value_enum)]
    format: Option<GenFormat>,
    /// Baud rate of the synthetic UART.
    #[arg(short, long, default_value_t = 115_200.0)]
    baud: f64,
    /// Frame format, e.g. 8N1, 7E1, 8E1, 8O1, 8N2.
    #[arg(long, default_value = "8N1")]
    framing: Framing,
    /// Invert the line (idle low).
    #[arg(long)]
    invert: bool,
    /// Sample rate (default: 1 MHz, raised to keep at least 8 samples per bit).
    #[arg(short, long, value_parser = parse_rate)]
    samplerate: Option<f64>,
    /// Text the target transmits (default: an embedded Linux boot log).
    #[arg(long, conflicts_with = "text_file")]
    text: Option<String>,
    /// Read the transmitted text from a file.
    #[arg(long)]
    text_file: Option<PathBuf>,
    /// Keystrokes on the target's RX line (D0).
    #[arg(long)]
    rx_text: Option<String>,
    /// Add an SPI-like bursty clock of this frequency on an extra channel.
    #[arg(long, value_parser = parse_rate)]
    clock: Option<f64>,
    /// Add a channel with irregular random toggles.
    #[arg(long)]
    floating: bool,
    /// Edge jitter as a fraction of a bit (uniform +/-).
    #[arg(long, default_value_t = 0.0)]
    jitter: f64,
    /// Transmitter clock error, e.g. 0.02 for 2 % fast.
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    skew: f64,
    /// Number of one-sample glitches added to the TX line.
    #[arg(long, default_value_t = 0)]
    glitches: usize,
    /// Random seed.
    #[arg(long, default_value_t = 1)]
    seed: u64,
}

fn parse_rate(s: &str) -> Result<f64, String> {
    parse_freq(s).ok_or_else(|| format!("invalid frequency `{s}` (try 1M, 24MHz, 500k)"))
}

fn run_scan(args: ScanArgs) -> Result<()> {
    if args.files.is_empty() {
        bail!("no capture files given (see --help; try `baudhound gen -o demo.sr` first)");
    }
    let load_opts = LoadOptions {
        format: match args.format {
            InFormat::Auto => None,
            InFormat::Sr => Some(Format::Sr),
            InFormat::Csv => Some(Format::Csv),
            InFormat::Raw => Some(Format::Raw),
        },
        samplerate: args.samplerate,
        unitsize: Some(args.unitsize),
    };
    let opts = AnalyzeOptions {
        baud: args.baud,
        framing: args.framing,
        top: args.top,
        ..AnalyzeOptions::default()
    };
    let mut reports = Vec::new();
    for path in &args.files {
        let (cap, format) = load(path, &load_opts)?;
        let only: Option<Vec<usize>> = if args.channels.is_empty() {
            None
        } else {
            let mut v = Vec::new();
            for sel in &args.channels {
                let found = cap
                    .channels
                    .iter()
                    .position(|c| c.name.eq_ignore_ascii_case(sel))
                    .or_else(|| {
                        sel.parse::<usize>()
                            .ok()
                            .filter(|&i| i < cap.channels.len())
                    });
                match found {
                    Some(i) => v.push(i),
                    None => bail!("{}: no channel `{sel}`", path.display()),
                }
            }
            Some(v)
        };
        let channels = analyze_capture(&cap, &opts, only.as_deref());
        reports.push(FileReport {
            path: path.display().to_string(),
            format: format.label().to_string(),
            samplerate: cap.samplerate,
            duration_s: cap.duration(),
            channels,
        });
    }
    let out = if args.json {
        render_json(&reports) + "\n"
    } else {
        let color = match args.color {
            ColorMode::Always => true,
            ColorMode::Never => false,
            ColorMode::Auto => {
                std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
            }
        };
        render_human(
            &reports,
            &HumanOptions {
                color,
                show_text: !args.no_text,
                max_text: args.max_text,
            },
        )
    };
    let mut stdout = std::io::stdout().lock();
    // Ignore broken pipes (e.g. `| head`).
    let _ = stdout.write_all(out.as_bytes());
    Ok(())
}

fn run_gen(args: GenArgs) -> Result<()> {
    if !(args.baud.is_finite() && args.baud > 0.0) {
        bail!("--baud must be positive");
    }
    let samplerate = args.samplerate.unwrap_or_else(|| {
        [1e6, 2e6, 4e6, 8e6, 16e6, 24e6, 50e6, 100e6, 200e6]
            .into_iter()
            .find(|&r| r / args.baud >= 8.0)
            .unwrap_or(200e6)
    });
    if let Some(hz) = args.clock
        && hz * 4.0 > samplerate
    {
        bail!(
            "--clock {} is too fast for a {} sample rate (need at least 4 samples per period)",
            format_freq(hz),
            format_freq(samplerate)
        );
    }
    let tx = match (&args.text, &args.text_file) {
        (Some(t), _) => t.clone().into_bytes(),
        (None, Some(p)) => fs::read(p).with_context(|| format!("cannot read {}", p.display()))?,
        (None, None) => SAMPLE_BOOT_LOG.as_bytes().to_vec(),
    };
    let spec = GenSpec {
        samplerate,
        uart: UartSignal {
            baud: args.baud,
            framing: args.framing,
            inverted: args.invert,
            jitter: args.jitter,
            skew: args.skew,
            gap_bits: 0.0,
            line_gap_bits: 30.0,
        },
        tx,
        rx: args.rx_text.map(String::into_bytes),
        clock_hz: args.clock,
        floating: args.floating,
        glitches: args.glitches,
        seed: args.seed,
        lead_in: 0.002,
    };
    let cap = generate(&spec);
    let format = args.format.unwrap_or_else(|| {
        match args
            .output
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("csv") => GenFormat::SigrokCsv,
            Some("bin") | Some("raw") => GenFormat::Raw,
            _ => GenFormat::Sr,
        }
    });
    let file = File::create(&args.output)
        .with_context(|| format!("cannot create {}", args.output.display()))?;
    let out = match format {
        GenFormat::Sr => OutFormat::Sr,
        GenFormat::SigrokCsv => OutFormat::SigrokCsv,
        GenFormat::SaleaeCsv => OutFormat::SaleaeCsv,
        GenFormat::Raw => OutFormat::Raw,
    };
    match out {
        OutFormat::Sr => write_sr(&cap, BufWriter::new(file))?,
        OutFormat::SigrokCsv => write_sigrok_csv(&cap, BufWriter::new(file))?,
        OutFormat::SaleaeCsv => write_saleae_csv(&cap, BufWriter::new(file))?,
        OutFormat::Raw => write_raw(&cap, BufWriter::new(file))?,
    }
    eprintln!(
        "wrote {} ({:?}): {} channels, {}, {:.3} s; UART {} {} on D1",
        args.output.display(),
        out,
        cap.channels.len(),
        format_freq(samplerate),
        cap.duration(),
        args.baud,
        args.framing
    );
    if matches!(out, OutFormat::Raw) {
        eprintln!(
            "hint: analyse with `baudhound {} --samplerate {}`",
            args.output.display(),
            samplerate
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let res = match cli.command {
        Some(Command::Scan(a)) => run_scan(a),
        Some(Command::Gen(a)) => run_gen(a),
        None => run_scan(cli.scan),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}
