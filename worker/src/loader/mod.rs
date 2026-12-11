//! Revision raw-component loader. Native inputs have no route to the trusted load boundary.
use crate::artifact::{Error, supervisor::CompileLimits};
use crate::cache::{CONTRACT_VERSION, Cache, Loaded};
use sha2::{Digest, Sha256};
use std::sync::atomic::AtomicBool;

/// Resolve bytes through the existing host-storage binding before calling this boundary.
/// `native_attachment` records presence, including an empty attachment; attachments are
/// never inspected, authenticated, compiled or loaded.
pub fn load(
    cache: &mut Cache,
    expected_digest: &str,
    raw: &[u8],
    native_attachment: Option<&[u8]>,
    imports: &[String],
    limits: CompileLimits,
    cancelled: &AtomicBool,
) -> Result<Loaded, Error> {
    if native_attachment.is_some() || !raw.starts_with(b"\0asm") {
        return Err(Error {
            code: "precompiled_rejected",
            import: None,
        });
    }
    if format!("sha256:{:x}", Sha256::digest(raw)) != expected_digest {
        return Err(Error {
            code: "artifact_digest_mismatch",
            import: None,
        });
    }
    cache.compile_declared(CONTRACT_VERSION, raw, limits, cancelled, Some(imports))
}
