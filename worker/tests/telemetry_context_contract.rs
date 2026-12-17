//! Pinned contract inputs only; runtime instrumentation remains in #132.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const SOURCE: &str = include_str!("../../docs/contracts/telemetry-context/v1/upstream.md");

fn table(section: &str) -> BTreeMap<&str, Vec<&str>> {
    SOURCE
        .split(&format!("## {section}\n"))
        .nth(1)
        .unwrap()
        .split("\n## ")
        .next()
        .unwrap()
        .lines()
        .filter(|line| line.starts_with("| "))
        .skip(2)
        .map(|line| {
            let cells: Vec<_> = line.split('|').map(str::trim).collect();
            (cells[1], cells[2..cells.len() - 1].to_vec())
        })
        .collect()
}

#[test]
fn authoritative_source_is_byte_pinned() {
    assert_eq!(
        format!("{:x}", Sha256::digest(SOURCE.as_bytes())),
        "081515d3da2e33b9064017748ef2327edd57805d4c98b5361f1eaf54dd117718"
    );
}

#[test]
fn trusted_context_projections_follow_authoritative_boundary_allow_lists() {
    let fields = table("Log fields");
    let boundaries = table("Redaction");
    let fixtures: Vec<Value> = serde_json::from_str(include_str!(
        "../../docs/contracts/telemetry-context/v1/fixtures.json"
    ))
    .unwrap();
    for fixture in fixtures {
        let boundary = fixture["boundary"].as_str().unwrap();
        let allowed: Vec<_> = boundaries[boundary][0].split(", ").collect();
        let trusted = fixture["trusted"].as_object().unwrap();
        // Payload is deliberately not a source, even for an allow-listed key.
        let projected: serde_json::Map<String, Value> = trusted
            .iter()
            .filter(|(key, value)| {
                allowed.contains(&key.as_str())
                    && !fixture["known_secret_values"]
                        .as_array()
                        .is_some_and(|secrets| secrets.contains(value))
            })
            .map(|(key, value)| {
                assert!(fields.contains_key(key.as_str()));
                (key.clone(), value.clone())
            })
            .collect();
        assert_eq!(
            Value::Object(projected),
            fixture["expected"],
            "{}",
            fixture["name"]
        );
        assert!(!fixture["expected"].to_string().contains("SYNTHETIC_"));
    }
}

#[test]
fn worker_parent_and_restart_boundaries_remain_distinct() {
    let propagation = table("Propagation");
    assert_eq!(
        &propagation["worker"][..4],
        ["honour", "none", "dispatch", "none"]
    );
    assert_eq!(
        &propagation["host call"][..4],
        ["honour", "none", "worker", "none"]
    );
    assert_eq!(&propagation["gateway"][..3], ["restart", "link", "none"]);
    assert_eq!(
        &propagation["event dispatch"][..3],
        ["restart", "link", "none"]
    );
    let intake = table("Intake");
    assert_eq!(
        intake["worker"][1],
        "Only the verified per-attempt execution credential."
    );
    assert!(SOURCE.contains("Reject missing, invalid or none authentication."));
    let fields = table("Log fields");
    for undefined in ["runtime_mode", "base_digest", "image_digest", "message"] {
        assert!(!fields.contains_key(undefined));
    }
}
