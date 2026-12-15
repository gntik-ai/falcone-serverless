# Runtime alert and dashboard contracts

`alerts.json` and `dashboards.json` consume the authoritative v1
`catalogue.json` and its README label provenance and cardinality rules. They
are backend-neutral inputs, not Prometheus rules or Grafana exports. Nothing in
the worker or controller loads them. Backend rendering, deployment and routing
belong to later chart packaging and the operator.

All thresholds are **provisional**, including durations. Tune them against
measurements before enabling alerts. Each rule names its condition, primary
metric, optional denominator, read labels, operator, threshold and hold duration
in seconds. Evaluate independently for each matching series, retaining its
runtime mode and other catalogue labels. Never aggregate different pools or
runtime modes before evaluating a ratio. `labels` lists explicitly read/grouped
labels; other source labels remain on individual series. `label_provenance`
must be `trusted`, meaning the catalogue-configured host/operator binding;
function-supplied values are rejected even for a known label key. This is a
contract assertion, not a substitute for emitter-side provenance enforcement.
Panels split by the
closed `runtime_mode` domain (`wasm`, `oci`). The OCI cold-start group filters
OCI and includes each of image pull, pod start, init and contract probe; its
runtime mode dimension remains explicit even though the Wasm slice is empty.

## Evaluation semantics

- `above` and `below` compare a sample strictly with the threshold.
- `ratio` divides the primary sample by the positive denominator from the exact
  same label tuple. Missing or zero denominators do not produce a ratio.
- `age` compares evaluation time minus the timestamp with the threshold.
- `age_or_absent` also detects missing expected series. Expected runtime modes
  come from configured monitoring targets, never from observed series alone.
  The qualification fixtures expect both catalogue modes; a deployment must
  scope this expectation to its configured modes to avoid alerting on disabled OCI.
- `increase` compares consecutive counter samples. A reset uses the new value
  as the increment; the initial sample establishes a baseline. No historical
  nonzero counter value alone triggers an alert.
- A condition must remain true continuously for `for_seconds` before firing;
  any false evaluation resets the hold timer. Missing primary series do not
  trigger ordinary comparisons; the independent freshness rule covers loss of
  expected worker telemetry. Reconcile age covers a stalled controller while
  its timestamp remains observable. Complete target loss needs backend target
  monitoring when these contracts are packaged.

Unavailable runtime means observed replicas below one. Saturation is the
replica/capacity ratio above 90%, a pool occupancy proxy rather than a CPU or
in-flight concurrency measurement. Scaling failure means no reconcile update
for five minutes, a stalled reconciliation proxy rather than a diagnosis of a
particular Kubernetes failure. Stale queue uses oldest queued age. Security
denials and failed cleanup use counter increments; broker lag uses message
count. These definitions deliberately use only catalogue metrics.

## Qualification

Run `go -C controller test ./runtimemetrics`. The hermetic test package loads
all three JSON documents, validates catalogue references and closed trusted
label domains, and exercises synthetic snapshots independently for both modes.
Missing required conditions, missing phase panels, absent splits, unknown or
function-supplied labels and excessive series counts are rejected. v1 forbids
all function-supplied labels; it does not have per-label provenance fields, so
the validator consumes that policy from the authoritative README rather than
inventing fields in the catalogue. Unknown labels (including function names)
are rejected even if a fixture attempts to use them on a rule or panel.

Worst-case source series are calculated over the complete component catalogue,
not just the subset displayed by a panel. The bound treats the operator-bound
(runtime_mode, profile, pool) tuple as `max_pools`, and expands histograms by
bucket count plus three. Component totals must fit the catalogue budgets. No
panel or rule creates additional metric label domains.
