//! Pure types and decisions for Tasklings.
//!
//! This crate does no IO, has no async, reads no clock and no environment.
//! Callers pass data in and get data out; the `tasklings` binary does the rest.
//! See ARCHITECTURE.md for the codemap.

pub mod browser;
pub mod codex;
pub mod command;
pub mod compile;
pub mod connector;
pub mod distill;
pub mod guard;
pub mod hatch;
pub mod redact;
pub mod schedule;
pub mod spec;
pub mod trace;
pub mod transcript;
