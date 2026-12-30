"""JavaScript and TypeScript build validation (issue #524). No user code runs on the host.

Tests that need the pinned esbuild and Node.js skip when the tools are not on this machine
(they are only in the builder image; FALCONE_TEST_ESBUILD and FALCONE_TEST_ACORN, the path of
acorn.mjs, point at local copies); the image regression suite (qualify.py) and the worker
engine test run the same cases against the real image in CI.
"""
import contextlib
import copy
import json
import os
from pathlib import Path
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
import install_js_tools
import js_builder
import toolchain

WRAPPER = Path(__file__).resolve().parents[1] / 'src/adapters/javascript/wrapper.mjs'
EXAMPLES = Path(__file__).resolve().parent / 'examples'


def tool(name, environment):
    for candidate in (js_builder.TOOLS / name, os.environ.get(environment)):
        if candidate and Path(candidate).exists():
            return str(candidate)
    return shutil.which(name)


ESBUILD = tool('esbuild', 'FALCONE_TEST_ESBUILD')
NODE = shutil.which('node')
ACORN = tool('js-tools/node_modules/acorn/dist/acorn.mjs', 'FALCONE_TEST_ACORN')


@contextlib.contextmanager
def tools():
    """The image's tool layout, linked to the tools found on this machine."""
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        for target, source in [('esbuild', ESBUILD), ('node/bin/node', NODE),
                               ('js-tools/node_modules/acorn/dist/acorn.mjs', ACORN)]:
            (root / target).parent.mkdir(parents=True, exist_ok=True)
            (root / target).symlink_to(Path(source).resolve())
        with patch.object(js_builder, 'TOOLS', root):
            yield


def request(root, language, source, **extra):
    suffix = js_builder.LANGUAGES[language]
    root.mkdir(exist_ok=True)
    (root / suffix).write_bytes(source)
    body = dict(version=1, language=language, sourceDigest=builder.digest(source))
    body.update(extra)
    (root / 'request.json').write_text(json.dumps(body))


CAPTURED_LOGS = [['info', 'log'], ['info', 'info'], ['warn', 'warn'], ['error', 'error'], ['debug', 'debug'],
                 ['info', 'global']]


class WrapperTests(unittest.TestCase):
    def test_wrapper_is_derived_from_the_adapter_wrapper_not_copied(self):
        original = WRAPPER.read_text()
        derived = js_builder.derive_wrapper(original, 'default')
        # The logging import moves to the console module, evaluated before the user module.
        self.assertIn("import { log } from 'falcone:host/logging@0.2.0';", js_builder.console_module(original))
        self.assertLess(derived.index('./falcone-console.mjs'), derived.index('./user.mjs'))
        # The existing adapter's handler, JSON decoding and WIT error mapping are all kept.
        for kept in ('export const handler = {',
                     "throw { tag: 'invalid-input', val: 'invalid JSON input' };",
                     'JSON.stringify(value)', "tag: 'failed'"):
            self.assertIn(kept, derived)
        # The legacy-only parts are replaced: no storage or context capability, no fixed message.
        for removed in ('legacy handler failed', 'invocation-context', 'falcone:host/storage', 'await main('):
            self.assertNotIn(removed, derived)
        self.assertIn('__falcone_user["default"]', derived)
        self.assertEqual(derived, js_builder.derive_wrapper(original, 'default'), 'deterministic')

    def test_an_entry_name_is_always_a_json_string_literal(self):
        derived = js_builder.derive_wrapper(WRAPPER.read_text(), 'main')
        self.assertIn('__falcone_user["main"]', derived)
        for name in ('', 'a-b', '1x', 'x"y', 'x y', 'é', '__proto__ '):
            self.assertIsNone(js_builder.NAME.fullmatch(name))

    def test_a_moved_anchor_fails_the_build_instead_of_silently_diverging(self):
        original = WRAPPER.read_text()
        for anchor in ("import { log } from", 'const storage = ', 'const console = Object.freeze({', 'async handle(bytes) {',
                       "legacy handler failed'", 'const value = await main('):
            with self.subTest(anchor=anchor), self.assertRaises(RuntimeError):
                js_builder.derive_wrapper(original.replace(anchor, anchor.upper(), 1), 'main')


