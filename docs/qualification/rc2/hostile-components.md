# RC 2 local hostile-component evidence (#570)

Local Wasm engine evidence only. The administrator's 2 January 2027 staging
report is administrator-reported evidence, not a result of these tests. No release,
production decision or cluster qualification is established here. Paths below are
relative to `worker/`; design boundaries refer to design sections 3 and 6.

The existing execute, capability, limits, leakage, artifact, catalog and secret
cases were inventoried before adding the damaged-component and declaration cases.
PASS denotes the focused evidence below; open denotes incomplete qualification.

| Threat | Test | Result |
| --- | --- | --- |
| Native binaries or tenant precompiled artifacts enter the engine (§3 Runtime contract and artifact security; §6 First executable qualification specification: rejected native/invalid artifact) | `tests/artifact_validation.rs::validation_order_and_input_boundary`, `native_cache_loading_is_statically_forbidden`; `tests/catalog_component_validation.rs::rejects_native_binary`, `no_deserialize_in_build_module` | PASS (local coverage only) |
| Damaged components or invalid nested code (§3 Runtime contract and artifact security (validate before bounded compilation); §6 First executable qualification specification: rejected native/invalid artifact) | `rc2_hostile_components::fixed_seed_2000_damaged_components_use_the_real_execution_path` | PASS (local coverage only) |
| Wrong exports, signatures, string encoding, forbidden filesystem/network/process imports (§3 Runtime contract and artifact security; §6 First executable qualification specification: forbidden filesystem/network operations) | `src/qualification/execute_cases.rs::{invalid_export_before_host_call,wrong_signature_before_host_call,forbidden_imports,utf16_before_host_call,latin1_before_host_call}`; `capability_invocations.rs::absent_grants_and_ambient_imports_fail_before_a_guest_start` | PASS (local coverage only) |
| Compilation consumes worker CPU/address space or compiler failure ends worker (§3 Runtime contract and artifact security (bounded compilation)) | `artifact_validation`; `rc2_hostile_components` declaration boundaries | PASS (local coverage only) |
| Infinite execution, memory, result exhaustion, host operations ignore cancellation (§3 Host capability model (fuel/epoch and host limits); §6 First executable qualification specification: infinite loop, memory exhaustion and blocked host call) | `src/qualification/limits_cases.rs::{configured_buffer_boundaries_are_enforced_before_dispatch_or_guest_lowering,guest_memory_exhaustion_is_typed_and_a_following_fixture_succeeds,never_yielding_guest_obeys_the_configured_deadline,blocked_read_uses_only_the_host_deadline_with_fuel_and_epochs_disabled}`; `execute_cases.rs::{configured_output_limit,timeout_isolation}`; `capability_invocations.rs::{guest_table_growth_is_bounded_independently_of_linear_memory,cancellation_interrupts_a_stalled_binding_without_guest_fuel_or_epoch}` | PASS (local coverage only) |
| Unbounded guest recursion (§3 fuel/epoch and host limits) | No local recursive guest test; administrator-reported staging check on 2 January 2027 ended with `memory_budget_exceeded`, healthy afterwards | open (staging report is not local test evidence) |
| Log exhaustion (§3 Host capability model) | `src/qualification/capability_invocations.rs::{logging_is_ungated_and_record_lists_are_lifted_lazily,record_aggregate_accepts_the_ceiling_and_stops_at_first_excess}`; `src/server/platform.rs::stdout_dropped_by_the_record_is_reported_and_guest_logging_is_unchanged`; `src/server/redact.rs::a_value_that_runs_past_the_line_limit_is_redacted_in_the_kept_lines` | PASS for individual call/record bounds and kept record capped at `MAX_LINES`; total per-call log exhaustion open |
| Invalid canonical ABI pointers/lengths/UTF-8, overlapping buffers, wrong/dropped resource types, realloc callback, 1,024 concurrent calls (§3 Host capability model (explicit interfaces and scoped handles)) | `src/qualification/capability_invocations.rs::{canonical_abi_edges_and_overlapping_buffers_have_explicit_outcomes,stale_and_wrong_type_handles_trap_before_binding_and_fresh_call_works,dropped_storage_handles_release_live_capacity,record_aggregate_accepts_the_ceiling_and_stops_at_first_excess,ordinary_host_calls_have_1024_concurrent_callers_and_recover,host_call_from_realloc_traps_before_binding_and_fresh_call_works}` | PASS (local) |
| Cross-tenant storage/checkpoint or workflow handles, guest-chosen authorization scope and scoped audit (§3 Host capability model (verified invocation context); §6 First executable qualification specification: cross-tenant object/handle denial and scoped audit) | `capability_invocations.rs::{storage_keys_cannot_escape_the_verified_binding_and_buffers_are_bounded,workflows_authorize_targets_and_signal_only_host_issued_handles,checkpoints_support_read_write_and_progress_through_the_granted_storage_handle}` | PASS (local denial coverage); scoped audit open |
| SSRF, DNS rebinding, redirect or private/metadata address access (§3 Host capability model (allow-listed HTTP, redirect/DNS checks)) | `src/qualification/capability_http.rs::{allow_list_resolution_pinning_and_every_redirect_are_enforced,private_dns_and_nat64_answers_and_redirects_never_reach_transport,socket_rebinding_and_redirects_accept_no_forbidden_connections}` | PASS (local coverage only) |
| Guest-selected event destination, workflow, progress or invocation identity (§3 Host capability model (verified routing and workflow targets)) | `capability_invocations.rs::{event_scope_and_oversized_lazy_arguments_are_checked_before_binding,ungated_context_progress_and_cancellation_follow_the_world_contract}` | PASS (local coverage only) |
| Execution credential or ungranted secret leaks through bindings, output, logs, metrics or cache (§3 Host capability model (credentials remain in bindings)) | `tests/workspace_secrets.rs::{a_function_reads_its_secret_and_another_name_is_denied,attempts_of_two_tenants_at_once_never_see_each_others_values,no_value_reaches_the_cache_settings_metrics_or_output_of_the_worker}`; `capability_invocations.rs::structured_logging_redacts_guest_credentials_before_binding` | PASS (local coverage only) |
| Dirty memory, globals, handles or credentials survive fresh invocations or failure (§3 Runtime contract and artifact security) | `leakage`; `code_cache`; `rc2_hostile_components::shared_engine_keeps_500_healthy_calls_separate_from_a_hostile_tenant` | PASS (local coverage only) |
| Cache file replaced, relabelled, linked, truncated or enlarged (§3 Runtime contract and artifact security (trusted cache provenance)) | `tests/cache_key_logic.rs::untrusted_entries_are_misses_before_any_native_load` | PASS (local coverage only) |
| Worker dies during execution or compile; partial publication used after restart (§3 Runtime contract and artifact security (trusted cache)) | `cache_key_logic`; `execute_api_production::{was03_worker_crash_recovers_without_replaying_the_killed_attempt,rc2_worker_killed_during_compilation_restarts_on_the_same_cache}` | PASS (local coverage only) |
| Worker dies after a remote mutation; success reported despite uncertain state (§3 Host capability model (unresponsive executions)) | `execute_cases.rs::{uncertainty_on_success,uncertainty_on_error,uncertainty_on_trap,uncertainty_on_cancellation,uncertainty_on_deadline}` | PASS (local coverage only) |
| Pod privileges, host access, Kubernetes credentials/API, namespace operations or cleanup escape (§3 Deployment authority and permission boundary) | `tests/restricted_posture.rs::{shared_fixture_corpus_matches_v1,corpus_and_spec_cover_exactly_the_v1_rules_and_required_cases}`; cluster proof open | PASS (local coverage only) |
| Unsupported source/native package or arbitrary install hooks bypass approved profiles (§3 Migration and compatibility) | `tests/catalog_component_validation.rs::{rejects_native_binary,rejects_forbidden_imports,no_handoff_for_rejected_input}`; build/profile qualification open | open (full build/profile compatibility) |
| Lost checkpoint/Temporal recovery, WebSocket/event-delivery isolation, independent pool reservations (§3 WebSockets, event delivery and scale / Long-running analysis; §6 First executable qualification specification: checkpoint resume through Temporal) | Open | open |
| Unauthorized OCI fallback, catalog lifecycle/BYO/mirror bypass, shim credential or raw-socket escape (§3 Runtime contract and artifact security / Host capability model (OCI); §6 First executable qualification specification: OCI escape/lateral-movement suite and revocation drain) | Open | open |
| Vulnerable locked dependency (§3 Runtime contract and artifact security) | `worker/scripts/audit-dependencies.sh` (`cargo audit --file Cargo.lock --deny warnings`) | PASS (dated exceptions) |

