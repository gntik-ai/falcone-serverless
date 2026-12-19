#!/usr/bin/env python3
"""Validate immutable compiler inputs, regenerate the lock, compare OCI outputs."""
import argparse
import datetime
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parent
SOURCE = 'https://github.com/gntik-ai/falcone-serverless'
DIGEST = r'sha256:[0-9a-f]{64}'


def base_reference(path):
    base = json.loads(Path(path).read_text())
    assert base['image'] == 'docker.io/library/python', 'official Python base required'
    assert re.fullmatch(r'3\.12[\w.-]*', base['tag']), 'Python 3.12 tag required'
    for key in ('index_digest', 'linux_amd64_manifest_digest'):
        assert re.fullmatch(DIGEST, base[key]), f'invalid {key}'
    assert base['read_at_utc'].endswith('Z'), 'UTC read date required'
    datetime.datetime.fromisoformat(base['read_at_utc'].replace('Z', '+00:00'))
    return f"{base['image']}:{base['tag']}@{base['linux_amd64_manifest_digest']}"


def validate_lock(path):
    lines = Path(path).read_text().splitlines()
    assert lines, 'empty lock'
    names = set()
    for line in lines:
        match = re.fullmatch(r'([a-z0-9-]+)==([0-9][a-zA-Z0-9.]*) --hash=sha256:([0-9a-f]{64})', line)
        assert match, f'unpinned, unhashed or non-wheel requirement: {line}'
        assert match[1] not in names, 'duplicate requirement'
        names.add(match[1])
    assert any(line.startswith('componentize-py==0.25.1 ') for line in lines)


def lock_from_report(report):
    lines = []
    for item in report['install']:
        download = item['download_info']
        assert download['url'].endswith('.whl'), 'sdist refused'
        digest = download['archive_info']['hashes']['sha256']
        assert re.fullmatch(r'[0-9a-f]{64}', digest), 'invalid wheel hash'
        name = re.sub(r'[-_.]+', '-', item['metadata']['name']).lower()
        lines.append(f"{name}=={item['metadata']['version']} --hash=sha256:{digest}")
    return '\n'.join(sorted(lines)) + '\n'


def regenerate(destination):
    # Use the pinned host interpreter/architecture, including for dependency markers.
    import platform
    import sys
    assert sys.version_info[:2] == (3, 12) and platform.machine() == 'x86_64'
    assert platform.system() == 'Linux'
    with tempfile.TemporaryDirectory() as directory:
        report = Path(directory) / 'pip-report.json'
        subprocess.run([
            sys.executable, '-m', 'pip', 'install', '--dry-run', '--ignore-installed',
            '--only-binary=:all:', '--no-cache-dir', '--index-url',
            'https://pypi.org/simple', '--report', str(report), 'componentize-py==0.25.1',
        ], check=True)
        Path(destination).write_text(lock_from_report(json.loads(report.read_text())))
    validate_lock(destination)


def inspect_oci(path):
    with tarfile.open(path) as archive:
        def read(name):
            member = archive.extractfile(name)
            assert member is not None, f'missing {name}'
            return member.read()

        def blob(descriptor):
            digest = descriptor['digest']
            assert re.fullmatch(DIGEST, digest)
            data = read('blobs/sha256/' + digest.split(':')[1])
            assert 'sha256:' + hashlib.sha256(data).hexdigest() == digest, 'bad blob hash'
            assert len(data) == descriptor['size'], 'bad blob size'
            return data

        index = json.loads(read('index.json'))
        assert len(index['manifests']) == 1, 'single amd64 manifest required'
        descriptor = index['manifests'][0]
        manifest = json.loads(blob(descriptor))
        config = json.loads(blob(manifest['config']))
        assert config['os'] == 'linux' and config['architecture'] == 'amd64', 'wrong architecture'
        assert config['config']['Labels']['org.opencontainers.image.source'] == SOURCE
        for layer in manifest['layers']:
            blob(layer)
        return {'manifest': descriptor['digest'], 'config': manifest['config']['digest'],
                'layers': [layer['digest'] for layer in manifest['layers']]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('command', choices=['validate', 'regenerate', 'compare'])
    parser.add_argument('paths', nargs='*')
    args = parser.parse_args()
    if args.command == 'validate':
        validate_lock(ROOT / 'requirements.lock')
        print(base_reference(ROOT / 'base.json'))
    elif args.command == 'regenerate':
        regenerate(args.paths[0])
    else:
        first, second = map(inspect_oci, args.paths)
        # Save both outputs even on mismatch; publishing cannot proceed on failure.
        Path('build-outputs.json').write_text(json.dumps([first, second], indent=2) + '\n')
        assert first == second, 'independent build outputs differ; refusing publication'
        print(first['manifest'])


if __name__ == '__main__':
    main()
