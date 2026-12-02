//! baudhound: find UART lines, baud rate and frame format in logic-analyzer
//! captures, then decode the text they carry.

#![forbid(unsafe_code)]

pub mod analyze;
pub mod baud;
pub mod capture;
pub mod export;
pub mod freq;
pub mod highlight;
pub mod input;
pub mod synth;
pub mod uart;
