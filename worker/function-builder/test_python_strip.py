"""Python components must lose unused debug names before enforcing 18 MiB."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch

import builder

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'qualification/python'))
import component_metadata


class PythonStripTests(unittest.TestCase):
    def test_strip_before_size_check_and_publish_stripped_digest(self):
        self.check_strip(False)

    def test_failed_strip_returns_build_failed_without_artifact(self):
        self.check_strip(True)

    def check_strip(self, fail_strip):
        repository = Path(__file__).resolve().parents[2]
        profile = json.loads((repository / 'docs/contracts/language-profile-matrix.json').read_text())['profiles']['python']
        # Model the reported stdlib-heavy build: debug names push it over the
        # unchanged ceiling, although the executable component fits comfortably.
        stripped = b'\x00asm\x0d\x00\x01\x00' + bytes(builder.MAX_COMPONENT - 300 * 1024 - 8)
        composed = stripped + b'n' * (418 * 1024)
        calls = []
        temporary_directory = tempfile.TemporaryDirectory
        with temporary_directory() as directory:
            root = Path(directory)
            (root / 'owner.json').write_text(json.dumps(profile))
            shutil.copyfile(builder.ROOT / 'wrapper.py.in', root / 'wrapper.py.in')
            shutil.copyfile(repository / 'worker/qualification/python/requirements.lock',
                            root / 'requirements.lock')
            for name in ('host.wit', 'clock.wit'):
                shutil.copyfile(repository / 'worker/wit' / name, root / name)
            source = (b'import logging, datetime, zoneinfo, re, decimal, urllib.parse\n'
                      b'import hashlib, csv, uuid, statistics, dataclasses, typing, textwrap\n'
                      b'def main(params): return params\n')
            (root / 'source.py').write_bytes(source)
            (root / 'request.json').write_text(json.dumps(dict(
                version=1, language='python', sourceDigest=builder.digest(source))))

            def fake_tool(command, deadline, work, **kwargs):
                calls.append(list(command))
                if command[:2] == ['wac', 'compose']:
                    (work / 'component.wasm').write_bytes(composed)
                elif command[:2] == ['wasm-tools', 'strip']:
                    if fail_strip:
                        raise builder.Rejected('BUILD_FAILED', 'Component build failed')
                    self.assertIn('--delete', command)
                    self.assertEqual(command[command.index('--delete') + 1], '^(name|component-name)$')
                    output = command[command.index('-o') + 1] if '-o' in command else 'component.wasm'
                    (work / output).write_bytes(stripped)
                return ''

            allowance = profile['evidence']['januaryAlphaAllowance']
            with patch.object(builder, 'ROOT', root), patch.object(
                    builder.tempfile, 'TemporaryDirectory',
                    lambda **kwargs: temporary_directory(prefix=kwargs['prefix'], dir=root)), patch.object(
                    builder, 'run', fake_tool), patch.object(
                    component_metadata, 'inspect_wit', return_value=dict(
                        compatible=True, imports=allowance['imports'])):
                builder.build(argparse.Namespace(language='python', input=root, out=root / 'out'))
            result = json.loads((root / 'out/result.json').read_text())
            if fail_strip:
                self.assertEqual(result['status'], 'failed')
                self.assertEqual(result['code'], 'BUILD_FAILED')
                self.assertFalse((root / 'out/component.wasm').exists())
                return
            self.assertEqual(result['status'], 'succeeded',
                             'Python debug names must be stripped before the 18 MiB check; '
                             f'the executable component fits, but the builder returned {result}')
            compose_index = next(i for i, call in enumerate(calls) if call[:2] == ['wac', 'compose'])
            strip_index = next(i for i, call in enumerate(calls) if call[:2] == ['wasm-tools', 'strip'])
            self.assertLess(compose_index, strip_index)
            self.assertEqual((root / 'out/component.wasm').read_bytes(), stripped)
            self.assertEqual(result['componentSize'], len(stripped))
            expected_digest = 'sha256:' + hashlib.sha256(stripped).hexdigest()
            self.assertEqual(result['artifactDigest'], expected_digest)
            self.assertEqual(result['manifest']['artifactDigest'], expected_digest)


if __name__ == '__main__':
    unittest.main()
