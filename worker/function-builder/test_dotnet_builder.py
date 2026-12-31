"""Preview .NET request, pin, offline pipeline and real Roslyn regressions."""
import copy
import json
import os
import shutil
from pathlib import Path
import subprocess
import tempfile
import tomllib
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import builder
import dotnet_builder
import go_builder
import install_dotnet_tools
from test_java_builder import embedded

REPOSITORY = Path(__file__).resolve().parents[2]
SOURCE = b'using System.Text.Json.Nodes;\npublic static class Function { public static JsonNode? Main(JsonObject p) => p; }'


def matrix():
    return json.loads((REPOSITORY / 'docs/contracts/language-profile-matrix.json').read_text())


def request(root, **extra):
    (root / 'Function.cs').write_bytes(SOURCE)
    body = dict(version=1, language='dotnet', sourceDigest=builder.digest(SOURCE))
    body.update(extra)
    (root / 'request.json').write_text(json.dumps(body))


class DotnetBuilderTests(unittest.TestCase):
    def test_request_mistakes_never_start_tools(self):
        for extra, code in [({'entrypoint': 'main'}, 'ENTRYPOINT_NOT_FOUND'),
                            ({'sourceDigest': 'wrong'}, 'SOURCE_DIGEST_MISMATCH'),
                            ({'environment': {'API_KEY': 'b'}}, 'SETTING_NOT_ALLOWED'),
                            ({'language': 'go'}, 'BUILD_FAILED'), ({'version': True}, 'BUILD_FAILED')]:
            with self.subTest(extra=extra), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                request(root, **extra)
                with patch.object(builder, 'run') as run:
                    builder.build(SimpleNamespace(input=root, out=root / 'out', language='dotnet'))
                run.assert_not_called()
                self.assertEqual(json.loads((root / 'out/result.json').read_text())['code'], code)

    def test_identity_and_offline_configuration(self):
        pins = tomllib.loads((REPOSITORY / 'worker/function-builder/dotnet_versions.toml').read_text())
        recorded = matrix()['profiles']['dotnet']['evidence']['dotnetBuildAllowance']['compiler']
        self.assertEqual(recorded, dotnet_builder.identity(pins, REPOSITORY))
        changed = copy.deepcopy(pins)
        changed['illink']['sha256'] = '0' * 64
        self.assertNotEqual(recorded, dotnet_builder.identity(changed, REPOSITORY))
        for pin in pins.values():
            self.assertEqual(len(pin['sha256']), 64)
            self.assertTrue(pin['source'].startswith('https://'))
        config = install_dotnet_tools.config(Path('/trusted'))
        self.assertIn('<clear/>', config)
        self.assertIn('/trusted/packages', config)
        self.assertNotIn('https:', config)
        command = dotnet_builder.command(Path('/work/run'), Path('/trusted/tool'), 'build')
        self.assertIn('NUGET_PACKAGES=/work/run/nuget', command)
        self.assertIn('DOTNET_EnableDiagnostics=0', command)
        self.assertIn('NUGET_CERT_REVOCATION_MODE=offline', command)
        allowance = matrix()['profiles']['dotnet']['evidence']['dotnetBuildAllowance']
        self.assertEqual(allowance['scope'], 'non-production')
        self.assertFalse(allowance['securityQualified'])
        self.assertEqual(matrix()['profiles']['dotnet']['status'], 'disabled')

    def test_safe_compiler_diagnostic_lines(self):
        for text, code in [('Function.cs(7,4): error CS0029: private tenant text', 'SYNTAX_ERROR'),
                           ('Function.cs(7,4): warning CS0219: private tenant text', 'SYNTAX_ERROR'),
                           ('/work/Function.cs(7): warning IL2026: private tenant text', 'WASM-UNSUPPORTED-API')]:
            with self.assertRaises(builder.Rejected) as error:
                dotnet_builder.diagnose(builder, text)
            self.assertEqual(error.exception.result['code'], code)
            self.assertEqual(error.exception.result['line'], 7)
            self.assertIn(text.split(': ')[1].split()[1], error.exception.result['message'])
            self.assertNotIn('private tenant text', error.exception.result['message'])
            if 'warning CS' in text:
                self.assertIn('compiler warnings', error.exception.result['message'])

    def test_random_normalization_is_import_section_aware(self):
        def name(value):
            return bytes([len(value)]) + value
        old = b'wasi:random/random@0.2.10'
        imports = b'\x01' + name(old) + name(b'get-random-u64') + b'\x00\x00'
        custom = name(b'note') + old
        module = b'\0asm\x01\0\0\0' + b'\x00' + bytes([len(custom)]) + custom + b'\x02' + bytes([len(imports)]) + imports
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'core.wasm'
            path.write_bytes(module)
            dotnet_builder.normalize_random(path)
            output = path.read_bytes()
            self.assertIn(custom, output)
            self.assertIn(name(b'wasi:random/random@0.2.0') + name(b'get-random-u64'), output)
            dotnet_builder.normalize_random(path)
            self.assertEqual(path.read_bytes(), output)

    def test_pipeline_one_memory_budget_and_import_gate(self):
        owner = matrix()['profiles']['dotnet']
        for mode, expected in [('ok', None), ('large', 'COMPONENT_TOO_LARGE'),
                               ('memories', 'BUILD_FAILED'), ('imports', 'UNSUPPORTED_IMPORTS'),
                               ('modules', 'BUILD_FAILED'), ('settings', None)]:
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                request(root, environment={'APP_NAME': 'plain-value'} if mode == 'settings' else {})
                for name in ['host.wit', 'clock.wit', 'Example.csproj', 'wrapper.cs.in', 'dotnet_versions.toml']:
                    (root / name).write_text('fixture')
                (root / 'owner-dotnet.json').write_text(json.dumps(owner))
                (root / 'dotnet/packs/Microsoft.NETCore.App.Ref/10.0.14/ref/net10.0').mkdir(parents=True)
                commands = []
                def run(command, deadline, cwd, capture=False, diagnose=None):
                    commands.append(command)
                    if any(str(arg).endswith('Check.dll') for arg in command):
                        return '{}'
                    if 'build' in command:
                        self.assertEqual((cwd / 'FalconeSettings.cs').exists(), mode == 'settings')
                        target = cwd / 'bin/Release/net10.0/wasi-wasm/publish'
                        target.mkdir(parents=True)
                        (target / 'Example.wasm').write_bytes(b'fixture')
                    if 'unbundle' in command:
                        (cwd / 'modules').mkdir()
                        (cwd / 'modules/main.wasm').write_bytes(b'\0asm\x01\0\0\0')
                        if mode == 'modules': (cwd / 'modules/other.wasm').write_bytes(b'fixture')
                    if 'new' in command:
                        (cwd / 'component.wasm').write_bytes(embedded(2 if mode == 'memories' else 1))
                        if mode == 'large':
                            with (cwd / 'component.wasm').open('ab') as stream: stream.truncate(builder.MAX_COMPONENT + 1)
                    if 'wit' in command:
                        return 'fixture'
                inspection = {'compatible': mode != 'imports', 'imports': ['wasi:random/random@0.2.0']}
                import sys
                sys.path.insert(0, str(REPOSITORY / 'worker/qualification/python'))
                with patch.object(dotnet_builder, 'ROOT', root), patch.object(dotnet_builder, 'TOOLS', root), \
                        patch.object(builder, 'run', run), patch('component_metadata.inspect_wit', return_value=inspection), \
                        patch('tempfile.TemporaryDirectory', wraps=tempfile.TemporaryDirectory) as scratch:
                    # Production uses the mounted /work, unit tests use isolated local scratch.
                    real = scratch._mock_wraps
                    scratch.side_effect = lambda *a, **k: real(prefix='dotnet-test-')
                    builder.build(SimpleNamespace(input=root, out=root / 'out', language='dotnet'))
                result = json.loads((root / 'out/result.json').read_text())
                if expected:
                    self.assertEqual(result['code'], expected)
                else:
                    self.assertEqual(result['manifest']['budgets']['fuel'], 500_000_000)
                    self.assertEqual(result['build'].get('environment', {}).get('names'),
                                     ['APP_NAME'] if mode == 'settings' else None)
                    self.assertNotIn('plain-value', json.dumps(result))
                    self.assertEqual(result['manifest']['imports'], inspection['imports'])
                    merged = next(c for c in commands if any(str(a).endswith('/wasm-merge') for a in c))
                    self.assertIn('--enable-multivalue', merged)
                    self.assertIn('--enable-reference-types', merged)
                    self.assertTrue(str(merged[merged.index('main') - 1]).endswith('/modules/main.wasm'))
                    for interface, stub in (*go_builder.STUBS, *dotnet_builder.EXTRA_STUBS):
                        position = merged.index(interface)
                        self.assertTrue(str(merged[position - 1]).endswith('/' + stub + '.wasm'))
                    self.assertFalse(any('compose' in c or 'publish' in c or 'wasi-virt' in c for c in commands))


