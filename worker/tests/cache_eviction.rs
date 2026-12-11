use falcone_serverless_worker::artifact::cache_key::CacheKey;
use falcone_serverless_worker::cache::eviction::*;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

struct Fixture {
    root: PathBuf,
    now: Instant,
}
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "cache-eviction-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self {
            root,
            now: Instant::now(),
        }
    }
    fn entry(&self) -> Entry {
        let key = CacheKey::new([42; 32], "engine", "target", "config", "wit").unwrap();
        let path = self.root.join(format!("{}.cache", key.as_str()));
        fs::write(&path, b"trusted cache fixture").unwrap();
        Entry {
            path,
            last_used: self.now - Duration::from_secs(60),
            regular_file: true,
        }
    }
    fn policy(&self) -> Policy {
        Policy {
            enabled: true,
            root: self.root.clone(),
            ttl: Some(Duration::from_secs(60)),
            max_reference_age: Some(Duration::from_secs(10)),
        }
    }
    fn references(&self) -> References {
        References {
            active_route: HashSet::new(),
            in_flight: HashSet::new(),
            rollback_retained: HashSet::new(),
            workflow_pinned: HashSet::new(),
            observed_at: self.now,
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
fn expired_at_equality_and_idempotent() {
    let f = Fixture::new();
    let entry = f.entry();
    let entries = [entry.clone()];
    let refs = f.references();
    let policy = f.policy();
    let first = decide(&entries, Some(&refs), &policy, f.now);
    assert_eq!(first[0].reason(), Reason::Expired);
    assert_eq!(delete(&f.root, &first), [Outcome::Removed]);
    assert!(!entry.path.exists());
    let second = decide(&entries, Some(&refs), &policy, f.now);
    assert_eq!(first, second);
    assert_eq!(delete(&f.root, &second), [Outcome::Missing]);
}

#[test]
fn not_expired_and_future_last_used() {
    let f = Fixture::new();
    let mut entry = f.entry();
    for last_used in [
        f.now - Duration::from_secs(59),
        f.now + Duration::from_secs(1),
    ] {
        entry.last_used = last_used;
        let decisions = decide(
            std::slice::from_ref(&entry),
            Some(&f.references()),
            &f.policy(),
            f.now,
        );
        assert_eq!(decisions[0].reason(), Reason::NotExpired);
        assert_eq!(delete(&f.root, &decisions), [Outcome::Retained]);
        assert!(entry.path.exists());
    }
}

fn protected(reason: Reason) {
    let f = Fixture::new();
    let entry = f.entry();
    let mut refs = f.references();
    let set = match reason {
        Reason::ActiveRoute => &mut refs.active_route,
        Reason::InFlight => &mut refs.in_flight,
        Reason::RollbackRetained => &mut refs.rollback_retained,
        Reason::WorkflowPinned => &mut refs.workflow_pinned,
        _ => unreachable!(),
    };
    set.insert([42; 32]);
    let decisions = decide(
        std::slice::from_ref(&entry),
        Some(&refs),
        &f.policy(),
        f.now,
    );
    assert_eq!(decisions[0].reason(), reason);
    assert_eq!(delete(&f.root, &decisions), [Outcome::Retained]);
    assert!(entry.path.exists());
}
#[test]
fn active_route() {
    protected(Reason::ActiveRoute);
}
#[test]
fn in_flight() {
    protected(Reason::InFlight);
}
#[test]
fn rollback_retained() {
    protected(Reason::RollbackRetained);
}
#[test]
fn workflow_pinned() {
    protected(Reason::WorkflowPinned);
}

#[test]
fn fail_closed_references() {
    let f = Fixture::new();
    let entry = f.entry();
    for (offset, reason) in [
        (None, Reason::MissingReferences),
        (Some(-11), Reason::StaleReferences),
        (Some(1), Reason::FutureReferences),
    ] {
        let mut refs = f.references();
        if let Some(offset) = offset {
            refs.observed_at = if offset < 0 {
                f.now - Duration::from_secs(11)
            } else {
                f.now + Duration::from_secs(1)
            };
        }
        let decisions = decide(
            std::slice::from_ref(&entry),
            offset.map(|_| &refs),
            &f.policy(),
            f.now,
        );
        assert_eq!(decisions[0].reason(), reason);
        assert_eq!(delete(&f.root, &decisions), [Outcome::Retained]);
        assert!(entry.path.exists());
    }
}

#[test]
fn disabled_and_unconfigured() {
    assert!(!Policy::default().enabled);
    let f = Fixture::new();
    let entry = f.entry();
    for reason in [
        Reason::Disabled,
        Reason::MissingTtl,
        Reason::MissingMaxReferenceAge,
    ] {
        let mut policy = f.policy();
        match reason {
            Reason::Disabled => policy.enabled = false,
            Reason::MissingTtl => policy.ttl = None,
            _ => policy.max_reference_age = None,
        }
        let decisions = decide(
            std::slice::from_ref(&entry),
            Some(&f.references()),
            &policy,
            f.now,
        );
        assert_eq!(decisions[0].reason(), reason);
        assert_eq!(delete(&f.root, &decisions), [Outcome::Retained]);
        assert!(entry.path.exists());
    }
}

#[test]
fn unowned_and_replaced_entries_survive() {
    let f = Fixture::new();
    let outside = Fixture::new();
    let external = outside.entry();
    let entry = f.entry();
    fs::remove_file(&entry.path).unwrap();
    std::os::unix::fs::symlink(&external.path, &entry.path).unwrap();
    let invalid = f.root.join("invalid.cache");
    fs::write(&invalid, b"keep").unwrap();
    let key = CacheKey::new([1; 32], "e", "t", "c", "i").unwrap();
    let directory = f.root.join(format!("{}.cache", key.as_str()));
    fs::create_dir(&directory).unwrap();
    let entries = vec![
        external.clone(),
        Entry {
            regular_file: false,
            ..entry.clone()
        },
        Entry {
            path: invalid.clone(),
            ..entry.clone()
        },
        Entry {
            path: directory.clone(),
            regular_file: false,
            ..entry.clone()
        },
    ];
    let decisions = decide(&entries, Some(&f.references()), &f.policy(), f.now);
    assert!(decisions.iter().all(|d| d.reason() == Reason::NotOwned));
    assert_eq!(
        delete(&f.root, &decisions),
        [
            Outcome::Retained,
            Outcome::Retained,
            Outcome::Retained,
            Outcome::Retained
        ]
    );
    for path in [&external.path, &entry.path, &invalid, &directory] {
        assert!(path.exists());
    }
    // Even an earlier regular-file snapshot cannot authorize deleting a replacement symlink.
    let decisions = decide(&[entry], Some(&f.references()), &f.policy(), f.now);
    assert_eq!(delete(&f.root, &decisions), [Outcome::OwnershipChanged]);
    assert!(external.path.exists());
}

#[test]
fn delete_refuses_different_or_symlink_root() {
    let f = Fixture::new();
    let other = Fixture::new();
    let entry = f.entry();
    let decisions = decide(
        std::slice::from_ref(&entry),
        Some(&f.references()),
        &f.policy(),
        f.now,
    );
    assert_eq!(delete(&other.root, &decisions), [Outcome::OwnershipChanged]);
    let moved = f.root.join("original");
    fs::create_dir(&moved).unwrap();
    let moved_entry = moved.join(entry.path.file_name().unwrap());
    fs::rename(&entry.path, &moved_entry).unwrap();
    // Replace the originally configured directory with a symlink to another cache.
    let parked = other.root.join("parked");
    fs::rename(&f.root, &parked).unwrap();
    std::os::unix::fs::symlink(&parked, &f.root).unwrap();
    assert!(matches!(delete(&f.root, &decisions)[0], Outcome::Failed(_)));
    assert!(
        parked
            .join("original")
            .join(entry.path.file_name().unwrap())
            .exists()
    );
    fs::remove_file(&f.root).unwrap();
    fs::rename(parked, &f.root).unwrap();
}
