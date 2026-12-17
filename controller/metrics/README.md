# Controller pool metrics

`metrics.New` accepts only operator-configured bindings, with a total limit of
200 pools (or a smaller configured limit). IDs are opaque and must not contain
tenant names. Pool references include both namespace and name; IDs, modes and
profiles are copied into private keys. Rejected references never allocate series.

The exporter registers the controller catalogue v1.1. It populates six series per
configured pool and eight fixed refusal counters. Histograms and reconcile-time
families are reserved for later producers and have no samples here. Pool
availability starts at unavailable and freshness starts at zero. A successful
observation replaces capacity and ready replicas, advances freshness, and marks
availability only with positive ready replicas and no conditions. Observation
errors freeze freshness and increment failures. Call `CleanupFailed` once per
failed operation, including retries, independently of status snapshots.

`Source` is the future adapter boundary. The adapter must supply a trusted source
mode and the authoritative pool reference even for a failed observation, and
must fence stale reports before calling the exporter. Record fields never supply
exported label values. The package does not access Kubernetes.

`--metrics-listen-address` enables read-only Prometheus output at `/metrics`.
Without it no listener opens. No live status source is connected yet (DEP-03), so
the command currently exposes only the fixed zero refusal counters. Chart ports,
scraping, alert rules and a configured pool adapter are separate work.
