"""Plain settings in every language (issue #548): one check, and values that stay data.

The generated sources are run with each language's own toolchain where this machine has it;
qualify.py builds real components with the image and the worker engine test reads them.
"""
import ast
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import builder
import dotnet_builder
import go_builder
import java_builder
import js_builder

WRAPPER = Path(__file__).resolve().parents[1] / 'src/adapters/javascript/wrapper.mjs'
SOURCES = {'python': ('source.py', 'main'), 'javascript': ('source.js', 'main'),
           'typescript': ('source.ts', 'main'), 'go': ('source.go', 'Main'),
           'java': ('Function.java', 'main'), 'dotnet': ('Function.cs', 'Main')}
# Quotes, escapes, line breaks, template and format syntax, non-ASCII, controls, and a text
# that javac would read as a quote if it were written as a unicode escape.
VALUES = {'GREETING': 'q"uote \' \\ back\nline\r\t ${HOME} `${x}` {0} %s é 🎉 \u2028 \\u0022 \\" */ \x01\x7f',
          'EMPTY_ONE': '', '__PROTO__': 'kept', '_9': '\\'}
# Issue #555: a lower-case name, two names that differ only in case, values of exactly 4 KiB
# (one of them of two-byte characters) and exactly 16 KiB of values together.
FULL = {'mode_x': 'lower', 'MODE_X': 'upper', 'BIG_1': 'a' * 4096, 'big_2': 'é' * 2048,
        'Big_3': 'c' * 4096, 'GREETING': 'g' * 4086}


def run(*command, cwd, env=None):
    return subprocess.run(command, cwd=cwd, env=env, capture_output=True, text=True, check=True,
                          timeout=120).stdout


def quoted(literal, values):
    return [(literal(name), literal(value)) for name, value in sorted(values.items())]


def hexes(values):
    return [value.encode().hex() for _, value in sorted(values.items())]


class SharedCheckTests(unittest.TestCase):
    def build(self, language, environment):
        name, entrypoint = SOURCES[language]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / name).write_bytes(b'x = 1')
            (root / 'request.json').write_text(json.dumps(dict(
                version=1, language=language, entrypoint=entrypoint,
                sourceDigest=builder.digest(b'x = 1'), environment=environment)))
            with patch.object(builder, 'run') as tool:
                builder.build(SimpleNamespace(input=root, out=root / 'out', language=language))
            tool.assert_not_called()
            self.assertFalse((root / 'out/component.wasm').exists())
            return json.loads((root / 'out/result.json').read_text())

    def test_every_language_refuses_the_same_names_and_sizes_alike(self):
        refused = [None, [], 'x', {'API_KEY': 'v'}, {'A_SECRET': 'v'}, {'PASSWORD': 'v'}, {'TOKEN': 'v'},
                   {'CREDENTIALS': 'v'}, {'api_key': 'v'}, {'Token_x': 'v'},
                   {'9': 'v'}, {'é': 'v'}, {'A-B': 'v'}, {'A=B': 'v'}, {'': 'v'}, {'A\n': 'v'},
                   {'A': 1}, {'A': None}, {'A': 'a\x00b'}, {'A': '\ud800'},
                   {'N%d' % index: '' for index in range(33)}, {'A': 'x' * 4097},
                   {**FULL, 'one_more': 'x'},
                   # Six bytes of JSON for each: the whole request is larger than 64 KiB.
                   {name: '\x01' * 4096 for name in ('a', 'b', 'c', 'd', 'e')}]
        for environment in refused:
            results = [self.build(language, environment) for language in SOURCES]
            with self.subTest(environment=repr(environment)[:60]):
                self.assertEqual(results[0]['code'], 'SETTING_NOT_ALLOWED')
                self.assertEqual(results, [results[0]] * len(SOURCES))

    def test_the_largest_settings_are_the_stated_sizes(self):
        sizes = [len(value.encode()) for value in FULL.values()]
        self.assertEqual((max(sizes), sum(sizes)), (4096, 16384))
        self.assertEqual(builder.settings({'environment': FULL})[0], FULL)

    def test_javascript_evidence_has_names_and_digest_only(self):
        for language in ('javascript', 'typescript'):
            name, entrypoint = SOURCES[language]
            with self.subTest(language=language), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / name).write_bytes(b'source')
                (root / 'request.json').write_text(json.dumps(dict(
                    version=1, language=language, sourceDigest=builder.digest(b'source'),
                    environment={'APP_NAME': 'plain-value'})))
                allowance = dict(engine='e', compiler={}, entryPoint='h')
                (root / 'owner-javascript.json').write_text(json.dumps(dict(
                    id='p', toolchainVersion='1', wasmtimeVersion='1', wasiVersion='none',
                    evidence=dict(javascriptBuildAllowance=allowance))))
                (root / 'javascript-versions.toml').write_text('fixture')
                temporary = tempfile.TemporaryDirectory
                with patch.object(js_builder, 'ROOT', root), patch.object(js_builder, 'analyze', return_value='main'), \
                        patch.object(js_builder, 'bundle', return_value=(b'c', 'w', [])) as bundle, \
                        patch.object(js_builder.tempfile, 'TemporaryDirectory',
                                     lambda **_: temporary(dir=directory)):
                    builder.build(SimpleNamespace(input=root, out=root / 'out', language=language))
                self.assertEqual(bundle.call_args.args[-1], {'APP_NAME': 'plain-value'})
                text = (root / 'out/result.json').read_text()
                self.assertNotIn('plain-value', text)
                self.assertEqual(json.loads(text)['build']['environment'],
                                 builder.settings({'environment': {'APP_NAME': 'plain-value'}})[1])


