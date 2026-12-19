"""Local contracts; real reproducibility/public retrieval require authorized CI."""
import copy
import hashlib
import io
import json
import os
import shutil
import subprocess
from pathlib import Path
import re
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import compiler_inputs as inputs


class CompilerTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which('actionlint'), 'actionlint unavailable; CI installs the checksum-pinned checker')
    def test_workflow_syntax(self):
        workflow = inputs.ROOT.parents[2] / '.github/workflows/python-alpha-compiler.yml'
        subprocess.run(['actionlint', '-shellcheck=', '-pyflakes=', str(workflow)], check=True)

    def test_base_contract(self):
        base = json.loads((inputs.ROOT / 'base.json').read_text())
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'base.json'
            path.write_text(json.dumps(base))
            self.assertIn('@sha256:', inputs.base_reference(path))
            for field in ('tag', 'index_digest', 'linux_amd64_manifest_digest', 'read_at_utc'):
                broken = copy.deepcopy(base)
                del broken[field]
                path.write_text(json.dumps(broken))
                with self.assertRaises((KeyError, AssertionError, ValueError)):
                    inputs.base_reference(path)
            base['linux_amd64_manifest_digest'] = 'sha256:bad'
            path.write_text(json.dumps(base))
            with self.assertRaises(AssertionError):
                inputs.base_reference(path)

    def test_lock_contract(self):
        lock = inputs.ROOT / 'requirements.lock'
        inputs.validate_lock(lock)
        good = lock.read_text()
        for bad in (good.replace('==0.25.1', ''), good.split(' --hash')[0],
                    good.replace('sha256:', 'sha512:'), good.replace('8623', 'xxxx'),
                    'componentize-py @ https://example.com/a.tar.gz', ''):
            with tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / 'lock'
                path.write_text(bad)
                with self.assertRaises(AssertionError):
                    inputs.validate_lock(path)

    def test_report_refuses_sdists_and_bad_hashes(self):
        item = {'download_info': {'url': 'https://example.com/a.whl',
                                 'archive_info': {'hashes': {'sha256': 'a' * 64}}},
                'metadata': {'name': 'componentize_py', 'version': '0.25.1'}}
        report = {'install': [item]}
        self.assertIn('componentize-py==0.25.1', inputs.lock_from_report(report))
        item['download_info']['url'] = 'https://example.com/a.tar.gz'
        with self.assertRaises(AssertionError):
            inputs.lock_from_report(report)
        item['download_info']['url'] = 'https://example.com/a.whl'
        item['download_info']['archive_info']['hashes']['sha256'] = 'bad'
        with self.assertRaises(AssertionError):
            inputs.lock_from_report(report)

    def make_oci(self, path, architecture='amd64', layer=b'layer', corrupt=False):
        files = {}

        def add(data):
            digest = hashlib.sha256(data).hexdigest()
            files['blobs/sha256/' + digest] = data
            return {'digest': 'sha256:' + digest, 'size': len(data)}

        config = add(json.dumps({'os': 'linux', 'architecture': architecture,
                                 'config': {'Labels': {'org.opencontainers.image.source': inputs.SOURCE}}}).encode())
        descriptor = add(json.dumps({'config': config, 'layers': [add(layer)]}).encode())
        files['index.json'] = json.dumps({'manifests': [descriptor]}).encode()
        if corrupt:
            files['blobs/sha256/' + config['digest'][7:]] = b'corrupt'
        with tarfile.open(path, 'w') as archive:
            for name, data in files.items():
                member = tarfile.TarInfo(name)
                member.size = len(data)
                archive.addfile(member, io.BytesIO(data))

    def test_compare_and_reject_architecture_or_corruption(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'image.tar'
            self.make_oci(path)
            first = inputs.inspect_oci(path)
            self.make_oci(path)
            self.assertEqual(first, inputs.inspect_oci(path))
            self.make_oci(path, layer=b'different')
            self.assertNotEqual(first, inputs.inspect_oci(path))
            for options in ({'architecture': 'arm64'}, {'corrupt': True}):
                self.make_oci(path, **options)
                with self.assertRaises(AssertionError):
                    inputs.inspect_oci(path)

    def test_mismatch_exits_before_publication(self):
        with tempfile.TemporaryDirectory() as directory:
            with patch('sys.argv', ['compiler_inputs.py', 'compare', 'one', 'two']), \
                    patch.object(inputs, 'inspect_oci', side_effect=[{'manifest': 'a'}, {'manifest': 'b'}]), \
                    patch.object(Path, 'write_text'):
                with self.assertRaisesRegex(AssertionError, 'refusing publication'):
                    inputs.main()
        script = (inputs.ROOT / 'publish.sh').read_text()
        self.assertIn('set -euo pipefail', script)
        self.assertLess(script.index('compiler_inputs.py" compare'), script.index('skopeo copy --preserve-digests'))

    def test_script_failure_paths_with_stubbed_registry_and_builders(self):
        # Execute the real orchestration; stubs cannot prove real build reproducibility.
        for mismatch, refused in ((False, False), (True, False), (False, True)):
            with self.subTest(mismatch=mismatch, refused=refused), \
                    tempfile.TemporaryDirectory(dir=inputs.ROOT) as directory:
                root = Path(directory)
                recipe = root / 'worker/qualification/python'
                recipe.mkdir(parents=True)
                for name in ('base.json', 'requirements.lock', 'compiler_inputs.py'):
                    shutil.copy(inputs.ROOT / name, recipe / name)
                self.make_oci(root / 'one.tar')
                self.make_oci(root / 'two.tar', layer=b'changed' if mismatch else b'layer')
                binary = root / 'bin'
                binary.mkdir()
                docker = binary / 'docker'
                docker.write_text('''#!/usr/bin/env python3
import pathlib, shutil, sys
args = sys.argv[1:]
with open('calls.txt', 'a') as log:
    log.write('docker ' + ' '.join(args) + '\\n')
if args[:2] == ['buildx', 'build']:
    output = args[args.index('--output') + 1]
    dest = output.split('dest=')[1].split(',')[0]
    shutil.copy('one.tar' if dest == 'build-1.tar' else 'two.tar', dest)
''')
                skopeo = binary / 'skopeo'
                skopeo.write_text('''#!/usr/bin/env python3
import os, sys
anonymous = '--src-no-creds' in sys.argv
if anonymous:
    assert 'GITHUB_TOKEN' not in os.environ
with open('calls.txt', 'a') as log:
    log.write('anonymous pull\\n' if anonymous else 'push\\n')
if anonymous and os.environ['REFUSED'] == '1':
    sys.exit(1)
''')
                for command in (docker, skopeo):
                    command.chmod(0o755)
                environment = dict(os.environ, PATH=str(binary) + os.pathsep + os.environ['PATH'],
                                   GITHUB_RUN_ID='test', GITHUB_RUN_ATTEMPT='1',
                                   GITHUB_SHA='a' * 40, GITHUB_ACTOR='test', GITHUB_TOKEN='',
                                   REFUSED='1' if refused else '0')
                result = subprocess.run(['bash', str(inputs.ROOT / 'publish.sh')], cwd=root,
                                        env=environment, capture_output=True, text=True)
                if result.returncode == 0:
                    del environment['GITHUB_TOKEN']
                    result = subprocess.run(['bash', str(inputs.ROOT / 'anonymous_pull.sh')], cwd=root,
                                            env=environment, capture_output=True, text=True)
                calls = (root / 'calls.txt').read_text()
                self.assertEqual(calls.count('docker buildx build '), 2)
                self.assertEqual(calls.count('docker buildx create '), 2)
                self.assertEqual(calls.count('docker buildx rm '), 2)
                if mismatch:
                    self.assertNotEqual(result.returncode, 0)
                    self.assertNotIn('push', calls)
                    self.assertNotIn('anonymous pull', calls)
                    self.assertTrue((root / 'evidence/build-outputs.json').is_file())
                else:
                    self.assertLess(calls.index('push'), calls.index('anonymous pull'))
                    pull = (root / 'evidence/pull.txt').read_text()
                    self.assertIn('ghcr.io/gntik-ai/falcone-python-alpha-compiler@sha256:', pull)
                    self.assertEqual(result.returncode == 0, not refused, result.stderr)
                    if refused:
                        self.assertIn(pull.strip(), result.stderr)

    def test_workflow_and_publication_contract(self):
        workflow = (inputs.ROOT.parents[2] / '.github/workflows/python-alpha-compiler.yml').read_text()
        permissions = workflow.split('permissions:\n')[1].split('concurrency:')[0]
        self.assertEqual(permissions, '  contents: read\n  packages: write\n')
        self.assertEqual(workflow.count('permissions:'), 1)
        self.assertEqual(re.findall(r'\$\{\{[^}]*\bsecrets\b[^}]*\}\}', workflow),
                         ['${{ secrets.GITHUB_TOKEN }}'])
        self.assertNotIn('login-action', workflow)
        self.assertNotIn('continue-on-error', workflow)
        self.assertIn('branches: [main]', workflow)
        self.assertIn("    if: github.ref == 'refs/heads/main'\n", workflow)
        self.assertIn('  workflow_dispatch:', workflow)
        self.assertNotIn('pull_request', workflow)
        self.assertIn('python compiler_inputs.py regenerate /tmp/requirements.lock', workflow)
        self.assertIn('cmp requirements.lock /tmp/requirements.lock', workflow)
        self.assertIn('pip download --only-binary=:all: --require-hashes -r requirements.lock', workflow)
        self.assertIn("'worker/qualification/python/**'", workflow)
        self.assertIn("'.github/workflows/python-alpha-compiler.yml'", workflow)
        for action in re.findall(r'uses: (\S+)', workflow):
            self.assertRegex(action, r'^[\w/-]+@[0-9a-f]{40}$')
        script = (inputs.ROOT / 'publish.sh').read_text()
        self.assertIn('for attempt in 1 2', script)
        self.assertIn('--driver docker-container', script)
        self.assertIn('--platform linux/amd64 --pull --no-cache', script)
        self.assertIn('--build-arg SOURCE_DATE_EPOCH=0', script)
        self.assertIn('rewrite-timestamp=true', script)
        self.assertNotIn('--cache-from', script)
        self.assertNotIn('login', script)
        publish_step, pull_step = workflow.split('      - name: Pull anonymously by published digest\n')
        self.assertIn('run: bash worker/qualification/python/publish.sh', publish_step)
        pull_step = pull_step.split('      - name:')[0]
        self.assertNotIn('env:', pull_step)
        self.assertIn('run: bash worker/qualification/python/anonymous_pull.sh', pull_step)
        anonymous = (inputs.ROOT / 'anonymous_pull.sh').read_text()
        self.assertIn('--src-no-creds --preserve-digests', anonymous)
        self.assertNotIn('login ', anonymous)
        self.assertIn('FAIL: anonymous pull $reference', anonymous)
        self.assertIn('exit 1', anonymous[anonymous.index('FAIL: anonymous pull'):])
        recipe = (inputs.ROOT / 'Compiler.Dockerfile').read_text()
        self.assertIn(f'LABEL org.opencontainers.image.source="{inputs.SOURCE}"', recipe)
        self.assertIn('--only-binary=:all: --require-hashes', recipe)


if __name__ == '__main__':
    unittest.main()
