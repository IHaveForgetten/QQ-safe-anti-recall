//! qq-safe-anti-recall-core: read-only snapshot core for QQ-safe-anti-recall.
//!
//! Everything in this crate treats QQ as strictly off-limits for writes. Only
//! two modules touch QQ at all:
//!
//! - [`keyfind`]: a one-shot, read-only scan of QQ process memory, run only
//!   when the user asks for it, to recover the database key;
//! - [`snapshot`]: byte-level read-only copies of QQ's database files.
//!
//! No module may open QQ's original database with SQLite, write to or inject
//! into the QQ process, or open network connections.

pub mod archive;
pub mod cipher;
pub mod config;
pub mod error;
pub mod keyfind;
pub mod media;
pub mod model;
pub mod monitor;
pub mod parser;
pub mod paths;
pub mod poll;
pub mod proto;
pub mod qqproc;
pub mod recall;
pub mod revoke;
pub mod schema;
pub mod secret;
pub mod sessions;
pub mod setup;
pub mod snapshot;
pub mod storage;

#[cfg(any(test, feature = "test-util"))]
pub mod testutil;

pub use error::{CoreError, CoreResult};

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
