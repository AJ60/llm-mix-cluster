#![allow(unused_imports)]
//! Re-exports the shared zero-dependency `silica-protocol` crate.
//!
//! Canonical implementation lives in `crates/silica-protocol/src/lib.rs` so
//! `clusterd` and future Android JNI bindings share a single source of truth.

pub use silica_protocol::*;
