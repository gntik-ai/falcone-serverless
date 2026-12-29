//! Plain settings in the function builders (issue #548), as part of `cargo test`.
//!
//! Runs worker/function-builder/test_settings.py: the shared check, the evidence, and the
//! generated settings sources. Python 3.11 or later is required. A generated source is run
//! only where its toolchain is present (Node.js, Go, a JDK; .NET through `FS_DOTNET_TOOLS`),
//! and the suite names each one it skips.
//!
//! Real components are built and run by `builder_setting_components` in
//! `function_builder_runtime`, when `FS_BUILDER_IMAGE` names a builder image.
use std::{io::Write, path::Path, process::Command};

#[test]
fn builder_settings() {
    let builder = Path::new(env!("CARGO_MANIFEST_DIR")).join("function-builder");
    let output = Command::new("python3")
        .args(["-B", "-m", "unittest", "-v", "test_settings"])
        .current_dir(builder)
        .output()
        .expect("python3 is required to test the function builder settings");
    // Written past the test harness's capture, so a passing run still shows what it skipped.
    std::io::stderr().write_all(&output.stderr).unwrap();
    assert!(output.status.success(), "test_settings.py failed");
}