class NodeLibraryTests(unittest.TestCase):
    def test_only_node_is_given_the_library_directory(self):
        command = js_builder.node_command()
        self.assertEqual(command, ['/usr/bin/env', 'LD_LIBRARY_PATH=' + str(js_builder.TOOLS / 'lib'),
                                   str(js_builder.TOOLS / 'node/bin/node')])
        here = Path(__file__).resolve().parent
        self.assertNotIn('LD_LIBRARY_PATH', (here / 'builder.py').read_text())
        self.assertNotIn('ENV LD_LIBRARY_PATH', (here / 'Dockerfile').read_text())


class WizerLauncherTests(unittest.TestCase):
    def test_wizer_gets_a_home_even_from_an_empty_environment(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "a 'quoted' path"
            root.mkdir()
            (root / 'wizer').write_text('#!/bin/sh\nprintf "%s|%s|%s" "$HOME" "$1" "$KEPT"\n')
            (root / 'launcher').write_text(install_js_tools.wizer_launcher(root / 'wizer'))
            for name in ('wizer', 'launcher'):
                (root / name).chmod(0o755)
            done = subprocess.run([root / 'launcher', 'a b'], env={'KEPT': 'yes'}, check=True,
                                  capture_output=True, text=True)
        self.assertEqual(done.stdout, '/tmp|a b|yes')


class DocumentationTests(unittest.TestCase):
    def test_the_documented_pool_entry_is_what_the_manifest_emits(self):
        here = Path(__file__).resolve().parent
        matrix = json.loads((here.parents[1] / 'docs/contracts/language-profile-matrix.json').read_text())
        entry = 'javascript@' + matrix['profiles']['javascript']['toolchainVersion']
        self.assertIn('interactive_profiles = ["python@1", "%s"]' % entry, (here / 'README.md').read_text())


class ComponentSizeTests(unittest.TestCase):
    def test_an_oversized_component_is_a_result_and_leaves_no_component(self):
        def run(command, deadline, cwd, capture=False, diagnose=None):
            if 'componentize' in command:
                with (cwd / 'raw.wasm').open('wb') as raw:
                    raw.truncate(builder.MAX_COMPONENT + 1)
            return '' if capture else None

        for language in ('javascript', 'typescript'):
            with self.subTest(language=language), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                request(root / 'in', language, b'export function main() {}')
                (root / 'out').mkdir()
                (root / 'out/component.wasm').write_bytes(b'stale')
                (root / 'image').mkdir()
                (root / 'image/wrapper.mjs').write_text(WRAPPER.read_text())
                for name in ('host.wit', 'clock.wit'):
                    (root / 'image' / name).write_text((WRAPPER.parents[3] / 'wit' / name).read_text())
                (root / 'image/owner-javascript.json').write_text(json.dumps(
                    {'evidence': {'javascriptBuildAllowance': {}}}))
                args = ['builder', 'build', '--language', language, '--in', str(root / 'in'),
                        '--out', str(root / 'out')]
                work = tempfile.TemporaryDirectory
                with patch.object(sys, 'argv', args), patch.object(builder, 'run', run), \
                        patch.object(js_builder, 'ROOT', root / 'image'), \
                        patch.object(builder, 'ROOT', root / 'image'), \
                        patch.object(js_builder, 'analyze', return_value='main'), \
                        patch.object(js_builder.tempfile, 'TemporaryDirectory',
                                     lambda **_: work(dir=directory)):
                    self.assertEqual(builder.main(), 0)
                result = json.loads((root / 'out/result.json').read_text())
                self.assertEqual((result['status'], result['code']), ('failed', 'COMPONENT_TOO_LARGE'))
                self.assertFalse((root / 'out/component.wasm').exists())


class RequestTests(unittest.TestCase):
    def run_build(self, language, source, **extra):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            request(root / 'in', language, source, **extra)
            args = ['builder', 'build', '--language', language, '--in', str(root / 'in'), '--out', str(root / 'out')]
            with patch.object(sys, 'argv', args), patch.object(builder, 'run') as run:
                self.assertEqual(builder.main(), 0)
                run.assert_not_called()
            self.assertFalse((root / 'out/component.wasm').exists())
            return json.loads((root / 'out/result.json').read_text())

    def test_request_mistakes_never_start_a_tool(self):
        source = b'export function main(p) { return p; }'
        for language in ('javascript', 'typescript'):
            with self.subTest(language=language):
                self.assertEqual(self.run_build(language, source, entrypoint='no-good')['code'],
                                 'ENTRYPOINT_NOT_FOUND')
                self.assertEqual(self.run_build(language, source, entrypoint=7)['code'], 'ENTRYPOINT_NOT_FOUND')
                self.assertEqual(self.run_build(language, source, environment={'API_KEY': 'b'})['code'],
                                 'SETTING_NOT_ALLOWED')
                self.assertEqual(self.run_build(language, source, sourceDigest='sha256:' + '0' * 64)['code'],
                                 'SOURCE_DIGEST_MISMATCH')
        self.assertEqual(self.run_build('javascript', b'\xff\xfe')['code'], 'SYNTAX_ERROR')

    def test_the_request_must_name_the_language_of_the_command(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            request(root / 'in', 'javascript', b'export function main() {}')
            args = ['builder', 'build', '--language', 'typescript', '--in', str(root / 'in'), '--out', str(root / 'out')]
            with patch.object(sys, 'argv', args), patch.object(builder, 'run') as run:
                self.assertEqual(builder.main(), 0)
                run.assert_not_called()
            self.assertEqual(json.loads((root / 'out/result.json').read_text())['code'], 'BUILD_FAILED')

    def test_other_languages_are_still_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            args = ['builder', 'build', '--language', 'go', '--in', str(root), '--out', str(root / 'out')]
            with patch.object(sys, 'argv', args):
                self.assertEqual(builder.main(), 0)
            self.assertEqual(json.loads((root / 'out/result.json').read_text())['code'], 'BUILD_FAILED')


class ToolchainIdentityTests(unittest.TestCase):
    ROOT = Path(__file__).resolve().parents[2]

    def setUp(self):
        self.matrix = json.loads((self.ROOT / 'docs/contracts/language-profile-matrix.json').read_text())
        self.versions = tomllib.loads(
            (self.ROOT / 'worker/qualification/javascript/versions.toml').read_text())
        self.allowance = self.matrix['profiles']['javascript']['evidence']['javascriptBuildAllowance']

    def test_the_owner_record_describes_this_toolchain(self):
        toolchain.check(self.matrix, self.versions, self.ROOT)
        compiler = dict(self.allowance['compiler'])
        self.assertEqual(compiler['kind'], 'toolchain')
        digest = compiler.pop('digest')
        self.assertEqual(digest, builder.digest(json.dumps(compiler, sort_keys=True,
                                                           separators=(',', ':')).encode()))

    def test_a_changed_tool_hash_is_refused(self):
        for table in ('jco', 'componentize_js', 'wasi_virt', 'node', 'esbuild', 'libatomic'):
            with self.subTest(table=table):
                versions = copy.deepcopy(self.versions)
                versions[table]['sha256'] = '0' * 64
                with self.assertRaisesRegex(SystemExit, 'toolchain identity'):
                    toolchain.check(self.matrix, versions, self.ROOT)
        self.allowance['compiler']['tools']['node']['sha256'] = '0' * 64
        with self.assertRaisesRegex(SystemExit, 'tools'):
            toolchain.check(self.matrix, self.versions, self.ROOT)

    def test_a_changed_recipe_file_is_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for path in toolchain.RECIPE:
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(self.ROOT / path, root / path)
            toolchain.check(self.matrix, self.versions, root)
            with (root / 'worker/src/adapters/javascript/wrapper.mjs').open('a') as wrapper:
                wrapper.write('\n')
            with self.assertRaisesRegex(SystemExit, 'recipeDigest'):
                toolchain.check(self.matrix, self.versions, root)

    def test_the_image_build_copies_and_checks_every_recipe_file(self):
        dockerfile = (self.ROOT / 'worker/function-builder/Dockerfile').read_text()
        copies = ' '.join(line for line in dockerfile.splitlines() if '/tmp/recipe/' in line and line.startswith('COPY'))
        for path in toolchain.RECIPE:
            self.assertIn(path, copies.split())
        self.assertIn('RUN python -I -B /tmp/recipe/worker/function-builder/toolchain.py ', dockerfile)

    def test_the_build_record_carries_the_identity(self):
        def run(command, deadline, cwd, capture=False, diagnose=None):
            if 'componentize' in command:
                (cwd / 'raw.wasm').write_bytes(b'component')
            return '' if capture else None

        inspection = SimpleNamespace(inspect_wit=lambda wit, allowance: dict(
            compatible=True, imports=allowance['imports']))
        for language in ('javascript', 'typescript'):
            with self.subTest(language=language), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                request(root / 'in', language, b'export function main() {}')
                (root / 'out').mkdir()
                (root / 'image').mkdir()
                (root / 'image/wrapper.mjs').write_text(WRAPPER.read_text())
                for name in ('host.wit', 'clock.wit'):
                    (root / 'image' / name).write_text((WRAPPER.parents[3] / 'wit' / name).read_text())
                (root / 'image/javascript-versions.toml').write_text('')
                (root / 'image/owner-javascript.json').write_text(json.dumps(self.matrix['profiles']['javascript']))
                args = ['builder', 'build', '--language', language, '--in', str(root / 'in'),
                        '--out', str(root / 'out')]
                work = tempfile.TemporaryDirectory
                with patch.object(sys, 'argv', args), patch.object(builder, 'run', run), \
                        patch.dict(sys.modules, component_metadata=inspection), \
                        patch.object(js_builder, 'ROOT', root / 'image'), \
                        patch.object(builder, 'ROOT', root / 'image'), \
                        patch.object(js_builder, 'analyze', return_value='main'), \
                        patch.object(js_builder.tempfile, 'TemporaryDirectory',
                                     lambda **_: work(dir=directory)):
                    self.assertEqual(builder.main(), 0)
                record = json.loads((root / 'out/result.json').read_text())['build']
                self.assertEqual(record['compiler'], self.allowance['compiler'])
                self.assertNotIn('compilerImage', record)


@unittest.skipUnless(ESBUILD and NODE and ACORN, 'needs the pinned tools from the builder image')
class SourceDiagnosticTests(unittest.TestCase):
    def analyze(self, language, source, entrypoint='main'):
        with tempfile.TemporaryDirectory() as directory, tools():
            try:
                return js_builder.analyze(builder, language, source, entrypoint, Path(directory),
                                          time.monotonic() + 100)
            except builder.Rejected as error:
                return error.result

    def test_each_user_mistake_has_its_code(self):
        js, ts = 'javascript', 'typescript'
        cases = [
            (js, b'export function main(p) {\n  return (;\n}\n', 'SYNTAX_ERROR', 2),
            (ts, b'export function main(p: number): number {\n  const x: = 1;\n  return x;\n}\n', 'SYNTAX_ERROR', 2),
            (js, b'\xff', 'SYNTAX_ERROR', 1),
            (js, b'export function other(p) {}', 'ENTRYPOINT_NOT_FOUND', None),
            (js, b'import fs from "node:fs";\nexport function main() { return fs; }', 'IMPORT_NOT_AVAILABLE', None),
            (js, b'import _ from "lodash";\nexport function main() { return _; }', 'IMPORT_NOT_AVAILABLE', None),
            (ts, b'import _ from "lodash";\nexport function main() { return 1; }', 'IMPORT_NOT_AVAILABLE', None),
            (js, b'import "./other.js";\nexport function main() {}', 'IMPORT_NOT_AVAILABLE', None),
            (js, b'export async function main() { return await import("node:os"); }', 'IMPORT_NOT_AVAILABLE', None),
            (js, b'export function main(p) { return eval(p.code); }', 'WASM-UNSUPPORTED-API', None),
            (js, b'export function main() { return new Function("return 1")(); }', 'WASM-UNSUPPORTED-API', None),
            (js, b'export function main() { return Function("return 1")(); }', 'WASM-UNSUPPORTED-API', None),
            (js, b'export function main() { return require("fs"); }', 'WASM-UNSUPPORTED-API', None),
            (ts, b'import fs = require("fs");\nexport function main() { return fs; }', 'WASM-UNSUPPORTED-API', None),
            (js, b'export async function main(p) { return await import(p.module); }', 'IMPORT_NOT_AVAILABLE', None),
            (ts, b'export async function main(p: any) { return import(`./${p.name}`); }', 'IMPORT_NOT_AVAILABLE', None),
            (js, b'export * from "lodash";\nexport function main() {}', 'IMPORT_NOT_AVAILABLE', None),
        ] + [(js, ('export function main(p) { ' + body + ' }').encode(), 'WASM-UNSUPPORTED-API', None) for body in (
            'return `v=${new Function("return 1")()}`;', 'return `${eval(p.code)}`;',
            'return globalThis.eval(p.code);', 'return globalThis["eval"](p.code);', 'return self.eval?.(p.code);',
            'return (0, eval)(p.code);', 'const e = eval; return e(p.code);', 'return new globalThis.Function("x")();',
            'return (0, Function)("return 1")();', 'return Function.call(null, "return 1")();',
            'const { eval: e } = globalThis; return e(p.code);', 'return globalThis.require("fs");',
            'if (p) { const require = 1; } return require("fs");')]
        for language, source, code, line in cases:
            with self.subTest(source=source):
                result = self.analyze(language, source)
                self.assertEqual(result['code'], code)
                self.assertEqual(result.get('line'), line)
                self.assertNotIn('esbuild', json.dumps(result))
        self.assertIn('node:fs', self.analyze(js, cases[4][1])['message'])
        self.assertIn('lodash', self.analyze(js, cases[5][1])['message'])
        computed = self.analyze(js, b'export function main(p) { return import(p.module); }')
        self.assertEqual(computed['message'], 'Module not available: computed import()')

    def test_valid_modules_choose_their_entry_point(self):
        for language, source, entrypoint, export in [
                ('javascript', b'export function main(p) { return p; }', 'main', 'main'),
                ('javascript', b'export default function (p) { return p; }', 'main', 'default'),
                ('javascript', b'export default async (p) => p;', 'main', 'default'),
                ('javascript', b'export const main = async (p) => p; export default 1;', 'main', 'main'),
                ('javascript', b'export function run(p) { return p; }', 'run', 'run'),
                ('typescript', b'interface P { a: number }\nexport function main(p: P): number { return p.a; }', 'main', 'main'),
                ('javascript', b'const text = "eval(1) new Function(2) require(3)";\n// eval(x)\nexport function main() { return text; }', 'main', 'main')] + [
                ('javascript', ('export function main(p) { ' + body + ' }').encode(), 'main', 'main') for body in (
                    'return "__falcone_denied_eval";', 'return "__falcone_denied_require";',
                    'return `eval(${p.x}) new Function()`;', 'return /eval\\(require\\(/.test(p.x);',
                    'return p.eval(p.require, p.Function);', 'return { eval: 1, require: 2, Function: 3 };',
                    'const require = x => x; return require(1);', 'return p instanceof Function;',
                    'return Function.prototype.toString.call(p);', 'return typeof require;',
                    'const self = p; return self.eval();', 'return ' + '1 + ' * 500 + '1;')]:
            with self.subTest(source=source):
                self.assertEqual(self.analyze(language, source, entrypoint), export)
        # A different entry point never falls back to the default export.
        self.assertEqual(self.analyze('javascript', b'export default function () {}', 'run')['code'],
                         'ENTRYPOINT_NOT_FOUND')

    def test_examples_pass_the_static_checks(self):
        self.assertEqual(self.analyze('javascript', (EXAMPLES / 'json-transform.js').read_bytes()), 'main')
        self.assertEqual(self.analyze('typescript', (EXAMPLES / 'json-transform.ts').read_bytes()), 'default')

    def test_typescript_is_not_type_checked(self):
        self.assertEqual(self.analyze('typescript', b'export function main(p: number): string { return p; }'), 'main')


@unittest.skipUnless(ESBUILD and NODE and ACORN, 'needs the pinned tools from the builder image')
class GeneratedModuleTests(unittest.TestCase):
    """Run the generated handler with a stub for the one allowed host interface."""

    def invoke(self, source, params, entrypoint='main', language='javascript'):
        with tempfile.TemporaryDirectory() as directory, tools():
            work = Path(directory)
            export = js_builder.analyze(builder, language, source, entrypoint, work, time.monotonic() + 100)
            generated = js_builder.derive_wrapper(WRAPPER.read_text(), export)
            (work / 'falcone-console.mjs').write_text(js_builder.console_module(WRAPPER.read_text()))
            (work / 'entry.mjs').write_text(generated)
            subprocess.run([ESBUILD, 'entry.mjs', '--bundle', '--platform=neutral', '--external:falcone:host/*',
                            '--outfile=bundle.mjs'] + js_builder.COMMON,
                           cwd=work, check=True, capture_output=True)
            text = (work / 'bundle.mjs').read_text().replace(
                'import { log } from "falcone:host/logging@0.2.0";',
                'const log = (level, message) => globalThis.__logs.push([level, message]);')
            self.assertNotIn('falcone:host', text)
            (work / 'bundle.mjs').write_text(text)
            driver = ('globalThis.__logs = []; const m = await import("./bundle.mjs"); let out;'
                      'try { out = {ok: new TextDecoder().decode(await m.handler.handle(new TextEncoder().encode('
                      + json.dumps(json.dumps(params)) + ')))}; } catch (e) { out = {err: e}; }'
                      'process.stdout.write(JSON.stringify({out, logs: globalThis.__logs}));')
            done = subprocess.run([NODE, '--input-type=module', '-e', driver], cwd=work, check=True,
                                  capture_output=True, text=True)
            return json.loads(done.stdout)

    def test_plain_main_json_transform_and_logs(self):
        result = self.invoke((EXAMPLES / 'json-transform.js').read_bytes(),
                             {'items': [{'name': 'widget', 'price': 3, 'quantity': 4},
                                        {'name': 'gadget', 'price': 5, 'quantity': 2}]})
        self.assertEqual(json.loads(result['out']['ok']), {'count': 2, 'total': 22, 'names': ['GADGET', 'WIDGET']})
        self.assertEqual(result['logs'], [['info', 'items 2']])

    def test_typescript_default_export_and_async(self):
        result = self.invoke((EXAMPLES / 'json-transform.ts').read_bytes(), {'items': []}, language='typescript')
        self.assertEqual(json.loads(result['out']['ok']), {'count': 0, 'total': 0, 'names': []})
        result = self.invoke(b'export async function main(p) { await null; return p.__ow_x ?? p.v; }',
                             {'v': 5, '__ow_x': None})
        self.assertEqual(result['out']['ok'], '5')

    def test_console_levels_and_formatting(self):
        result = self.invoke(b'export function main() { console.log("a", 1, {b: 2}, undefined); console.info("i");'
                             b' console.warn("w"); console.error("e"); console.debug("d"); return 1; }', {})
        self.assertEqual(result['logs'], [['info', 'a 1 {"b":2} undefined'], ['info', 'i'], ['warn', 'w'],
                                          ['error', 'e'], ['debug', 'd']])

    def test_console_captured_at_module_level_still_reaches_the_log_lines(self):
        result = self.invoke((EXAMPLES / 'captured-console.js').read_bytes(), {})
        self.assertEqual(result['out']['ok'], '1')
        self.assertEqual(result['logs'], CAPTURED_LOGS)

    def test_exception_becomes_name_and_message_of_at_most_2_kib(self):
        result = self.invoke(b'export function main() { throw new RangeError("bad"); }', {})
        self.assertEqual(result['out']['err'], {'tag': 'failed', 'val': 'RangeError: bad'})
        result = self.invoke('export function main() { throw new Error("é".repeat(3000)); }'.encode(), {})
        value = result['out']['err']['val']
        self.assertEqual(value, 'Error: ' + 'é' * 1020)
        self.assertLessEqual(len(value.encode()), 2048)
        result = self.invoke(b'export function main() { return undefined; }', {})
        self.assertEqual(result['out']['err']['val'], 'Error: invalid handler result')
        result = self.invoke(b'export const main = 3;', {})
        self.assertEqual(result['out']['err']['val'], 'TypeError: entry point is not a function')
        result = self.invoke(b'export function main() { throw "text"; }', {})
        self.assertEqual(result['out']['err']['val'], 'text')

    def test_log_ceilings_match_the_python_wrapper(self):
        result = self.invoke(b'export function main() { for (let i = 0; i < 250; i++) console.log("y"); return 1; }', {})
        self.assertEqual(result['logs'], [['info', 'y']] * 200 + [['info', 'Further log output omitted']])
        result = self.invoke('export function main() { console.log("é".repeat(10000)); return 1; }'.encode(), {})
        self.assertEqual(result['logs'], [['info', 'é' * 8192], ['info', 'Further log output omitted']])

    def test_bad_input_is_a_wit_invalid_input_error(self):
        with tempfile.TemporaryDirectory():
            result = self.invoke(b'export function main(p) { return p; }', 'not json at all')
            self.assertEqual(result['out']['ok'], '"not json at all"')



class HttpHelperTests(unittest.TestCase):
    @unittest.skipUnless(NODE, 'needs Node.js')
    def test_error_mapping_and_results(self):
        text = js_builder.HTTP_HELPER.split('\n', 1)[1]
        code = "let reply; const __falcone_request = () => { if (reply instanceof Error) throw reply; return reply; };\n" + text + '''
reply = {status: 200, headers: [{name: 'x', value: 'y'}], body: new Uint8Array([111, 107])};
if (falcone.http('GET', 'https://allowed.test/').status !== 200) throw new Error('status');
for (const [tag, code] of [['denied','HTTP_DENIED'], ['timeout','HTTP_TIMEOUT'],
                         ['limit-exceeded','HTTP_LIMIT'], ['cancelled','HTTP_FAILED']]) {
  reply = Object.assign(new Error('resolver certificate private address detail'), {payload: {tag}});
  try { falcone.http('GET', 'https://allowed.test/'); throw new Error('accepted'); }
  catch (error) { if (error.message !== code) throw error; }
}
'''
        subprocess.run([NODE, '--input-type=module', '-e', code], check=True, capture_output=True)

    @unittest.skipUnless(NODE and ACORN, 'needs the pinned Acorn from the builder image')
    def test_only_a_reference_to_the_global_helper_adds_http(self):
        cases = [
            ('export function main() { const {http} = falcone; return http(); }', True),
            ('export function main() { const f = falcone; return f.http(); }', True),
            ('export function main() { return globalThis.falcone.http(); }', True),
            ('export function main() { return falcone.http("GET", "https://allowed.test/"); }', True),
            ('export function main() { return falcone["http"]("GET", "https://allowed.test/"); }', True),
            ('// falcone.http\nexport function main() { return "falcone.http"; }', False),
            ('export function main(falcone) { return falcone.http(); }', False),
            ('const falcone = {http() {}}; export function main() { return falcone.http(); }', False),
        ]
        for source, expected in cases:
            with self.subTest(source=source), tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / 'source.mjs'
                path.write_text(source)
                found = json.loads(subprocess.check_output([NODE, str(js_builder.ROOT / 'check_source.mjs'),
                                                            ACORN, str(path), 'main']))
                self.assertEqual(found['httpHelper'], expected)


class SecretHelperTests(unittest.TestCase):
    @unittest.skipUnless(NODE, 'needs Node.js')
    def test_value_is_read_once_per_name_and_errors_are_sanitized(self):
        text = js_builder.falcone_helper(False, True).split('\n', 1)[1]
        code = """const reads = [];
const __falcone_get = name => {
  reads.push(name);
  if (name === 'OTHER') throw Object.assign(new Error('detail'), {payload: {tag: 'denied'}});
  if (name === 'BROKEN') throw new Error('internal detail');
  return 'value of ' + name;
};
""" + text + """
const got = [falcone.secret('A'), falcone.secret('A'), falcone.secret('B')];
if (got.join() !== 'value of A,value of A,value of B' || reads.join() !== 'A,B') throw new Error('reads');
for (const [name, code] of [['OTHER', 'SECRET_DENIED'], ['BROKEN', 'SECRET_FAILED']]) {
  let message = 'accepted';
  try { falcone.secret(name); } catch (error) { message = error.message; }
  if (message !== code) throw new Error(message);
}
if (falcone.http !== undefined) throw new Error('unused helper');
"""
        subprocess.run([NODE, '--input-type=module', '-e', code], check=True, capture_output=True)

    def test_both_helpers_share_one_frozen_global(self):
        both = js_builder.falcone_helper(True, True)
        self.assertEqual(both.count("defineProperty(globalThis, 'falcone'"), 1)
        self.assertIn(js_builder.HTTP_IMPORT, both)
        self.assertIn(js_builder.SECRET_IMPORT, both)
        self.assertNotIn('secrets', js_builder.HTTP_HELPER)
        self.assertEqual(js_builder.falcone_helper(False, False), '')

    @unittest.skipUnless(NODE and ACORN, 'needs the pinned Acorn from the builder image')
    def test_each_helper_is_selected_only_by_its_use(self):
        cases = [
            ('export function main() { return falcone.secret("A"); }', (False, True)),
            ('export function main() { const {secret} = falcone; return secret("A"); }', (False, True)),
            ('export function main() { return globalThis.falcone["secret"]("A"); }', (False, True)),
            ('export function main() { return falcone.http("GET", falcone.secret("A")); }', (True, True)),
            ('export function main() { const f = falcone; return f.secret("A"); }', (True, True)),
            ('export function main() { const f = falcone; return f.http(); }', (True, False)),
            ('export function main(falcone) { return falcone.secret("A"); }', (False, False)),
        ]
        for source, expected in cases:
            with self.subTest(source=source), tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / 'source.mjs'
                path.write_text(source)
                found = json.loads(subprocess.check_output([NODE, str(js_builder.ROOT / 'check_source.mjs'),
                                                            ACORN, str(path), 'main']))
                self.assertEqual((found['httpHelper'], found['secretHelper']), expected)


if __name__ == '__main__':
    unittest.main()
