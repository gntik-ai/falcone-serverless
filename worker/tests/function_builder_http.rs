//! Keep the source-helper contract regressions in the ordinary Cargo test command.
#[test]
fn python_and_javascript_source_helpers_obey_the_source_contract() {
    let output = std::process::Command::new("python3")
        .args([
            "-m",
            "unittest",
            "test_builder.HttpHelperTests",
            "test_js_builder.HttpHelperTests",
            "test_builder.SecretHelperTests",
            "test_js_builder.SecretHelperTests",
            "test_http_evidence.EvidenceTests",
            "test_capability_builders.CapabilityBuilderTests",
        ])
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("function-builder"))
        .output()
        .expect("python3 is required for the source helper contract");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
