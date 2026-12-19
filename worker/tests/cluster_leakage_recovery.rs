//! Opt-in WAS-03 qualification. JSONL evidence is emitted with --nocapture.
use falcone_serverless_worker::leakage::{self, Evidence, ResultKind};
use std::time::{Duration, Instant};
#[path = "support/leakage_cluster.rs"]
mod cluster;
#[path = "support/image.rs"]
pub mod image;
#[path = "support/namespace.rs"]
pub mod namespace;

fn evidence(
    id: &str,
    result: ResultKind,
    version: Option<&str>,
    image: Option<&str>,
    started: u128,
    recovery: Option<u128>,
) {
    println!(
        "{}",
        serde_json::to_string(&Evidence {
            case_id: id.into(),
            result,
            cluster_version: version.map(str::to_owned),
            namespace: cluster::NAMESPACE.into(),
            worker_image: image.map(str::to_owned),
            fixture_digests: leakage::fixture_digests(),
            started_unix_ms: started,
            finished_unix_ms: leakage::now_ms(),
            recovery_ms: recovery,
        })
        .unwrap()
    );
}

#[test]
fn fresh_instance_probes_and_reuse_negative_control() {
    for id in &leakage::CASES[..8] {
        leakage::case(id);
    }
}

#[test]
fn staging_namespace_is_allowed_without_widening_other_names() {
    assert!(namespace::Namespace::new(cluster::NAMESPACE).is_ok());
    for name in ["default", "family-rentals-prod", "in-falcone-staging-other"] {
        assert!(namespace::Namespace::new(name).is_err());
    }
    let mode = namespace::NamespaceMode::parse(Some("shared"), Some(cluster::NAMESPACE)).unwrap();
    let plan = namespace::NamespacePlan::new("leakage", &mode).unwrap();
    assert_eq!(plan.namespace().name(), cluster::NAMESPACE);
}

#[test]
fn restricted_manifest_has_no_ambient_authority() {
    let pod = cluster::manifest(
        "fs-test-was03-unit",
        &format!("registry.invalid/worker@sha256:{}", "a".repeat(64)),
    );
    let spec = &pod["spec"];
    assert_eq!(spec["automountServiceAccountToken"], false);
    assert_eq!(spec["securityContext"]["runAsNonRoot"], true);
    assert!(spec["securityContext"]["runAsUser"].as_u64().unwrap() >= 100_000);
    assert_eq!(
        spec["securityContext"]["seccompProfile"]["type"],
        "RuntimeDefault"
    );
    assert_eq!(
        spec["containers"][0]["securityContext"]["readOnlyRootFilesystem"],
        true
    );
    assert_eq!(
        spec["containers"][0]["securityContext"]["allowPrivilegeEscalation"],
        false
    );
    assert_eq!(
        spec["containers"][0]["securityContext"]["capabilities"]["drop"],
        serde_json::json!(["ALL"])
    );
    assert_eq!(spec["volumes"][0]["emptyDir"]["sizeLimit"], "256Mi");
}

#[test]
#[ignore = "UNVERIFIED: opt in with FS_TEST_CLUSTER=1 and --ignored"]
fn cluster_leakage_recovery() -> Result<(), String> {
    let started = leakage::now_ms();
    if std::env::var("FS_TEST_CLUSTER").ok().as_deref() != Some("1") {
        for id in leakage::CASES {
            evidence(id, ResultKind::Unverified, None, None, started, None);
        }
        return Err("UNVERIFIED: FS_TEST_CLUSTER unset; no cluster calls".into());
    }
    // Always try the actual API, even when the administrator-owned image is unavailable.
    let version = cluster::kubectl(&["version", "-o", "json"], None)
        .ok()
        .and_then(|v| v["serverVersion"]["gitVersion"].as_str().map(str::to_owned));
    let pinned = std::env::var("FS_TEST_WAS03_IMAGE")
        .ok()
        .filter(|v| image::pinned_image(v));
    if version.is_none() || pinned.is_none() {
        for id in leakage::CASES {
            evidence(
                id,
                ResultKind::Unverified,
                version.as_deref(),
                pinned.as_deref(),
                started,
                None,
            );
        }
        eprintln!(
            "UNVERIFIED: requires reachable cluster and FS_TEST_WAS03_IMAGE=<repo>@sha256:<digest> built from this checkout"
        );
        return Ok(());
    }
    let pinned = pinned.unwrap();
    let version = version.unwrap();
    evidence(
        "temporary-file-cleanup",
        ResultKind::Unverified,
        Some(&version),
        Some(&pinned),
        started,
        None,
    );
    eprintln!(
        "UNVERIFIED: current WIT has no temporary-file capability; filesystem rejection is recorded separately"
    );
    let run = namespace::namespace_name("was03");
    // Server-side dry run exercises admission without leaving a violating pod behind.
    let mut bad = cluster::manifest(&run, &pinned);
    bad["spec"]["containers"][0]["securityContext"]["privileged"] = true.into();
    bad["spec"]["containers"][0]["securityContext"]["allowPrivilegeEscalation"] = true.into();
    let admission = cluster::rejected_by_restricted_admission(&bad);
    let admission_result = match admission {
        Ok(true) => ResultKind::Passed,
        Ok(false) => ResultKind::Failed,
        Err(_) => ResultKind::Unverified,
    };
    evidence(
        "restricted-admission",
        admission_result,
        Some(&version),
        Some(&pinned),
        started,
        None,
    );
    let pod = match cluster::PodGuard::create(&run, &pinned) {
        Ok(pod) => pod,
        Err(_) => {
            for id in &leakage::CASES[..9] {
                evidence(
                    id,
                    ResultKind::Unverified,
                    Some(&version),
                    Some(&pinned),
                    started,
                    None,
                );
            }
            return Err("UNVERIFIED: restricted fixture pod could not be created".into());
        }
    };
    let result = observe(&pod, &version, &pinned, started);
    let cleanup = pod.close();
    cleanup?;
    result?;
    if admission_result == ResultKind::Passed {
        Ok(())
    } else {
        Err("UNVERIFIED: restricted admission prerequisite was not established".into())
    }
}