The mutation test uses 2,000 distinct inputs, seed `0x57020270102`, five fixtures
and five mutation classes. Each uses the production validation/cache/compiler path
and, when admitted, host execution. A failure preserves a fixture; successful
runs write only temporary data. Compiler limits are 2 CPU seconds, 2 GiB address
space and a 3 second wall deadline; guests have a 100 ms deadline. Memory/table,
function/type and nested component/instance declarations cover at and above the
pinned validator's ceilings, with explicit refusal codes and healthy follow-ups.

The new separation case uses `Cache::fork`, sharing the engine, directory,
authentication key and trusted cache, with separate tenant contexts. A continuously executes its marker, submits mutations, exercises memory/table
count declarations, rejects 1,001 component and combined-instance declarations,
and replays all nine ABI argument sets, the realloc callback trap, and
stale/wrong-type resource fixtures until B finishes 500 successful calls.
A starts its hostile cases only after B's first successful call. B waits before its final call for a complete hostile cycle, so every included
case completes within B's 500-call interval. A completed-cycle counter is asserted. Each cycle includes a
healthy resource call after the refusals. B's exact results, stdout counters and
all 500 structured log messages are checked. The production `/metrics` exporter
runs in the same process over the same cache directory and is scraped before,
after, and after each of B's 500 calls while A continues executing. Every response
must contain exactly the two documented global cache series, with the fixed
`runtime_mode="wasm"` label and unsigned numeric samples, and no A marker.
There are no per-tenant server metrics. This proves the exporter's schema excludes
guest data during the stream; it does not claim that engine-only calls increment
server admission or usage telemetry. The exporter owns a separate cache handle;
the two execution contexts still share their engine and authenticated cache.
API pool scope checks are unchanged. The local `host::instantiate` helper now initializes
fuel before component initialization when the supplied engine enables fuel,
matching the production execution budget; engines without fuel remain supported.

