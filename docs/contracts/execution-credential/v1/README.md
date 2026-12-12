# ctr-execution-credential v1

This versioned validation profile defines the execution credential boundary for
both runtime modes. The [schema](claims.schema.json) describes a projection of
verified claims and trusted delivery context, not a token encoding. No fixture
is a credential, signature, key or bearer token. The existing byte-pinned
[Falcone claims schema](../../worker-execution-api/vendor/execution-credential.v1.claims.schema.json)
continues to define issuer, pool/profile, revision, activation/attempt and grants.
This profile supplements it; it does not change that upstream wire format.

## Normative validation

- Audience is exactly `falcone-host-capabilities`, a single string, with no
  wildcard, list or alternate service audience.
- `iat` and `exp` are integer Unix seconds. Require `0 < exp - iat <= 300`
  and `iat <= now < exp`, without expiry grace. Shorter admission deadlines,
  cancellation and attempt completion invalidate authority earlier. Long jobs
  require fresh authorization and renewal; they do not extend a credential.
- Tenant and workspace are nonempty identifiers and must exactly equal the
  trusted authorized attempt context. Workspace membership in that tenant must
  be verified by Falcone. Request parameters, labels and guest headers cannot
  establish or override scope. Pool/profile, revision, activation, attempt and
  grants must also match the authorized attempt under the upstream contract.
- The only runtime holders are `worker-host-binding` (Wasm host binding layer)
  and `trusted-oci-shim`. Holder is verified delivery context, never a guest's
  self-assertion. Reject `tenant-container`, guest code and all other holders.
- Falcone must authenticate the issuer, signature, allowed algorithm and key,
  audience, time, scope and attempt ownership before granting capabilities.
  Schema validity alone establishes no authority. Falcone owns issuance,
  signing, rotation, revocation and dispatcher integration.

The dispatcher authenticates the expected shim's per-pod identity over mutual
TLS before sending any credential or request. Only the shim receives it; the
shim identity is mounted only there. The separate localhost container hop carries
only an opaque per-attempt handle, invalidated on completion, cancellation or
expiry. Neither mode exposes execution credentials through tenant environment,
files, memory, logs, results or capability responses. Reviewed narrow secret
grants do not permit exposing the execution credential itself. Intake and image
assembly credentials are separate and do not qualify as execution holders.

## Conformance and adoption

`worker/tests/execution_credential_contract.rs` checks the schema plus time and
scope predicates against synthetic validation projections. Fixtures explicitly
permit the shim and reject tenant-container delivery, wrong audience, excessive
lifetime and cross-scope use. Tests do not mint or persist credentials or claim
cryptographic or cluster qualification.

This publishes the contract requested by #419, not a runtime authorization
implementation. Falcone's vendored schema currently has no holder constraint,
fixed audience or maximum lifetime; adoption requires a change in
`gntik-ai/falcone` to enforce this profile at issuance and verification. Do not
silently treat its permissive schema as sufficient verification. R3 second review
and explicit operator approval remain required before security-sensitive runtime
adoption, as required by ADR 0006 and ADR 0010.