fn observe(
    pod: &cluster::PodGuard,
    version: &str,
    image: &str,
    started: u128,
) -> Result<(), String> {
    let unavailable = || {
        for id in &leakage::CASES[..9] {
            evidence(
                id,
                ResultKind::Unverified,
                Some(version),
                Some(image),
                started,
                None,
            );
        }
        "UNVERIFIED: fixture observation unavailable or deadline expired".to_owned()
    };
    let deadline = Instant::now() + Duration::from_secs(330);
    let phase = loop {
        let observed = pod.get().map_err(|_| unavailable())?;
        let phase = observed["status"]["phase"].as_str().unwrap_or_default();
        if matches!(phase, "Succeeded" | "Failed") {
            break phase.to_owned();
        }
        if Instant::now() >= deadline {
            return Err(unavailable());
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let logs = pod.logs().map_err(|_| unavailable())?;
    let mut all_passed = phase == "Succeeded";
    for id in &leakage::CASES[..9] {
        let records: Vec<serde_json::Value> = logs
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|record| record["case_id"] == *id)
            .collect();
        let passed = records.len() == 1
            && records[0]["result"] == "passed"
            && records[0]["fixture_digests"]
                == serde_json::to_value(leakage::fixture_digests()).unwrap();
        let recovery = records
            .first()
            .and_then(|r| r["recovery_ms"].as_u64())
            .map(u128::from);
        let passed = passed && (*id != "worker-crash" || recovery.is_some());
        all_passed &= passed;
        evidence(
            id,
            if passed {
                ResultKind::Passed
            } else {
                ResultKind::Failed
            },
            Some(version),
            Some(image),
            started,
            recovery,
        );
    }
    if all_passed {
        Ok(())
    } else {
        Err("WAS-03 fixture failed or case evidence missing".into())
    }
}

#[test]
fn embedded_probes_runner_reports_each_result() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_compile-cache-qualification"))
        .arg("--was03-probes")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "qualification supervisor failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let records: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 8);
    for (record, id) in records.iter().zip(&leakage::CASES[..8]) {
        assert_eq!(record["case_id"], *id);
        assert_eq!(record["result"], "passed");
        assert_eq!(
            record["fixture_digests"],
            serde_json::to_value(leakage::fixture_digests()).unwrap()
        );
    }
}

#[test]
fn cluster_cases_are_unverified_without_opt_in() {
    if std::env::var_os("FS_TEST_CLUSTER").is_none() {
        let started = leakage::now_ms();
        for id in leakage::CASES {
            evidence(id, ResultKind::Unverified, None, None, started, None);
        }
    }
}

#[test]
fn embedded_fixtures_match_the_reviewed_sources() {
    use sha2::{Digest, Sha256};
    assert_eq!(
        leakage::FIXTURE,
        include_str!("fixtures/was-03/markers.wat")
    );
    let digests = leakage::fixture_digests();
    for (name, source) in [
        (
            "execute_api_fixtures.rs",
            include_str!("support/execute_api_fixtures.rs"),
        ),
        ("host.wit", include_str!("../wit/host.wit")),
        (
            "service_identity.rs",
            include_str!("support/service_identity.rs"),
        ),
    ] {
        assert_eq!(
            digests[name],
            format!("sha256:{:x}", Sha256::digest(source))
        );
    }
}
