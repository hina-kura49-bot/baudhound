# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- Prebuilt binaries on PyPI: `pip install baudhound` (or `pipx install baudhound`)
  installs the `baudhound` command without a Rust toolchain. Wheels are built with maturin
  for Linux x86_64/aarch64 (manylinux and musllinux), macOS arm64/x86_64 and Windows
  x86_64 by the new `release` workflow, which publishes them to PyPI with Trusted
  Publishing when a `v*` tag is pushed.

## [0.1.0] - 2026-12-03

### Added

- Capture loaders for sigrok/PulseView `.sr` sessions (v1 single file and v2
  chunked), sigrok CSV (sample rows), Saleae Logic 1/2 digital CSV
  (timestamped transitions, negative pre-trigger times) and raw packed samples.
- Baud-rate estimation from edge-timing clusters with GCD-style refinement,
  glitch rejection, snapping to standard rates (300 to 4 000 000, including
  74880, 250000, 921600, 1500000) and reporting of non-standard rates.
- Frame-format detection for 8N1, 7E1, 8E1, 8O1 and 8N2, normal and inverted
  polarity, ranked by framing/parity errors, bit-boundary alignment and
  printable-ASCII ratio.
- Channel classification: UART TX / RX, clock (continuous or bursty SPI/I2C
  style), idle high, idle low, unknown activity.
- Decoded text output with ANSI-sequence stripping and highlighting of U-Boot
  autoboot prompts, kernel command line, `Starting kernel`, login and root
  shell prompts.
- Wiring hints, `--json` output, channel filter, forced `--baud` / `--framing`.
- `gen` subcommand that synthesizes captures (jitter, clock skew, glitches,
  inversion, RX keystrokes, clock and floating channels) in all supported
  formats.
