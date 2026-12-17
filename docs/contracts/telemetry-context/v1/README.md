# ctr-telemetry-context v1: pinned inputs for #132

The byte-for-byte [upstream text](upstream.md) is authoritative Falcone text,
retrieved on 2026-12-17 from
[gntik-ai/falcone](https://github.com/gntik-ai/falcone/blob/4dd608e11657bdb9f6c0eccb19877f161b90c4f2/docs/contracts/telemetry-context.md).

- Source revision: `4dd608e11657bdb9f6c0eccb19877f161b90c4f2`.
- Source path: `docs/contracts/telemetry-context.md`.
- Git blob: `1562ae3cd5b95827ddbfe3b3f13da466c1ebfbde`.
- SHA-256: `081515d3da2e33b9064017748ef2327edd57805d4c98b5361f1eaf54dd117718`.

The fixtures are local, synthetic conformance projections derived from the
source's Log fields, Redaction and Intake sections, not upstream wire examples
or credentials. The test extracts the field and boundary tables from the pinned
text and checks the expected projections. It supplies no production redactor,
authentication implementation or telemetry instrumentation.

## #132 requirement mapping

| Requirement | Authoritative definition / disposition |
| --- | --- |
| Tenant/workspace | Log fields: `tenant_id`, `workspace_id`, from verified identity. Intake: worker scope only from verified per-attempt execution credential, never span/resource attributes. |
| Function/revision/activation | Log fields: `function`, `revision`, `activation_id`, from verified invocation context. |
| Invocation/attempt | Log fields: `invocation_key`, `attempt_id`, from verified invocation context. |
| Workflow identifiers | Log fields: `workflow_id`, `run_id`, `activity_id`, from verified invocation context. |
| Trace identifiers | Log fields: `trace_id`, `span_id`, from verified invocation context. |
| Omission | Redaction: keep only listed trusted fields when available at the boundary. Absent fields are not synthesized. Omit absent fields; do not synthesize null or empty placeholders. |
| HTTP and Temporal paths | Paths table; worker honours authenticated dispatch parent; host call honours worker parent (Propagation). Workflow worker honours gateway/host call; independent schedule/timer/operator starts have neither parent nor link. |
| Missing/malformed W3C context | Administrator decision (2026-12-17): honour valid authenticated dispatch context; when missing or malformed, discard traceparent and tracestate and start a new root without a link. Keep the invocation result. |
| Lifecycle and N capability spans | Propagation defines host-call parent; lifecycle phase names/counts and capability/operation names are local #132 instrumentation requirements, not additional context fields. |
| Guest scope spoofing | Log fields and Intake forbid payload/guest context as scope sources. Fixtures deliberately conflict with trusted context. |
| Secret/token/body exclusion | Redaction deny list takes precedence over boundary allow-list, on write and retrieval read. Synthetic sentinel fixtures cover forbidden inputs. |
| Guest messages and replacement marker | No message key is in the allow-list; literal `[REDACTED]`, substring replacement and guest-log size/rate policy are unspecified. Administrator decision (2026-12-17): omit forbidden fields and fields holding known secret values; no replacement marker or guest-message exception. Defer #132’s marker criterion. |
| runtime_mode/base/image digests | Absent from both Log fields and every boundary allow-list. #132's Wasm/OCI digest assertions contradict this source. Administrator decision (2026-12-17): omit these fields in v1 and defer those #132 requirements until Falcone defines them. No keys are invented here. |
| Export failures and flush | Intake requires final worker flush before result and durable batch acknowledgement. Administrator decision (2026-12-17): await final flush; on failure keep the invocation result, never acknowledge undelivered telemetry, and never fall back to stdout. |
| Retrieval isolation | Retrieval requires verified tenant and authorized workspace, activation-only trace lookup, explicit sibling-workspace authorization; Falcone owns enforcement. |
| Export configuration | Destinations: intake only, ignore ambient OTEL_*, no tenant stdout, forwarding default none. No exporter is enabled here. |

## Administrator disposition (2026-12-17)

The issue reopening record supplies the decisions recorded above. These are local
implementation dispositions, not edits to the byte-pinned upstream contract.
The runtime/digest fields and replacement-marker criteria remain deferred to
`gntik-ai/falcone`'s contract owner; #132 must consume v1 without adding fields.
Instrumentation and runtime qualification remain in #132.

## Approved dependency inputs

The administrator authorized `opentelemetry = "=0.31.0"` and
`opentelemetry_sdk = "=0.31.0"` subject to a successful locked build on the
pinned Rust 1.99.1 toolchain. Both use only the `trace` feature with default
features disabled. Cargo.lock records the resolved transitive dependencies.
The compatibility test uses a test-local in-memory SpanExporter, avoiding the
SDK's broad `testing` feature (which also enables logs, metrics and async runtimes).
No external exporter, collector configuration or global provider is installed.
Validation on 2026-12-17 passed `cargo clippy --workspace --all-targets --locked
--offline -- -D warnings` and `cargo test --workspace --locked --offline`,
including the contract fixtures and in-memory exporter/context compatibility
tests, on Rust 1.99.1. Formatting and all controller checks also passed.
The WAS-01 dependency inventory includes this administrator-approved addition.
