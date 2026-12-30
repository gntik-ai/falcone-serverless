"""Go beta request, compiler identity and generated-wrapper regressions."""
import copy
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
import tomllib
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import builder
import go_builder
import install_go_tools

REPOSITORY = Path(__file__).resolve().parents[2]


class GoBuilderTests(unittest.TestCase):
    def test_request_mistakes_never_start_a_tool(self):
        for extra, code in [({'entrypoint': 'main'}, 'ENTRYPOINT_NOT_FOUND'),
                            ({'entrypoint': 7}, 'ENTRYPOINT_NOT_FOUND'),
                            ({'sourceDigest': 'wrong'}, 'SOURCE_DIGEST_MISMATCH'),
                            ({'environment': {'API_KEY': 'b'}}, 'SETTING_NOT_ALLOWED'),
                            ({'version': True}, 'BUILD_FAILED'),
                            ({'language': 'python'}, 'BUILD_FAILED')]:
            with self.subTest(extra=extra), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                source = b'package main\nfunc Main(p int) (int, error) { return p, nil }'
                (root / 'source.go').write_bytes(source)
                request = dict(version=1, language='go', sourceDigest=builder.digest(source), **{})
                request.update(extra)
                (root / 'request.json').write_text(json.dumps(request))
                with patch.object(builder, 'run') as run:
                    builder.build(SimpleNamespace(input=root, out=root / 'out', language='go'))
                run.assert_not_called()
                result = json.loads((root / 'out/result.json').read_text())
                self.assertEqual(result['code'], code)
                self.assertFalse((root / 'out/component.wasm').exists())

    def test_safe_line_diagnostics(self):
        for text, code, line in [
                ('# falcone.local/function\n./source.go:7:2: tenant text', 'SYNTAX_ERROR', 7),
                ('source.go:3: syntax error', 'SYNTAX_ERROR', 3),
                ('./wrapper.go:1: undefined: Main', 'ENTRYPOINT_NOT_FOUND', None)]:
            with self.assertRaises(builder.Rejected) as error:
                go_builder.diagnose(builder, text)
            self.assertEqual(error.exception.result['code'], code)
            self.assertEqual(error.exception.result.get('line'), line)
            self.assertNotIn('tenant text', error.exception.result['message'])

    def test_no_inherited_tool_overrides_or_network_resolution(self):
        command = go_builder.command(Path('/work/run'), Path('/trusted/tool'), 'build')
        for item in ['GOPROXY=off', 'GOSUMDB=off', 'GOTOOLCHAIN=local', 'GOWORK=off', 'CGO_ENABLED=0',
                     'TMPDIR=/work/run/tmp']:
            self.assertIn(item, command)
        self.assertIn('WASMTOOLS=' + str(go_builder.TOOLS / 'wasm_tools/wasm-tools'), command)

    def test_go_compiler_identity_and_image_recipe(self):
        matrix = json.loads((REPOSITORY / 'docs/contracts/language-profile-matrix.json').read_text())
        pins = tomllib.loads((REPOSITORY / 'worker/src/qualification/go_versions.toml').read_text())
        recorded = matrix['profiles']['go']['evidence']['goBuildAllowance']['compiler']
        self.assertEqual(recorded, go_builder.identity(pins, REPOSITORY))
        changed = copy.deepcopy(pins)
        changed['go']['sha256'] = '0' * 64
        self.assertNotEqual(recorded, go_builder.identity(changed, REPOSITORY))
        dockerfile = (REPOSITORY / 'worker/function-builder/Dockerfile').read_text()
        copies = ' '.join(line for line in dockerfile.splitlines() if '/tmp/go-recipe/' in line and line.startswith('COPY'))
        for path in go_builder.RECIPE:
            self.assertIn(path, copies.split())
        self.assertIn('/opt/function-builder/go_builder.py /opt/function-builder/matrix.json', dockerfile)

    def test_pipeline_records_only_validated_imports_and_enforces_size(self):
        owner = json.loads((REPOSITORY / 'docs/contracts/language-profile-matrix.json').read_text())['profiles']['go']
        for mode, expected in [('ok', None), ('large', 'COMPONENT_TOO_LARGE'),
                               ('imports', 'UNSUPPORTED_IMPORTS'), ('memories', 'BUILD_FAILED'),
                               ('settings', None)]:
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / 'tinygo/lib/wasi-cli/wit/deps').mkdir(parents=True)
                (root / 'tinygo/lib/wasi-cli/wit/imports.wit').write_text('fixture')
                (root / 'host.wit').write_text('fixture')
                (root / 'clock.wit').write_text('fixture')
                (root / 'wrapper.go.in').write_text('fixture')
                (root / 'go-versions.toml').write_text('fixture')
                (root / 'owner-go.json').write_text(json.dumps(owner))
                source = b'package main'
                (root / 'source.go').write_bytes(source)
                (root / 'request.json').write_text(json.dumps(dict(
                    version=1, language='go', sourceDigest=builder.digest(source),
                    environment={'APP_NAME': 'plain-value'} if mode == 'settings' else {})))
                commands = []
                def run(command, deadline, cwd, capture=False, diagnose=None):
                    commands.append(command)
                    if 'build' in command:
                        self.assertEqual((cwd / 'falconesettings/settings.go').exists(), mode == 'settings')
                        self.assertEqual((cwd / 'settings.go').exists(), mode == 'settings')
                    if 'unbundle' in command:
                        (cwd / 'modules').mkdir()
                        (cwd / 'modules/main.wasm').write_bytes(b'fixture')
                    if command[-1] == 'component.wasm' and '-o' in command:
                        with (cwd / command[-1]).open('wb') as stream:
                            if mode == 'large':
                                stream.truncate(builder.MAX_COMPONENT + 1)
                            else:
                                module = b'\0asm\x01\0\0\0\x05\x05\x02\0\x01\0\x01' if mode == 'memories' else b'\0asm\x01\0\0\0\x05\x03\x01\0\x01'
                                stream.write(b'\0asm\x0d\0\x01\0\x01' + bytes([len(module)]) + module)
                    return ('{}' if command[0].endswith('inspect-go') else '') if capture else None
                inspection = SimpleNamespace(inspect_wit=lambda wit, allowance: dict(
                    compatible=mode != 'imports', imports=['falcone:host/logging@0.2.0', 'wasi:random/random@0.2.0']))
                temporary = tempfile.TemporaryDirectory
                with patch.object(go_builder, 'ROOT', root), patch.object(go_builder, 'TOOLS', root), \
                        patch.object(builder, 'run', run), patch.dict(sys.modules, component_metadata=inspection), \
                        patch.object(go_builder.tempfile, 'TemporaryDirectory', lambda **_: temporary(dir=directory)):
                    builder.build(SimpleNamespace(input=root, out=root / 'out', language='go'))
                result = json.loads((root / 'out/result.json').read_text())
                if expected:
                    self.assertEqual(result['code'], expected)
                    self.assertFalse((root / 'out/component.wasm').exists())
                else:
                    self.assertEqual(result['status'], 'succeeded')
                    self.assertEqual(result['build'].get('environment', {}).get('names'),
                                     ['APP_NAME'] if mode == 'settings' else None)
                    self.assertNotIn('plain-value', json.dumps(result))
                    self.assertEqual(result['build']['compiler'], owner['evidence']['goBuildAllowance']['compiler'])
                    self.assertEqual(result['manifest']['languageProfile'], dict(name='go', version='0.44.0'))
                    self.assertEqual(result['manifest']['imports'], inspection.inspect_wit('', {})['imports'])
                self.assertTrue(any('-target=wasip2' in command for command in commands))
                if mode != 'large':
                    self.assertTrue(any(any(str(part).endswith('/wasm-merge') for part in command) for command in commands))
                    self.assertFalse(any('compose' in command or '--allow-random=true' in command for command in commands))

    def test_core_memory_guard_counts_definitions_not_aliases_or_custom_data(self):
        module = b'\0asm\x01\0\0\0\x05\x03\x01\0\x01'
        component = b'\0asm\x0d\0\x01\0'
        embedded = b'\x01' + bytes([len(module)]) + module
        self.assertEqual(go_builder.core_memories(component + embedded), 1)
        self.assertEqual(go_builder.core_memories(component + embedded + embedded), 2)
        nested = component + embedded
        self.assertEqual(go_builder.core_memories(component + b'\x04' + bytes([len(nested)]) + nested), 1)
        self.assertEqual(go_builder.core_memories(component + b'\x00\x04\x00abc'), 0)
        for malformed in [b'', component + b'\x01\x10', component + b'\x01\x80']:
            with self.assertRaises((ValueError, IndexError)):
                go_builder.core_memories(malformed)

    def test_proxy_install_checks_both_archives_and_compares_bin_go(self):
        import io
        import tarfile
        import zipfile
        official = io.BytesIO()
        with tarfile.open(fileobj=official, mode='w:gz') as archive:
            member = tarfile.TarInfo('go/bin/go')
            member.size = 2
            archive.addfile(member, io.BytesIO(b'go'))
        pin = dict(version='1.26.11')
        proxy = dict(version='1.26.11', prefix='toolchain/')
        for binary, path, expected in [(b'go', 'bin/go', None),
                                        (b'no', 'bin/go', 'does not match'),
                                        (b'go', '../escape', 'invalid Go proxy')]:
            with self.subTest(binary=binary, path=path), tempfile.TemporaryDirectory() as directory:
                zipped = io.BytesIO()
                with zipfile.ZipFile(zipped, 'w') as archive:
                    info = zipfile.ZipInfo('toolchain/bin/go')
                    info.external_attr = 0o100755 << 16
                    archive.writestr(info, binary)
                    if path != 'bin/go':
                        archive.writestr('toolchain/' + path, 'bad')
                with patch.object(install_go_tools, 'fetch', side_effect=[official.getvalue(), zipped.getvalue()]) as fetch:
                    if expected:
                        with self.assertRaisesRegex(SystemExit, expected):
                            install_go_tools.install_go(pin, proxy, Path(directory))
                    else:
                        install_go_tools.install_go(pin, proxy, Path(directory))
                        self.assertEqual((Path(directory) / 'bin/go').read_bytes(), b'go')
                        self.assertEqual((Path(directory) / 'bin/go').stat().st_mode & 0o777, 0o755)
                self.assertEqual(fetch.call_args_list, [unittest.mock.call(pin), unittest.mock.call(proxy)])

    def test_pinned_runtime_log_patch_fails_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'src/syscall').mkdir(parents=True)
            (root / 'src/syscall/libc_wasip2.go').write_text('different compiler')
            with self.assertRaisesRegex(SystemExit, 'anchor changed'):
                install_go_tools.instrument(root)


