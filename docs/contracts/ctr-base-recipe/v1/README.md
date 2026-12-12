# ctr-base-recipe v1

[recipe.schema.json](recipe.schema.json) is the normative JSON wire contract.
`schema_version: "1"` selects this version; `kind` selects `wasm-profile` or
`oci-base`. Every declared field is required; empty arrays express no additions.
Unknown fields at every object boundary are rejected. Recipes are trusted
platform inputs, never tenant Dockerfiles or hooks.

Wasm pins an exact toolchain semantic version and artifact digest. The profile
specifies its immutable catalog version, component target, exported WIT world
and versioned allowed WIT imports. Producers must verify these against the
qualified language profile matrix, WAS-03 evidence and capability host policy.
Declaring an import does not grant capabilities or authorize native artifacts.

OCI FROM identifies a registered catalog entry and digest-pinned registry
artifact. Layers are approved digest-pinned artifacts in application order.
Packages pin a repository artifact and each package's exact repository version
and content digest. `maintainer_scripts` must be false; extraction never executes
scripts. ENV and LABEL are name/value arrays; producers reject duplicate names.
USER is a numeric integer UID greater than zero, WORKDIR is absolute, and
ENTRYPOINT/CMD are exec-form argument arrays (empty means unset). RUN and unknown
instructions, including nested fields, are rejected. No Dockerfile is accepted.

Before building, producers must verify FROM entry/digest correspondence, approval
of layers and repositories, package version/digest membership and signature/scan
policy. Schema validation cannot establish those external facts. Producers must
validate normalized paths and layer contents against traversal and restricted
image policy. Resolve and verify artifacts before assembly; execute no hooks.
Acceptance does not authorize OCI for a project or enable a catalog entry;
ADR 0010 authorization, lifecycle and restricted-pod requirements still apply.
Falcone owns API/catalog enforcement. This publishes a contract, not a builder.

The executable reference validator and contract test use the existing JSON Schema
validator in `worker/tests/base_recipe_contract.rs`. Run:
`cargo test -p falcone-serverless-worker --test base_recipe_contract --locked`.
Fixtures are illustrative, not qualified artifacts. There is no runtime behavior
change, so cluster qualification is not applicable.

The trusted image assembler service must authenticate platform calls using
[platform service identity v1](../../platform-service-identity/v1/README.md),
with the reserved `image-assembler` callee audience.
