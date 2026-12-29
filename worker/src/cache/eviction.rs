//! Explicit, fail-closed eviction of regenerable native caches. No scheduler or clock reads.
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub last_used: Instant,
    /// Snapshot from symlink_metadata, never metadata that follows a symlink.
    pub regular_file: bool,
}

#[derive(Default)]
pub struct Policy {
    pub enabled: bool,
    pub root: PathBuf,
    pub ttl: Option<Duration>,
    pub max_reference_age: Option<Duration>,
}

pub struct References {
    pub active_route: HashSet<[u8; 32]>,
    pub in_flight: HashSet<[u8; 32]>,
    pub rollback_retained: HashSet<[u8; 32]>,
    pub workflow_pinned: HashSet<[u8; 32]>,
    pub observed_at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Disabled,
    MissingTtl,
    MissingMaxReferenceAge,
    MissingReferences,
    FutureReferences,
    StaleReferences,
    NotOwned,
    ActiveRoute,
    InFlight,
    RollbackRetained,
    WorkflowPinned,
    NotExpired,
    Expired,
}

/// Constructed only by decide, binding eviction authority to its enabled policy/root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    path: PathBuf,
    root: PathBuf,
    reason: Reason,
}

impl Decision {
    pub fn reason(&self) -> Reason {
        self.reason
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn evictable(&self) -> bool {
        self.reason == Reason::Expired
    }
}

pub(super) fn owned_key(root: &Path, path: &Path) -> Option<[u8; 32]> {
    // Reject traversal even when a lexical parent happens to equal the configured root.
    if !root.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        || root
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        || path.parent()? != root
    {
        return None;
    }
    // CacheKey::new emits sha256:<artifact hex>:<engine/target/config/interface hash>.
    // Parsing establishes ownership of a filename only, never executable provenance.
    let name = path.file_name()?.to_str()?.strip_suffix(".cache")?;
    let parts: Vec<_> = name.split(':').collect();
    if parts.len() != 3
        || parts[0] != "sha256"
        || parts[1..].iter().any(|part| {
            part.len() != 64
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    {
        return None;
    }
    let mut digest = [0; 32];
    for (index, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&parts[1][index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(digest)
}

pub fn decide(
    entries: &[Entry],
    references: Option<&References>,
    policy: &Policy,
    now: Instant,
) -> Vec<Decision> {
    entries
        .iter()
        .map(|entry| {
            let reason = reason(entry, references, policy, now);
            Decision {
                path: entry.path.clone(),
                root: policy.root.clone(),
                reason,
            }
        })
        .collect()
}

fn reason(entry: &Entry, references: Option<&References>, policy: &Policy, now: Instant) -> Reason {
    if !policy.enabled {
        return Reason::Disabled;
    }
    let Some(ttl) = policy.ttl else {
        return Reason::MissingTtl;
    };
    let Some(max_age) = policy.max_reference_age else {
        return Reason::MissingMaxReferenceAge;
    };
    let Some(references) = references else {
        return Reason::MissingReferences;
    };
    let Some(age) = now.checked_duration_since(references.observed_at) else {
        return Reason::FutureReferences;
    };
    if age > max_age {
        return Reason::StaleReferences;
    }
    let Some(digest) = owned_key(&policy.root, &entry.path).filter(|_| entry.regular_file) else {
        return Reason::NotOwned;
    };
    for (set, reason) in [
        (&references.active_route, Reason::ActiveRoute),
        (&references.in_flight, Reason::InFlight),
        (&references.rollback_retained, Reason::RollbackRetained),
        (&references.workflow_pinned, Reason::WorkflowPinned),
    ] {
        if set.contains(&digest) {
            return reason;
        }
    }
    match now.checked_duration_since(entry.last_used) {
        Some(age) if age >= ttl => Reason::Expired,
        _ => Reason::NotExpired,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Retained,
    Removed,
    Missing,
    OwnershipChanged,
    Failed(std::io::ErrorKind),
}

/// The configured root and its ancestors must be platform-controlled. Hold the root
/// open and unlink relative to it, so replacing its pathname cannot redirect deletion.
/// No decision can enable deletion if decide was called with enabled=false.
pub fn delete(root: &Path, decisions: &[Decision]) -> Vec<Outcome> {
    use rustix::fs::{AtFlags, Mode, OFlags, open, statat, unlinkat};
    let directory = open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    );
    decisions
        .iter()
        .map(|decision| {
            if !decision.evictable() {
                return Outcome::Retained;
            }
            if decision.root != root || owned_key(root, &decision.path).is_none() {
                return Outcome::OwnershipChanged;
            }
            let directory = match &directory {
                Ok(directory) => directory,
                Err(error) => return Outcome::Failed(std::io::Error::from(*error).kind()),
            };
            // Re-check the current pathname without following a symlink before removal.
            let metadata = match fs::symlink_metadata(&decision.path) {
                Ok(metadata) if metadata.is_file() => metadata,
                Ok(_) => return Outcome::OwnershipChanged,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Outcome::Missing;
                }
                Err(error) => return Outcome::Failed(error.kind()),
            };
            let name = decision.path.file_name().expect("owned filename");
            let stat = match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => stat,
                Err(error) => return Outcome::Failed(std::io::Error::from(error).kind()),
            };
            use std::os::unix::fs::MetadataExt;
            if stat.st_ino != metadata.ino() || stat.st_dev != metadata.dev() {
                return Outcome::OwnershipChanged;
            }
            match unlinkat(directory, name, AtFlags::empty()) {
                Ok(()) => Outcome::Removed,
                Err(rustix::io::Errno::NOENT) => Outcome::Missing,
                Err(error) => Outcome::Failed(std::io::Error::from(error).kind()),
            }
        })
        .collect()
}
