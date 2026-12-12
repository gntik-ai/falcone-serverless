# Runtime backend driver contract v1

FR-MIG-03 / issue #339. This is the runtime side of the interchangeable
Falcone backend adapter: an identity envelope for one invocation of one public
function at an immutable revision. It is not a new public Functions API or a
replacement for the worker execution API. Raw Knative API compatibility,
Knative Service URLs and Knative resource representations are explicitly excluded.

## Wire contract

[v1/driver.schema.json](v1/driver.schema.json) defines closed request and response
objects in `$defs.request` and `$defs.response`. The top-level exchange combines
those with a synthetic Knative-backed reference record for conformance testing;
the reference record is not sent to the native runtime. All fields are required,
null is invalid, and unknown fields and versions are rejected. Version is `"1"`.
Breaking changes require v2; consumers pin the schema version.

Falcone sends `public_identity` (`function_id`, Falcone-owned `url_path`, and
`permission_scope`), `function_revision`, explicit `runtime_mode` (`wasm` or `oci`)
and positive `owner_generation` (at most 2^53-1). Identifiers and scopes are opaque,
case-sensitive strings: no normalization, URL rewriting or backend prefixing.
The permission scope is an identity reference, not a credential or grant.
There is deliberately no runtime mode default at this boundary, even though
Wasm is the platform's default when authoring a function revision.

The native backend returns the same selection and public identity, `status`
(`success` or `failure`), `activation_id`, and `runtime_identity`. The activation
ID identifies the Falcone activation/history entry; retries retain it. The runtime
identity contains `backend: native`, an opaque `runtime_id` identifying the actual
runtime execution, and the exact `function_revision` and `runtime_mode` executed.
Runtime IDs may change between backends or attempts and must never replace public
IDs, paths, permission scopes or activation history keys. Failure means a terminal
failed activation, not successful execution; detailed results, errors, attempt
identity and runtime attestation remain in the mode-specific execution protocol.
Malformed or stale requests are rejected before invocation and have no activation
response under this envelope. An uncertain invocation must be reconciled using
existing activation/attempt tracking, never blindly retried.

## Relational requirements

Schema validation is necessary but insufficient. Before invocation, compare the
request's public identity with the authoritative Falcone record byte for byte.
The response must echo that identity, revision, mode and generation exactly, and
its runtime identity must match the requested revision and mode. Never accept a
response for another owner generation as a current owner's result. Generation is
an ownership fence supplied by Falcone, not a runtime-generated timestamp. The
adapter must check it against the current owner before traffic/trigger delivery;
this document does not implement ownership storage, cutover or fencing.

Falcone owns public routing, authorization, revision selection, activation history
and the single traffic/trigger owner. It must authorize OCI explicitly under ADR
0010; the native backend must reject unsupported modes and never fall back.
This envelope grants no execution authority and bypasses none of the existing
admission, restricted-pod, artifact, credential or capability requirements.

## Conformance and evidence

[v1/fixtures.json](v1/fixtures.json) contains synthetic Knative-backed records and
native Wasm and OCI exchanges with identical public IDs, URL paths and permission
scopes. These are contract examples, not captured Knative traffic, live parity
evidence or proof that a workload qualifies for either execution mode.

Run `cargo test -p falcone-serverless-worker --test runtime_backend_driver_contract --locked`.
The executable reference checker validates schema shape and relational equality,
projects the native public identity back to the Knative record, and rejects
missing/invalid modes, public identity rewrites and mismatched response selection.
It is a contract gate, not a production adapter or cluster runtime test.
