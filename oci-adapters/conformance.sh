#!/bin/sh
set -eu
# OCI_LANGUAGES may select a subset; by default all four reference languages run.
exec python3 oci-adapters/cluster_conformance.py
