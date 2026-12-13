# functions.invoke conformance v1

`functions-invoke.v1.json` pins the legacy `{status, result, logs}` envelope,
HTTP transport status and delivery class for every declared worker code/reason.
`worker/tests/functions_invoke.rs` checks completeness against `Code::ALL` and
its reasons under the existing workspace test command. Handler HTTP errors are
successful executions, not activity failures. Null, scalar and structured handler
values and the eight frozen legacy-envelope fixtures retain their result shape.

The Wasm path uses the worker's result constructors. The OCI conformance stub
round-trips the same complete result protocol with an OCI runtime identity and
validates it against an OCI projection. This does not execute an OCI workload or
authorize OCI on the Wasm worker.

Missing operations/executions, runtime failures, OCI authorization and disabled
bases are terminal. Deadline timeouts, worker loss and capacity refusals are
retryable. A job's `max_runtime_exceeded` is terminal, distinct from a deadline.
Cancellation and uncertain side effects retain the existing `uncertain` class
and `retryable: false`; consumers must reconcile them rather than retry blindly.

The Temporal activity implementation lives in `gntik-ai/falcone`. This repository
contains frozen legacy handler fixtures and the worker boundary conformance
corpus, not that repository's activity test runner. The platform should consume
this corpus to verify its own activity mapping; worker tests make no claim to
execute the external activity implementation.


Every Activity dispatch must include `admitted_revision` from the first durable
admission, with the original projection and a fresh attempt-bound credential.
The worker refuses a different projection with non-retryable `invalid_request`
and reason `revision_pin_mismatch`. Falcone must persist and reload this pin;
resolving the current default on retry does not meet this contract.
