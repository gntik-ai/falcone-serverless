#!/usr/bin/env bash
# Operator-run only. Network namespace denial is mandatory, never optional.
set -euo pipefail
[[ ${FS_TRUSTED_COMPILER_IMAGE:-} == 1 ]] || { echo 'requires the trusted compiler image' >&2; exit 1; }
: "${FS_TOOLCHAIN_CACHE:?offline toolchain cache required}"
: "${FS_PROFILE_COMPONENTS:?new output directory required}"
: "${TMPDIR:?run scratch directory required}"
[[ ! -e $FS_PROFILE_COMPONENTS ]] || exit 1
root=$(cd "$(dirname "$0")/../../.." && pwd)
python3 "$root/worker/qualification/dotnet/check.py"
stage=$(mktemp -d "$TMPDIR/profile-dotnet.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
python3 - "$root" "$FS_TOOLCHAIN_CACHE" "$stage" <<'PY'
import hashlib, pathlib, shutil, sys, tarfile, tomllib
root, cache, stage = map(pathlib.Path, sys.argv[1:])
pins = tomllib.loads((root / 'worker/qualification/dotnet/versions.toml').read_text())
(stage / 'packages').mkdir()
for key, pin in pins.items():
    algorithm = 'sha512' if 'sha512' in pin else 'sha256'
    with (cache / pin['archive']).open('rb') as archive:
        if hashlib.file_digest(archive, algorithm).hexdigest() != pin[algorithm]:
            raise SystemExit('toolchain digest mismatch: ' + key)
        archive.seek(0)
        if pin['archive'].endswith('.nupkg'):
            with (stage / 'packages' / pin['archive']).open('wb') as output:
                shutil.copyfileobj(archive, output)
        else:
            with tarfile.open(fileobj=archive, mode='r:gz') as contents:
                contents.extractall(stage / key, filter='data')
shutil.copytree(root / 'worker/qualification/profiles/dotnet', stage / 'source')
(stage / 'source/nuget.config').write_text('<configuration><packageSources><clear/><add key="offline" value="' + str(stage / 'packages') + '"/></packageSources><fallbackPackageFolders><clear/></fallbackPackageFolders></configuration>')
shutil.copyfile(root / 'worker/wit/host.wit', stage / 'source/host.wit')
(stage / 'source/global.json').write_text('{"sdk":{"version":"10.0.403","rollForward":"disable"},"msbuild-sdks":{"BytecodeAlliance.Componentize.DotNet.Wasm.SDK":"0.8.0-preview00011"}}')
PY
# Start with a clean environment: no inherited SDK, NuGet cache, proxy or feed overrides.
# If unshare is unavailable/denied the build fails before running dotnet.
if ! unshare --net -- env -i PATH="$stage/dotnet:$stage/wasi_sdk/wasi-sdk-29.0-x86_64-linux/bin:/usr/bin:/bin" HOME="$stage/home" \
    DOTNET_ROOT="$stage/dotnet" DOTNET_CLI_HOME="$stage/home" \
    DOTNET_SKIP_FIRST_TIME_EXPERIENCE=1 DOTNET_CLI_TELEMETRY_OPTOUT=1 \
    DOTNET_CLI_WORKLOAD_UPDATE_NOTIFY_DISABLE=true DOTNET_EnableDiagnostics=0 \
    NUGET_PACKAGES="$stage/nuget" WASI_SDK_PATH="$stage/wasi_sdk/wasi-sdk-29.0-x86_64-linux" \
    bash -eu -c 'cd "$1/source"; "$1/dotnet/dotnet" publish Example.csproj -c Release -o "$1/publish" --configfile nuget.config' bash "$stage" > "$stage/build.log" 2>&1; then
    python3 - "$stage/build.log" <<'DIAGNOSTIC'
import pathlib, re, sys
text = pathlib.Path(sys.argv[1]).read_text(errors='replace')
warning = re.search(r'([^\s():]+\.cs)\((\d+)(?:,\d+)?\): (?:warning|error) (IL[0-9]+)', text)
if warning:
    source, line, code = warning.groups()
    print(f'WASM-UNSUPPORTED-API {pathlib.Path(source).name}:{line}: NativeAOT trimming analysis {code}', file=sys.stderr)
elif re.search(r'(warning|error) IL[0-9]+', text):
    print('WASM-UNSUPPORTED-API Example.csproj:1: NativeAOT trimming analysis', file=sys.stderr)
else:
    print('QUALIFICATION-FAILED Example.csproj:1: offline NativeAOT build', file=sys.stderr)
DIAGNOSTIC
    exit 1
fi
mkdir "$stage/components"
# One example dispatches by JSON envelope; qualify all three representative inputs.
mapfile -t components < <(find "$stage/publish" -name '*.wasm' -type f)
[[ ${#components[@]} == 1 ]] || { echo 'expected one final component' >&2; exit 1; }
for name in json-transform text-regex hash-sha256; do
    cp "${components[0]}" "$stage/components/$name.wasm"
done
cp -r "$root/worker/qualification/profiles/dotnet" "$stage/components/evidence"
printf 'sha256Implementation = "managed-example"\n' > "$stage/components/hash-implementation.toml"
FS_PROFILE_COMPONENTS="$stage/components" cargo test --offline --locked --manifest-path "$root/Cargo.toml" -p falcone-serverless-worker --test profile_dotnet_runtime -- --ignored --exact built_profile_components --nocapture
cargo test --offline --locked --manifest-path "$root/Cargo.toml" -p falcone-serverless-worker --test profile_dotnet_runtime --no-run --message-format=json > "$stage/build.jsonl"
mkdir "$stage/components/bin"
python3 - "$stage/build.jsonl" "$stage/components/bin/profile-dotnet-runtime" <<'PYCODE'
import json, pathlib, shutil, sys
artifacts = [json.loads(line) for line in pathlib.Path(sys.argv[1]).read_text().splitlines()]
tests = [a['executable'] for a in artifacts if a.get('target', {}).get('name') == 'profile_dotnet_runtime' and a.get('executable')]
if len(tests) != 1:
    raise SystemExit('missing unique runtime test binary')
shutil.copy2(tests[0], sys.argv[2])
shutil.copy2(pathlib.Path(tests[0]).parent.parent / 'artifact-compile-child', pathlib.Path(sys.argv[2]).parent)
PYCODE
(cd "$stage/components" && find . -type f -print0 | sort -z | xargs -0 sha256sum) > "$stage/SHA256SUMS"
cp "$stage/SHA256SUMS" "$stage/components/"
mv "$stage/components" "$FS_PROFILE_COMPONENTS"
