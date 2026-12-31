"""Java beta request, compiler identity, pipeline and installer regressions."""
import copy
import json
import os
import time
from pathlib import Path
import sys
import tempfile
import tomllib
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import urllib.error

import builder
import go_builder
import install_java_tools
import java_builder
import js_builder

REPOSITORY = Path(__file__).resolve().parents[2]
SOURCE = b'public class Function {}'
COMPONENT = b'\0asm\x0d\0\x01\0'


def embedded(*memories):
    """A component with one embedded core module per argument, each defining that many memories."""
    data = COMPONENT
    for count in memories:
        section = bytes([count]) + b'\0\x01' * count
        module = b'\0asm\x01\0\0\0\x05' + bytes([len(section)]) + section
        data += b'\x01' + bytes([len(module)]) + module
    return data


def matrix():
    return json.loads((REPOSITORY / 'docs/contracts/language-profile-matrix.json').read_text())


def request(root, **extra):
    (root / 'Function.java').write_bytes(SOURCE)
    body = dict(version=1, language='java', sourceDigest=builder.digest(SOURCE))
    body.update(extra)
    (root / 'request.json').write_text(json.dumps(body))


class JavaBuilderTests(unittest.TestCase):
    def test_request_mistakes_never_start_a_tool(self):
        for extra, code in [({'entrypoint': 'Main'}, 'ENTRYPOINT_NOT_FOUND'),
                            ({'sourceDigest': 'wrong'}, 'SOURCE_DIGEST_MISMATCH'),
                            ({'environment': {'API_KEY': 'b'}}, 'SETTING_NOT_ALLOWED'),
                            ({'language': 'go'}, 'BUILD_FAILED')]:
            with self.subTest(extra=extra), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                request(root, **extra)
                with patch.object(builder, 'run') as run:
                    builder.build(SimpleNamespace(input=root, out=root / 'out', language='java'))
                run.assert_not_called()
                self.assertEqual(json.loads((root / 'out/result.json').read_text())['code'], code)

    def test_compiler_identity_and_image_recipe(self):
        pins = tomllib.loads((REPOSITORY / 'worker/function-builder/java_versions.toml').read_text())
        javascript = tomllib.loads((REPOSITORY / 'worker/qualification/javascript/versions.toml').read_text())
        recorded = matrix()['profiles']['java']['evidence']['javaBuildAllowance']['compiler']
        self.assertEqual(recorded, java_builder.identity(pins, javascript, REPOSITORY))
        changed = copy.deepcopy(pins)
        changed['jdk']['sha256'] = '0' * 64
        self.assertNotEqual(recorded, java_builder.identity(changed, javascript, REPOSITORY))
        dockerfile = (REPOSITORY / 'worker/function-builder/Dockerfile').read_text()
        copies = ' '.join(line for line in dockerfile.splitlines()
                          if '/tmp/java-recipe/' in line and line.startswith('COPY'))
        for path in java_builder.RECIPE:
            self.assertIn(path, copies.split())

    def test_pipeline_reports_diagnostics_budgets_size_and_imports(self):
        owner = matrix()['profiles']['java']
        imports = owner['evidence']['javaBuildAllowance']['imports']
        cases = [(None, None), ('settings', None), ('large', 'COMPONENT_TOO_LARGE'), ('imports', 'UNSUPPORTED_IMPORTS'),
                 ('SYNTAX_ERROR', 'SYNTAX_ERROR'), ('IMPORT_NOT_AVAILABLE', 'IMPORT_NOT_AVAILABLE'),
                 ('other', 'BUILD_FAILED'), ('no-memory', 'BUILD_FAILED'), ('two-memories', 'BUILD_FAILED'),
                 ('two-modules', 'BUILD_FAILED'), ('truncated', 'BUILD_FAILED')]
        for mode, expected in cases:
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                request(root, environment={'APP_NAME': 'plain-value'} if mode == 'settings' else {})
                (root / 'owner-java.json').write_text(json.dumps(owner))
                for name in ('java_versions.toml', 'FalconeBridge.java'):
                    (root / name).write_text('fixture')
                for name in ('host.wit', 'clock.wit'):
                    (root / name).write_text((REPOSITORY / 'worker/wit' / name).read_text())
                (root / 'wrapper.mjs').write_text(
                    (REPOSITORY / 'worker/src/adapters/javascript/wrapper.mjs').read_text())
                commands = []

                def run(command, deadline, cwd, capture=False, diagnose=None):
                    commands.append(command)
                    if 'FalconeJavaTool' in command:
                        self.assertEqual((cwd / 'FalconeSettings.java').exists(), mode == 'settings')
                    if 'FalconeJavaTool' in command and mode in ('SYNTAX_ERROR', 'IMPORT_NOT_AVAILABLE', 'other'):
                        (cwd / 'diagnostic').write_text(mode + '\t7\tjava.util.StringJoiner')
                    if 'componentize' in command:
                        with (cwd / 'raw.wasm').open('wb') as stream:
                            stream.write({'no-memory': embedded(0), 'two-memories': embedded(2),
                                          'two-modules': embedded(1, 1),
                                          'truncated': embedded(1)[:-1]}.get(mode, embedded(1)))
                            if mode == 'large':
                                stream.truncate(builder.MAX_COMPONENT + 1)
                    return '' if capture else None

                inspection = SimpleNamespace(inspect_wit=lambda wit, allowance: dict(
                    compatible=mode != 'imports', imports=imports))
                temporary = tempfile.TemporaryDirectory
                with patch.object(java_builder, 'ROOT', root), patch.object(js_builder, 'ROOT', root), \
                        patch.object(builder, 'ROOT', root), \
                        patch.object(builder, 'run', run), patch.dict(sys.modules, component_metadata=inspection), \
                        patch.object(java_builder.tempfile, 'TemporaryDirectory',
                                     lambda **_: temporary(dir=directory)):
                    builder.build(SimpleNamespace(input=root, out=root / 'out', language='java'))
                result = json.loads((root / 'out/result.json').read_text())
                if expected:
                    self.assertEqual(result['code'], expected)
                    self.assertFalse((root / 'out/component.wasm').exists())
                    if mode in ('SYNTAX_ERROR', 'IMPORT_NOT_AVAILABLE'):
                        self.assertEqual(result['line'], 7)
                else:
                    self.assertEqual(result['status'], 'succeeded')
                    self.assertEqual(result['build'].get('environment', {}).get('names'),
                                     ['APP_NAME'] if mode == 'settings' else None)
                    self.assertNotIn('plain-value', json.dumps(result))
                    self.assertEqual(result['build']['javascriptProfile'], 'javascript-wasi-v1')
                    self.assertEqual(result['manifest']['languageProfile'], dict(name='java', version='0.14.1'))
                    self.assertEqual(result['manifest']['budgets']['fuel'], 220_000_000)
                    self.assertTrue(any('componentize' in command for command in commands))

    def test_core_memory_guard_agrees_with_the_go_profile(self):
        nested = embedded(1)
        for component in (COMPONENT, embedded(0), embedded(1), embedded(2), embedded(1, 1),
                          COMPONENT + b'\x04' + bytes([len(nested)]) + nested):
            self.assertEqual(java_builder.core_memories(component), go_builder.core_memories(component))
        for malformed in (b'', embedded(1)[:-1]):
            with self.assertRaises((ValueError, IndexError)):
                java_builder.core_memories(malformed)

    def test_download_retries_a_busy_server_a_few_times_only(self):
        busy = urllib.error.HTTPError('u', 429, 'busy', {}, None)
        with patch.object(install_java_tools, 'fetch', side_effect=[busy, busy, b'data']), \
                patch.object(install_java_tools.time, 'sleep'):
            self.assertEqual(install_java_tools.download({}), b'data')
        with patch.object(install_java_tools, 'fetch', side_effect=busy) as fetch, \
                patch.object(install_java_tools.time, 'sleep'), self.assertRaises(urllib.error.HTTPError):
            install_java_tools.download({})
        self.assertEqual(fetch.call_count, 5)


