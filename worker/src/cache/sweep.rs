//! Removal of prepared components whose source left the component directory.
//!
//! An entry goes only when its source has certainly been gone for `unused_after` and nothing
//! runs or compiles it; eligible entries go longest unused first. `max_bytes` never makes an
//! entry eligible: a cache that stays over it is only reported. Only regular files named like cache entries, directly in the cache
//! directory, are measured or removed.
use super::eviction::{self, Entry, Outcome, Policy, References};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

/// What the running worker knows about a component, by digest (`sha256:<hex>`).
pub trait Usage {
    /// True only when the source is certainly no longer in the component directory.
    fn gone(&self, digest: &str) -> bool;
    /// Runs `remove` only while nothing runs or compiles the component, and holds any new
    /// use off until it returns.
    fn while_unused(&self, digest: &str, remove: &mut dyn FnMut());
    /// When the component last ran in this process.
    fn last_used(&self, digest: &str) -> Option<SystemTime>;
}

/// The result of one sweep.
#[derive(Debug, Default)]
pub struct Swept {
    /// Size of the entries that remain.
    pub bytes: u64,
    /// Cache keys of the removed entries.
    pub removed: Vec<String>,
    /// Removals that failed for the first time, by cache key. A later failure of the same
    /// entry is not reported again.
    pub failed: Vec<(String, ErrorKind)>,
    /// Digests that still have an entry.
    pub cached: HashSet<String>,
    /// The limit, when the cache has just been found to stay above it.
    pub over_limit: Option<u64>,
}

pub struct Sweeper {
    directory: PathBuf,
    unused_after: Option<Duration>,
    max_bytes: Option<u64>,
    /// When each entry's source was first seen to be gone.
    absent: HashMap<PathBuf, Instant>,
    failed: HashSet<PathBuf>,
    over_limit: bool,
}

struct Found {
    path: PathBuf,
    key: String,
    digest: String,
    bytes: u64,
    modified: SystemTime,
}

impl Sweeper {
    /// `None` switches the respective rule off.
    pub fn new(
        directory: impl Into<PathBuf>,
        unused_after: Option<Duration>,
        max_bytes: Option<u64>,
    ) -> Self {
        let directory = directory.into();
        Self {
            // Eviction only accepts an absolute root without `.` or `..` components.
            directory: fs::canonicalize(&directory).unwrap_or(directory),
            unused_after,
            max_bytes,
            absent: HashMap::new(),
            failed: HashSet::new(),
            over_limit: false,
        }
    }

