#!/bin/sh
set -eu

script_dir=$(CDPATH= cd -P "$(dirname "$0")" && pwd)
workspace=${1:-"$script_dir/../../.."}
cd "$workspace"

for name in \
    metrics::tests::catalogue_has_exactly_the_listed_metrics \
    metrics::tests::label_domains_are_closed_and_runtime_mode_is_universal \
    metrics::tests::histogram_buckets_are_the_twelve_listed \
    metrics::tests::worst_case_series_fit_their_budgets \
    metrics::tests::records_with_runtime_mode_from_the_binding \
    metrics::tests::registries_are_isolated_per_binding \
    metrics::tests::function_supplied_labels_are_refused \
    metrics::tests::unknown_keys_values_and_metrics_are_refused \
    metrics::tests::pool_config_is_validated \
    metrics::tests::controller_revision_preserves_v1_and_bounds_new_families \
    metrics::tests::controller_revision_negative_records_and_unknown_pools_are_bounded \
    metrics::tests::cache_revision_preserves_v1_1_and_bounds_the_new_worker_families \
    tests::version_is_the_crate_version
do
    if output=$(cargo test --workspace --locked -- --exact "$name" 2>&1); then
        count=$(printf '%s\n' "$output" | grep -Fxc "test $name ... ok" || true)
        if [ "$count" != 1 ]; then
            printf '%s\n' "$output" >&2
            printf '%s\n' "expected exactly one passing test: $name (found $count)" >&2
            exit 1
        fi
    else
        printf '%s\n' "$output" >&2
        printf '%s\n' "cargo failed for $name" >&2
        exit 1
    fi
    printf '%s\n' "test $name ... ok"
done
