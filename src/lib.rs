//! baudhound: find UART lines, baud rate and frame format in logic-analyzer
//! captures, then decode the text they carry.

#![forbid(unsafe_code)]

pub mod capture;
pub mod freq;
