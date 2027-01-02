#!/bin/sh
# Audits the checked-in lockfile. Install: cargo install cargo-audit --version 0.22.1 --locked
# 0.22.1 uses RustSec 0.32 / cvss 2, which supports CVSS 4.0.
set -eu
expected=0.22.1
actual=$(cargo audit --version)
actual=${actual##* }
if [ "$actual" != "$expected" ]; then
    echo "Expected cargo-audit $expected; install with cargo install cargo-audit --version $expected --locked" >&2
    exit 1
fi
root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
today=$(date -u +%F)
if [ "$#" -gt 1 ]; then
    echo "Usage: $0 [--offline]" >&2
    exit 2
fi
offline=false
case "${1:-}" in
    --offline) offline=true ;;
    "") ;;
    *) echo "Usage: $0 [--offline]" >&2; exit 2 ;;
esac
set -- --file "$root/Cargo.lock" --deny warnings
if [ "$offline" = true ]; then
    set -- "$@" --no-fetch --stale
fi
while IFS='|' read -r advisory package version expires reason; do
    case "$advisory" in ''|'#'*) continue ;; esac
    if [ -z "$package" ] || [ -z "$version" ] || [ -z "$reason" ] || ! date -u -d "$expires" +%F >/dev/null 2>&1; then
        echo "Invalid audit exception: $advisory" >&2
        exit 1
    fi
    if ! awk -v package="\"$package\"" -v version="\"$version\"" '
        $1 == "name" { name = $3 }
        name == package && $1 == "version" && $3 == version { found = 1 }
        END { exit !found }
    ' "$root/Cargo.lock"; then
        echo "Audit exception does not match lockfile: $advisory ($package $version)" >&2
        exit 1
    fi
    if [ "$today" \> "$expires" ]; then
        echo "Expired audit exception: $advisory ($expires)" >&2
        exit 1
    fi
    echo "Audit exception: $advisory, locked $version, until $expires: $reason" >&2
    set -- "$@" --ignore "$advisory"
done < "$root/worker/scripts/audit-exceptions.txt"
exec cargo audit "$@"
