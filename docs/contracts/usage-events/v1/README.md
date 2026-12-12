# Attempt usage events v1

`usage-event.schema.json` is the closed wire contract for Wasm worker and OCI
shim attempt facts. `fixtures.json` is shared by Rust and Go conformance tests.
These are usage facts, not prices; Falcone configuration determines monetary
charges. One billable unit here means one charge-eligible execution attempt.

## Identity

The dispatcher assigns a logical invocation ID and a unique attempt ID before
dispatch and persists both. Redelivery of that dispatch retains both IDs; an
actual retry gets a new attempt ID. IDs must not be regenerated on restart.
`event_id` is `usage-v1:` followed by the lowercase hex SHA-256 of UTF-8
`tenant + "\n" + workspace + "\n" + invocation_id + "\n" + attempt_id`,
with no trailing newline. Identity fields allow only ASCII letters, digits,
period, underscore and hyphen (1–128 characters), making framing unambiguous.
Revision and runtime_mode are immutable attributes of that attempt; neither
transport delivery IDs nor process IDs participate in event identity.

## Retry charging policy

| Outcome | billable_units | Meaning |
| --- | --- | --- |
| succeeded | 1 | Guest execution completed |
| failed | 1 | Guest execution began and failed |
| timed_out | 1 | Guest execution began and hit its limit |
| cancelled | 1 | Guest execution began before cancellation |
| rejected | 0 | Guest execution never began (including pre-start cancellation) |
| uncertain | 0 | Execution or its outcome cannot be established |

Every actual retry is independently charge-eligible under this same table;
`retry` is descriptive and never discounts or adds a unit. Cold starts are
recorded by `cold_start` but add no attempt unit. Warm idle capacity, image
builds and storage are outside this contract. The same rules apply to both
runtime modes. Uncertain facts never imply rollback or safe replay of guest
side effects. Reconciliation may append audit evidence, but must not rewrite a
v1 event or charge a second event for the same attempt. A future adjustment
contract is required to change an uncertain attempt's charge.

## Emission, delivery and crash recovery

Worker and shim emitters must validate identity and policy and durably store
one immutable event per event_id before acknowledging its publication. They
replay that exact event from an outbox after a crash, retaining runtime_mode.
This contract does not install a transport or an outbox implementation.

The Falcone consumer must validate the schema, recompute event_id, verify
trusted dispatch ownership of tenant/workspace/revision/runtime_mode, and
atomically insert the event under a unique event_id constraint together with
the counted units in its durable ledger. A duplicate with identical contents
is acknowledged without incrementing. A duplicate with different contents is
rejected and flagged for reconciliation, never overwritten. A crash before
commit permits retry; a crash after commit before acknowledgement is a
redelivery. Neither can add units twice. Keep the identity ledger for at least
the entire replay/retention lifetime; deleting deduplication keys while replay
is possible violates v1.

Rust and Go tests exercise shared policy fixtures, stable IDs, duplicate
publication, and replay using a reloaded ledger snapshot. They are contract
reference consumers, not production billing integration. Falcone owns the
production consumer; worker/shim transport integration must follow this
contract when those emitters are implemented.
