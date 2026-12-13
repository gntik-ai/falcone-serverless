# Migration target-mode guard v1

Falcone's MIG-02 cutover consumes this pure eligibility gate (OCI-09 ac2).
Reference import: `github.com/gntik-ai/falcone-serverless/controller/migrationguard`.
Portable fixtures: [conformance.json](conformance.json). Each case supplies
`request` and the exact `expected` decision; `version` is `1`.

The request contains `function-id`, `pinned_revision`, `oci_authorized` and
`classification` (null when absent). Classification uses the required fields and
verdict vocabulary in [the inventory](../falcone-contract-inventory.md).
“oci-candidate” means `oci_verdict: "candidate"`, not a new verdict value.
`target_mode` must be explicitly `wasm` or `oci`; missing or unknown values block.
The guard never derives a target from either verdict, changes classification,
changes a backend, or falls back to another mode.

Falcone must supply trusted classification evidence for the immutable revision
and current superadmin authorization for the same tenant/project as the function.
Never accept `oci_authorized` from the migration caller or treat this boolean as
an authorization store. Re-evaluate against authoritative state at each cutover;
serialize the decision with cutover to prevent revision or authorization races.

Output is `outcome: candidate|blocker` and `reasons`, an ordered array of stable
codes. Candidate has an empty array. All applicable blockers are returned in order:

1. `invalid-request`: missing function identity or pinned revision.
2. `no-classification`: absent record (evaluation ends here).
3. `function-mismatch`: empty or different classified function identity.
4. `revision-mismatch`: empty or different classified revision.
5. `invalid-classification`: either verdict is missing or outside the vocabulary.
6. `verdict-not-candidate`: the explicitly selected mode lacks a candidate verdict;
   or `invalid-target-mode` if no supported mode was selected.
7. `oci-not-authorized`: OCI selected without current project authorization.

Both verdicts must be valid even when only one mode is selected. Wasm selection
does not require OCI authorization. OCI selection requires its own candidate
verdict regardless of the Wasm verdict. Every refusal remains a migration blocker.
Fixtures cover all 64 combinations of both verdicts, target and authorization,
plus incomplete, unknown, mismatched and simultaneous-blocker inputs.

This is one necessary cutover gate, not full MIG-02 implementation or execution
authorization. Falcone owns backend switching, trigger ownership, draining,
audit and atomic persistence. Deployment, promotion and admission must still
enforce ADR 0010, including image eligibility and all runtime policy gates.
