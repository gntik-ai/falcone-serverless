# ctr-runtime-metrics v1.2

This additive minor revision uses the v1 wire schema (`version: 1`). It is
[revision 1.1](../v1.1/README.md) plus two worker families; every earlier family,
domain and budget is unchanged. The worker's `GET /metrics` endpoint pins this
directory's `catalogue.json`. The v1 label-bounded registry keeps embedding the v1
catalogue, and the controller keeps pinning revision 1.1. All v1 rules apply.

## Compiled code cache requirements (#545, #547)

| Requirement | Exact family | Type / unit | Counting rule |
| --- | --- | --- | --- |
| Cache size | `code_cache_size_bytes` | gauge / bytes | Total size of the regular files named like cache entries directly in the cache directory, as of the worker's last check. Symlinks and foreign files are not counted. 0 before the first check; unchanged while the directory cannot be listed. |
| Cache removals | `code_cache_removals_total` | counter / entries | Increment once per entry file the worker removed. A failed attempt, or an entry that was already gone, does not count. Starts at 0 with each process. |

Both families have exactly `{runtime_mode}`. The value is the worker's own runtime,
`wasm`; it never comes from a component, a request or a path. No digest, cache key,
tenant or file name becomes a label.

## Bounds and compatibility

Each family is bounded by the 2 `runtime_mode` values, so the two add at most 4
series. Worker total: 298 + 4 = **302 / 500**. Controller remains **4330 / 5000**,
Falcone **110 / 200**. No new domains or histogram buckets exist.

The reference checks are in `worker/src/metrics/tests.rs` (catalogue) and
`worker/tests/execute_api_local.rs` (the endpoint). Rollback is a revert; retain
v1 and v1.1 unchanged.
