//! Published contract only: no runtime loader, qualification or enablement.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

const LANGUAGES: &[&str] = &["javascript", "python", "go", "dotnet", "java"];
const DIAGNOSTICS: &[&str] = &[
    "WASM-NATIVE-LIBRARY",
    "WASM-GPU",
    "WASM-PROCESS-SPAWN",
    "WASM-INSTALL-HOOK",
    "WASM-PACKAGE-NOT-IN-CATALOGUE",
    "WASM-UNSUPPORTED-API",
];
const EVIDENCE: &[&str] = &["compatibility", "adversarial", "leakage", "crashRecovery"];
const VERSIONS: &[&str] = &[
    "wasmtimeVersion",
    "wasiVersion",
    "toolchainVersion",
    "packageCatalogueVersion",
];
const SECTIONS: &[&str] = &[
    "Versioning and compatibility",
    "Fields",
    "Diagnostics",
    "Enablement evidence",
    "Seeded profiles",
];
const FIELDS: &[&str] = &[
    "id",
    "status",
    "wasmtimeVersion",
    "wasiVersion",
    "toolchainVersion",
    "packageCatalogueVersion",
    "allowedInterfaces",
    "testedExamples",
    "diagnostics",
    "eolPolicy",
    "evidence",
];

fn contracts() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/contracts")
}

