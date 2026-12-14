use falcone_serverless_compiler::build::{BasePin, CatalogBase, compose_on_pinned_base};

fn fixture(text: &str) {
    let fields: std::collections::BTreeMap<_, _> = text
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once(" = "))
        .collect();
    let pinned = BasePin {
        digest: fields["requested.base_ref.digest"],
        profile: fields["requested.language_profile"],
    };
    let resolved = CatalogBase {
        identity: BasePin {
            digest: fields["actual.base_digest"],
            profile: fields["actual.base_profile"],
        },
        input: b"trusted catalog composition input",
    };
    let mut calls = 0;
    let result = compose_on_pinned_base(pinned, Some(resolved), |input| {
        calls += 1;
        assert_eq!(input, b"trusted catalog composition input");
        Ok::<_, ()>("composed component")
    });
    match fields["expected_outcome"] {
        "success" => {
            let composed = result.unwrap().unwrap();
            assert_eq!(composed.base_digest, pinned.digest);
            assert_eq!(composed.output, "composed component");
            assert_eq!(calls, 1);
        }
        "base_mismatch" => {
            assert_eq!(result.unwrap_err().code(), "base_mismatch");
            assert_eq!(calls, 0, "mismatching base must never reach composition");
        }
        other => panic!("unexpected fixture outcome: {other}"),
    }
}

#[test]
fn matching_digest_and_profile_compose() {
    fixture(include_str!(
        "../../docs/contracts/fixtures/source-build/base-match.txt"
    ));
}

#[test]
fn mismatched_digest_never_composes() {
    fixture(include_str!(
        "../../docs/contracts/fixtures/source-build/base-digest-mismatch.txt"
    ));
}

#[test]
fn mismatched_profile_never_composes() {
    fixture(include_str!(
        "../../docs/contracts/fixtures/source-build/base-profile-mismatch.txt"
    ));
}

#[test]
fn missing_base_never_composes() {
    let pin = BasePin {
        digest: "sha256:pinned",
        profile: "profile",
    };
    let result = compose_on_pinned_base(pin, None::<CatalogBase<'_, ()>>, |_| -> Result<(), ()> {
        panic!("missing base reached composer")
    });
    assert_eq!(result.unwrap_err().code(), "base_mismatch");
}

#[test]
fn composer_error_is_returned_without_retry() {
    let pin = BasePin {
        digest: "sha256:pinned",
        profile: "profile",
    };
    let mut calls = 0;
    let result = compose_on_pinned_base(
        pin,
        Some(CatalogBase {
            identity: pin,
            input: (),
        }),
        |_| {
            calls += 1;
            Err::<(), _>("composition failed")
        },
    );
    assert_eq!(result.unwrap(), Err("composition failed"));
    assert_eq!(calls, 1);
}
