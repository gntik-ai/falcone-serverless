#!/bin/sh
# Operator only: builds pinned examples and executes build-stage unit tests.
set -eu
[ "${FS_OCI_ADAPTER_CONFORMANCE:-}" = 1 ] || { echo 'SKIP: set FS_OCI_ADAPTER_CONFORMANCE=1'; exit 0; }
engine=${OCI_ENGINE:-podman}
for language in ${OCI_LANGUAGES:-java dotnet python node}; do
    "$engine" build --target runtime -f "oci-adapters/$language/Containerfile" -t "falcone-oci-$language:qualification" .
done
