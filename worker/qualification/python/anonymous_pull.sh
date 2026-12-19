#!/usr/bin/env bash
# Separate CI step: no token environment and no login.
set -euo pipefail
reference=$(cat evidence/reference.txt)
[[ "$reference" =~ ^ghcr\.io/gntik-ai/falcone-python-alpha-compiler@sha256:[0-9a-f]{64}$ ]] || {
  echo "Invalid published digest reference: $reference" >&2
  exit 1
}
# --src-no-creds explicitly prevents any ambient registry authentication.
# Copy (not inspect) proves that every layer is anonymously retrievable.
if skopeo copy --src-no-creds --preserve-digests "docker://$reference" oci:anonymous-pull:verified; then
  echo "PASS: anonymous pull $reference" > evidence/pull.txt
else
  echo "FAIL: anonymous pull $reference; administrator must make the package public" > evidence/pull.txt
  cat evidence/pull.txt >&2
  exit 1
fi