The audit command is `sh worker/scripts/audit-dependencies.sh`. It pins
cargo-audit 0.22.1 (RustSec 0.32 / cvss 2.2.0), compares its numeric version, and
applies the dated exceptions in `worker/scripts/audit-exceptions.txt`. Expired or
mismatched lockfile-version exceptions fail closed. Issue #572 moves the engine
to the supported Wasmtime 48.0.x line, pinned at 48.0.12. All 25 former engine
exceptions (RUSTSEC-2026-0566–0573, 0633–0643, 0646–0648 and 0691–0693) are
removed: the offline audit reports no open Wasmtime advisory. None of those
25 remains unresolved by 48.0.12. The unrelated RUSTSEC-2026-0600 (kube-client),
RUSTSEC-2026-0486 (rustix) and RUSTSEC-2024-0449 (unsafe-libyaml) exceptions
remain, with their original reasons and 31 January 2027 expiry.

For an offline sandbox run `sh worker/scripts/audit-dependencies.sh --offline`;
this passes `--no-fetch --stale`, so the result describes the supplied local
advisory database (1,729 advisories, 297 locked packages), not a newly fetched
snapshot. The default command still fetches. At every worker release, run the
#570 audit command against a fresh database and take the newest **48.0.x** patch.
The long-term line receives 24 months of support, through **August 2028**;
49 is unmaintained and ordinary intervening lines have only two months of
support. A newer major needs a separate administrator decision. See
[engine migration evidence](engine-48.md) for remaining qualification.

Focused tests: `cargo test --locked -j 2 -p falcone-serverless-worker --test
rc2_hostile_components --test capability_invocations -- --test-threads=2`.
The callback regression invokes an ordinary granted event import from realloc
during string lowering. It asserts the typed `CannotLeaveComponent` trap before
the binding runs, then verifies a fresh instance can publish on the same engine.

