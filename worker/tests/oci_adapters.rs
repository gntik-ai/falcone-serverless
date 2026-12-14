use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}
#[test]
fn bases_are_pinned_and_proposals_validate() {
    let pins = [
        (
            "java",
            "eclipse-temurin",
            "884a2f8692cc1e2c7e21f95914adf0ae0eafee9a7eb663a12169cc44468256ec",
            "eclipse-temurin",
            "945247f9d092703e0c6be92243ef3c51640229e23ab34d353c8dcdc73e6cd4e6",
        ),
        (
            "dotnet",
            "mcr.microsoft.com/dotnet/sdk",
            "212fe4cb74627d5adf9817a4088906ae3edff1bd853bb27565d4b46731efe61e",
            "mcr.microsoft.com/dotnet/aspnet",
            "1a48394b6f29d3a32c79d9edecd4abda0ecbe8776d567dbfc4590ed6979c740c",
        ),
    ];
    let schema: Value = serde_json::from_slice(
        &fs::read(root().join("docs/contracts/ctr-base-catalog/v1/entry.schema.json")).unwrap(),
    )
    .unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let proposals: Vec<Value> =
        serde_json::from_slice(&fs::read(root().join("oci-adapters/proposed-bases.json")).unwrap())
            .unwrap();
    assert_eq!(proposals.len(), 2);
    for (index, (language, build, build_digest, runtime, runtime_digest)) in pins.iter().enumerate()
    {
        let source =
            fs::read_to_string(root().join(format!("oci-adapters/{language}/Containerfile")))
                .unwrap();
        let from: Vec<_> = source
            .lines()
            .filter(|line| line.starts_with("FROM "))
            .collect();
        assert_eq!(
            from,
            [
                format!("FROM {build}@sha256:{build_digest} AS build"),
                format!("FROM {runtime}@sha256:{runtime_digest} AS runtime"),
                "FROM runtime AS qualification".to_owned()
            ]
        );
        let proposal = &proposals[index];
        assert!(validator.is_valid(&proposal["entry"]));
        assert_eq!(
            proposal["entry"]["digest"],
            format!("sha256:{runtime_digest}")
        );
        assert_eq!(
            proposal["entry"]["source"]["reference"],
            format!("{runtime}@sha256:{runtime_digest}")
        );
        assert_eq!(proposal["entry"]["lifecycle"]["status"], "draft");
        assert!(!proposal["license"].as_str().unwrap().is_empty());
    }
}
#[test]
#[ignore = "operator-run restricted-pod process conformance; FS_TEST_CLUSTER and FS_OCI_ADAPTER_CONFORMANCE=1 required"]
fn operator_cluster_conformance() {
    if std::env::var("FS_OCI_ADAPTER_CONFORMANCE").as_deref() != Ok("1") {
        eprintln!("SKIP: set FS_OCI_ADAPTER_CONFORMANCE=1");
        return;
    }
    assert!(
        Command::new("sh")
            .arg("oci-adapters/conformance.sh")
            .current_dir(root())
            .status()
            .unwrap()
            .success()
    );
}
