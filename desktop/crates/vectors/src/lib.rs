//! The protocol's test vectors, `docs/desktop/vectors/v1.json`, for tests.
//!
//! The file is generated from the Python reference (`tests/desktop_protocol`) and is the
//! one source every implementation is checked against: the Rust crates here and the
//! page's JavaScript each read it and must produce the same bytes. This crate only finds
//! and parses it; it is a dev-dependency, never part of a program.

#![forbid(unsafe_code)]

use std::path::PathBuf;

pub use serde_json::Value;

/// Where the vectors are, from this crate's own folder.
pub fn path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../docs/desktop/vectors/v1.json")
}

/// The whole file, parsed.
///
/// # Panics
///
/// When the file is missing or is not JSON: a test cannot run without it.
pub fn load() -> Value {
    let path = path();
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parsing {}: {e}", path.display()))
}

/// A hex string's bytes.
///
/// # Panics
///
/// When the value is not a hex string.
pub fn bytes(value: &Value) -> Vec<u8> {
    let text = value
        .as_str()
        .unwrap_or_else(|| panic!("not a string: {value}"));
    hex::decode(text).unwrap_or_else(|e| panic!("not hex: {text}: {e}"))
}

/// A hex string's bytes, as a fixed-size array.
///
/// # Panics
///
/// When the value is not a hex string of exactly `N` bytes.
pub fn array<const N: usize>(value: &Value) -> [u8; N] {
    let raw = bytes(value);
    raw.as_slice()
        .try_into()
        .unwrap_or_else(|_| panic!("expected {N} bytes, got {}", raw.len()))
}

/// A number field.
///
/// # Panics
///
/// When the value is not an unsigned integer.
pub fn uint(value: &Value) -> u64 {
    value
        .as_u64()
        .unwrap_or_else(|| panic!("not an unsigned integer: {value}"))
}

/// A string field.
///
/// # Panics
///
/// When the value is not a string.
pub fn text(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("not a string: {value}"))
}