class GeneratedSourceTests(unittest.TestCase):
    def test_without_settings_no_file_is_generated(self):
        for write in (go_builder.write_settings, java_builder.write_settings, dotnet_builder.write_settings):
            with tempfile.TemporaryDirectory() as directory:
                write(Path(directory), {})
                self.assertEqual(os.listdir(directory), [])

    def test_every_language_carries_names_and_values_as_written(self):
        tree = ast.parse(builder.wrapper('main', False, FULL))
        updates = [ast.literal_eval(node.args[0]) for node in ast.walk(tree) if isinstance(node, ast.Call)
                   and ast.unparse(node.func) == 'os.environ.update']
        self.assertEqual(updates, [FULL, FULL])
        # JavaScript and TypeScript share the generated script.
        script = js_builder.settings_script(FULL)
        literal = script[script.index('JSON.parse(') + len('JSON.parse('):script.index(')) }),')]
        self.assertEqual(json.loads(json.loads(literal)), FULL)
        for module, file, line in [
                (go_builder, 'falconesettings/settings.go', 'os.Setenv(%s, %s)\n'),
                (java_builder, 'FalconeSettings.java', 'case %s: return %s;\n'),
                (dotnet_builder, 'FalconeSettings.cs', 'SetEnvironmentVariable(%s, %s);\n')]:
            with self.subTest(file=file), tempfile.TemporaryDirectory() as directory:
                module.write_settings(Path(directory), FULL)
                text = (Path(directory) / file).read_text(encoding='utf-8')
                for pair in quoted(module.literal, FULL):
                    self.assertEqual(text.count(line % pair), 1)

    def test_javascript_gets_process_and_java_does_not(self):
        template = WRAPPER.read_text()
        java = js_builder.console_module(template)
        self.assertNotIn("'process'", java)
        self.assertIn("'process'", js_builder.console_module(template, {}))
        self.assertTrue(js_builder.settings_script(VALUES).isascii())

    @unittest.skipUnless(shutil.which('node'), 'needs Node.js')
    def test_javascript_values_arrive_unchanged(self):
        for values in (VALUES, FULL, {}):
            program = ('const vm = require("node:vm"); const context = vm.createContext({});\n'
                       'vm.runInContext(%s, context);\n'
                       'console.log(vm.runInContext("JSON.stringify([Object.keys(process), process.env, '
                       'process.env.NOPE === undefined])", context));\n'
                       % json.dumps(js_builder.settings_script(values)))
            with tempfile.TemporaryDirectory() as directory:
                output = json.loads(run('node', '-e', program, cwd=directory))
            self.assertEqual(output, [['env'], values, True])

    @unittest.skipUnless(shutil.which('go'), 'needs Go')
    def test_go_values_arrive_before_package_variables(self):
        for values in (VALUES, FULL):
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / 'go.mod').write_text('module falcone.local/function\n\ngo 1.20\n')
                go_builder.write_settings(root, values)
                (root / 'main.go').write_text(
                    'package main\nimport ("fmt"; "os")\nvar early = os.Getenv("GREETING")\nfunc main() {\n'
                    + ''.join(' fmt.Printf("%%x\\n", os.Getenv(%s))\n' % go_builder.literal(name)
                              for name in sorted(values))
                    + ' _, found := os.LookupEnv("NOPE")\n fmt.Println(found, early == os.Getenv("GREETING"))\n}\n')
                output = run('go', 'run', '.', cwd=root,
                             env={**os.environ, 'GOTOOLCHAIN': 'local', 'GOPROXY': 'off', 'GOWORK': 'off'})
            self.assertEqual(output.split('\n')[:-1], hexes(values) + ['false true'])

    @unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'needs a JDK')
    def test_java_values_arrive_unchanged(self):
        for values in (VALUES, FULL):
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                java_builder.write_settings(root, values)
                (root / 'Main.java').write_text(
                    'import java.nio.charset.StandardCharsets;\nimport java.util.HexFormat;\n'
                    'public class Main {\n public static void main(String[] args) {\n'
                    + ''.join('  System.out.println(HexFormat.of().formatHex(FalconeSettings.get(%s)'
                              '.getBytes(StandardCharsets.UTF_8)));\n' % java_builder.literal(name)
                              for name in sorted(values))
                    + '  System.out.println(FalconeSettings.get("NOPE"));\n }\n}\n')
                run('javac', '-encoding', 'UTF-8', 'Main.java', 'FalconeSettings.java', cwd=root)
                output = run('java', '-cp', '.', 'Main', cwd=root)
            self.assertEqual(output.split('\n')[:-1], hexes(values) + ['null'])

    @unittest.skipUnless(os.environ.get('FS_DOTNET_TOOLS'), 'requires installed pinned tools: FS_DOTNET_TOOLS')
    def test_dotnet_values_arrive_before_static_fields_in_a_strict_library(self):
        dotnet = str(Path(os.environ['FS_DOTNET_TOOLS']) / 'dotnet/dotnet')
        project = ('<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><OutputType>{}</OutputType>'
                   '<TargetFramework>net10.0</TargetFramework><Nullable>enable</Nullable>'
                   '<TreatWarningsAsErrors>true</TreatWarningsAsErrors></PropertyGroup></Project>')
        for values in (VALUES, FULL):
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                dotnet_builder.write_settings(root, values)
                (root / 'Function.cs').write_text(
                    'using System;\npublic static class Function {\n'
                    ' static readonly string? Early = Environment.GetEnvironmentVariable("GREETING");\n'
                    ' public static void Main() {\n'
                    + ''.join('  Console.WriteLine(Convert.ToHexString(System.Text.Encoding.UTF8.GetBytes('
                              'Environment.GetEnvironmentVariable(%s)!)).ToLowerInvariant());\n'
                              % dotnet_builder.literal(name) for name in sorted(values))
                    + '  Console.WriteLine($"{Environment.GetEnvironmentVariable("NOPE") is null} '
                      '{Early is not null}");\n }\n}\n')
                env = {'PATH': '/usr/bin:/bin', 'HOME': directory, 'DOTNET_CLI_TELEMETRY_OPTOUT': '1',
                       'DOTNET_SYSTEM_GLOBALIZATION_INVARIANT': '1', 'DOTNET_NOLOGO': '1'}
                # The builder compiles a library, where analyzers are stricter than in a program.
                for kind in ('Library', 'Exe'):
                    (root / 'p.csproj').write_text(project.format(kind))
                    run(dotnet, 'build', 'p.csproj', '--disable-build-servers', '-m:1', cwd=root, env=env)
                output = run(dotnet, 'bin/Debug/net10.0/p.dll', cwd=root, env=env)
            self.assertEqual(output.split('\n')[:-1], hexes(values) + ['True True'])


if __name__ == '__main__':
    unittest.main()
