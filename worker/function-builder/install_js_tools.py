"""Install the pinned JavaScript build tools while the image is built (the only networked step).

Every archive is checked against the SHA-256 in worker/qualification/javascript/versions.toml
before anything is extracted or executed. A build itself never needs the network.
usage: install_js_tools.py VERSIONS_TOML DESTINATION
"""
import hashlib
import json
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tarfile
import tomllib
import urllib.request

HERE = Path(__file__).resolve().parent


def fetch(pin):
    with urllib.request.urlopen(pin['source'], timeout=120) as response:
        data = response.read(256 * 1024 * 1024)
    if hashlib.sha256(data).hexdigest() != pin['sha256']:
        raise SystemExit('tool archive sha256 mismatch: ' + pin['name'])
    return data


def extract(data, destination, strip):
    import io
    with tarfile.open(fileobj=io.BytesIO(data), mode='r:*') as archive:
        for member in archive.getmembers():
            parts = Path(member.name).parts[strip:]
            if not parts or '..' in parts or member.name.startswith('/') or not (member.isfile() or member.isdir() or member.issym()):
                continue
            member.name = str(Path(*parts))
            archive.extract(member, destination, filter='data')


def wizer_launcher(wizer):
    """componentize-js starts wizer with an environment of its own, without HOME. wizer then asks
    for the user's home directory, which the builder's numeric UID does not have, and fails."""
    return '#!/bin/sh\nHOME=/tmp exec %s "$@"\n' % shlex.quote(str(wizer))


def main():
    pins = tomllib.loads(Path(sys.argv[1]).read_text())
    destination = Path(sys.argv[2])
    # The image build has already put lib/libatomic.so.1 there.
    library = destination / 'lib' / 'libatomic.so.1'
    if hashlib.sha256(library.read_bytes()).hexdigest() != pins['libatomic']['sha256']:
        raise SystemExit('library sha256 mismatch: ' + pins['libatomic']['name'])
    node_root = destination / 'node'
    extract(fetch(pins['node']), node_root, 1)
    node = node_root / 'bin' / 'node'
    # Only Node.js processes see the library, never Python or the image as a whole.
    environment = {'PATH': str(node_root / 'bin') + ':/usr/bin:/bin', 'HOME': '/tmp',
                   'LD_LIBRARY_PATH': str(library.parent)}
    started = subprocess.run([node, '--version'], capture_output=True, text=True, env=environment)
    if started.returncode:
        raise SystemExit('Node.js does not start (exit %d): %s' % (started.returncode, started.stderr.strip()))
    if started.stdout.strip() != pins['node']['version']:
        raise SystemExit('Node.js version mismatch')
    # esbuild: only the native binary of the verified platform package is kept.
    bundle = destination / 'esbuild-package'
    extract(fetch(pins['esbuild']), bundle, 1)
    shutil.copy2(bundle / 'bin' / 'esbuild', destination / 'esbuild')
    shutil.rmtree(bundle)
    # The two top-level archives are verified byte-for-byte; the lock file then pins every
    # transitive package by its sha512 integrity, and the lock's top-level entries must equal
    # the integrity recorded in versions.toml.
    for key in ('jco', 'componentize_js'):
        fetch(pins[key])
    tools = destination / 'js-tools'
    shutil.copytree(HERE / 'js-tools', tools)
    lock = json.loads((tools / 'package-lock.json').read_text())
    for key in ('jco', 'componentize_js'):
        entry = lock['packages']['node_modules/' + pins[key]['name']]
        if entry['version'] != pins[key]['version'] or entry['integrity'] != pins[key]['integrity']:
            raise SystemExit('lock file does not match versions.toml: ' + key)
    npm = node_root / 'lib/node_modules/npm/bin/npm-cli.js'
    subprocess.run([node, npm, 'ci', '--ignore-scripts', '--no-audit', '--no-fund'], cwd=tools, check=True,
                   env=environment)
    for key in ('jco', 'componentize_js'):
        package = json.loads((tools / 'node_modules' / pins[key]['name'] / 'package.json').read_text())
        if package['version'] != pins[key]['version']:
            raise SystemExit('installed tool version mismatch: ' + key)
    wizer = tools / 'node_modules/@bytecodealliance/wizer-linux-x64/wizer'
    if not wizer.is_file():
        raise SystemExit('wizer binary is missing')
    launcher = destination / 'wizer'
    launcher.write_text(wizer_launcher(wizer))
    launcher.chmod(0o755)
    # npm was only needed to install; the builder never runs it.
    for leftover in ('lib/node_modules/npm', 'lib/node_modules/corepack', 'include', 'share'):
        shutil.rmtree(node_root / leftover, ignore_errors=True)
    for link in ('bin/npm', 'bin/npx', 'bin/corepack'):
        (node_root / link).unlink(missing_ok=True)


if __name__ == '__main__':
    main()
