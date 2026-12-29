# ctr-runtime-metrics v1

`catalogue.json` is the machine-readable catalogue (version 1) of runtime metrics emitted by
the worker, the controller and Falcone (Falcone entries are declared only; emission is
Falcone's). The worker embeds it with `include_str!` in `worker/src/metrics` and rejects any
catalogue that breaks the rules below.

## Single authoritative contract

`catalogue.json` is the original `ctr-runtime-metrics` v1 catalogue. The additive
[revision 1.1](../v1.1/README.md) defines additional bounded controller families;
[revision 1.2](../v1.2/README.md) adds the worker's compiled code cache families.
The worker's registry continues to pin this original revision; its `/metrics`
endpoint pins revision 1.2. This catalogue supersedes the
earlier `v1.txt` draft, which was never emitted: its single series
`falcone_serverless_cold_start_phase_seconds{runtime_mode,phase}` (budget 8) is retired and
replaced by `oci_cold_start_phase_seconds{runtime_mode,phase}`, with the same `runtime_mode` and
`phase` domains. Emitters must pin `catalogue.json`. The inventory gate
(`check-test-inventory.sh`) and its self-test validate the tests of this catalogue.

## Rules

- Each metric declares `name`, `type`, `component` and its exact label set. Every metric
  carries `runtime_mode`.
- Every label has a closed domain (`label_domains`), except `pool`, whose values come from the
  operator-provisioned pool list (at most `max_pools` = 200 entries; each entry binds one
  `runtime_mode` and one `profile`).
- Histograms use the buckets `0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1, 2.5, 5, 10, 30`.
- Worst-case series per metric is the product of its label domain sizes; the
  `(runtime_mode, profile, pool)` tuple counts as `max_pools`. A histogram counts 15 series
  (12 buckets, `+Inf`, `_sum`, `_count`). Totals and budgets: worker 298 / 500, controller
  3522 / 4000, falcone 110 / 200.
- Function-supplied label values are never accepted. In the worker, `runtime_mode` and `profile`
  come only from the configured pool binding. A refused call increments
  `label_rejections_total{runtime_mode,reason}` (`unknown_metric`, `unknown_key`,
  `unknown_value`, `function_supplied`) and creates no series.

## Pool IDs

Pool IDs are opaque (`[a-z0-9-]`, at most 63 characters) and **must not contain tenant names**.
The registry cannot verify this, so these metrics are operator data, not tenant-facing.

## Versioning

Adding a metric, a label value or raising a bound is a minor revision. Renaming or removing a
metric or label key requires v2. `runtime_mode` values follow ADR 0010 and must match
`ctr-telemetry-context` when that contract lands.