@unittest.skipUnless(shutil.which('wasm-tools') and shutil.which('wasm-merge'),
                     'requires wasm-tools and wasm-merge on PATH')
class RealStubPipelineTests(unittest.TestCase):
    def test_libc_imports_merge_embed_and_componentize(self):
        def run(*args, cwd):
            return subprocess.check_output(args, cwd=cwd, text=True)
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            (work / 'main.wat').write_text("""
(module
 (import "wasi:clocks/monotonic-clock@0.2.0" "subscribe-duration" (func $duration (param i64) (result i32)))
 (import "wasi:clocks/monotonic-clock@0.2.0" "subscribe-instant" (func $instant (param i64) (result i32)))
 (import "wasi:io/streams@0.2.0" "[method]input-stream.subscribe" (func $input (param i32) (result i32)))
 (import "wasi:io/streams@0.2.0" "[method]input-stream.blocking-read" (func $read (param i32 i64 i32)))
 (import "wasi:random/random@0.2.0" "get-random-u64" (func $random (result i64)))
 (memory (export "memory") 1)
 (func (export "check") (result i64)
  (drop (call $duration (i64.const 1)))
  (drop (call $instant (i64.const 1)))
  (drop (call $input (i32.const 0)))
  (call $read (i32.const 0) (i64.const 1) (i32.const 64))
  (call $random)))
""")
            run('wasm-tools', 'parse', 'main.wat', '-o', 'main.wasm', cwd=work)
            merge = ['wasm-merge', 'main.wasm', 'main']
            for interface, stub in (*go_builder.STUBS, *dotnet_builder.EXTRA_STUBS):
                run('wasm-tools', 'parse', str(REPOSITORY / 'worker/function-builder/system-stubs' / (stub + '.wat')),
                    '-o', stub + '.wasm', cwd=work)
                merge.extend([stub + '.wasm', interface])
            run(*merge, '--enable-bulk-memory', '--enable-bulk-memory-opt',
                '--enable-call-indirect-overlong', '--enable-mutable-globals',
                '--enable-nontrapping-float-to-int', '--enable-sign-ext', '--rename-export-conflicts',
                '--enable-multivalue', '--enable-reference-types',
                '-o', 'merged.wasm', cwd=work)
            (work / 'wit/deps/random').mkdir(parents=True)
            (work / 'wit/deps/random/random.wit').write_text(
                'package wasi:random@0.2.0; interface random { get-random-u64: func() -> u64; }')
            (work / 'wit/world.wit').write_text(
                'package test:stubs; world regression { import wasi:random/random@0.2.0; }')
            run('wasm-tools', 'component', 'embed', '--world', 'regression', 'wit',
                'merged.wasm', '-o', 'embedded.wasm', cwd=work)
            run('wasm-tools', 'component', 'new', 'embedded.wasm', '-o', 'component.wasm', cwd=work)
            self.assertEqual(go_builder.core_memories((work / 'component.wasm').read_bytes()), 1)
            wit = run('wasm-tools', 'component', 'wit', 'component.wasm', cwd=work)
            imports = [line.strip() for line in wit.splitlines() if line.strip().startswith('import ')]
            self.assertEqual(imports, ['import wasi:random/random@0.2.0;'])