@unittest.skipUnless(os.environ.get('FS_JAVA_TOOLS'), 'requires installed pinned tools: FS_JAVA_TOOLS')
class JavacCapabilityTests(unittest.TestCase):
    def translate(self, source):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            with patch.object(java_builder, 'TOOLS', Path(os.environ['FS_JAVA_TOOLS'])):
                java_builder.translate(builder, work, source.encode(), time.monotonic() + 60)
            return tuple((work / name).exists() for name in ('http-helper', 'secret-helper'))

    def test_helpers_and_plain_sources_are_selected_independently_of_bridge(self):
        plain = 'import java.util.Map; public class Function { public static Object main(Map<String,Object> p) { return 42; } }'
        self.assertEqual(self.translate('// Falcone.http Falcone.secret\n' + plain), (False, False))
        for expression, expected in [('Falcone.secret("X")', (False, True)),
                                     ('Falcone.http("GET", "https://example.test/", Map.of(), new byte[0]).text()', (True, False))]:
            self.assertEqual(self.translate(plain.replace('42', expression)), expected)

    def test_nested_and_local_prefixed_names_remain_usable(self):
        source = """import java.util.Map;
public class Function {
 static class FalconeEvent { }
 public static Object main(Map<String,Object> p) {
  class FalconeLocal { }
  return 42;
 }
}"""
        self.assertEqual(self.translate(source), (False, False))

    def test_exact_nested_and_local_reserved_name_reports_declaration_line(self):
        for declaration in ('static class Falcone {}',
                            'public static Object main(java.util.Map<String,Object> p) { class Falcone {} return 42; }'):
            with self.subTest(declaration=declaration), self.assertRaises(builder.Rejected) as error:
                self.translate('public class Function {\n\n' + declaration + '\n}')
            self.assertIn('reserved class name Falcone', error.exception.result['message'])
            self.assertEqual(error.exception.result['line'], 3)

    def test_collisions_and_ambient_network_still_fail(self):
        plain = 'import java.util.Map; public class Function { public static Object main(Map<String,Object> p) { return 42; } }'
        for source, message in [(plain + ' class Falcone {}', 'reserved class name Falcone'),
                                (plain + ' class FalconeEvent {}', 'reserved class name FalconeEvent'),
                                (plain.replace('42', 'java.net.Socket.class'), 'not supported')]:
            with self.assertRaises(builder.Rejected) as error:
                self.translate(source)
            self.assertIn(message, error.exception.result['message'])


if __name__ == '__main__':
    unittest.main()
