#!/usr/bin/env bash
# Only the main-only publisher calls this; no credential is written to disk.
set -euo pipefail
[[ ${GITHUB_REF:-} == refs/heads/main ]]
repository=ghcr.io/gntik-ai/falcone-function-builder
mkdir -p evidence
skopeo inspect --raw oci-archive:builder.oci.tar > evidence/manifest.json
digest="sha256:$(sha256sum evidence/manifest.json | cut -d ' ' -f 1)"
skopeo inspect --config oci-archive:builder.oci.tar > evidence/config.json
python3 - <<'PY'
import json
from pathlib import Path
config=json.loads(Path('evidence/config.json').read_text())
assert config['architecture']=='amd64' and config['os']=='linux'
assert config['config']['User']=='65532:65532'
PY
printf '%s@%s\n' "$repository" "$digest" > evidence/reference.txt
git rev-parse HEAD > evidence/recipe-commit.txt
sha256sum worker/function-builder/*.py worker/function-builder/*.mjs worker/function-builder/*.java worker/function-builder/*.cs worker/function-builder/java_versions.toml worker/function-builder/dotnet_versions.toml worker/function-builder/wrapper.cs.in worker/function-builder/system-stubs/*.wat worker/qualification/profiles/dotnet/Example.csproj worker/function-builder/Dockerfile worker/function-builder/wrapper.py.in \
  worker/function-builder/js-tools/package.json worker/function-builder/js-tools/package-lock.json \
  worker/qualification/javascript/versions.toml worker/src/adapters/javascript/wrapper.mjs \
  worker/qualification/python/component_metadata.py worker/qualification/python/sample.wac \
  worker/qualification/python/requirements.lock worker/wit/host.wit worker/wit/secrets.wit worker/wit/clock.wit \
  docs/contracts/language-profile-matrix.json > evidence/inputs.sha256
sha256sum builder.oci.tar > evidence/archive.sha256
skopeo copy --preserve-digests --dest-creds "$GITHUB_ACTOR:$GITHUB_TOKEN" \
  oci-archive:builder.oci.tar "docker://$repository:sha-$GITHUB_SHA"
