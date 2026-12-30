"""Exercise the real qualification closure before building an image."""
import hashlib
import inspect
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import qualify
from test_java_builder import embedded


class QualificationTests(unittest.TestCase):
    def test_dotnet_success_uses_module_import_and_java_timer(self):
        owner = json.loads((qualify.ROOT / 'docs/contracts/language-profile-matrix.json').read_text())
        data = embedded(1)

        def runner(command, **kwargs):
            work_mounts = [command[index + 1] for index, arg in enumerate(command)
                           if arg == '--tmpfs' and command[index + 1].startswith('/work:')]
            self.assertEqual(len(work_mounts), 1)
            self.assertIn('exec', work_mounts[0].split(':', 1)[1].split(','))
            self.assertNotIn('noexec', work_mounts[0].split(':', 1)[1].split(','))
            # The mocked container writes the normal build protocol to its mounted output.
            output = Path(command[command.index('-v') + 3].removesuffix(':/out'))
            frame = inspect.currentframe().f_back
            request = frame.f_locals
            code = request['expected_code']
            language = request['language']
            if code:
                result = dict(status='failed', code=code, line=1, message='node:fs node:os lodash beta_missing')
                name = request['name']
                if name in ('go-syntax',): result['line'] = 4
                if name in ('go-type',): result['line'] = 3
                if name in ('js-syntax', 'ts-syntax'): result['line'] = 2
            else:
                result = dict(status='succeeded', artifactDigest='sha256:' + hashlib.sha256(data).hexdigest(),
                              componentSize=len(data), build={}, manifest=dict(imports=[]))
                if language in ('javascript', 'go', 'dotnet'):
                    result['build']['compiler'] = owner['profiles'][language]['evidence'][language + 'BuildAllowance']['compiler']
                if request['name'] == 'settings':
                    result['build']['environment'] = dict(names=['APP_NAME'], digest='sha256:' + hashlib.sha256('{"APP_NAME":"café"}'.encode()).hexdigest())
                if request['name'].startswith('settings-') and request['environment']:
                    encoded = json.dumps(request['environment'], sort_keys=True, ensure_ascii=False,
                                         separators=(',', ':')).encode()
                    result['build']['environment'] = dict(names=sorted(request['environment']),
                                                          digest='sha256:' + hashlib.sha256(encoded).hexdigest())
                (output / 'component.wasm').write_bytes(data)
            (output / 'result.json').write_text(json.dumps(result))

        def dotnet(build, examples, owner, cases):
            build(b'fixture', 'dotnet-json-transform', language='dotnet')
            cases.append(dict(language='dotnet', component='dotnet-json-transform.wasm'))
            clock[0] += 100

        def java(build, examples, owner, cases):
            (destination / 'java-json-transform.wasm').write_bytes(data)
            clock[0] += 3

        clock = [0]
        with tempfile.TemporaryDirectory() as directory:
            destination = Path(directory)
            with patch.object(qualify, 'capability_cases'), patch.object(qualify.subprocess, 'run', runner), patch.object(qualify, 'dotnet_cases', dotnet), \
                    patch.object(qualify, 'java_cases', java), patch.object(qualify.time, 'monotonic', lambda: clock[0]):
                qualify.qualify('fixture-image', destination)
            self.assertEqual(json.loads((destination / 'timing-java.json').read_text())['seconds'], 3)
            self.assertEqual(json.loads((destination / 'timing-dotnet.json').read_text())['seconds'], 100)
            self.assertTrue(any(c.get('language') == 'dotnet' for c in json.loads((destination / 'cases.json').read_text())))
