#!/usr/bin/env bash
# Called only by the main-only publisher. No publication before comparison.
set -euo pipefail
inputs=worker/qualification/python
repository=ghcr.io/gntik-ai/falcone-python-alpha-compiler
base=$(python3 "$inputs/compiler_inputs.py" validate)
mkdir -p evidence
cp "$inputs/base.json" evidence/base.json
sha256sum "$inputs/requirements.lock" > evidence/lock.sha256
git rev-parse HEAD > evidence/recipe-commit.txt
# Fresh docker-container builders have separate state; no cache import/export.
for attempt in 1 2; do
  builder="alpha-${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT}-${attempt}"
  docker buildx create --name "$builder" --driver docker-container
  trap 'docker buildx rm "$builder" >/dev/null 2>&1 || true' EXIT
  docker buildx build --builder "$builder" --platform linux/amd64 --pull --no-cache \
    --provenance=false --sbom=false --build-arg SOURCE_DATE_EPOCH=0 \
    --build-arg "BASE_IMAGE=$base" --file "$inputs/Compiler.Dockerfile" \
    --output "type=oci,dest=build-${attempt}.tar,rewrite-timestamp=true" "$inputs"
  docker buildx rm "$builder"
  trap - EXIT
done
python3 "$inputs/compiler_inputs.py" compare build-1.tar build-2.tar > evidence/digest.txt || {
  cp build-outputs.json evidence/
  exit 1
}
cp build-outputs.json evidence/
digest=$(cat evidence/digest.txt)
reference="$repository@$digest"
echo "$reference" > evidence/reference.txt
# Skopeo preserves the compared OCI manifest/config/layers, rather than rebuilding.
skopeo copy --preserve-digests --dest-creds "$GITHUB_ACTOR:$GITHUB_TOKEN" \
  oci-archive:build-1.tar "docker://$repository:sha-$GITHUB_SHA"
