use std::{fs, path::PathBuf, process::Command};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn exact_pins_disabled_profile_and_negative_fixtures() {
    let pins: toml::Value = toml::from_str(
        &fs::read_to_string(root().join("qualification/dotnet/versions.toml")).unwrap(),
    )
    .unwrap();
    let expected = [
        (
            "dotnet",
            "10.0.403",
            "sha512",
            "b7b3d8461cf98b07d2552ce9199702fa3ad010ac2671a5f8cd5136f7534e50f6855ba7bbb02b11494563f1d04156276a31cda1103b900e5eecd0d9473dc7b9c5",
        ),
        (
            "componentize",
            "0.8.0-preview00011",
            "sha256",
            "25271eed912952e253b18b63bc4519f12f1c81639ea4f2e0481ed221553ec004",
        ),
        (
            "wit_bindgen",
            "0.8.0-preview00011",
            "sha256",
            "1dc128cefad0e00fe199ba42051780422538b58cf7b6b2325ffb45e19b01383b",
        ),
        (
            "ilcompiler",
            "10.0.0-rc.1.26306.1",
            "sha256",
            "bb9ec27f3adfca69c80027537693bb63da1f23fe7b83b740d421b6d35e7274ad",
        ),
        (
            "ilcompiler_runtime",
            "10.0.0-rc.1.26306.1",
            "sha256",
            "c5140b04ca00ffb5f15a9e9256426a04edc0f23f670e45fe3e51163163461b3e",
        ),
        (
            "wasi_sdk",
            "29.0",
            "sha256",
            "87d1d1a2879d139cdc624b968efad3d4a97b8078cdff95e63ac88ecafd1a0171",
        ),
    ];
    assert_eq!(pins.as_table().unwrap().len(), expected.len());
    for (key, version, algorithm, digest) in expected {
        assert_eq!(pins[key]["version"].as_str(), Some(version));
        assert_eq!(pins[key][algorithm].as_str(), Some(digest));
    }
    for path in [
        "../docs/contracts/language-profile-matrix.json",
        "src/adapters/language-profile-matrix.json",
    ] {
        let matrix: serde_json::Value =
            serde_json::from_slice(&fs::read(root().join(path)).unwrap()).unwrap();
        let profile = &matrix["profiles"]["dotnet"];
        assert_eq!(
            profile["toolchainPins"],
            serde_json::to_value(&pins).unwrap()
        );
        assert_eq!(profile["status"], "disabled");
        assert_eq!(profile["toolchainVersion"], "0.8.0-preview00011");
        assert_eq!(profile["wasiVersion"], "0.2.0");
        assert_eq!(profile["packageCatalogueVersion"], "2026.11.19");
        let allowance = &profile["evidence"]["dotnetBuildAllowance"];
        assert_eq!(allowance["securityQualified"], false);
        assert_eq!(allowance["sourceBuilds"], false);
        assert_eq!(allowance["scope"], "non-production");
        assert!(
            profile["allowedInterfaces"]
                .as_array()
                .unwrap()
                .iter()
                .all(|i| {
                    let i = i.as_str().unwrap();
                    i.starts_with("falcone:host/") && i.ends_with("@0.2.0")
                })
        );
    }
    assert!(
        Command::new("python3")
            .arg(root().join("qualification/dotnet/check.py"))
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn build_requires_trusted_image_and_cache() {
    let script = root().join("qualification/dotnet/build-profile.sh");
    let output = Command::new("bash")
        .arg(&script)
        .env_remove("FS_TRUSTED_COMPILER_IMAGE")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("requires the trusted compiler image")
    );
    let output = Command::new("bash")
        .arg(&script)
        .env("FS_TRUSTED_COMPILER_IMAGE", "1")
        .env_remove("FS_TOOLCHAIN_CACHE")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("offline toolchain cache required"));
}

#[test]
fn function_world_and_workload_contracts_are_explicit() {
    let profile = root().join("qualification/profiles/dotnet");
    assert_eq!(
        fs::read(profile.join("host.wit")).unwrap(),
        fs::read(root().join("wit/host.wit")).unwrap()
    );
    let manifest: toml::Value =
        toml::from_str(&fs::read_to_string(profile.join("manifest.toml")).unwrap()).unwrap();
    assert_eq!(manifest["profile"]["status"].as_str(), Some("disabled"));
    assert_eq!(manifest["wit"]["world"].as_str(), Some("function"));
    let mut resolve = wit_parser::Resolve::default();
    let (package, _) = resolve.push_path(profile.join("host.wit")).unwrap();
    let world = &resolve.worlds[resolve.packages[package].worlds["function"]];
    let imports: std::collections::BTreeSet<_> = world
        .imports
        .values()
        .map(|item| {
            let wit_parser::WorldItem::Interface { id, .. } = item else {
                panic!("expected interface")
            };
            resolve.id_of(*id).unwrap()
        })
        .collect();
    assert_eq!(
        imports,
        manifest["wit"]["interfaces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    );
    assert_eq!(manifest["workloads"].as_array().unwrap().len(), 3);
    for workload in manifest["workloads"].as_array().unwrap() {
        for field in ["input", "expected"] {
            let _: serde_json::Value = serde_json::from_slice(
                &fs::read(profile.join(workload[field].as_str().unwrap())).unwrap(),
            )
            .unwrap();
        }
        assert!(profile.join(workload["source"].as_str().unwrap()).is_file());
        assert!(workload["imports"].as_array().unwrap().is_empty());
    }
}

#[test]
fn corrupt_cache_is_rejected_before_tools_run_or_outputs_publish() {
    let scratch = std::env::temp_dir().join(format!("dotnet-corrupt-{}", std::process::id()));
    fs::create_dir(&scratch).unwrap();
    fs::write(
        scratch.join("dotnet-sdk-10.0.403-linux-x64.tar.gz"),
        b"not the pinned SDK",
    )
    .unwrap();
    let output = Command::new("bash")
        .arg(root().join("qualification/dotnet/build-profile.sh"))
        .env("FS_TRUSTED_COMPILER_IMAGE", "1")
        .env("FS_TOOLCHAIN_CACHE", &scratch)
        .env("FS_PROFILE_COMPONENTS", scratch.join("output"))
        .env("TMPDIR", &scratch)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let published = scratch.join("output").exists();
    let leftovers = fs::read_dir(&scratch).unwrap().count();
    fs::remove_dir_all(&scratch).unwrap();
    assert!(!output.status.success());
    assert!(
        stderr.contains("toolchain digest mismatch: dotnet"),
        "{stderr}"
    );
    assert!(!published);
    assert_eq!(
        leftovers, 1,
        "scratch build must be cleaned after a failure"
    );
}
