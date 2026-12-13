# Reference pool-status ingestion

Falcone can import `github.com/gntik-ai/falcone-serverless/controller/poolstatusingest`.
This package is a reference implementation, not a deployed Falcone endpoint.
`conformance.json` contains portable acceptance/refusal cases, executed by
`TestConformance` against the published v1.3 OCI report. Each case starts with
generation 5, epoch 2, sequence 10, capacity 1, and desired generation 6. Apply
Field/Value to the report and, when present, override Sequence; non-replay
cases other than draining propose capacity 0. The draining case retains
capacity 1 in storage but must expose zero usable capacity. Age is the
observation age in nanoseconds (freshness bound: one minute). Credential is a
synthetic verification outcome, never a real credential. Accepted selects the
expected result; rejected cases must retain capacity 1. No dependencies or wire fields are added.

The adapter must authenticate the complete Envelope (payload and observation time)
using ctr-platform-service-identity. A transport receipt timestamp is not an
observation timestamp: retries must retain the original authenticated time.
The Verify callback returns the credential-derived identity; Authorize checks
ctr-namespace-bindings from trusted configuration. Neither value comes from the
report. The caller supplies authoritative desired generation, server time and a
positive maximum observation age. Future timestamps fail closed.

Persist accepted state atomically in production, including lineage, epoch,
generation, sequence and expiry. Preserve watermarks after expiry and across
process restarts; the in-memory Receiver is suitable for reference/conformance use.
Scope each receiver to one binding authority and discard capacity when that
binding is revoked. This implementation requires lineage-bearing reports (1.2+).
Lease recreation fails closed and needs an explicit operator-managed durable
lineage reset; it must never auto-adopt a replacement lineage.

Equal observations are refused without changing state (the contract's replay
no-op effect); they never extend freshness. Sequence numbers must advance within
an epoch, generations cannot regress, and sequence numbers may restart only in a
newer epoch. This is deliberately stricter than the legacy lexicographic
comparator when a higher generation carries a reused sequence.

Routing and warm-idle accounting must both read Capacity at decision time with
the current desired generation. It returns zero for expired, draining or
superseded-generation capacity. Do not copy raw reports into either consumer.
Falcone endpoint integration and durable storage remain work in gntik-ai/falcone;
this repository supplies the issue's reference-library alternative.
