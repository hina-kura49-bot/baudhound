//! baudhound: find UART lines, baud rate and frame format in logic-analyzer
//! captures, then decode the text they carry.
//!
//! The library is organised as a pipeline:
//! [`input`] loads a capture into a [`capture::Capture`] (per-channel edge
//! lists), [`analyze`] classifies every channel and ranks UART candidates,
//! [`highlight`] flags interesting boot-log lines and [`report`] renders the
//! result. [`synth`] and [`export`] generate synthetic captures for tests and
//! demos.

#![forbid(unsafe_code)]

pub mod analyze;
pub mod baud;
pub mod capture;
pub mod export;
pub mod freq;
pub mod highlight;
pub mod input;
pub mod report;
pub mod synth;
pub mod uart;