    fn entries(&self) -> Option<Vec<Found>> {
        let found = fs::read_dir(&self.directory)
            .ok()?
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                let artifact = eviction::owned_key(&self.directory, &path)?;
                // Never follows a symlink.
                let metadata = fs::symlink_metadata(&path).ok()?;
                if !metadata.is_file() {
                    return None;
                }
                let hex: String = artifact.iter().map(|byte| format!("{byte:02x}")).collect();
                Some(Found {
                    key: path
                        .file_name()?
                        .to_str()?
                        .strip_suffix(".cache")?
                        .to_owned(),
                    digest: format!("sha256:{hex}"),
                    bytes: metadata.len(),
                    modified: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    path,
                })
            })
            .collect();
        Some(found)
    }

    /// `None` when the cache directory cannot be listed.
    pub fn sweep(&mut self, now: Instant, usage: &dyn Usage) -> Option<Swept> {
        let entries = self.entries()?;
        let paths: HashSet<&PathBuf> = entries.iter().map(|found| &found.path).collect();
        self.absent.retain(|path, _| paths.contains(path));
        self.failed.retain(|path| paths.contains(path));
        let mut swept = Swept {
            bytes: entries.iter().map(|found| found.bytes).sum(),
            ..Swept::default()
        };
        let mut candidates = Vec::new();
        for found in &entries {
            swept.cached.insert(found.digest.clone());
            if !usage.gone(&found.digest) {
                self.absent.remove(&found.path);
                continue;
            }
            let since = *self.absent.entry(found.path.clone()).or_insert(now);
            let Some(after) = self.unused_after else {
                continue;
            };
            if now.saturating_duration_since(since) < after {
                continue;
            }
            let used = usage
                .last_used(&found.digest)
                .map_or(found.modified, |used| used.max(found.modified));
            candidates.push((used, since, after, found));
        }
        // The longest unused first.
        candidates.sort_by_key(|(used, ..)| *used);
        for (_, since, after, found) in candidates {
            let mut outcome = None;
            usage.while_unused(&found.digest, &mut || {
                // The source may have come back since it was looked at.
                if usage.gone(&found.digest) {
                    outcome = Some(self.remove(found, since, after, now));
                }
            });
            match outcome {
                Some(Outcome::Removed) => {
                    swept.bytes -= found.bytes;
                    swept.removed.push(found.key.clone());
                }
                Some(Outcome::Missing) => swept.bytes -= found.bytes,
                Some(Outcome::Failed(kind)) if self.failed.insert(found.path.clone()) => {
                    swept.failed.push((found.key.clone(), kind));
                }
                _ => {}
            }
        }
        let over = self.max_bytes.filter(|max| swept.bytes > *max);
        swept.over_limit = over.filter(|_| !self.over_limit);
        self.over_limit = over.is_some();
        Some(swept)
    }

    fn remove(&self, found: &Found, since: Instant, ttl: Duration, now: Instant) -> Outcome {
        let entry = Entry {
            path: found.path.clone(),
            last_used: since,
            regular_file: true,
        };
        // Presence and use were established by the caller, under `while_unused`.
        let references = References {
            active_route: HashSet::new(),
            in_flight: HashSet::new(),
            rollback_retained: HashSet::new(),
            workflow_pinned: HashSet::new(),
            observed_at: now,
        };
        let policy = Policy {
            enabled: true,
            root: self.directory.clone(),
            ttl: Some(ttl),
            max_reference_age: Some(Duration::ZERO),
        };
        let decisions = eviction::decide(&[entry], Some(&references), &policy, now);
        eviction::delete(&self.directory, &decisions)
            .pop()
            .unwrap_or(Outcome::Retained)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifact::cache_key::CacheKey;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const HOUR: Duration = Duration::from_secs(3600);

    #[derive(Default)]
    struct Components {
        gone: HashSet<String>,
        busy: HashSet<String>,
        used: HashMap<String, SystemTime>,
    }

    impl Usage for Components {
        fn gone(&self, digest: &str) -> bool {
            self.gone.contains(digest)
        }
        fn while_unused(&self, digest: &str, remove: &mut dyn FnMut()) {
            if !self.busy.contains(digest) {
                remove();
            }
        }
        fn last_used(&self, digest: &str) -> Option<SystemTime> {
            self.used.get(digest).copied()
        }
    }

    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "falcone-cache-sweep-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::AcqRel)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        /// An entry of `length` bytes and its component digest.
        fn entry(&self, seed: u8, length: usize) -> (PathBuf, String) {
            let key = CacheKey::new([seed; 32], "e", "t", "c", "i").unwrap();
            let path = self.0.join(format!("{}.cache", key.as_str()));
            fs::write(&path, vec![0; length]).unwrap();
            (path, format!("sha256:{}", format!("{seed:02x}").repeat(32)))
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_a_gone_and_unused_entry_is_removed_after_the_configured_time() {
        let directory = Directory::new();
        let (gone, gone_digest) = directory.entry(1, 10);
        let (present, _) = directory.entry(2, 20);
        let (busy, busy_digest) = directory.entry(3, 30);
        let mut components = Components {
            gone: [gone_digest, busy_digest.clone()].into(),
            busy: [busy_digest].into(),
            ..Components::default()
        };
        let mut sweeper = Sweeper::new(&directory.0, Some(HOUR), None);
        let start = Instant::now();
        let early = sweeper.sweep(start, &components).unwrap();
        assert_eq!((early.bytes, early.removed.len()), (60, 0));
        let late = sweeper.sweep(start + HOUR, &components).unwrap();
        assert_eq!((late.bytes, late.removed.len()), (50, 1));
        assert!(!gone.exists() && present.exists() && busy.exists());
        components.busy.clear();
        let after = sweeper.sweep(start + HOUR, &components).unwrap();
        assert_eq!(after.bytes, 20);
        assert!(present.exists() && !busy.exists());
    }

    #[test]
    fn a_source_that_comes_back_restarts_the_time() {
        let directory = Directory::new();
        let (path, digest) = directory.entry(1, 1);
        let mut components = Components {
            gone: [digest.clone()].into(),
            ..Components::default()
        };
        let mut sweeper = Sweeper::new(&directory.0, Some(HOUR), None);
        let start = Instant::now();
        sweeper.sweep(start, &components).unwrap();
        components.gone.clear();
        sweeper.sweep(start + HOUR, &components).unwrap();
        components.gone.insert(digest);
        sweeper.sweep(start + HOUR * 2, &components).unwrap();
        assert!(path.exists());
        sweeper.sweep(start + HOUR * 3, &components).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn the_size_limit_bypasses_neither_the_configured_time_nor_the_switch() {
        let directory = Directory::new();
        let (path, digest) = directory.entry(1, 10);
        let components = Components {
            gone: [digest].into(),
            ..Components::default()
        };
        let start = Instant::now();
        // Removal switched off: the limit removes nothing, however long the source is gone.
        let mut off = Sweeper::new(&directory.0, None, Some(1));
        off.sweep(start, &components).unwrap();
        let swept = off.sweep(start + HOUR * 24, &components).unwrap();
        assert_eq!((swept.bytes, swept.removed.len()), (10, 0));
        let mut sweeper = Sweeper::new(&directory.0, Some(HOUR), Some(1));
        for now in [start, start + HOUR - Duration::from_millis(1)] {
            sweeper.sweep(now, &components).unwrap();
            assert!(path.exists());
        }
        let swept = sweeper.sweep(start + HOUR, &components).unwrap();
        assert_eq!((swept.bytes, swept.removed.len()), (0, 1));
    }

    #[test]
    fn eligible_entries_go_longest_unused_first_and_an_unmet_limit_is_reported_once() {
        let directory = Directory::new();
        let (recent, recent_digest) = directory.entry(1, 10);
        let (old, old_digest) = directory.entry(2, 10);
        let (present, present_digest) = directory.entry(3, 10);
        let later = SystemTime::now() + HOUR;
        let components = Components {
            gone: [recent_digest.clone(), old_digest].into(),
            used: [
                (recent_digest, later),
                (present_digest, SystemTime::UNIX_EPOCH),
            ]
            .into(),
            ..Components::default()
        };
        let mut sweeper = Sweeper::new(&directory.0, Some(HOUR), Some(1));
        let start = Instant::now();
        let early = sweeper.sweep(start, &components).unwrap();
        assert_eq!((early.over_limit, early.removed.len()), (Some(1), 0));
        let swept = sweeper.sweep(start + HOUR, &components).unwrap();
        let name = |path: &PathBuf| path.file_stem().unwrap().to_str().unwrap().to_owned();
        assert_eq!(swept.removed, [name(&old), name(&recent)]);
        // A present component stays even when the limit cannot be met.
        assert_eq!((swept.bytes, swept.over_limit), (10, None));
        assert!(present.exists());
    }

    #[test]
    fn symlinks_and_foreign_files_are_left_alone() {
        let directory = Directory::new();
        let outside = Directory::new();
        let (target, digest) = outside.entry(1, 10);
        let link = directory.0.join(target.file_name().unwrap());
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let foreign = directory.0.join("notes.cache");
        let staged = directory.0.join(".1-00.tmp");
        fs::write(&foreign, b"keep").unwrap();
        fs::write(&staged, b"keep").unwrap();
        let (_, folder_digest) = outside.entry(2, 1);
        let key = CacheKey::new([2; 32], "e", "t", "c", "i").unwrap();
        let folder = directory.0.join(format!("{}.cache", key.as_str()));
        fs::create_dir(&folder).unwrap();
        let components = Components {
            gone: [digest, folder_digest].into(),
            ..Components::default()
        };
        let mut sweeper = Sweeper::new(&directory.0, Some(Duration::ZERO), Some(0));
        let swept = sweeper.sweep(Instant::now(), &components).unwrap();
        assert_eq!((swept.bytes, swept.removed.len()), (0, 0));
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert!(target.exists() && foreign.exists() && staged.exists() && folder.is_dir());
    }

    #[test]
    fn a_failing_removal_is_reported_once_and_retried() {
        let directory = Directory::new();
        let (path, digest) = directory.entry(1, 10);
        let components = Components {
            gone: [digest].into(),
            ..Components::default()
        };
        let mut sweeper = Sweeper::new(&directory.0, Some(Duration::ZERO), None);
        fs::set_permissions(&directory.0, fs::Permissions::from_mode(0o500)).unwrap();
        if fs::write(directory.0.join("probe"), b"").is_ok() {
            eprintln!("SKIP: this user ignores directory permissions");
            return;
        }
        let first = sweeper.sweep(Instant::now(), &components).unwrap();
        assert_eq!(first.failed.len(), 1);
        assert_eq!(first.failed[0].1, ErrorKind::PermissionDenied);
        let second = sweeper.sweep(Instant::now(), &components).unwrap();
        assert!(second.failed.is_empty());
        assert_eq!(second.bytes, 10);
        fs::set_permissions(&directory.0, fs::Permissions::from_mode(0o700)).unwrap();
        let third = sweeper.sweep(Instant::now(), &components).unwrap();
        assert_eq!((third.removed.len(), path.exists()), (1, false));
    }
}