fn read_json(path: PathBuf) -> Value {
    serde_json::from_str(
        &fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())),
    )
    .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn schema() -> Value {
    let schema = read_json(contracts().join("language-profile-matrix.schema.json"));
    assert_eq!(
        schema["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    local_refs(&schema, &schema);
    schema
}

fn local_refs(root: &Value, node: &Value) {
    match node {
        Value::Object(object) => {
            if let Some(reference) = object.get("$ref") {
                let reference = reference.as_str().expect("string $ref");
                assert!(
                    reference.starts_with("#/$defs/"),
                    "local $refs only: {reference}"
                );
                assert!(
                    root.pointer(&reference[1..]).is_some(),
                    "unresolved local $ref: {reference}"
                );
            }
            for child in object.values() {
                local_refs(root, child);
            }
        }
        Value::Array(children) => {
            for child in children {
                local_refs(root, child);
            }
        }
        _ => {}
    }
}

fn validate(schema: &Value, matrix: &Value) -> Result<(), String> {
    let validator = jsonschema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .build(schema)
        .map_err(|e| format!("schema: {e}"))?;
    let errors: Vec<_> = validator
        .iter_errors(matrix)
        .map(|e| {
            format!(
                "schema rule {} at {}: {e}; constraint {}",
                e.schema_path(),
                e.instance_path(),
                schema
                    .pointer(&e.schema_path().to_string())
                    .unwrap_or(&Value::Null)
            )
        })
        .collect();
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    let mut resolve = wit_parser::Resolve::default();
    let (package, _) = resolve
        .push_path(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("wit/host.wit"))
        .map_err(|e| format!("allowedInterfaces: parse authoritative WIT: {e}"))?;
    let package = &resolve.packages[package];
    let mut interfaces: BTreeSet<_> = resolve.worlds[package.worlds["function"]]
        .imports
        .values()
        .filter_map(|item| match item {
            wit_parser::WorldItem::Interface { id, .. } => resolve.interfaces[*id]
                .name
                .as_deref()
                .map(|name| package.name.interface_id(name)),
            _ => None,
        })
        .collect();
    // The optional imports a source world adds; the function world does not list them.
    // The schema decides which revisions may name them.
    interfaces.insert(package.name.interface_id("secrets"));
    interfaces.insert(package.name.interface_id("clock"));
    let mut ids = BTreeSet::new();
    for (language, profile) in matrix["profiles"].as_object().unwrap() {
        if !ids.insert(profile["id"].as_str().unwrap()) {
            return Err(format!("unique profile id: {language}"));
        }
        for interface in profile["allowedInterfaces"].as_array().unwrap() {
            let interface = interface.as_str().unwrap();
            if interface.contains('*') || !interfaces.contains(interface) {
                return Err(format!(
                    "allowedInterfaces: {language}: unknown or wildcard WIT interface {interface}"
                ));
            }
        }
    }
    Ok(())
}

fn fixture(kind: &str, name: &str) -> Value {
    read_json(
        contracts()
            .join("fixtures/language-profile-matrix")
            .join(kind)
            .join(format!("{name}.json")),
    )
}

fn rejected(schema: &Value, name: &str, rule: &str) {
    let error = validate(schema, &fixture("invalid", name)).expect_err(name);
    assert!(error.contains(rule), "{name}: expected {rule}, got {error}");
}

fn field_keys(matrix: &Value) -> BTreeSet<String> {
    fn collect(node: &Value, keys: &mut BTreeSet<String>) {
        match node {
            Value::Object(object) => {
                for (key, child) in object {
                    keys.insert(key.clone());
                    collect(child, keys);
                }
            }
            Value::Array(children) => {
                for child in children {
                    collect(child, keys);
                }
            }
            _ => {}
        }
    }
    let mut keys = BTreeSet::new();
    collect(matrix, &mut keys);
    // Evidence is intentionally absent from the seeds, but its fields need docs.
    keys.extend(
        EVIDENCE
            .iter()
            .chain(["artifactId", "digest"].iter())
            .map(|key| (*key).to_owned()),
    );
    keys
}

fn validate_document(matrix: &Value, path: &Path) -> Result<(), String> {
    let document = fs::read_to_string(path)
        .map_err(|e| format!("documentation file {}: {e}", path.display()))?;
    for section in SECTIONS {
        if !document.lines().any(|line| line == format!("## {section}")) {
            return Err(format!("documentation section: {section}"));
        }
    }
    for key in field_keys(matrix) {
        if !document.contains(&format!("`{key}`")) {
            return Err(format!("documentation field: {key}"));
        }
    }
    for code in DIAGNOSTICS {
        if !document.contains(&format!("`{code}`")) {
            return Err(format!("documentation diagnostic: {code}"));
        }
    }
    Ok(())
}

#[test]
fn toolchain_pin_documentation_drift_is_rejected() {
    let matrix = read_json(contracts().join("language-profile-matrix.json"));
    let document = fs::read_to_string(contracts().join("language-profile-matrix.md")).unwrap();
    let path = std::env::temp_dir().join(format!(
        "matrix-pin-documentation-{}.md",
        std::process::id()
    ));
    for key in [
        "toolchainPins",
        "tinygo",
        "go",
        "wasm_tools",
        "name",
        "version",
        "source",
        "archive",
        "sha256",
        "sha512",
        "dotnet",
        "componentize",
        "wit_bindgen",
        "ilcompiler",
        "ilcompiler_runtime",
        "wasi_sdk",
    ] {
        let token = format!("`{key}`");
        assert!(document.contains(&token), "missing drift witness: {key}");
        fs::write(&path, document.replace(&token, key)).unwrap();
        let result = validate_document(&matrix, &path);
        fs::remove_file(&path).unwrap();
        assert_eq!(result, Err(format!("documentation field: {key}")));
    }
}

#[test]
fn language_profile_matrix_documentation_contract() {
    let matrix = read_json(contracts().join("language-profile-matrix.json"));
    validate_document(&matrix, &contracts().join("language-profile-matrix.md")).unwrap();
    // The historical synthetic fixtures cover the shared contract fields.
    // Go and .NET optional pins are covered by removing each field from the actual
    // published document in toolchain_pin_documentation_drift_is_rejected.
    let mut matrix = matrix;
    for language in ["go", "dotnet"] {
        matrix["profiles"][language]
            .as_object_mut()
            .unwrap()
            .remove("toolchainPins");
    }
    matrix["profiles"]["python"]["evidence"] = serde_json::json!({});
    matrix["profiles"]["javascript"]["evidence"] = serde_json::json!({});
    matrix["profiles"]["go"]["evidence"] = serde_json::json!({});
    matrix["profiles"]["java"]["evidence"] = serde_json::json!({});
    matrix["profiles"]["dotnet"]["evidence"] = serde_json::json!({});
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/contracts");
    validate_document(&matrix, &fixtures.join("language-profile-matrix-valid.md")).unwrap();
    for (category, items) in [
        (
            "section",
            SECTIONS.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
        ),
        ("field", field_keys(&matrix).into_iter().collect()),
        (
            "diagnostic",
            DIAGNOSTICS.iter().map(|s| (*s).to_owned()).collect(),
        ),
    ] {
        for item in items {
            let name = format!(
                "language-profile-matrix-missing-{category}-{}.md",
                item.replace(' ', "-")
            );
            let error = validate_document(&matrix, &fixtures.join(&name)).expect_err(&name);
            assert!(
                error.contains(&format!("{category}: {item}")),
                "{name}: {error}"
            );
        }
    }
    // A nonexistent file is a read error, never an empty/optional contract.
    let absent = fixtures.join("language-profile-matrix-absent.md");
    assert!(!absent.exists(), "missing-file witness must be absent");
    assert!(
        validate_document(&matrix, &absent)
            .unwrap_err()
            .contains("documentation file")
    );
}

#[test]
fn language_profile_matrix_json_contract() {
    let schema = schema();
    let matrix = read_json(contracts().join("language-profile-matrix.json"));
    validate(&schema, &matrix).unwrap();
    assert!(
        !matrix["matrixVersion"].as_str().unwrap().trim().is_empty(),
        "matrixVersion"
    );
    let profiles = matrix["profiles"].as_object().unwrap();
    assert_eq!(matrix["matrixVersion"], "19", "matrix revision");
    assert_eq!(
        profiles.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        LANGUAGES.iter().copied().collect()
    );
    let workspace: toml::Value =
        toml::from_str(&fs::read_to_string(contracts().join("../../Cargo.toml")).unwrap()).unwrap();
    let pin = workspace["workspace"]["dependencies"]["wasmtime"]["version"]
        .as_str()
        .unwrap()
        .strip_prefix('=')
        .expect("exact workspace Wasmtime pin");
    for language in LANGUAGES {
        let profile = &profiles[*language];
        assert_eq!(profile["status"], "disabled", "seed {language}: status");
        if *language == "python" {
            let evidence = profile["evidence"].as_object().unwrap();
            assert_eq!(evidence.len(), 1, "allowance is not qualification");
            let allowance = &evidence["januaryAlphaAllowance"];
            assert_eq!(allowance["readiness"], "pinned");
            assert!(allowance["compiler"].is_object());
            assert_eq!(
                profile["testedExamples"],
                serde_json::json!(["json-transform"])
            );
        } else if *language == "javascript" {
            let evidence = profile["evidence"].as_object().unwrap();
            assert_eq!(evidence.len(), 1, "allowance is not qualification");
            let allowance = &evidence["javascriptBuildAllowance"];
            // The matrix is built into the builder image, so the compiler identity is the
            // toolchain, not that image's digest.
            assert_eq!(allowance["readiness"], "pinned");
            assert_eq!(allowance["compiler"]["kind"], "toolchain");
        } else if *language == "go" {
            assert_eq!(
                profile["evidence"]["goBuildAllowance"]["securityQualified"],
                false
            );
        } else if *language == "dotnet" {
            assert_eq!(
                profile["evidence"]["dotnetBuildAllowance"]["securityQualified"],
                false
            );
        } else if *language == "java" {
            assert_eq!(
                profile["evidence"]["javaBuildAllowance"]["securityQualified"],
                false
            );
        } else {
            assert_eq!(
                profile["evidence"],
                serde_json::json!({}),
                "seed {language}: no evidence"
            );
        }
        assert_eq!(
            profile["wasmtimeVersion"], pin,
            "seed {language}: workspace Wasmtime pin"
        );
        for field in FIELDS {
            assert!(profile.get(field).is_some(), "{language}: required {field}");
        }
        for field in FIELDS {
            rejected(&schema, &format!("missing-{language}-{field}"), field);
        }
        let codes = profile["diagnostics"].as_array().unwrap();
        assert_eq!(
            codes.len(),
            DIAGNOSTICS.len(),
            "{language}: unique diagnostics"
        );
        assert_eq!(
            codes
                .iter()
                .map(|code| code.as_str().unwrap())
                .collect::<BTreeSet<_>>(),
            DIAGNOSTICS.iter().copied().collect()
        );
        for code in DIAGNOSTICS {
            rejected(&schema, &format!("missing-{language}-{code}"), code);
        }
        rejected(
            &schema,
            &format!("duplicate-{language}-diagnostic"),
            "uniqueItems",
        );
        rejected(&schema, &format!("missing-profile-{language}"), language);
    }
    rejected(&schema, "missing-profiles", "profiles");
    rejected(&schema, "missing-matrixVersion", "matrixVersion");
    rejected(&schema, "empty-matrixVersion", "minLength");
    rejected(&schema, "blank-matrixVersion", "pattern");
    validate(&schema, &fixture("valid", "revision-3")).unwrap();
    rejected(&schema, "enabled-java-no-evidence", "evidence");
    let enabled = fixture("valid", "enabled-all-evidence");
    validate(&schema, &enabled).unwrap();
    // The enablement gate applies to every language, not just the enabled fixture.
    for language in LANGUAGES {
        let mut candidate = matrix.clone();
        let mut profile = enabled["profiles"]["javascript"].clone();
        profile["id"] = matrix["profiles"][*language]["id"].clone();
        profile["wasmtimeVersion"] = matrix["profiles"][*language]["wasmtimeVersion"].clone();
        // Revision 16 fixes each profile's interface list; the gate is about evidence.
        profile["allowedInterfaces"] = matrix["profiles"][*language]["allowedInterfaces"].clone();
        candidate["profiles"][*language] = profile;
        validate(&schema, &candidate).unwrap();
        candidate["profiles"][*language]["evidence"] = serde_json::json!({});
        assert!(
            validate(&schema, &candidate)
                .unwrap_err()
                .contains("evidence"),
            "{language}: enabled-requires-evidence"
        );
    }
    rejected(&schema, "enabled-seed-no-evidence", "evidence");
    rejected(&schema, "enabled-no-evidence", "evidence");
    for kind in EVIDENCE {
        rejected(&schema, &format!("enabled-missing-{kind}"), kind);
        for status in ["failed", "pending"] {
            rejected(&schema, &format!("enabled-{kind}-{status}"), kind);
        }
        for field in ["status", "artifactId", "digest"] {
            rejected(&schema, &format!("enabled-{kind}-missing-{field}"), field);
        }
    }
    rejected(&schema, "enabled-bad-sha256", "digest");
    rejected(&schema, "enabled-empty-artifactId", "artifactId");
    rejected(&schema, "enabled-empty-testedExamples", "testedExamples");
    for field in VERSIONS {
        rejected(&schema, &format!("enabled-unqualified-{field}"), field);
        rejected(&schema, &format!("enabled-floating-{field}"), field);
    }
    // Revision 2: `none` is a valid WASI version for a profile that imports no WASI,
    // including when enabled; it is never a substitute for an exact version elsewhere.
    validate(&schema, &fixture("valid", "enabled-wasi-none")).unwrap();
    for field in [
        "toolchainVersion",
        "wasmtimeVersion",
        "packageCatalogueVersion",
    ] {
        let mut candidate = fixture("valid", "enabled-wasi-none");
        candidate["profiles"]["javascript"][field] = serde_json::json!("none");
        assert!(
            validate(&schema, &candidate).unwrap_err().contains(field),
            "{field}: none is only a WASI version"
        );
    }
    for name in [
        "wildcard-interface",
        "wildcard-javascript-allowed-interfaces",
        "wasi-interface",
        "unknown-interface",
        "wrong-interface-version",
        "unversioned-interface",
        "duplicate-interface",
    ] {
        rejected(&schema, name, "allowedInterfaces");
    }
    rejected(&schema, "duplicate-profile-id", "unique profile id");

    // Prove the schema itself enforces evidence, independently of Rust rules.
    let no_evidence = fixture("invalid", "enabled-no-evidence");
    assert!(
        !jsonschema::validator_for(&schema)
            .unwrap()
            .is_valid(&no_evidence)
    );
    let mut weakened = schema.clone();
    let removed = weakened["$defs"]["profile"]["allOf"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    assert_eq!(removed["description"], "enabled-requires-evidence");
    if weakened["$defs"]["profile"]["allOf"]
        .as_array()
        .unwrap()
        .is_empty()
    {
        weakened["$defs"]["profile"]
            .as_object_mut()
            .unwrap()
            .remove("allOf");
    }
    assert!(
        jsonschema::validator_for(&weakened)
            .unwrap()
            .is_valid(&no_evidence),
        "enabled-requires-evidence weakening witness"
    );
}

#[test]
fn exported_handler_is_not_a_grantable_import() {
    let schema: Value = serde_json::from_str(
        &fs::read_to_string(contracts().join("language-profile-matrix.schema.json")).unwrap(),
    )
    .unwrap();
    let mut matrix = fixture("valid", "enabled-all-evidence");
    matrix["profiles"]["javascript"]["allowedInterfaces"] =
        serde_json::json!(["falcone:host/handler@0.2.0"]);
    assert!(
        validate(&schema, &matrix)
            .unwrap_err()
            .contains("allowedInterfaces")
    );
}

// Canonical Gregorian UTC dates sort chronologically as YYYY-MM-DD.
fn utc_date(value: &Value) -> Option<&str> {
    let date = value.as_str()?;
    let bytes = date.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
    {
        return None;
    }
    let year: u32 = date[..4].parse().ok()?;
    let month: u32 = date[5..7].parse().ok()?;
    let day: u32 = date[8..].parse().ok()?;
    let days = match month {
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(400) || (year.is_multiple_of(4) && !year.is_multiple_of(100)) => {
            29
        }
        2 => 28,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return None,
    };
    (year > 0 && (1..=days).contains(&day)).then_some(date)
}

fn allowance_window_contains(allowance: &Value, date: &Value) -> bool {
    match (
        utc_date(date),
        utc_date(&allowance["windowStart"]),
        utc_date(&allowance["windowEndExclusive"]),
    ) {
        (Some(date), Some(start), Some(end)) => start <= date && date < end,
        _ => false,
    }
}

#[test]
fn allowance_window_uses_recorded_boundaries() {
    let matrix = read_json(contracts().join("language-profile-matrix.json"));
    let mut allowance = matrix["profiles"]["python"]["evidence"]["januaryAlphaAllowance"].clone();
    let date = serde_json::json!("2026-12-23");
    assert!(allowance_window_contains(&allowance, &date));
    allowance["windowStart"] = serde_json::json!("2026-12-29");
    assert!(!allowance_window_contains(&allowance, &date));
    allowance["windowStart"] = date.clone();
    allowance["windowEndExclusive"] = date.clone();
    assert!(!allowance_window_contains(&allowance, &date));
    let mut old_start = matrix;
    old_start["profiles"]["python"]["evidence"]["januaryAlphaAllowance"]["windowStart"] =
        serde_json::json!("2026-12-28");
    assert!(validate(&schema(), &old_start).is_err());
    old_start["profiles"]["python"]["evidence"]["januaryAlphaAllowance"]["windowStart"] =
        serde_json::json!("2027-01-01");
    assert!(validate(&schema(), &old_start).is_err());
}

// Reference contract predicate for consumers, not a worker runtime switch.
// Real preflight must additionally retrieve and authenticate the pinned artifacts.
fn scoped_alpha_eligible(matrix: &Value, installation: &Value, request: &Value) -> bool {
    if validate(&schema(), matrix).is_err() || matrix["matrixVersion"] != "19" {
        return false;
    }
    let profile = &matrix["profiles"]["python"];
    let allowance = &profile["evidence"]["januaryAlphaAllowance"];
    let compiler = &allowance["compiler"];
    installation["installationScope"] == "non-production"
        && installation["alphaOptIn"] == true
        && allowance_window_contains(allowance, &installation["date"])
        && allowance["readiness"] == "pinned"
        && compiler.is_object()
        && compiler["image"] != compiler["baseImage"]
        && compiler["image"]
            .as_str()
            .and_then(|s| s.split_once('@'))
            .map(|(_, d)| d)
            != compiler["baseImage"]
                .as_str()
                .and_then(|s| s.split_once('@'))
                .map(|(_, d)| d)
        && request["profile"] == profile["id"]
        && request["version"] == profile["toolchainVersion"]
        && request["wasmtimeVersion"] == profile["wasmtimeVersion"]
        && request["compilerImage"] == compiler["image"]
        && request["componentDigest"] == compiler["componentDigest"]
        && request["componentSize"] == compiler["componentSize"]
}

#[test]
fn january_alpha_allowance_is_scoped_and_requires_exact_pins() {
    let mut matrix = read_json(contracts().join("language-profile-matrix.json"));
    // Trusted installation configuration and platform clock, never guest input.
    let mut installation = serde_json::json!({
        "installationScope":"non-production", "alphaOptIn":true, "date":"2027-01-15"
    });
    let compiler = &matrix["profiles"]["python"]["evidence"]["januaryAlphaAllowance"]["compiler"];
    let measured_request = serde_json::json!({
        "profile":"python-wasi-v1", "version":"0.25.1", "wasmtimeVersion":"48.0.12",
        "compilerImage":compiler["image"], "componentDigest":compiler["componentDigest"],
        "componentSize":compiler["componentSize"]
    });
    assert!(scoped_alpha_eligible(
        &matrix,
        &installation,
        &measured_request
    ));
    let mut pending = matrix.clone();
    let pending_allowance = &mut pending["profiles"]["python"]["evidence"]["januaryAlphaAllowance"];
    pending_allowance["compiler"] = Value::Null;
    pending_allowance["readiness"] = serde_json::json!("pending-publication");
    assert!(!scoped_alpha_eligible(
        &pending,
        &installation,
        &measured_request
    ));
    let mut request = serde_json::json!({
        "profile":"python-wasi-v1", "version":"0.25.1", "wasmtimeVersion":"48.0.12",
        "compilerImage": format!("fixture-only.invalid/compiler@sha256:{}", "a".repeat(64)),
        "componentDigest":format!("sha256:{}", "c".repeat(64)), "componentSize":123
    });
    assert!(
        !scoped_alpha_eligible(&matrix, &installation, &request),
        "fabricated request does not match owner measurements"
    );
    // Synthetic pins prove predicate behavior only; never publish as live evidence.
    let allowance = &mut matrix["profiles"]["python"]["evidence"]["januaryAlphaAllowance"];
    allowance["readiness"] = serde_json::json!("pinned");
    allowance["compiler"] = serde_json::json!({
        "image":request["compilerImage"],
        "baseImage":format!("python@sha256:{}", "b".repeat(64)),
        "architecture":"linux/amd64", "recipeCommit":"d".repeat(40),
        "requirementsDigest":format!("sha256:{}", "e".repeat(64)),
        "componentDigest":request["componentDigest"], "componentSize":123,
        "evidenceKind":"non-production-compatibility-only"
    });
    assert!(scoped_alpha_eligible(&matrix, &installation, &request));
    for date in [
        "2026-12-22",
        "2026-12-23",
        "2026-12-27",
        "2027-02-01",
        "2026-12-28",
        "2026-12-29",
        "2026-12-30",
        "2027-01-01",
        "2027-01-31",
    ] {
        installation["date"] = serde_json::json!(date);
        assert_eq!(
            scoped_alpha_eligible(&matrix, &installation, &request),
            !matches!(date, "2026-12-22" | "2027-02-01"),
            "{date}"
        );
        assert_eq!(matrix["profiles"]["python"]["status"], "disabled");
        for scope in [
            serde_json::json!("production"),
            serde_json::json!("unknown"),
            Value::Null,
        ] {
            installation["installationScope"] = scope;
            assert!(!scoped_alpha_eligible(&matrix, &installation, &request));
        }
        installation["installationScope"] = serde_json::json!("non-production");
        installation["alphaOptIn"] = serde_json::json!(false);
        assert!(!scoped_alpha_eligible(&matrix, &installation, &request));
        installation["alphaOptIn"] = serde_json::json!(true);
    }
    installation["date"] = serde_json::json!("2027-01-15");
    for (field, bad) in [
        ("installationScope", serde_json::json!("production")),
        ("installationScope", serde_json::json!("unknown")),
        ("installationScope", Value::Null),
        ("alphaOptIn", serde_json::json!(false)),
        ("alphaOptIn", Value::Null),
        ("profile", serde_json::json!("javascript-wasi-v1")),
        ("version", serde_json::json!("0.25.2")),
        ("wasmtimeVersion", serde_json::json!("49.0.4")),
        ("compilerImage", serde_json::json!("base-only")),
        (
            "compilerImage",
            serde_json::json!(format!(
                "fixture-only.invalid/compiler@sha256:{}",
                "f".repeat(64)
            )),
        ),
        (
            "componentDigest",
            serde_json::json!(format!("sha256:{}", "f".repeat(64))),
        ),
        ("componentSize", serde_json::json!(124)),
        ("date", serde_json::json!("2027-02-01")),
        ("date", serde_json::json!("2026-12-22")),
        ("date", serde_json::json!("2027-01-xx")),
        ("date", serde_json::json!("2027-01-32")),
    ] {
        let configuration_field = installation.get(field).is_some();
        let target = if configuration_field {
            &mut installation
        } else {
            &mut request
        };
        let saved = target[field].clone();
        target[field] = bad;
        assert!(
            !scoped_alpha_eligible(&matrix, &installation, &request),
            "{field}"
        );
        if configuration_field {
            installation[field] = saved;
        } else {
            request[field] = saved;
        }
    }
    installation["installationScope"] = serde_json::json!("production");
    request["installationScope"] = serde_json::json!("non-production");
    request["alphaOptIn"] = serde_json::json!(true);
    assert!(
        !scoped_alpha_eligible(&matrix, &installation, &request),
        "request cannot override installation scope"
    );
    installation["installationScope"] = serde_json::json!("non-production");
    installation["alphaOptIn"] = serde_json::json!(false);
    assert!(
        !scoped_alpha_eligible(&matrix, &installation, &request),
        "request cannot opt in the installation"
    );
    installation["alphaOptIn"] = serde_json::json!(true);
    let mut absent = matrix.clone();
    absent["profiles"]["python"]["evidence"] = serde_json::json!({});
    assert!(!scoped_alpha_eligible(&absent, &installation, &request));
    let mut base_only = matrix.clone();
    base_only["profiles"]["python"]["evidence"]["januaryAlphaAllowance"]["compiler"]["image"] =
        matrix["profiles"]["python"]["evidence"]["januaryAlphaAllowance"]["compiler"]["baseImage"]
            .clone();
    request["compilerImage"] = base_only["profiles"]["python"]["evidence"]["januaryAlphaAllowance"]
        ["compiler"]["image"]
        .clone();
    assert!(!scoped_alpha_eligible(&base_only, &installation, &request));
    for (field, bad) in [
        ("componentizePy", serde_json::json!("0.25.2")),
        ("cpython", serde_json::json!("3.13.0")),
        ("securityQualified", serde_json::json!(true)),
        ("sourceBuilds", serde_json::json!(true)),
        ("imports", serde_json::json!([])),
        ("compiler", Value::Null),
    ] {
        let mut bad_matrix = matrix.clone();
        bad_matrix["profiles"]["python"]["evidence"]["januaryAlphaAllowance"][field] = bad;
        assert!(validate(&schema(), &bad_matrix).is_err(), "{field}");
    }
}

#[test]
fn january_compiler_record_requires_every_measured_pin() {
    let schema = schema();
    let validator = jsonschema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .build(&serde_json::json!({
            "$ref":"#/$defs/alphaCompiler", "$defs":schema["$defs"]
        }))
        .unwrap();
    let record = serde_json::json!({
        "image":format!("fixture-only.invalid/compiler@sha256:{}", "a".repeat(64)),
        "baseImage":format!("python@sha256:{}", "b".repeat(64)),
        "architecture":"linux/amd64", "recipeCommit":"d".repeat(40),
        "requirementsDigest":format!("sha256:{}", "e".repeat(64)),
        "componentDigest":format!("sha256:{}", "c".repeat(64)),
        "componentSize":123, "evidenceKind":"non-production-compatibility-only"
    });
    assert!(validator.is_valid(&record));
    for key in record.as_object().unwrap().keys() {
        let mut missing = record.clone();
        missing.as_object_mut().unwrap().remove(key);
        assert!(!validator.is_valid(&missing), "required compiler pin {key}");
    }
    for (field, bad) in [
        ("image", serde_json::json!("python:latest")),
        ("image", record["baseImage"].clone()),
        ("architecture", serde_json::json!("linux/arm64")),
        ("recipeCommit", serde_json::json!("main")),
        ("requirementsDigest", serde_json::json!("requirements.lock")),
        ("componentSize", serde_json::json!(0)),
        ("componentDigest", serde_json::json!("unmeasured")),
        ("evidenceKind", serde_json::json!("security-qualified")),
    ] {
        let mut invalid = record.clone();
        invalid[field] = bad;
        assert!(!validator.is_valid(&invalid), "{field}");
    }
}

/// The recipe digest and the digest over the whole list, computed as `toolchain.py` does. The
/// image build runs that script; this keeps the record honest in changes that build no image.
fn assert_toolchain_identity(compiler: &Value) {
    let repository = contracts().join("../..");
    let sha = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
    let read = |path: &str| fs::read(repository.join(path)).unwrap();
    let dockerfile = String::from_utf8(read("worker/function-builder/Dockerfile")).unwrap();
    let base = dockerfile
        .lines()
        .filter_map(|line| line.strip_prefix("FROM "))
        .next_back()
        .unwrap();
    assert_eq!(compiler["baseImage"], base);
    assert_eq!(compiler["architecture"], "linux/amd64");
    let recipe: String = [
        "worker/function-builder/Dockerfile",
        "worker/function-builder/check_source.mjs",
        "worker/function-builder/install_js_tools.py",
        "worker/function-builder/install_tools.py",
        "worker/function-builder/js-tools/package-lock.json",
        "worker/function-builder/js-tools/package.json",
        "worker/function-builder/js_builder.py",
        "worker/function-builder/toolchain.py",
        "worker/src/adapters/javascript/wrapper.mjs",
        "worker/wit/host.wit",
        "worker/wit/secrets.wit",
        "worker/wit/clock.wit",
    ]
    .iter()
    .map(|path| format!("{}  {path}\n", sha(&read(path))))
    .collect();
    assert_eq!(
        compiler["recipeDigest"],
        format!("sha256:{}", sha(recipe.as_bytes())),
        "stale recipeDigest: publish a new matrix revision (worker/function-builder/README.md)"
    );
    let mut list: std::collections::BTreeMap<&str, Value> = compiler
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| (key.as_str(), value.clone()))
        .collect();
    let digest = list.remove("digest").unwrap();
    let canonical = serde_json::to_string(&list).unwrap();
    assert_eq!(digest, format!("sha256:{}", sha(canonical.as_bytes())));
}

#[test]
fn javascript_build_allowance_is_non_production_and_pinned_to_the_toolchain() {
    let matrix = read_json(contracts().join("language-profile-matrix.json"));
    let javascript = &matrix["profiles"]["javascript"];
    let allowance = &javascript["evidence"]["javascriptBuildAllowance"];
    // Same kind as Python's: non-production, the same window, the same imports and entry point.
    let python = &matrix["profiles"]["python"]["evidence"]["januaryAlphaAllowance"];
    for field in [
        "scope",
        "windowStart",
        "windowEndExclusive",
        "entryPoint",
        "imports",
    ] {
        assert_eq!(allowance[field], python[field], "{field}");
    }
    assert_eq!(allowance["sourceBuilds"], false);
    assert_eq!(allowance["securityQualified"], false);
    assert_eq!(javascript["status"], "disabled", "disabled for production");
    assert_eq!(
        allowance["languages"],
        serde_json::json!(["javascript", "typescript"])
    );
    // The profile may also use the secrets interface, which only a helper source imports.
    let mut allowed = allowance["imports"].as_array().unwrap().clone();
    allowed.extend(
        allowance["secretsHelperImports"]
            .as_array()
            .unwrap()
            .clone(),
    );
    // Revisions append their interface, so only the two sets are compared; the schema refuses
    // duplicates.
    let names = |list: &[Value]| {
        list.iter()
            .map(|item| item.as_str().unwrap().to_owned())
            .collect::<BTreeSet<_>>()
    };
    let profile = javascript["allowedInterfaces"].as_array().unwrap();
    assert_eq!(profile.len(), allowed.len());
    assert_eq!(names(profile), names(&allowed));
    // The tool pins are copied exactly from versions.toml.
    let compiler = &allowance["compiler"];
    let versions: toml::Value = toml::from_str(
        &fs::read_to_string(
            contracts().join("../../worker/qualification/javascript/versions.toml"),
        )
        .unwrap(),
    )
    .unwrap();
    for (key, table, fields) in [
        ("jco", "jco", &["version", "sha256"][..]),
        ("componentizeJs", "componentize_js", &["version", "sha256"]),
        ("wasiVirt", "wasi_virt", &["version", "rev", "sha256"]),
        ("node", "node", &["version", "sha256"]),
        ("esbuild", "esbuild", &["version", "sha256"]),
        ("libatomic", "libatomic", &["version", "sha256"]),
    ] {
        for field in fields {
            assert_eq!(
                compiler["tools"][key][field],
                versions[table][field].as_str().unwrap(),
                "{key} {field}"
            );
        }
    }
    assert_toolchain_identity(compiler);
    // Both copies are byte-identical.
    assert_eq!(
        fs::read(contracts().join("language-profile-matrix.json")).unwrap(),
        fs::read(contracts().join("../../worker/src/adapters/language-profile-matrix.json"))
            .unwrap()
    );
    let schema = schema();
    validate(&schema, &matrix).unwrap();
    let mut production = matrix.clone();
    production["profiles"]["javascript"]["status"] = serde_json::json!("enabled");
    assert!(
        validate(&schema, &production).is_err(),
        "enabled needs qualification evidence"
    );
    for (field, bad) in [
        ("scope", serde_json::json!("production")),
        ("sourceBuilds", serde_json::json!(true)),
        ("securityQualified", serde_json::json!(true)),
        ("windowStart", serde_json::json!("2026-12-22")),
        ("windowEndExclusive", serde_json::json!("2027-03-01")),
        ("readiness", serde_json::json!("pending-publication")),
        ("compiler", Value::Null),
        ("languages", serde_json::json!(["javascript"])),
        (
            "entryPoint",
            serde_json::json!("falcone:host/other@0.2.0#handle"),
        ),
        ("imports", serde_json::json!(["wasi:cli/environment@0.2.0"])),
    ] {
        let mut invalid = matrix.clone();
        invalid["profiles"]["javascript"]["evidence"]["javascriptBuildAllowance"][field] = bad;
        assert!(validate(&schema, &invalid).is_err(), "{field}");
    }
    for tool in [
        "jco",
        "componentizeJs",
        "wasiVirt",
        "node",
        "esbuild",
        "libatomic",
    ] {
        let mut changed = matrix.clone();
        changed["profiles"]["javascript"]["evidence"]["javascriptBuildAllowance"]["compiler"]["tools"]
            [tool]["sha256"] = serde_json::json!("0".repeat(64));
        assert!(validate(&schema, &changed).is_err(), "unpinned {tool}");
    }
    // An image digest, the builder's own included, is not this identity.
    let mut image = matrix.clone();
    image["profiles"]["javascript"]["evidence"]["javascriptBuildAllowance"]["compiler"] = serde_json::json!({
        "image": format!("ghcr.io/gntik-ai/falcone-function-builder@sha256:{}", "a".repeat(64)),
        "architecture": "linux/amd64", "recipeCommit": "d".repeat(40),
        "evidenceKind": "non-production-compatibility-only"
    });
    assert!(validate(&schema, &image).is_err());
    // Python's allowance is unchanged by the JavaScript one.
    assert!(
        matrix["profiles"]["python"]["evidence"]["januaryAlphaAllowance"]["compiler"]["componentDigest"]
            .as_str()
            .unwrap()
            .starts_with("sha256:f63d6873")
    );
}

#[test]
fn go_build_allowance_is_disabled_scoped_and_exactly_pinned() {
    let matrix = read_json(contracts().join("language-profile-matrix.json"));
    let profile = &matrix["profiles"]["go"];
    let allowance = &profile["evidence"]["goBuildAllowance"];
    assert_eq!(profile["status"], "disabled");
    assert_eq!(allowance["decision"], "administrator-2026-12-25");
    let python = &matrix["profiles"]["python"]["evidence"]["januaryAlphaAllowance"];
    for key in [
        "scope",
        "windowStart",
        "windowEndExclusive",
        "sourceBuilds",
        "securityQualified",
        "entryPoint",
    ] {
        assert_eq!(allowance[key], python[key], "{key}");
    }
    // The nine imports of earlier revisions and the clock.
    let imports = allowance["imports"].as_array().unwrap();
    assert_eq!(imports.len(), 10);
    let clock = serde_json::json!("falcone:host/clock@0.2.0");
    assert_eq!(imports.iter().filter(|import| **import != clock).count(), 9);
    validate(&schema(), &matrix).unwrap();
    for import in imports {
        assert!(
            falcone_serverless_worker::artifact::validate::ALLOWED_IMPORTS
                .contains(&import.as_str().unwrap())
        );
    }
    let pins: toml::Value = toml::from_str(
        &fs::read_to_string(contracts().join("../../worker/src/qualification/go_versions.toml"))
            .unwrap(),
    )
    .unwrap();
    for tool in ["tinygo", "go", "wasm_tools"] {
        for field in ["version", "sha256"] {
            assert_eq!(
                allowance["compiler"]["tools"][tool][field],
                pins[tool][field].as_str().unwrap()
            );
        }
        let mut bad = matrix.clone();
        bad["profiles"]["go"]["evidence"]["goBuildAllowance"]["compiler"]["tools"][tool]["sha256"] =
            serde_json::json!("0".repeat(64));
        assert!(validate(&schema(), &bad).is_err());
    }
    let lock: Value = serde_json::from_slice(
        &fs::read(contracts().join("../../worker/function-builder/js-tools/package-lock.json"))
            .unwrap(),
    )
    .unwrap();
    for field in ["version", "integrity"] {
        assert_eq!(
            allowance["compiler"]["tools"]["binaryen"][field],
            lock["packages"]["node_modules/binaryen"][field]
        );
        let mut bad = matrix.clone();
        bad["profiles"]["go"]["evidence"]["goBuildAllowance"]["compiler"]["tools"]["binaryen"]
            [field] = serde_json::json!("unverified");
        assert!(validate(&schema(), &bad).is_err());
    }
    for (field, bad) in [
        ("scope", serde_json::json!("production")),
        ("windowEndExclusive", serde_json::json!("2027-03-01")),
        ("securityQualified", serde_json::json!(true)),
        ("sourceBuilds", serde_json::json!(true)),
        ("compiler", Value::Null),
        (
            "imports",
            serde_json::json!(["wasi:filesystem/types@0.2.0"]),
        ),
    ] {
        let mut invalid = matrix.clone();
        invalid["profiles"]["go"]["evidence"]["goBuildAllowance"][field] = bad;
        assert!(validate(&schema(), &invalid).is_err(), "{field}");
    }
    let mut invalid = matrix;
    invalid["profiles"]["go"]["status"] = serde_json::json!("enabled");
    assert!(validate(&schema(), &invalid).is_err());
}

#[test]
fn java_build_allowance_is_disabled_scoped_and_runs_on_the_javascript_profile() {
    let matrix = read_json(contracts().join("language-profile-matrix.json"));
    validate(&schema(), &matrix).unwrap();
    let profile = &matrix["profiles"]["java"];
    let allowance = &profile["evidence"]["javaBuildAllowance"];
    let javascript = &matrix["profiles"]["javascript"]["evidence"]["javascriptBuildAllowance"];
    assert_eq!(profile["status"], "disabled");
    assert_eq!(allowance["decision"], "administrator-2026-12-25");
    assert_eq!(allowance["javascriptProfile"], "javascript-wasi-v1");
    for key in [
        "scope",
        "windowStart",
        "windowEndExclusive",
        "sourceBuilds",
        "securityQualified",
        "entryPoint",
        "imports",
    ] {
        assert_eq!(allowance[key], javascript[key], "{key}");
    }
    let pins: toml::Value = toml::from_str(
        &fs::read_to_string(contracts().join("../../worker/function-builder/java_versions.toml"))
            .unwrap(),
    )
    .unwrap();
    for (tool, pin) in pins.as_table().unwrap() {
        for field in ["version", "sha256"] {
            assert_eq!(
                allowance["compiler"]["tools"][tool][field],
                pin[field].as_str().unwrap()
            );
        }
    }
    for (field, bad) in [
        ("scope", serde_json::json!("production")),
        ("windowEndExclusive", serde_json::json!("2027-03-01")),
        ("securityQualified", serde_json::json!(true)),
        ("sourceBuilds", serde_json::json!(true)),
        ("javascriptProfile", serde_json::json!("other")),
        ("compiler", Value::Null),
    ] {
        let mut invalid = matrix.clone();
        invalid["profiles"]["java"]["evidence"]["javaBuildAllowance"][field] = bad;
        assert!(validate(&schema(), &invalid).is_err(), "{field}");
    }
    let mut invalid = matrix;
    invalid["profiles"]["java"]["status"] = serde_json::json!("enabled");
    assert!(validate(&schema(), &invalid).is_err());
}

#[test]
fn dotnet_build_allowance_is_disabled_scoped_and_exactly_pinned() {
    let matrix = read_json(contracts().join("language-profile-matrix.json"));
    validate(&schema(), &matrix).unwrap();
    let profile = &matrix["profiles"]["dotnet"];
    let allowance = &profile["evidence"]["dotnetBuildAllowance"];
    assert_eq!(profile["status"], "disabled");
    assert_eq!(allowance["decision"], "administrator-2026-12-25");
    let pins: toml::Value = toml::from_str(
        &fs::read_to_string(contracts().join("../../worker/function-builder/dotnet_versions.toml"))
            .unwrap(),
    )
    .unwrap();
    for (tool, pin) in pins.as_table().unwrap() {
        for field in ["version", "sha256"] {
            assert_eq!(
                allowance["compiler"]["tools"][tool][field],
                pin[field].as_str().unwrap()
            );
        }
        let mut bad = matrix.clone();
        bad["profiles"]["dotnet"]["evidence"]["dotnetBuildAllowance"]["compiler"]["tools"][tool]
            ["sha256"] = serde_json::json!("0".repeat(64));
        assert!(validate(&schema(), &bad).is_err(), "{tool}");
    }
    for (field, bad) in [
        ("scope", serde_json::json!("production")),
        ("windowEndExclusive", serde_json::json!("2027-03-01")),
        ("securityQualified", serde_json::json!(true)),
        ("sourceBuilds", serde_json::json!(true)),
        ("compiler", Value::Null),
    ] {
        let mut invalid = matrix.clone();
        invalid["profiles"]["dotnet"]["evidence"]["dotnetBuildAllowance"][field] = bad;
        assert!(validate(&schema(), &invalid).is_err(), "{field}");
    }
    let mut invalid = matrix;
    invalid["profiles"]["dotnet"]["status"] = serde_json::json!("enabled");
    assert!(validate(&schema(), &invalid).is_err());
}

#[test]
fn revision_16_requires_narrow_source_and_conditional_helper_imports() {
    let matrix = read_json(contracts().join("language-profile-matrix.json"));
    let schema = schema();
    validate(&schema, &matrix).unwrap();
    for (language, allowance) in [
        ("python", "januaryAlphaAllowance"),
        ("javascript", "javascriptBuildAllowance"),
    ] {
        let owner = &matrix["profiles"][language]["evidence"][allowance];
        assert_eq!(
            owner["sourceImports"],
            serde_json::json!([
                "falcone:host/cancellation@0.2.0",
                "falcone:host/logging@0.2.0",
                "falcone:host/clock@0.2.0"
            ])
        );
        assert_eq!(
            owner["httpHelperImports"],
            serde_json::json!(["falcone:host/http@0.2.0"])
        );
        assert_eq!(
            owner["secretsHelperImports"],
            serde_json::json!(["falcone:host/secrets@0.2.0"])
        );
        for field in ["sourceImports", "httpHelperImports", "secretsHelperImports"] {
            let mut missing = matrix.clone();
            missing["profiles"][language]["evidence"][allowance]
                .as_object_mut()
                .unwrap()
                .remove(field);
            assert!(validate(&schema, &missing).is_err());
            let mut broad = matrix.clone();
            broad["profiles"][language]["evidence"][allowance][field] =
                serde_json::json!(["falcone:host/storage@0.2.0"]);
            assert!(validate(&schema, &broad).is_err());
        }
    }
}

#[test]
fn generated_source_world_imports_are_transitively_closed() {
    let root = contracts().join("../..");
    let matrix = read_json(contracts().join("language-profile-matrix.json"));
    for (language, allowance) in [
        ("python", "januaryAlphaAllowance"),
        ("javascript", "javascriptBuildAllowance"),
    ] {
        for (http, secret) in [(false, false), (true, false), (false, true), (true, true)] {
            let output = std::process::Command::new("python3").arg("-c").arg(
                "import sys,tempfile; from pathlib import Path; sys.path.insert(0,'worker/function-builder'); import builder; builder.ROOT=Path('worker/wit'); work=tempfile.TemporaryDirectory(); print(builder.source_world(Path(work.name),sys.argv[1]=='true',sys.argv[2]=='true').read_text())"
            ).arg(http.to_string()).arg(secret.to_string()).current_dir(&root).output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let mut resolve = wit_parser::Resolve::default();
            let package = resolve
                .push_str("source.wit", &String::from_utf8(output.stdout).unwrap())
                .unwrap();
            let world = resolve.packages[package].worlds["function"];
            let actual: BTreeSet<_> = resolve.worlds[world]
                .imports
                .values()
                .map(|item| {
                    let wit_parser::WorldItem::Interface { id, .. } = item else {
                        panic!("unexpected import")
                    };
                    let interface = &resolve.interfaces[*id];
                    resolve.packages[interface.package.unwrap()]
                        .name
                        .interface_id(interface.name.as_ref().unwrap())
                })
                .collect();
            let owner = &matrix["profiles"][language]["evidence"][allowance];
            let helper = http || secret;
            let mut expected: BTreeSet<_> = owner[if helper { "sourceImports" } else { "imports" }]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect();
            for (used, field) in [
                (http, "httpHelperImports"),
                (secret, "secretsHelperImports"),
            ] {
                if used {
                    expected.extend(
                        owner[field]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|v| v.as_str().unwrap().to_owned()),
                    );
                }
            }
            assert_eq!(actual, expected, "{language} http={http} secret={secret}");
        }
    }
}

/// Issue #562: revision 16 adds the one clock interface to the five profiles and refreshes the
/// recipe identities; earlier revisions stay valid and cannot name the clock.
#[test]
fn revision_16_adds_exactly_the_clock_interface() {
    const CLOCK: &str = "falcone:host/clock@0.2.0";
    let schema = schema();
    let matrix = fixture("valid", "revision-16");
    let previous = fixture("valid", "revision-15");
    validate(&schema, &matrix).unwrap();
    validate(&schema, &previous).unwrap();
    let lists = [
        ("python", "januaryAlphaAllowance"),
        ("javascript", "javascriptBuildAllowance"),
        ("go", "goBuildAllowance"),
        ("java", "javaBuildAllowance"),
        ("dotnet", "dotnetBuildAllowance"),
    ]
    .into_iter()
    .flat_map(|(language, allowance)| {
        let base = format!("/profiles/{language}");
        let record = format!("{base}/evidence/{allowance}");
        [
            Some(format!("{base}/allowedInterfaces")),
            Some(format!("{record}/imports")),
            matrix
                .pointer(&format!("{record}/sourceImports"))
                .map(|_| format!("{record}/sourceImports")),
        ]
        .into_iter()
        .flatten()
    })
    .collect::<Vec<_>>();
    assert_eq!(lists.len(), 12);

    let mut restored = matrix.clone();
    for path in &lists {
        let list = restored.pointer_mut(path).unwrap().as_array_mut().unwrap();
        assert_eq!(list.pop().unwrap(), CLOCK, "{path}");
        // Without it, or with anything beside it, revision 16 is refused.
        let mut missing = matrix.clone();
        missing
            .pointer_mut(path)
            .unwrap()
            .as_array_mut()
            .unwrap()
            .pop();
        assert!(validate(&schema, &missing).is_err(), "missing {path}");
        for extra in [
            "wasi:clocks/wall-clock@0.2.0",
            "wasi:clocks/monotonic-clock@0.2.0",
            "falcone:host/clock@0.3.0",
        ] {
            let mut broad = matrix.clone();
            broad
                .pointer_mut(path)
                .unwrap()
                .as_array_mut()
                .unwrap()
                .push(extra.into());
            assert!(validate(&schema, &broad).is_err(), "{extra} in {path}");
        }
        let mut early = previous.clone();
        early
            .pointer_mut(path)
            .unwrap()
            .as_array_mut()
            .unwrap()
            .push(CLOCK.into());
        assert!(validate(&schema, &early).is_err(), "revision 15 {path}");
    }
    restored["matrixVersion"] = "15".into();
    for (language, allowance) in [
        ("javascript", "javascriptBuildAllowance"),
        ("go", "goBuildAllowance"),
        ("java", "javaBuildAllowance"),
        ("dotnet", "dotnetBuildAllowance"),
    ] {
        let path = format!("/profiles/{language}/evidence/{allowance}/compiler");
        for field in ["recipeDigest", "digest"] {
            restored.pointer_mut(&path).unwrap()[field] =
                previous.pointer(&path).unwrap()[field].clone();
        }
    }
    assert_eq!(restored, previous);
    for language in LANGUAGES {
        assert_eq!(matrix["profiles"][language]["status"], "disabled");
    }
}

#[test]
fn revision_17_changes_only_shared_recipe_identities() {
    let previous = fixture("valid", "revision-16");
    let mut current = fixture("valid", "revision-17");
    validate(&schema(), &previous).unwrap();
    validate(&schema(), &current).unwrap();
    assert_eq!(current["matrixVersion"], "17");
    current["matrixVersion"] = previous["matrixVersion"].clone();
    for (language, allowance) in [
        ("go", "goBuildAllowance"),
        ("java", "javaBuildAllowance"),
        ("dotnet", "dotnetBuildAllowance"),
    ] {
        for field in ["recipeDigest", "digest"] {
            let path = format!("/profiles/{language}/evidence/{allowance}/compiler/{field}");
            assert_ne!(current.pointer(&path), previous.pointer(&path));
            *current.pointer_mut(&path).unwrap() = previous.pointer(&path).unwrap().clone();
        }
    }
    assert_eq!(current, previous);
}

#[test]
fn revision_18_adds_helpers_without_changing_plain_imports_or_qualification() {
    let previous = fixture("valid", "revision-17");
    let mut current = fixture("valid", "revision-18");
    validate(&schema(), &current).unwrap();
    assert_eq!(current["matrixVersion"], "18");
    let mut stale = previous.clone();
    stale["profiles"]["go"]["allowedInterfaces"]
        .as_array_mut()
        .unwrap()
        .push("falcone:host/secrets@0.2.0".into());
    assert!(validate(&schema(), &stale).is_err());
    current["matrixVersion"] = previous["matrixVersion"].clone();
    for language in ["go", "java", "dotnet"] {
        let allowance = format!("{language}BuildAllowance");
        let owner = &current["profiles"][language]["evidence"][&allowance];
        assert_eq!(
            owner["imports"],
            previous["profiles"][language]["evidence"][&allowance]["imports"]
        );
        for field in ["sourceImports", "httpHelperImports", "secretsHelperImports"] {
            let mut bad = read_json(contracts().join("language-profile-matrix.json"));
            bad["profiles"][language]["evidence"][&allowance]
                .as_object_mut()
                .unwrap()
                .remove(field);
            assert!(validate(&schema(), &bad).is_err());
            bad["profiles"][language]["evidence"][&allowance][field] =
                serde_json::json!(["falcone:host/storage@0.2.0"]);
            assert!(validate(&schema(), &bad).is_err());
            current["profiles"][language]["evidence"][&allowance]
                .as_object_mut()
                .unwrap()
                .remove(field);
        }
        current["profiles"][language]["allowedInterfaces"] =
            previous["profiles"][language]["allowedInterfaces"].clone();
    }
    for language in ["go", "java", "dotnet", "javascript"] {
        let allowance = format!("{language}BuildAllowance");
        current["profiles"][language]["evidence"][&allowance]["compiler"] =
            previous["profiles"][language]["evidence"][&allowance]["compiler"].clone();
    }
    assert_eq!(current, previous);
}

#[test]
fn revision_19_changes_only_the_engine_and_keeps_previous_revision_valid() {
    let previous = fixture("valid", "revision-18");
    let mut current = read_json(contracts().join("language-profile-matrix.json"));
    validate(&schema(), &previous).unwrap();
    validate(&schema(), &current).unwrap();
    assert_eq!(current, fixture("valid", "revision-19"));
    assert_eq!(current["matrixVersion"], "19");
    current["matrixVersion"] = previous["matrixVersion"].clone();
    for language in LANGUAGES {
        assert_eq!(current["profiles"][language]["wasmtimeVersion"], "48.0.12");
        let bad = fixture("invalid", &format!("revision-19-{language}-former-engine"));
        assert!(
            validate(&schema(), &bad).is_err(),
            "{language}: former engine"
        );
        current["profiles"][language]["wasmtimeVersion"] =
            previous["profiles"][language]["wasmtimeVersion"].clone();
    }
    assert_eq!(current, previous);
    let status = std::process::Command::new("python3")
        .arg(contracts().join("../../worker/scripts/generate-engine-migration.py"))
        .arg("--check")
        .status()
        .unwrap();
    assert!(
        status.success(),
        "generated engine migration files are stale"
    );
}
