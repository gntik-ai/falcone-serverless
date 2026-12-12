//! Functions API v1 error projection, shared by Wasm and OCI result consumers.
//!
//! Correlation, timestamp and resource fields belong to the public API facade. This
//! projection returns the frozen error core without trusting backend diagnostic text.
use super::{Malformed, Refusal};
use serde_json::Value;

/// Version of the mapping in `functions-api-mapping.v1.json`.
pub const VERSION: u8 = 1;

/// Project a backend failure to `(HTTP status, ErrorResponse core)`.
/// Unknown codes, reasons and inconsistent envelopes fail closed. Messages are
/// reconstructed from fixed contract text so backend diagnostics cannot leak out.
pub fn failure(value: Value) -> Result<(u16, Value), Malformed> {
    let refusal: Refusal = serde_json::from_value(value)?;
    refusal.check()?;
    let canonical = Refusal::new(refusal.code(), refusal.reason());
    Ok((canonical.status(), serde_json::to_value(canonical)?))
}