@unittest.skipUnless(os.environ.get('FS_DOTNET_TOOLS'), 'requires installed pinned tools: FS_DOTNET_TOOLS')
class RoslynTests(unittest.TestCase):
    def check(self, source):
        tools = Path(os.environ['FS_DOTNET_TOOLS'])
        refs = next((tools / 'dotnet/packs/Microsoft.NETCore.App.Ref').glob('*/ref/net10.0'))
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'Function.cs'
            path.write_text(source)
            result = json.loads(subprocess.check_output([str(tools / 'dotnet/dotnet'), str(tools / 'checker/Check.dll'),
                                                         str(path), str(refs)], text=True, cwd=directory,
                                                         env={**os.environ, 'DOTNET_SYSTEM_GLOBALIZATION_INVARIANT': '1'}))
            self.helpers = tuple((path.parent / name).exists() for name in ('http-helper', 'secret-helper'))
            return result

    def test_helpers_are_resolved_from_source_and_collisions_are_clear(self):
        source = (REPOSITORY / 'worker/function-builder/examples/capabilities.cs').read_text()
        self.assertEqual(self.check(source), {})
        self.assertEqual(self.helpers, (True, True))
        self.assertEqual(self.check('// Falcone.Http Falcone.Secret\n' + SOURCE.decode()), {})
        self.assertEqual(self.helpers, (False, False))
        result = self.check(SOURCE.decode() + '\npublic class Falcone {}')
        self.assertEqual(result['code'], 'WASM-UNSUPPORTED-API')
        self.assertIn('reserved class name Falcone', result['message'])
        for statement in ('new System.Net.Http.HttpClient();', 'System.IO.File.ReadAllText("x");'):
            self.assertEqual(self.check(SOURCE.decode().replace('=> p;', '{ ' + statement + ' return p; }'))['code'], 'WASM-UNSUPPORTED-API')

    def test_records_linq_strings_and_interpolation_are_allowed(self):
        self.assertEqual(self.check((REPOSITORY / 'worker/function-builder/examples/json-transform.cs').read_text()), {})
        source = SOURCE.decode().replace('=> p;', '=> JsonValue.Create("DllImport Process System.Net File unsafe");')
        self.assertEqual(self.check('// unsafe DllImport\n' + source), {})

    def test_compiler_warnings_have_clear_diagnostics(self):
        for statement, diagnostic in [('int unused = 1;', 'CS0219'), ('string s = null;', 'CS8600'), ('p["name"].ToString();', 'CS8602')]:
            result = self.check(SOURCE.decode().replace('=> p;', '{ ' + statement + ' return p; }'))
            self.assertEqual((result['code'], result['line']), ('SYNTAX_ERROR', 2))
            self.assertIn('compiler warnings', result['message'])
            self.assertIn(diagnostic, result['message'])

    def test_nullable_access_fixes_are_allowed(self):
        for expression in ['p["name"]!.ToString()', 'p["name"]?.ToString()']:
            source = SOURCE.decode().replace('=> p;', '=> JsonValue.Create(' + expression + ');')
            self.assertEqual(self.check(source), {})

    def test_documented_conservative_restrictions(self):
        for statement, code in [
                ('System.Span<int> s = stackalloc int[4];', 'WASM-NATIVE-LIBRARY'),
                ('System.IO.Path.Combine("a", "b");', 'WASM-UNSUPPORTED-API'),
                ('try { return p; } catch (System.IO.IOException) { return null; }', 'WASM-UNSUPPORTED-API')]:
            source = SOURCE.decode().replace('=> p;', '{ ' + statement + ' return p; }')
            self.assertEqual(self.check(source)['code'], code)
        result = self.check('namespace Example;\n' + SOURCE.decode())
        self.assertEqual((result['code'], result['line']), ('WASM-UNSUPPORTED-API', 1))
        self.assertIn('Namespace declarations', result['message'])

    def test_waiting_apis_are_refused_with_their_line(self):
        for statement in [
                'new System.Threading.SemaphoreSlim(0).Wait(5);',
                'new System.Threading.SemaphoreSlim(0).Wait();',
                'new System.Threading.SemaphoreSlim(0).WaitAsync(5);',
                'new System.Threading.CancellationTokenSource(1000);',
                'new System.Threading.CancellationTokenSource().CancelAfter(1000);',
                'new System.Threading.PeriodicTimer(System.TimeSpan.FromSeconds(1));']:
            with self.subTest(statement=statement):
                result = self.check(SOURCE.decode().replace('=> p;', '{\n' + statement + '\nreturn p; }'))
                self.assertEqual((result['code'], result['line']), ('WASM-UNSUPPORTED-API', 3))

    def test_conditional_compilation_is_refused(self):
        for symbol, body in [
                ('NET', 'System.Threading.Thread.Sleep(1);'),
                ('RELEASE', 'System.IO.File.ReadAllText("x");'),
                ('NET10_0', '[System.Runtime.InteropServices.DllImport("x")] public static extern int F();'),
                ('UNDEFINED', 'unsafe { int* p = null; }')]:
            with self.subTest(symbol=symbol):
                result = self.check('#if ' + symbol + '\n' + body + '\n#endif\n' + SOURCE.decode())
                self.assertEqual((result['code'], result['line']), ('WASM-UNSUPPORTED-API', 1))
        for directive in ['#define NET', '#undef NET']:
            self.assertEqual(self.check(directive + '\n' + SOURCE.decode())['line'], 1)

    def test_task_types_and_helpers_are_allowed(self):
        source = 'using System.Threading.Tasks;\n' + SOURCE.decode()
        source = source.replace('=> p;', '{ Task<int> t = Task.FromResult(1); return JsonValue.Create(t.Result); }')
        self.assertEqual(self.check(source), {})

    def test_refused_constructs_and_lines(self):
        start = 'using System;\nusing System.Text.Json.Nodes;\npublic static class Function {\n public static JsonNode? Main(JsonObject p) {\n  '
        end = '\n  return p;\n }\n}'
        for statement, code in [
                ('System.Diagnostics.Process.Start("sh");', 'WASM-PROCESS-SPAWN'),
                ('new System.Net.Http.HttpClient();', 'WASM-UNSUPPORTED-API'),
                ('System.IO.File.ReadAllText("x");', 'WASM-UNSUPPORTED-API'),
                ('new System.IO.StreamReader("x");', 'WASM-UNSUPPORTED-API'),
                ('new System.IO.FileStream("x", System.IO.FileMode.Open);', 'WASM-UNSUPPORTED-API'),
                ('System.Threading.Thread.Sleep(1);', 'WASM-UNSUPPORTED-API'),
                ('System.Threading.Tasks.Task.Run(() => 1);', 'WASM-UNSUPPORTED-API'),
                ('System.Threading.Tasks.Task.Delay(1);', 'WASM-UNSUPPORTED-API'),
                ('new System.Reflection.Emit.DynamicMethod("x", null, null);', 'WASM-UNSUPPORTED-API'),
                ('unsafe { int* p0 = null; }', 'WASM-NATIVE-LIBRARY'),
                ('int x = "wrong";', 'SYNTAX_ERROR'), ('int x = ;', 'SYNTAX_ERROR')]:
            with self.subTest(statement=statement):
                result = self.check(start + statement + end)
                self.assertEqual((result['code'], result['line']), (code, 5), result)
        for attribute in ['DllImport("x")', 'LibraryImport("x")']:
            result = self.check('using System.Runtime.InteropServices;\npublic static class Function {\n [' + attribute + ']\n public static extern int F();\n}')
            self.assertEqual((result['code'], result['line']), ('WASM-NATIVE-LIBRARY', 3), result)
        result = self.check('#r "bad"\n' + SOURCE.decode())
        self.assertEqual((result['code'], result['line']), ('WASM-PACKAGE-NOT-IN-CATALOGUE', 1))
        result = self.check('using F = System.IO.File;\n' + SOURCE.decode().replace('=> p;', '=> JsonValue.Create(F.ReadAllText("x"));'))
        self.assertEqual(result['code'], 'WASM-UNSUPPORTED-API')
        self.assertEqual(self.check('public class Function {}')['code'], 'ENTRYPOINT_NOT_FOUND')


if __name__ == '__main__':
    unittest.main()
