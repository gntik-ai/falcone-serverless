//! The read-only component status request: which components are prepared.

use super::types::Version;
use super::wire::{constant, redacted};
use super::{Malformed, constraint};
use serde::{Deserialize, Serialize};

constant!(ComponentStatusType, "component_status");

/// The most digests one request may name.
pub const MAX_COMPONENT_DIGESTS: usize = 16;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ComponentStatusMessage {
    version: Version,
    #[serde(rename = "type")]
    message: ComponentStatusType,
    digests: Vec<String>,
}
redacted!(ComponentStatusMessage);

/// The digests a component status request names: 1 to [`MAX_COMPONENT_DIGESTS`] of them,
/// each `sha256:` and 64 lowercase hex digits.
pub fn parse_component_status(bytes: &[u8]) -> Result<Vec<String>, Malformed> {
    let message: ComponentStatusMessage = serde_json::from_slice(bytes)?;
    if !(1..=MAX_COMPONENT_DIGESTS).contains(&message.digests.len()) {
        return Err(constraint("component_status.digests.count"));
    }
    let digest = |value: &String| {
        value.strip_prefix("sha256:").is_some_and(|hex| {
            hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
    };
    if !message.digests.iter().all(digest) {
        return Err(constraint("component_status.digests.format"));
    }
    Ok(message.digests)
}
