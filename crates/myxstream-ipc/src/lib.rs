//! Shared JSON-RPC wire types, codec, errors, server runtime, and client.
//!
//! This crate is the only place wire knowledge lives.

/// Owns the daemon client and request timeouts.
pub mod client;

/// Owns NDJSON framing, strict parsing, admission and encoding.
pub mod codec;

#[cfg(test)]
pub(crate) mod fuzz_watchdog;

/// Owns typed daemon request, reply, and notification DTOs.
pub mod dto;

/// Owns RPC errors and their fixed-text mapping.
pub mod error;

/// Owns frame and structural size limits.
pub mod limits;

/// Owns the shared non-fatal writer for long-running processes.
pub mod logging;

/// Owns connection actors, topics, limits, and ordering.
pub mod server;

/// Owns the offline store tools' report DTOs.
pub mod config_tool;

/// Owns the fixed English error messages.
pub mod text;

/// Owns the shared validated wire value types.
pub mod types;