Prior rows retain earlier focused evidence; the two changed targets and dependency
audit are rerun with the final lockfile.

| Evidence (2027-01-02; `-j 2`, `--test-threads=2`) | Result | Test duration |
| --- | --- | --- |
| `rc2_hostile_components` (five tests, including mixed hostile stream, 500 healthy calls and 502 production metrics scrapes) | PASS | 3.81 s |
| Pinned dependency audit (1,729 advisories, 297 packages, 3 dated exceptions) | PASS | <10 s |
| Historical #570 audit wrapper with mock cargo: version parsing, 28 exception arguments, expiry and lockfile-version checks (not a dependency audit) | PASS | <1 s |
| Prior focused `artifact_validation` / `cache_key_logic` | PASS, 20 / 24 tests | 5.63 / 5.75 s |
| `capability_invocations` (including 1,024 concurrent callers, realloc callback trap and healthy follow-ups) | PASS, 32 tests | 6.32 s |
| Prior focused `catalog_component_validation` / `code_cache` / `workspace_secrets` | PASS, 8 / 8 / 14 tests | <0.01 / 3.59 / 2.66 s |
| Prior focused `capability_http` / `guest_execute` / `limits_cancellation` | PASS, 6 / 43 / 14 tests | 0.37 / 1.30 / 0.27 s |
| Prior local `cluster_leakage_recovery` probe / static `restricted_posture` | PASS, 1 / 2 tests | 0.04 / 0.01 s |
| Prior `execute_api_production` execution-loss / compile-loss filters | PASS, 1 / 1 tests | 5.02 / 3.48 s |

Full before/after `cargo test --workspace --locked` duration remains unmeasured.
The current task forbids complete suite runs, so focused durations do not establish
the requested less-than-six-minute suite delta. The runner performing the complete
project commands must supply same-machine baseline and final durations, naming
baseline failures separately. No baseline failure is counted as a pass. OS address-space limits bound compiler
allocation; peak RSS was not sampled.

Open items:

- Two-tenant stream coverage remains open for the 1,000 component/instance
  boundaries, function/type count boundaries, and 1,024 concurrent host callers.
  These retain standalone tests only: the large declaration and concurrent-caller
  cases are kept out of the continuously repeated stream to bound local test
  resources. Their standalone success does not prove isolation during B's calls.
  The stream also samples mutations rather than replaying all 2,000 inputs;
  per-import seeded fuzzing remains open under #183.

- A host call from post-return is not covered; callback coverage above is limited
  to realloc. Existing post-return tests cover output surviving cleanup only.

- Remove the dated engine, kube-client, rustix and unsafe-libyaml exceptions by
  2027-01-31. Their IDs, locked versions, reachability/configuration reasons and
  end dates are in `worker/scripts/audit-exceptions.txt`, applied by the audit
  command. Rustix is pinned exactly by both worker and compiler; kube-client is
  pinned exactly by the worker, so these upgrades cannot be made in Cargo.lock
  alone. The engine release-line migration remains deferred; these exceptions do not establish that the engine is patched.
- #128: static criteria lacking evidence; restricted pods, host/credential/API/
  process probes, namespace ownership/cleanup and recorded cluster proof.
- #183: fs-test malformed-artifact, bounded cancellation, resource/handle denial
  and tenant audit; 1,000 seeded inputs per import; post-failure/cancellation
  sequential/concurrent leakage; pod-loss/readiness/fresh-state evidence and
  metadata. The 2,000-component corpus is not per-import fuzzing.
- Full build/profile compatibility, migration, Temporal/checkpoint recovery,
  WebSocket/event-delivery isolation, independent reservations and OCI boundaries
  remain outside this local Wasm qualification. Administrator staging verification
  is separate; failure/retry policy is unchanged.

Review follow-up: the expanded `rc2_hostile_components` target passed all five
tests in 3.93 s on this checkout (two test threads); this focused duration is
below the one-minute stream budget and is not a full-suite timing comparison.
