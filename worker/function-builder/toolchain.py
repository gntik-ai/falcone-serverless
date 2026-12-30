"""The JavaScript compiler identity is the toolchain, not an image digest (issue #524).

The owner matrix is built into the builder image, so it cannot hold that image's own digest.
It records the pinned tools, the base image, the architecture, a digest of the recipe files and
one digest over that list. The image build runs this check and fails on any difference.
usage: toolchain.py MATRIX_JSON VERSIONS_TOML RECIPE_ROOT
"""
import hashlib
import json
from pathlib import Path
import platform
import sys
import tomllib

# The files that decide what a JavaScript or TypeScript build produces, relative to the
# repository root. The matrix is not one of them: it records their digest.
RECIPE = (
    'worker/function-builder/Dockerfile',
    'worker/function-builder/check_source.mjs',
    'worker/function-builder/install_js_tools.py',
    'worker/function-builder/install_tools.py',
    'worker/function-builder/js-tools/package-lock.json',
    'worker/function-builder/js-tools/package.json',
    'worker/function-builder/js_builder.py',
    'worker/function-builder/toolchain.py',
    'worker/src/adapters/javascript/wrapper.mjs',
    'worker/wit/host.wit',
    'worker/wit/secrets.wit',
    'worker/wit/clock.wit',
)


def sha256(data):
    return 'sha256:' + hashlib.sha256(data).hexdigest()


def identity(versions, root):
    """The identity of the toolchain described by versions.toml and the recipe under root."""
    tools = {name: {key: versions[table][key] for key in keys} for name, table, keys in (
        ('jco', 'jco', ('version', 'sha256')),
        ('componentizeJs', 'componentize_js', ('version', 'sha256')),
        ('wasiVirt', 'wasi_virt', ('version', 'rev', 'sha256')),
        ('node', 'node', ('version', 'sha256')),
        ('esbuild', 'esbuild', ('version', 'sha256')),
        ('libatomic', 'libatomic', ('version', 'sha256')))}
    bases = [line.split()[1] for line in (root / RECIPE[0]).read_text().splitlines() if line.startswith('FROM ')]
    # One line per file, as `sha256sum` prints them.
    recipe = ''.join(hashlib.sha256((root / path).read_bytes()).hexdigest() + '  ' + path + '\n' for path in RECIPE)
    record = dict(kind='toolchain', tools=tools, baseImage=bases[-1], architecture='linux/amd64',
                  recipeDigest=sha256(recipe.encode()))
    record['digest'] = sha256(json.dumps(record, sort_keys=True, separators=(',', ':')).encode())
    return record


def check(matrix, versions, root):
    """Refuse an owner record whose identity differs from the toolchain being built."""
    recorded = matrix['profiles']['javascript']['evidence']['javascriptBuildAllowance']['compiler']
    expected = identity(versions, root)
    if recorded != expected:
        keys = sorted(key for key in set(expected) | set(recorded or {})
                      if (recorded or {}).get(key) != expected.get(key))
        raise SystemExit('owner matrix toolchain identity does not match (%s); expected:\n%s'
                         % (', '.join(keys), json.dumps(expected, indent=2)))


def main():
    matrix_path, versions_path, root = map(Path, sys.argv[1:])
    if platform.machine() != 'x86_64':
        raise SystemExit('the toolchain identity is linux/amd64 only')
    check(json.loads(matrix_path.read_text()), tomllib.loads(versions_path.read_text()), root)


if __name__ == '__main__':
    main()
