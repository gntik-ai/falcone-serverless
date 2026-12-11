use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/contracts/ctr-base-catalog/v1")
}
fn read(name: &str) -> Value {
    serde_json::from_slice(&fs::read(root().join(name)).unwrap()).unwrap()
}
fn entries() -> Vec<Value> {
    ["wasm-profile", "oci-base"]
        .iter()
        .map(|kind| read(&format!("fixtures/{kind}.json")))
        .collect()
}
// Executable reference for Falcone conformance; this is not a storage service.
fn accept(existing: &[Value], candidate: &Value) -> bool {
    jsonschema::validator_for(&read("entry.schema.json"))
        .unwrap()
        .is_valid(candidate)
        && existing.iter().all(|old| {
            let same_key =
                old["name"] == candidate["name"] && old["version"] == candidate["version"];
            (!same_key && old["entry_id"] != candidate["entry_id"])
                || (same_key
                    && ["entry_id", "kind", "digest", "source", "verification"]
                        .iter()
                        .all(|key| old[key] == candidate[key]))
        })
}
fn visible(entries: &[Value], tenant: &str, workspace: Option<&str>) -> Vec<Value> {
    entries
        .iter()
        .filter(|entry| {
            let v = &entry["visibility"];
            v["global"] == true
                || v["tenant_ids"].as_array().unwrap().contains(&json!(tenant))
                || workspace.is_some_and(|workspace| {
                    v["projects"]
                        .as_array()
                        .unwrap()
                        .contains(&json!({"tenant_id":tenant,"workspace_id":workspace}))
                })
        })
        .cloned()
        .collect()
}
fn response(entries: &[Value], tenant: &str, workspace: Option<&str>, name: Option<&str>) -> Value {
    let rows = visible(entries, tenant, workspace);
    if let Some(name) = name {
        return rows
            .into_iter()
            .find(|row| row["name"] == name)
            .unwrap_or(json!({"error":"not_found"}));
    }
    json!({"count":rows.len(),"entries":rows})
}
#[test]
fn digest_is_required_and_identity_is_immutable() {
    for entry in entries() {
        assert!(accept(&[], &entry));
        assert!(accept(std::slice::from_ref(&entry), &entry));
        for field in ["digest", "source", "kind", "entry_id", "verification"] {
            let mut changed = entry.clone();
            changed[field] = if field == "digest" {
                json!(format!("sha256:{}", "f".repeat(64)))
            } else {
                Value::Null
            };
            assert!(!accept(std::slice::from_ref(&entry), &changed));
        }
        let mut missing = entry.clone();
        missing.as_object_mut().unwrap().remove("digest");
        assert!(!accept(&[], &missing));
        let mut next = entry.clone();
        next["version"] = json!("2.0.0");
        next["entry_id"] = json!("00000000-0000-0000-0000-000000000022");
        next["digest"] = json!(format!("sha256:{}", "f".repeat(64)));
        assert!(accept(&[entry], &next));
    }
}
#[test]
fn invisible_entries_do_not_change_any_read_response() {
    for mut hidden in entries() {
        hidden["name"] = json!("hidden");
        hidden["visibility"] = json!({"global":false,"tenant_ids":["other"],"projects":[{"tenant_id":"other","workspace_id":"project"}]});
        let public = entries();
        let mut with_hidden = public.clone();
        with_hidden.push(hidden.clone());
        for workspace in [None, Some("project")] {
            for name in [None, Some("hidden"), Some("absent"), Some("python")] {
                assert_eq!(
                    response(&public, "tenant", workspace, name),
                    response(&with_hidden, "tenant", workspace, name)
                );
            }
        }
        assert_eq!(visible(&[hidden.clone()], "other", None).len(), 1);
        hidden["visibility"]["tenant_ids"] = json!([]);
        assert!(visible(&[hidden.clone()], "other", None).is_empty());
        assert!(visible(&[hidden.clone()], "tenant", Some("project")).is_empty());
        assert_eq!(visible(&[hidden], "other", Some("project")).len(), 1);
    }
}
#[test]
fn every_mutation_maps_to_exactly_one_valid_audit_event() {
    let mapping = read("mutations.json");
    let expected = [
        "register",
        "lifecycle_change",
        "visibility_change",
        "defaults_change",
    ];
    assert_eq!(mapping.as_object().unwrap().len(), expected.len());
    let schema = read("mutation-event.schema.json");
    let validator = jsonschema::validator_for(&schema).unwrap();
    let mut events = BTreeSet::new();
    for operation in expected {
        let event = mapping[operation].as_str().unwrap();
        assert!(events.insert(event));
        let fixture = read(&format!("fixtures/{event}.json"));
        assert!(validator.is_valid(&fixture), "{event}");
        let mut non_admin = fixture.clone();
        non_admin["actor"]["role"] = json!("tenant_admin");
        assert!(!validator.is_valid(&non_admin));
    }
    let schema_events: BTreeSet<_> = schema["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["properties"]["event_type"]["const"].as_str().unwrap())
        .collect();
    assert_eq!(events, schema_events);
}

#[test]
fn lifecycle_visibility_and_default_invariants_are_closed() {
    let schema = read("entry.schema.json");
    let validator = jsonschema::validator_for(&schema).unwrap();
    for entry in entries() {
        for field in entry.as_object().unwrap().keys() {
            let mut missing = entry.clone();
            missing.as_object_mut().unwrap().remove(field);
            assert!(!validator.is_valid(&missing), "missing {field}");
        }
        for (pointer, value) in [
            ("/digest", json!("latest")),
            (
                "/visibility/tenant_ids",
                json!(["00000000-0000-0000-0000-000000000033"]),
            ),
            ("/lifecycle/status", json!("deprecated")),
            ("/lifecycle/status", json!("retired")),
            ("/lifecycle/block_invocations", json!(true)),
            (
                "/defaults/0/mode",
                json!(if entry["kind"] == "wasm-profile" {
                    "oci"
                } else {
                    "wasm"
                }),
            ),
        ] {
            let mut invalid = entry.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            assert!(!validator.is_valid(&invalid), "{pointer}");
        }
        let mut extension = entry;
        extension["credential"] = json!("forbidden");
        assert!(!validator.is_valid(&extension));
    }
}
