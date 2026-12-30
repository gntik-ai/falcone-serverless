//! Detached, domain-separated Ed25519 build provenance. Never accepts native artifacts.
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_EVIDENCE_BYTES: u64 = 16 * 1024;
const DOMAIN: &[u8] = b"falcone.function-artifact.v1\0";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    pub version: u32,
    pub revision: String,
    pub artifact_digest: String,
    pub source_digest: String,
    pub builder: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub key_id: String,
    pub provenance: Provenance,
    pub signature: Vec<u8>,
}

/// Operator-controlled public verification material, separate from artifact storage.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TrustRoot {
    pub public_key: [u8; 32],
    pub builder: String,
}

pub fn signing_message(provenance: &Provenance) -> Vec<u8> {
    let mut message = DOMAIN.to_vec();
    message.extend(serde_json::to_vec(provenance).expect("provenance is serializable"));
    message
}

pub fn key_id_valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn digest_valid(digest: &str) -> bool {
    digest.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// All untrusted fields are checked before the caller can reach compilation or cache load.
pub fn verify(
    root: &TrustRoot,
    evidence: &Evidence,
    revision: &str,
    digest: &str,
    raw: &[u8],
) -> bool {
    format!("sha256:{:x}", Sha256::digest(raw)) == digest
        && verify_digest(root, evidence, revision, digest)
}

/// Verify fresh evidence for bytes whose digest was already checked by this process.
/// Callers must establish that the opened component has the remembered file identity.
pub fn verify_digest(root: &TrustRoot, evidence: &Evidence, revision: &str, digest: &str) -> bool {
    let p = &evidence.provenance;
    p.version == 1
        && key_id_valid(&evidence.key_id)
        && p.revision == revision
        && p.artifact_digest == digest
        && digest_valid(&p.source_digest)
        && !root.builder.is_empty()
        && p.builder == root.builder
        && UnparsedPublicKey::new(&ED25519, root.public_key)
            .verify(&signing_message(p), &evidence.signature)
            .is_ok()
}
