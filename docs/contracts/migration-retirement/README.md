# Certification and retirement report v1

MIG-03 ac4 / OCI-09 ac3 reference implementation:
`github.com/gntik-ai/falcone-serverless/controller/migrationreport`.
Portable input and exact report output: [conformance.json](conformance.json).

Call `Evaluate` with the complete authoritative workload inventory. Each entry
uses the [migration guard request](../migration-target-mode/README.md), plus
`active_mode`: the mode whose cutover has completed for that pinned revision.
A planned target or an in-progress cutover is insufficient. Supply current
project authorization from trusted platform state, never from the caller.

The report counts `wasm_migrated` and `oci_migrated` only when the guard passes
and the selected target is cut over. Each remaining workload appears in
`blockers` in inventory order with identity, revision and all applicable guard
reasons. Additional reasons, in order, are `no-candidate-verdict` when neither
mode is candidate, and `target-not-cut-over` when the selected valid runtime is
not active. Missing classification is already blocked by the guard.
`retirement_allowed` is false while any blocker remains. No fallback is inferred.

This is the classification/cutover portion of certification and retirement,
not an execution or deletion authorization. Falcone owns inventory collection,
atomic cutover evidence and integration into its operator report. Complete
certification still requires public contract and runtime qualification evidence;
retirement also requires resolved live and retained workflow references,
draining, rollback policy and proven resource ownership. This package performs
no cluster mutations.
