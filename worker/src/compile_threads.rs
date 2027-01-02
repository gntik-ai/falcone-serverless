//! CPU quota discovery. Never use host CPU enumeration for compiler sizing.
use std::path::{Component, Path};

fn quota_threads(quota: &str, period: &str) -> Option<usize> {
    let quota = quota.trim().parse::<u64>().ok()?;
    let period = period
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|value| *value != 0)?;
    Some((quota / period).clamp(1, 4) as usize)
}

/// Resolve the current cgroup against its mount; unreadable or unlimited means one.
/// Ancestor quotas count too, since Kubernetes may apply the limit at pod level.
pub fn container_threads() -> usize {
    discover(|path| std::fs::read_to_string(path).ok())
}

fn discover(read: impl Fn(&Path) -> Option<String>) -> usize {
    let Some(groups) = read(Path::new("/proc/self/cgroup")) else {
        return 1;
    };
    let Some(mounts) = read(Path::new("/proc/self/mountinfo")) else {
        return 1;
    };
    for group in groups.lines() {
        let fields: Vec<_> = group.splitn(3, ':').collect();
        if fields.len() != 3 {
            continue;
        }
        let v2 = fields[0] == "0" && fields[1].is_empty();
        if !v2 && !fields[1].split(',').any(|controller| controller == "cpu") {
            continue;
        }
        for mount in mounts.lines() {
            let Some((before, after)) = mount.split_once(" - ") else {
                continue;
            };
            let before: Vec<_> = before.split_whitespace().collect();
            let after: Vec<_> = after.split_whitespace().collect();
            if before.len() < 5 || after.len() < 3 {
                continue;
            }
            if !(v2 && after[0] == "cgroup2"
                || !v2 && after[0] == "cgroup" && after[2].split(',').any(|value| value == "cpu"))
            {
                continue;
            }
            let Ok(relative) = Path::new(fields[2]).strip_prefix(before[3]) else {
                continue;
            };
            if relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
            {
                return 1;
            }
            let root = Path::new(before[4]);
            let mut directory = root.join(relative);
            let mut bounded: Option<usize> = None;
            loop {
                let quota = if v2 {
                    let Some(text) = read(&directory.join("cpu.max")) else {
                        return 1;
                    };
                    let mut parts = text.split_whitespace();
                    let (Some(quota), Some(period)) = (parts.next(), parts.next()) else {
                        return 1;
                    };
                    if quota == "max" {
                        if period
                            .parse::<u64>()
                            .ok()
                            .filter(|period| *period > 0)
                            .is_none()
                        {
                            return 1;
                        }
                        None
                    } else {
                        let Some(value) = quota_threads(quota, period) else {
                            return 1;
                        };
                        Some(value)
                    }
                } else {
                    let Some(quota) = read(&directory.join("cpu.cfs_quota_us")) else {
                        return 1;
                    };
                    let Some(period) = read(&directory.join("cpu.cfs_period_us")) else {
                        return 1;
                    };
                    if quota.trim() == "-1" {
                        if period
                            .trim()
                            .parse::<u64>()
                            .ok()
                            .filter(|period| *period > 0)
                            .is_none()
                        {
                            return 1;
                        }
                        None
                    } else {
                        let Some(value) = quota_threads(&quota, &period) else {
                            return 1;
                        };
                        Some(value)
                    }
                };
                if let Some(quota) = quota {
                    bounded = Some(bounded.map_or(quota, |old| old.min(quota)));
                }
                if directory == root || !directory.pop() {
                    break;
                }
            }
            return bounded.unwrap_or(1);
        }
    }
    1
}

#[cfg(test)]
mod tests {
    #[test]
    fn quotas_are_floored_bounded_and_never_use_host_cpus() {
        for (quota, period, expected) in [
            ("50000", "100000", Some(1)),
            ("200000", "100000", Some(2)),
            ("399999", "100000", Some(3)),
            ("800000", "100000", Some(4)),
            ("max", "100000", None),
            ("-1", "100000", None),
            ("bad", "100000", None),
            ("100", "0", None),
        ] {
            assert_eq!(super::quota_threads(quota, period), expected);
        }
    }
}

#[cfg(test)]
mod discovery_tests {
    use std::collections::BTreeMap;

    #[test]
    fn current_container_quotas_and_ancestors_are_resolved_without_host_cpus() {
        for (v2, group, mount) in [
            (
                true,
                "0::/pod/container",
                "1 0 0:1 / /sys/fs/cgroup rw - cgroup2 cgroup rw",
            ),
            (
                false,
                "2:cpu,cpuacct:/pod/container",
                "1 0 0:1 / /sys/fs/cgroup/cpu rw - cgroup cgroup rw,cpu,cpuacct",
            ),
        ] {
            for (quota, expected) in [
                ("50000", 1),
                ("200000", 2),
                ("800000", 4),
                ("none", 1),
                ("unreadable", 1),
                ("malformed", 1),
            ] {
                let root = if v2 {
                    "/sys/fs/cgroup"
                } else {
                    "/sys/fs/cgroup/cpu"
                };
                let mut files = BTreeMap::from([
                    ("/proc/self/cgroup".to_owned(), group.to_owned()),
                    ("/proc/self/mountinfo".to_owned(), mount.to_owned()),
                ]);
                for suffix in ["", "/pod", "/pod/container"] {
                    let limit = if suffix == "/pod/container" {
                        quota
                    } else {
                        "none"
                    };
                    if limit == "unreadable" {
                        continue;
                    }
                    if v2 {
                        files.insert(
                            format!("{root}{suffix}/cpu.max"),
                            format!("{} 100000", if limit == "none" { "max" } else { limit }),
                        );
                    } else {
                        files.insert(
                            format!("{root}{suffix}/cpu.cfs_quota_us"),
                            if limit == "none" { "-1" } else { limit }.into(),
                        );
                        files.insert(format!("{root}{suffix}/cpu.cfs_period_us"), "100000".into());
                    }
                }
                assert_eq!(
                    super::discover(|path| files.get(path.to_str().unwrap()).cloned()),
                    expected
                );
                // A tighter pod ancestor must override the container's larger limit.
                if quota == "800000" {
                    if v2 {
                        files.insert(format!("{root}/pod/cpu.max"), "200000 100000".into());
                    } else {
                        files.insert(format!("{root}/pod/cpu.cfs_quota_us"), "200000".into());
                    }
                    assert_eq!(
                        super::discover(|path| files.get(path.to_str().unwrap()).cloned()),
                        2
                    );
                }
            }
        }
        assert_eq!(super::discover(|_| None), 1);
    }
}
