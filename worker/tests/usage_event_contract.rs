use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[test]
fn usage_v1_policy_and_crash_replay() {
    let schema: Value = serde_json::from_str(include_str!(
        "../../docs/contracts/usage-events/v1/usage-event.schema.json"
    ))
    .unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let events: Vec<Value> = serde_json::from_str(include_str!(
        "../../docs/contracts/usage-events/v1/fixtures.json"
    ))
    .unwrap();
    let mut ledger = BTreeMap::<String, Value>::new();
    for event in &events {
        assert!(validator.is_valid(event));
        let identity = ["tenant", "workspace", "invocation_id", "attempt_id"]
            .map(|field| event[field].as_str().unwrap())
            .join("\n");
        let id = format!("usage-v1:{:x}", Sha256::digest(identity.as_bytes()));
        assert_eq!(event["event_id"], id);
        assert_eq!(
            event["billable_units"],
            u64::from(!matches!(
                event["outcome"].as_str().unwrap(),
                "rejected" | "uncertain"
            ))
        );
        for field in ["runtime_mode", "event_id", "attempt_id"] {
            let mut invalid = event.clone();
            invalid.as_object_mut().unwrap().remove(field);
            assert!(!validator.is_valid(&invalid));
        }
        let mut invalid = event.clone();
        invalid["billable_units"] = (1 - event["billable_units"].as_u64().unwrap()).into();
        assert!(!validator.is_valid(&invalid));
        ledger.insert(id, event.clone());
    }
    assert_eq!(ledger.len(), events.len());
    // Reload committed state: crash after commit, before delivery acknowledgement.
    let snapshot = serde_json::to_vec(&ledger).unwrap();
    let mut recovered: BTreeMap<String, Value> = serde_json::from_slice(&snapshot).unwrap();
    for _ in 0..2 {
        for event in &events {
            let id = event["event_id"].as_str().unwrap().to_owned();
            let stored = recovered.entry(id).or_insert_with(|| event.clone());
            assert_eq!(stored, event, "conflicting duplicates must be refused");
        }
    }
    assert_eq!(recovered.len(), 12);
    assert_eq!(
        recovered
            .values()
            .map(|e| e["billable_units"].as_u64().unwrap())
            .sum::<u64>(),
        8
    );
}