@unittest.skipUnless(shutil.which('rustc') and shutil.which('go'), 'needs rustc and Go for the trusted static checkers')
class StaticRulesTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.directory = tempfile.TemporaryDirectory()
        cls.root = Path(cls.directory.name)
        subprocess.run(['rustc', '--edition=2024', '-D', 'warnings',
                        str(REPOSITORY / 'worker/function-builder/check_go.rs'), '-o', str(cls.root / 'check-go')],
                       check=True, capture_output=True)
        (cls.root / 'inspect.go').write_text(install_go_tools.INSPECTOR)
        subprocess.run(['go', 'build', '-o', str(cls.root / 'inspect-go'), str(cls.root / 'inspect.go')],
                       check=True, capture_output=True, env={**__import__('os').environ, 'GOTOOLCHAIN': 'local', 'GOPROXY': 'off', 'GOWORK': 'off'})
        (cls.root / 'stdlib.txt').write_text('fmt\nsort\nstrings\nencoding/json\nreflect\nos\n')

    @classmethod
    def tearDownClass(cls):
        cls.directory.cleanup()

    def check(self, source, complete=True):
        if complete:
            source += "\nfunc Main(p any) (any, error) { return p, nil }\n"
        with patch.object(go_builder, 'TOOLS', self.root):
            try:
                go_builder.analyze(builder, self.root, source.encode(), time.monotonic() + 30)
            except builder.Rejected as error:
                return error.result
        return None

    def test_all_refusals_use_compat_go_codes_and_lines(self):
        cases = [('C', 'WASM-NATIVE-LIBRARY'), ('runtime/cgo', 'WASM-NATIVE-LIBRARY'),
                 ('example.org/gpu', 'WASM-GPU'), ('os/exec', 'WASM-PROCESS-SPAWN'),
                 ('syscall', 'WASM-PROCESS-SPAWN'), ('unsafe', 'WASM-UNSUPPORTED-API'),
                 ('net', 'WASM-UNSUPPORTED-API'), ('net/http', 'WASM-UNSUPPORTED-API'),
                 ('plugin', 'WASM-UNSUPPORTED-API'), ('example.org/pkg', 'WASM-PACKAGE-NOT-IN-CATALOGUE'),
                 ('./other', 'WASM-PACKAGE-NOT-IN-CATALOGUE')]
        for path, code in cases:
            for spec in ['"' + path + '"', 'alias "' + path + '"', '. "' + path + '"', '_ "' + path + '"']:
                with self.subTest(spec=spec):
                    result = self.check('package main\nimport (\n ' + spec + '\n)')
                    self.assertEqual((result['code'], result['line']), (code, 3))
        for source, code, line in [
                ('package main\n//go:generate echo nope\n', 'WASM-INSTALL-HOOK', 2),
                ('package main\n//go:linkname x runtime.x\n', 'WASM-UNSUPPORTED-API', 2),
                ('package main\n/*\n#cgo LDFLAGS: nope\n*/', 'WASM-NATIVE-LIBRARY', 3),
                ('package main\nimport (\n//go:linkname x runtime.x\n"fmt"\n)', 'WASM-UNSUPPORTED-API', 3),
                ('package main\n//go:wasmimport host bad\n', 'WASM-UNSUPPORTED-API', 2),
                ('package main\n//export main.falconeEmit\nfunc bypass([]byte)\n', 'WASM-UNSUPPORTED-API', 2),
                ('package main\n/*x*/ //go:wasmimport falcone:host/logging@0.2.0 log\nfunc bypass()\n', 'WASM-UNSUPPORTED-API', 2),
                ('package main\n/*x*/ //go:generate echo nope\n', 'WASM-INSTALL-HOOK', 2),
                ('package main\nfunc bypass()\n', 'WASM-UNSUPPORTED-API', 2),
                ('package main\nimport "reflect"\nvar _ = reflect.MakeFunc', 'WASM-UNSUPPORTED-API', 3),
                ('package main\nimport . "reflect"\nvar _ = MakeFunc', 'WASM-UNSUPPORTED-API', 3),
                ('package main\nimport "un\\x73afe"', 'WASM-UNSUPPORTED-API', 2)]:
            result = self.check(source)
            self.assertEqual((result['code'], result['line']), (code, line))

    def test_capability_package_is_the_only_added_import(self):
        for spec in ['"falcone.local/go-profile/bindings"', 'cap "falcone.local/go-profile/bindings"', '. "falcone.local/go-profile/bindings"']:
            self.assertIsNone(self.check('package main\nimport ' + spec))
        for path in ['falcone.local/go-profile/other', 'falcone.local/function/falcone', 'falcone.local/go-profile/bindings/extra']:
            self.assertEqual(self.check('package main\nimport "' + path + '"')['code'], 'WASM-PACKAGE-NOT-IN-CATALOGUE')

    def test_helper_markers_follow_parsed_imports_and_selectors(self):
        for source, expected in [
                ('package main\n// falcone.HTTP falcone.Secret\nfunc Main(p any)(any,error){return p,nil}', (False, False)),
                ('package main\nimport "falcone.local/go-profile/bindings"\nfunc Main(p any)(any,error){return falcone.Secret("X")}', (False, True)),
                ('package main\nimport f "falcone.local/go-profile/bindings"\nfunc Main(p any)(any,error){return f.HTTP("GET","https://x",nil,nil)}', (True, False))]:
            for name in ('http-helper', 'secret-helper', 'capability-package'):
                (self.root / name).unlink(missing_ok=True)
            self.assertIsNone(self.check(source, complete=False))
            self.assertEqual(tuple((self.root / name).exists() for name in ('http-helper', 'secret-helper')), expected)
        result = self.check('package main\ntype Falcone struct{}\nfunc Main(p any)(any,error){return p,nil}', complete=False)
        self.assertEqual(result['code'], 'WASM-UNSUPPORTED-API')
        self.assertIn('reserved type name Falcone', result['message'])

    def test_syntax_and_entrypoint_use_the_parser_not_a_text_match(self):
        for source, code, line in [
                ('package main\nfunc Main(p int) (int,error) {\n return (\n}', 'SYNTAX_ERROR', 4),
                ('package main\n// func Main(p int) (int,error) {}', 'ENTRYPOINT_NOT_FOUND', 1),
                ('package other\nfunc Main(p int) (int,error) {return p,nil}', 'ENTRYPOINT_NOT_FOUND', 2),
                ('package main\nvar Main = func(p int)(int,error){return p,nil}', 'ENTRYPOINT_NOT_FOUND', 1),
                ('package main\nfunc Main(p int) int {return p}', 'ENTRYPOINT_NOT_FOUND', 2),
                ('package main\nfunc Main(p ...int)(int,error){return 1,nil}', 'ENTRYPOINT_NOT_FOUND', 2)]:
            result = self.check(source, complete=False)
            self.assertEqual((result['code'], result['line']), (code, line))
        for source in ['package main\nfunc Main(p int) (r int, err error) {return p,nil}',
                       'package main\nfunc Main([]string) ([]string,error) {return nil,nil}']:
            self.assertIsNone(self.check(source, complete=False))

    def test_tenant_source_cannot_bypass_the_wrappers_limits(self):
        for source in [
                'package main\nfunc Main(p any)(any,error){falconeEmit(nil);return nil,nil}',
                'package main\nfunc len[T any](p T) int { return 1 }\nfunc Main(p any)(any,error){return p,nil}',
                'package main\nvar falconeLines=0\nfunc Main(p any)(any,error){return p,nil}']:
            result = self.check(source, complete=False)
            self.assertEqual((result['code'], result['line']), ('WASM-UNSUPPORTED-API', 2))
        self.assertIsNone(self.check('package main\nfunc Main(p int)(int,error){len:=p;return len,nil}', complete=False))

    def test_ordinary_stdlib_and_text_are_allowed(self):
        self.assertIsNone(self.check('package main\nimport("fmt"; "sort"; "strings"; "encoding/json")\n'
                                     '// unsafe net plugin\nvar text = "//go:linkname x"'))
        self.assertIsNone(self.check('package main\nimport r "reflect"\nvar _ = r.TypeOf'))
        with patch.object(go_builder, 'TOOLS', self.root), self.assertRaises(builder.Rejected) as error:
            go_builder.analyze(builder, self.root, b'package main\n\xff', time.monotonic() + 30)
        self.assertEqual(error.exception.result['line'], 2)


