//! Cluster-free alpha install contract; included in the existing cargo CI command.
#[test]
fn alpha_render_contract() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let status = std::process::Command::new("python3")
        .arg(root.join("deploy/alpha/test_render.py"))
        .env(
            "FS_ALPHA_CHECK_WORKER",
            env!("CARGO_BIN_EXE_falcone-serverless-worker"),
        )
        .status()
        .expect("python3 is required for the alpha manifest render check");
    assert!(status.success(), "alpha render regression tests failed");
}

#[test]
fn alpha_python_proof_assertions() {
    let status = std::process::Command::new("python3")
        .arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../deploy/alpha/test_proof.py"))
        .status()
        .expect("python3 is required for the alpha proof assertions");
    assert!(
        status.success(),
        "alpha Python proof assertion tests failed"
    );
}
