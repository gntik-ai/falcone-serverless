# ctr-runtime-metrics v1.1

This additive minor revision uses the v1 wire schema (`version: 1`). Consumers
pin this directory's `catalogue.json` to select revision 1.1. The v1 catalogue,
fixtures, worker embedding and worker counting semantics remain unchanged.
All v1 rules apply, except that the controller budget increases to 5000.

## Controller requirements (#106)

| Requirement | Exact family | Type / unit | Counting rule |
| --- | --- | --- | --- |
| Runtime unavailability | `pool_runtime_unavailable` | gauge / boolean | Set to 1 when the configured pool's runtime is unavailable, including observation failure; 0 only after a successful available observation. Initialize to 1 before the first successful observation. |
| Cleanup failures | `pool_cleanup_failures_total` | counter / failures | Increment once per failed cleanup operation, including each failed retry, not once per affected object. |
| Observation failures | `pool_observation_failures_total` | counter / failures | Increment once per failed observation attempt for a configured pool; never count a failed attempt as success. |
| Refused records | `controller_refused_records_total` | counter / records | Increment once per refused input record, with exactly one reason; allocate no series for the rejected record. |
| Last successful observation | `pool_last_successful_observation_timestamp_seconds` | gauge / Unix seconds | Initialize to 0; set to the completion time of a successful observation, including a successful observation of an unavailable runtime. Leave unchanged on failure or refusal. |

The first, second, third and fifth families have exactly
`{runtime_mode,profile,pool}`. Resolve all three from the operator-configured
pool binding, never from observed records, tenant IDs, namespaces, object names,
errors or URLs. Pool IDs retain the v1 syntax and prohibition on tenant names.
There are at most 200 configured pools in total across both modes, not 200 per
mode or profile. Reject excess, duplicate or invalid configured bindings before
recording any metrics. Unknown pools never extend the configured list.

The refused-record family has exactly `{runtime_mode,reason}`. Use the trusted
observation source's configured runtime mode, never the rejected record's mode.
Both `wasm` and `oci` are valid; `unknown` is not. A source must have a validated
mode before accepting records. Reasons reuse the closed v1 domain, with this
precedence: `function_supplied` for tenant-provided labels; `unknown_metric` for
an unregistered family; `unknown_key` for extra, missing or duplicate label keys;
`unknown_value` for invalid values, unknown pools or mismatched pool bindings.
Reject the entire record. No rejected value becomes a label, including an
unknown pool ID. Refusals concerning unknown pools affect only this counter.

## Bounds and compatibility

Each new pool family adds at most 200 series; refused records add 2 modes times
4 reasons = 8. Controller total: 3522 + 800 + 8 = **4330 / 5000**. Worker remains
**298 / 500**, Falcone **110 / 200**. No new domains or histogram buckets exist.
Arbitrarily many unknown pool records change counter values, never series count.
Unknown families, labels and values must be rejected against the pinned
catalogue and configured bindings before allocation. Prior v1 fixtures remain
valid without modification. Positive and negative record fixtures are in `conformance.json`; the reference
validator lives in `worker/src/metrics/tests.rs`. Go conformance also runs the
unchanged v1 alert and dashboard fixtures against this revision.

Merge this contract and its tests before reopening and queuing #106. This change
adds no exporter, scrape configuration or deployment. After merge, the operator
records the merged commit as revision 1.1 and uses the table above to verify #106.
Rollback is a revert before consumers adopt 1.1; retain v1 unchanged.