@unittest.skipUnless(shutil.which('go'), 'needs Go for generated-wrapper unit tests')
class WrapperTests(unittest.TestCase):
    def test_generated_json_error_panic_and_bounded_log_sink(self):
        # Execute trusted glue natively with a log collector. Actual user stdout routing and
        # canonical ABI are exercised by the one-component image/real-engine regression.
        text = (REPOSITORY / 'worker/function-builder/wrapper.go.in').read_text()
        text = re.sub(r'//go:wasmimport[^\n]*\nfunc falconeLog[^\n]*\n', '', text)
        text = re.sub(r'func falconeEmit\(message \[\]byte\) \{.*?\n\}',
                      'var logs []string\nfunc falconeEmit(message []byte) { logs = append(logs, string(message)) }',
                      text, flags=re.S)
        tests = r'''
package main
import("encoding/json"; "errors"; "strings"; "testing")
func Main(p any) (any,error) {
 if m,ok:=p.(map[string]any); ok {
  switch m["mode"] {
  case "error": return nil,errors.New("bad input")
  case "panic": panic("panic input")
  case "nil-panic": panic(nil)
  case "long": panic(strings.Repeat("é",3000))
  case "lines": for i:=0;i<250;i++ { falconeWrite([]byte("y\n")) }; return 1,nil
  case "bytes": falconeWrite([]byte(strings.Repeat("é",10000))); return 2,nil
  case "tail": falconeWrite([]byte("a\nb")); return 3,nil
  }
 }
 return p,nil
}
func TestJSON(t *testing.T) {
 for _,input:=range []string{`null`,`true`,`42`,`"text"`,`[1,"x"]`,`{"v":2}`} {
  out,failed:=falconeInvoke([]byte(input)); if failed || string(out)!=input { t.Fatalf("%s: %s %v",input,out,failed) }
 }
 for _,tc:=range []struct{mode,message string}{{"error","bad input"},{"panic","panic input"},{"nil-panic","panic called with nil argument"},{"long",strings.Repeat("é",1024)}} {
  out,failed:=falconeInvoke([]byte(`{"mode":"`+tc.mode+`"}`)); if !failed || string(out)!=tc.message { t.Fatal(tc.mode,string(out),failed) }
 }

 out,failed:=falconeInvoke([]byte(`{"__ow_path":"/","__ow_body":"private","nested":{"__ow_keep":1},"n":9007199254740991}`))
 if failed || string(out)!=`{"n":9007199254740991,"nested":{"__ow_keep":1}}` { t.Fatal(string(out),failed) }
 _,failed=falconeInvoke([]byte(`{`));if !failed { t.Fatal("invalid JSON") }
 typed:=func(p []int)([]int,error){return p,nil}
 out,err:=falconeApply([]byte(`[1,2]`),typed);if err!=nil || string(out)!=`[1,2]` { t.Fatal(string(out),err) }
 _,err=falconeApply([]byte(`"wrong"`),typed);if err==nil { t.Fatal("type mismatch") }
 _,err=falconeApply([]byte(`null`),func(p any)(any,error){return make(chan int),nil});if err==nil { t.Fatal("non-JSON result") }
}
func TestLogs(t *testing.T) {
 for _,mode:=range []string{"lines","bytes","tail","lines"} {
  logs=nil
  out,failed:=falconeInvoke([]byte(`{"mode":"`+mode+`"}`));if failed || !json.Valid(out) { t.Fatal(string(out)) }
  switch mode {
  case "lines":if len(logs)!=201 || logs[199]!="y" || logs[200]!="Further log output omitted" { t.Fatal(len(logs)) }
  case "bytes":if len(logs)!=2 || logs[0]!=strings.Repeat("é",8192) || logs[1]!="Further log output omitted" { t.Fatal(len(logs)) }
  case "tail":if len(logs)!=2 || logs[0]!="a" || logs[1]!="b" { t.Fatal(logs) }
  }
 }
}
'''
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'go.mod').write_text('module wrappertest\n\ngo 1.20\n')
            (root / 'wrapper.go').write_text(text)
            (root / 'wrapper_test.go').write_text(tests)
            done = subprocess.run(['go', 'test', './...'], cwd=root, capture_output=True, text=True, timeout=60,
                                  env={**__import__('os').environ, 'GOTOOLCHAIN': 'local', 'GOPROXY': 'off', 'GOWORK': 'off'})
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)


if __name__ == '__main__':
    unittest.main()
