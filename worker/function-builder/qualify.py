#!/usr/bin/env python3
"""Run the actual image with Docker's network disabled and a read-only root.

Outputs cases.json and components for the worker engine integration test.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import time

import cluster_backend
import java_builder
import go_builder

ROOT = Path(__file__).resolve().parents[2]


def clock_cases(build, cases):
    """The current time (issue #562): one probe per language, `examples/clock.*`. Its readings
    are checked against the host's clock by the worker test, not against a fixed result."""
    examples = ROOT / 'worker/function-builder/examples'
    for language, suffix, entrypoint in [
            ('python', 'py', 'main'), ('javascript', 'js', 'main'), ('typescript', 'ts', 'main'),
            ('go', 'go', 'Main'), ('java', 'java', 'main'), ('dotnet', 'cs', 'Main')]:
        name = 'clock-' + language
        result = build((examples / ('clock.' + suffix)).read_bytes(), name, language=language, entrypoint=entrypoint)
        if language == 'python':
            assert result['componentSize'] <= 18 * 1024 * 1024 - 256 * 1024, 'Python clock needs 256 KiB headroom'
        cases.append(dict(language=language, component=name + '.wasm', clock=True))


def java_cases(build, examples, owner, cases):
    """Java (issue #532): one component with many inputs, then the refusals (no TeaVM run)."""
    source = (examples / 'json-transform.java').read_bytes()
    java = build(source, 'java-json-transform', language='java')
    assert java['build']['compiler'] == owner['profiles']['java']['evidence']['javaBuildAllowance']['compiler']
    assert java['build']['javascriptProfile'] == 'javascript-wasi-v1'
    assert java['componentSize'] <= 18 * 1024 * 1024
    order = {'items': [{'name': 'widget', 'price': 3, 'quantity': 4}, {'name': 'gadget', 'price': 5, 'quantity': 2}]}
    transformed = dict(expected={'count': 2, 'total': 22, 'names': ['GADGET', 'WIDGET']}, logs=['items 2'])
    echoed = {'text': 'é "quoted" \\ \n', 'list': [1, 2.5, -3, True, False, None], 'empty': {}}
    prefix = 'java.lang.IllegalStateException: '
    for params, outcome in [
            (order, transformed),
            (order, transformed),
            ({'mode': 'echo', 'value': echoed}, dict(expected=echoed, logs=[])),
            ({'mode': 'error'}, dict(error='java.lang.IllegalArgumentException: bad input', logs=['before error'])),
            ({'mode': 'long-error'}, dict(error=prefix + 'é' * ((2048 - len(prefix)) // 2), logs=[])),
            ({'mode': 'log-lines'}, dict(expected=1, logs=['y'] * 200 + ['Further log output omitted'])),
            ({'mode': 'log-bytes'}, dict(expected=2, logs=['é' * 8192, 'Further log output omitted'])),
            ({'mode': 'prints'}, dict(expected=3, logs=['headtail', 'error stream', '3 end'])),
            ({'mode': 'saved'}, dict(expected=4, logs=['saved out', 'saved err'])),
            ({'mode': 'saved'}, dict(expected=4, logs=['saved out', 'saved err'])),
            (order, transformed)]:
        cases.append(dict(language='java', component='java-json-transform.wasm', input=params, **outcome))
    start = 'import java.util.Map;\npublic class Function {\n public static Object main(Map<String, Object> p) {\n  '
    end = '\n  return 1;\n }\n}\n'
    for name, statement, code, named in [
            ('java-syntax', 'int x = ;', 'SYNTAX_ERROR', ''),
            ('java-type', 'int x = "wrong";', 'SYNTAX_ERROR', ''),
            ('java-missing', 'new java.util.StringJoiner(",");', 'IMPORT_NOT_AVAILABLE', 'java.util.StringJoiner'),
            ('java-library', 'org.teavm.jso.JSBody x = null;', 'IMPORT_NOT_AVAILABLE', ''),
            ('java-thread', 'new Thread(() -> {}).start();', 'WASM-UNSUPPORTED-API', 'java.lang.Thread'),
            ('java-file', 'new java.io.File("/etc/passwd").exists();', 'WASM-UNSUPPORTED-API', 'java.io.File'),
            ('java-socket', 'java.net.Socket s = null;', 'WASM-UNSUPPORTED-API', 'java.net.Socket'),
            ('java-reflection', 'p.getClass().getMethods();', 'WASM-UNSUPPORTED-API', 'Reflection'),
            ('java-process', 'new ProcessBuilder("sh");', 'WASM-PROCESS-SPAWN', 'ProcessBuilder'),
            ('java-load', 'System.loadLibrary("x");', 'WASM-NATIVE-LIBRARY', 'loadLibrary')]:
        result = build((start + statement + end).encode(), name, code, language='java')
        assert result['line'] == 4 and named in result['message'], (name, result)
    result = build(b'public class Function {\n static native int f();\n}\n', 'java-native', 'WASM-NATIVE-LIBRARY',
                   language='java')
    assert result['line'] == 2, result
    build(b'public class Function {}\n', 'java-entrypoint', 'ENTRYPOINT_NOT_FOUND', language='java')
    # A real oversize component: String.format's locale data plus about 1 MiB of distinct literals.
    literals = ''.join(' static String s%d() { return "%05d%s"; }\n' % (i, i, 'é' * 30000) for i in range(17))
    calls = ', '.join('s%d()' % i for i in range(17))
    build(('import java.util.Map;\npublic class Function {\n' + literals
           + ' public static Object main(Map<String, Object> p) {\n  System.out.println(String.format("%.2f", 1.5));\n'
           + '  return java.util.List.of(' + calls + ');\n }\n}\n').encode(),
          'java-large', 'COMPONENT_TOO_LARGE', language='java')


def dotnet_cases(build, examples, owner, cases):
    """One NativeAOT component; negative cases stop at Roslyn before NativeAOT."""
    result = build((examples / 'json-transform.cs').read_bytes(), 'dotnet-json-transform',
                   language='dotnet', entrypoint='Main')
    allowance = owner['profiles']['dotnet']['evidence']['dotnetBuildAllowance']
    assert result['build']['compiler'] == allowance['compiler']
    assert result['manifest']['budgets']['fuel'] == 500_000_000
    assert set(result['manifest']['imports']) <= set(allowance['imports']), result
    order = {'items': [{'name': 'widget', 'price': 3, 'quantity': 4}, {'name': 'gadget', 'price': 5, 'quantity': 2}]}
    transformed = dict(expected={'count': 2, 'total': 22, 'names': ['GADGET', 'WIDGET']}, logs=['items 2'])
    prefix = 'InvalidOperationException: '
    for params, outcome in [
            (order, transformed), (order, transformed),
            ({'mode': 'error'}, dict(error='ArgumentException: bad input', logs=['before error'])),
            ({'mode': 'long-error'}, dict(error=prefix + 'é' * ((2048 - len(prefix)) // 2), logs=[])),
            ({'mode': 'log-lines'}, dict(expected=1, logs=['y'] * 200 + ['Further log output omitted'])),
            ({'mode': 'log-bytes'}, dict(expected=2, logs=['é' * 8192, 'Further log output omitted'])),
            ({'mode': 'prints'}, dict(expected=3, logs=['headtail', 'error stream'])),
            ({'mode': 'echo', 'value': {'text': 'é', 'empty': None}}, dict(expected={'text': 'é', 'empty': None}, logs=[])),
            (order, transformed)]:
        cases.append(dict(language='dotnet', component='dotnet-json-transform.wasm',
                          fuel=result['manifest']['budgets']['fuel'], input=params, **outcome))
    start = 'using System;\nusing System.Text.Json.Nodes;\npublic static class Function {\n public static JsonNode? Main(JsonObject p) {\n  '
    end = '\n  return p;\n }\n}\n'
    for name, statement, code in [
            ('syntax', 'int x = ;', 'SYNTAX_ERROR'), ('type', 'int x = "wrong";', 'SYNTAX_ERROR'),
            ('unsafe', 'unsafe { int* p0 = null; }', 'WASM-NATIVE-LIBRARY'),
            ('process', 'System.Diagnostics.Process.Start("sh");', 'WASM-PROCESS-SPAWN'),
            ('net', 'new System.Net.Http.HttpClient();', 'WASM-UNSUPPORTED-API'),
            ('files', 'System.IO.File.ReadAllText("x");', 'WASM-UNSUPPORTED-API'),
            ('thread', 'System.Threading.Thread.Sleep(1);', 'WASM-UNSUPPORTED-API'),
            ('task', 'System.Threading.Tasks.Task.Run(() => 1);', 'WASM-UNSUPPORTED-API'),
            ('delay', 'System.Threading.Tasks.Task.Delay(1);', 'WASM-UNSUPPORTED-API'),
            ('semaphore-wait', 'new System.Threading.SemaphoreSlim(0).Wait(5);', 'WASM-UNSUPPORTED-API'),
            ('cancellation-timeout', 'new System.Threading.CancellationTokenSource(1000);', 'WASM-UNSUPPORTED-API'),
            ('periodic-timer', 'new System.Threading.PeriodicTimer(TimeSpan.FromSeconds(1));', 'WASM-UNSUPPORTED-API'),
            ('emit', 'new System.Reflection.Emit.DynamicMethod("x", null, null);', 'WASM-UNSUPPORTED-API')]:
        result = build((start + statement + end).encode(), 'dotnet-' + name, code, language='dotnet', entrypoint='Main')
        assert result['line'] == 5, (name, result)
    result = build(('#if NET\n' + start + 'System.Threading.Thread.Sleep(1);' + end + '#endif\n').encode(),
                   'dotnet-conditional', 'WASM-UNSUPPORTED-API', language='dotnet', entrypoint='Main')
    assert result['line'] == 1, result
    for attribute in ['DllImport', 'LibraryImport']:
        source = 'using System.Runtime.InteropServices;\npublic static class Function {\n [' + attribute + '("x")]\n public static extern int F();\n}'
        result = build(source.encode(), 'dotnet-' + attribute, 'WASM-NATIVE-LIBRARY', language='dotnet', entrypoint='Main')
        assert result['line'] == 3, result
    result = build(('#r "bad"\n' + start + end).encode(), 'dotnet-reference', 'WASM-PACKAGE-NOT-IN-CATALOGUE',
                   language='dotnet', entrypoint='Main')
    assert result['line'] == 1, result


def settings_name_cases(build, cases):
    """Falcone's setting rules (issue #555): GREETING and mode_x, a name that differs from it only
    in case, a value of 4 KiB and 16 KiB of values together."""
    values = {'GREETING': 'hello', 'mode_x': 'fast', 'MODE_X': 'slow',
              'fill_1': 'a' * 4096, 'fill_2': 'b' * 4096, 'fill_3': 'c' * 4096, 'fill_4': 'd' * 4083}
    assert sum(len(value) for value in values.values()) == 16 * 1024
    digest = 'sha256:' + hashlib.sha256(json.dumps(values, sort_keys=True, ensure_ascii=False,
                                                   separators=(',', ':')).encode()).hexdigest()
    # The large values come back as lengths: returning thousands of bytes costs a Java Function
    # more fuel than its manifest budget.
    read = ('GREETING', 'mode_x', 'MODE_X')
    expected = {name: value if name in read else len(value) for name, value in values.items()}
    def pairs(template, length):
        return ', '.join(template.format(name, '' if name in read else length) for name in values)
    script = 'export function main() {{ return {{{}}}; }}\n'.format(pairs('{0}: process.env.{0}{1}', '.length'))
    sources = {
        'python': ('main', 'import os\ndef main(p): return {{{}}}\n'.format(
            ', '.join(('"{0}": os.environ["{0}"]' if name in read else '"{0}": len(os.environ["{0}"])').format(name)
                      for name in values))),
        'javascript': ('main', script),
        'typescript': ('main', 'declare const process: {env: Record<string, string | undefined>};\n' + script),
        'go': ('Main', 'package main\nimport "os"\nfunc Main(p any) (map[string]any, error) {{\n'
                       ' return map[string]any{{{}}}, nil\n}}\n'.format(
                   ', '.join(('"{0}": os.Getenv("{0}")' if name in read else '"{0}": len(os.Getenv("{0}"))').format(name)
                             for name in values))),
        'java': ('main', 'import java.util.Map;\npublic class Function {{\n'
                         ' public static Object main(Map<String, Object> p) {{\n'
                         '  return Map.of({});\n }}\n}}\n'.format(pairs('"{0}", System.getenv("{0}"){1}', '.length()'))),
        'dotnet': ('Main', 'using System;\nusing System.Text.Json.Nodes;\npublic static class Function {{\n'
                           ' public static JsonNode? Main(JsonObject p) => new JsonObject {{ {} }};\n}}\n'.format(
                               pairs('["{0}"] = Environment.GetEnvironmentVariable("{0}"){1}', '!.Length'))),
    }
    for language, (entrypoint, source) in sources.items():
        name = 'settings-names-' + language
        result = build(source.encode(), name, language=language, entrypoint=entrypoint, environment=values)
        assert result['build']['environment'] == dict(names=sorted(values), digest=digest), (name, result)
        case = dict(language=language, component=name + '.wasm', input={}, logs=[], expected=expected)
        if language == 'dotnet':
            case['fuel'] = 500_000_000
        cases.extend([case, case])


def settings_cases(build, cases):
    """Plain settings (issue #548): two values per language, an unset name, and one refusal."""
    values = {'GREETING': 'q"uote \' \\ \n\r\t ${HOME} `${x}` é 🎉 \u2028 \\u0022', 'EMPTY_ONE': ''}
    digest = 'sha256:' + hashlib.sha256(json.dumps(values, sort_keys=True, ensure_ascii=False,
                                                   separators=(',', ':')).encode()).hexdigest()
    script = (b'const early = process.env.GREETING;\nexport function main() { return {greeting: early, '
              b'empty: process.env.EMPTY_ONE, unset: process.env.NOPE === undefined}; }\n')
    sources = {
        'javascript': ('main', script),
        'typescript': ('main', b'declare const process: {env: Record<string, string | undefined>};\n' + script),
        'go': ('Main', b'package main\nimport "os"\nvar early = os.Getenv("GREETING")\n'
                       b'func Main(p any) (map[string]any, error) {\n _, found := os.LookupEnv("NOPE")\n'
                       b' return map[string]any{"greeting": early, "empty": os.Getenv("EMPTY_ONE"), "unset": !found}, nil\n}\n'),
        'java': ('main', b'import java.util.Map;\npublic class Function {\n'
                         b' static final String EARLY = System.getenv("GREETING");\n'
                         b' public static Object main(Map<String, Object> p) {\n'
                         b'  return Map.of("greeting", EARLY, "empty", System.getenv("EMPTY_ONE"), '
                         b'"unset", System.getenv("NOPE") == null);\n }\n}\n'),
        'dotnet': ('Main', b'using System;\nusing System.Text.Json.Nodes;\npublic static class Function {\n'
                           b' static readonly string? Early = Environment.GetEnvironmentVariable("GREETING");\n'
                           b' public static JsonNode? Main(JsonObject p) => new JsonObject {\n'
                           b'  ["greeting"] = Early, ["empty"] = Environment.GetEnvironmentVariable("EMPTY_ONE"),\n'
                           b'  ["unset"] = Environment.GetEnvironmentVariable("NOPE") is null };\n}\n'),
    }
    for language, (entrypoint, source) in sources.items():
        name = 'settings-' + language
        result = build(source, name, language=language, entrypoint=entrypoint, environment=values)
        assert result['build']['environment'] == dict(names=sorted(values), digest=digest), (name, result)
        assert 'uote' not in json.dumps(result), name
        # The settings add nothing to what the same source imports without them.
        plain = build(source, name + '-without', language=language, entrypoint=entrypoint)
        imports = result['manifest']['imports']
        assert sorted(imports) == sorted(plain['manifest']['imports']), (name, imports)
        assert not any(item.startswith('wasi:cli/') for item in imports), (name, imports)
        case = dict(language=language, component=name + '.wasm', input={}, logs=[],
                    expected=dict(greeting=values['GREETING'], empty='', unset=True))
        if language == 'dotnet':
            case['fuel'] = 500_000_000
        cases.extend([case, case])
        build(source, name + '-refused', 'SETTING_NOT_ALLOWED', language=language, entrypoint=entrypoint,
              environment={'API_KEY': 'refused'})



def capability_cases(build, cases):
    examples = ROOT / 'worker/function-builder/examples'
    for language, file, entrypoint, plain in [
        ('go', 'capabilities.go', 'Main', b'package main\nfunc Main(p any) (int,error) { return 42,nil }'),
        ('java', 'Capabilities.java', 'main', b'import java.util.Map; public class Function { public static Object main(Map<String,Object> p) { return 42; } }'),
        ('dotnet', 'capabilities.cs', 'Main', b'using System.Text.Json.Nodes; public static class Function { public static JsonNode? Main(JsonObject p) => JsonValue.Create(42); }'),
    ]:
        name = language + '-capabilities'
        started = time.monotonic()
        result = build((examples / file).read_bytes(), name, language=language, entrypoint=entrypoint)
        seconds = time.monotonic() - started
        baseline_started = time.monotonic()
        baseline = build(plain, name + '-plain', language=language, entrypoint=entrypoint)
        baseline_seconds = time.monotonic() - baseline_started
        owner = json.loads((ROOT / 'docs/contracts/language-profile-matrix.json').read_text())
        allowance = owner['profiles'][language]['evidence'][language + 'BuildAllowance']
        # Native toolchains omit unused declarations even in the legacy broad world.
        assert sorted(baseline['manifest']['imports']) == sorted(allowance['imports' if language == 'java' else 'sourceImports'])
        assert result['manifest']['budgets']['maxHostCalls'] == 1060
        common = dict(language=language, component=name + '.wasm', logs=[], httpHelper=True, secretHelper=True,
                      capabilities=True, fuel=result['manifest']['budgets']['fuel'])
        for path, expected in [
            ('text', dict(status=302, headers={'location':'https://ungranted.test/', 'x-test':'yes', 'content-length':'5'}, body=list('café'.encode()), text='café')),
            ('binary', dict(status=200, headers={'x-test':'yes', 'content-length':'4'}, body=[0,255,195,169], text='\0\ufffdé')),
            ('denied', dict(error='HTTP_DENIED')), ('timeout', dict(error='HTTP_TIMEOUT')),
            ('limit', dict(error='HTTP_LIMIT')), ('failed', dict(error='HTTP_FAILED')),
        ]:
            cases.append(dict(common, input=dict(url=('https://ungranted.test/' if path == 'denied' else 'https://allowed.test/' + path), repeat='21' if path == 'limit' else '1'), expected=expected))
        for mode, checksum in [('text', 11927552), ('binary', 8355840)]:
            expected = dict(status=200, length=65536, sum=checksum, headerCount=32)
            if language == 'java':
                del expected['sum']
                expected.update(first=195 if mode == 'text' else 0, last=169 if mode == 'text' else 255)
            cases.append(dict(common, input=dict(url='https://allowed.test/large-' + mode, large=mode), expected=expected))
        if language == 'java':
            # Leave room for the 32 headers inside the host's 1 MiB aggregate limit.
            cases.append(dict(common, input=dict(url='https://allowed.test/large-binary-max', large='binary'),
                              expected=dict(status=200, length=1047000, first=0, last=215, headerCount=32)))
        for name_, expected in [('GREETING', dict(secret='café')), ('MISSING', dict(error='SECRET_DENIED'))]:
            cases.append(dict(common, input={'secret':name_}, expected=expected))
        cases.append(dict(language=language, component=name + '-plain.wasm', input={}, expected=42, logs=[],
                          fuel=baseline['manifest']['budgets']['fuel']))
        # The result records bytes and wall time; qualification writes it beside the component.
        result['measurement'] = dict(seconds=round(seconds, 2), plainSeconds=round(baseline_seconds, 2), buildGrowthSeconds=round(seconds-baseline_seconds, 2), componentBytes=result['componentSize'], plainComponentBytes=baseline['componentSize'], componentGrowthBytes=result['componentSize'] - baseline['componentSize'])
        build.measurements[language] = result['measurement']

def qualify(image, destination, backend="docker", settings_only=False, overlay=None, clock_only=False, capabilities_only=False):
    if backend == "cluster":
        import os
        if os.environ.get("FS_TEST_CLUSTER") != "1":
            print("SKIP: cluster builder qualification requires FS_TEST_CLUSTER=1")
            return
    destination.mkdir(parents=True, exist_ok=True)
    cases = []
    def build(source, name, expected_code=None, entrypoint='main', digest_override=None, environment=None, language='python'):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            root.chmod(0o755)
            inputs, output = root / 'in', root / 'out'
            inputs.mkdir(mode=0o755)
            output.mkdir(mode=0o777)
            output.chmod(0o777)
            inputs.joinpath({'python': 'source.py', 'javascript': 'source.js', 'typescript': 'source.ts', 'go': 'source.go', 'java': 'Function.java', 'dotnet': 'Function.cs'}[language]).write_bytes(source)
            inputs.joinpath('request.json').write_text(json.dumps(dict(version=1, language=language,
                environment=environment or {}, entrypoint=entrypoint, sourceDigest=digest_override or 'sha256:' + hashlib.sha256(source).hexdigest())))
            if backend == 'cluster':
                cluster_backend.build(image, inputs, output, language, overlay)
            else:
                mounted = [argument for file in (cluster_backend.OVERLAY if overlay else ())
                           for argument in ('-v', str(overlay / file) + ':/opt/function-builder/' + file + ':ro')]
                invocation = [image, 'build', '--language', language, '--in', '/in', '--out', '/out']
                if overlay:
                    owner = json.loads((ROOT / 'docs/contracts/language-profile-matrix.json').read_text())
                    for owner_language in ('go', 'java', 'dotnet', 'javascript'):
                        file = root / ('owner-' + owner_language + '.json')
                        file.write_text(json.dumps(owner['profiles'][owner_language]))
                        mounted.extend(['-v', str(file) + ':/opt/function-builder/' + file.name + ':ro'])
                    invocation = ['--entrypoint', '/bin/sh', image, '-c',
                                  'python -I -B /opt/function-builder/prepare_overlay.py && '
                                  'python -I -B /work/overlay/builder.py build --language ' + language + ' --in /in --out /out']
                subprocess.run(['docker', 'run', '--rm', '--platform', 'linux/amd64', '--network', 'none',
                                '--read-only', '--cap-drop', 'ALL', '--security-opt', 'no-new-privileges',
                                '--pids-limit', '128', '--memory', '4g', '--cpus', '2',
                                '--tmpfs', '/tmp:rw,mode=1777,size=768m',
                                '--tmpfs', '/work:rw,exec,mode=1777,size=2g',
                                '-e', 'FS_BUILDER_DIAGNOSTICS=1',
                                '-v', str(inputs) + ':/in:ro', '-v', str(output) + ':/out', *mounted, *invocation],
                               check=True, timeout=330)
            result = json.loads(output.joinpath('result.json').read_text())
            destination.joinpath(name + '.json').write_text(json.dumps(result, indent=2) + '\n')
            if language == 'dotnet':
                destination.joinpath(name + '.cs').write_bytes(source)
            if expected_code:
                assert result['status'] == 'failed', (name, result)
                assert result['code'] == expected_code, (name, result)
                assert not output.joinpath('component.wasm').exists()
                return result
            assert result['status'] == 'succeeded', (name, result)
            data = output.joinpath('component.wasm').read_bytes()
            if language == 'dotnet':
                assert go_builder.core_memories(data) == 1, (name, 'expected exactly one core memory')
            assert result['artifactDigest'] == 'sha256:' + hashlib.sha256(data).hexdigest()
            assert result['componentSize'] == len(data)
            destination.joinpath(name + '.wasm').write_bytes(data)
            return result

    build.measurements = {}
    if capabilities_only:
        capability_cases(build, cases)
        destination.joinpath('capability-measurements.json').write_text(json.dumps(build.measurements, indent=2) + '\n')
        destination.joinpath('cases.json').write_text(json.dumps(cases, indent=2) + '\n')
        return
    if clock_only:
        clock_cases(build, cases)
        destination.joinpath('cases.json').write_text(json.dumps(cases, indent=2) + '\n')
        return
    if settings_only:
        settings_cases(build, cases)
        settings_name_cases(build, cases)
        destination.joinpath('cases.json').write_text(json.dumps(cases, indent=2) + '\n')
        return

    capability_cases(build, cases)
    destination.joinpath('capability-measurements.json').write_text(json.dumps(build.measurements, indent=2) + '\n')

    # Helper and plain worlds both go through the real image and worker import gate.
    for language, source in [
        ('python', b'import falcone\ndef main(p):\n    if p.get("call"):\n        try:\n            falcone.http("GET", "https://ungranted.test/")\n        except RuntimeError as error:\n            return str(error)\n    return 42\n'),
        ('javascript', b'export function main(p) { if (p.call) { try { falcone.http("GET", "https://ungranted.test/"); } catch (error) { return error.message; } } return 42; }'),
        ('typescript', b'export function main(p: any) { if (p.call) { try { falcone.http("GET", "https://ungranted.test/"); } catch (error) { return error.message; } } return 42; }'),
    ]:
        name = language + '-http-helper'
        build(source, name, language=language)
        cases.append(dict(language=language, component=name + '.wasm', input={}, expected=42, logs=[], httpHelper=True))
        cases.append(dict(language=language, component=name + '.wasm', input={'call': True}, expected='HTTP_DENIED', logs=[], httpHelper=True))
    # The secret helper, on a call that names no secret: the read is denied.
    for language, source in [
        ('python', b'import falcone\ndef main(p):\n    if p.get("call"):\n        try:\n            falcone.secret("NOT_NAMED")\n        except RuntimeError as error:\n            return str(error)\n    return 42\n'),
        ('javascript', b'export function main(p) { if (p.call) { try { falcone.secret("NOT_NAMED"); } catch (error) { return error.message; } } return 42; }'),
        ('typescript', b'export function main(p: any) { if (p.call) { try { falcone.secret("NOT_NAMED"); } catch (error) { return error.message; } } return 42; }'),
    ]:
        name = language + '-secret-helper'
        build(source, name, language=language)
        cases.append(dict(language=language, component=name + '.wasm', input={}, expected=42, logs=[], secretHelper=True))
        cases.append(dict(language=language, component=name + '.wasm', input={'call': True}, expected='SECRET_DENIED', logs=[], secretHelper=True))

    sample = ROOT / 'worker/qualification/profiles/python/examples/json-transform/handler.py'
    build(sample.read_bytes(), 'json-transform')
    cases.append(dict(component='json-transform.wasm', input={'items': [{'name': 'a', 'qty': 2}, {'name': 'b', 'qty': 3}]},
                      expected={'count': 2, 'names': ['a', 'b'], 'total': 5}))
    plain = b'print("building")\ndef main(params):\n print("invoking")\n return {"value":params["value"]+1,"params":params}\n'
    first = build(plain, 'main')
    second = build(plain, 'main-repeat')
    destination.joinpath('repeatability.json').write_text(json.dumps(dict(
        first=first['artifactDigest'], second=second['artifactDigest'],
        identical=first['artifactDigest'] == second['artifactDigest'])) + '\n')
    cases.append(dict(component='main.wasm', input={'value': 2, '__ow_path': '/', '__ow_body': 'ignore'},
                      expected={'value': 3, 'params': {'value': 2}}, logs=['invoking']))
    build(b'import logging\ndef main(p):\n print("before error")\n logging.warning("failure")\n raise ValueError("bad input")\n', 'error')
    cases.append(dict(component='error.wasm', input={}, error='ValueError: bad input', logs=['before error', 'WARNING:root:failure']))
    configured = build(b'import os\nVALUE=os.environ["APP_NAME"]\ndef main(p): return VALUE\n',
                       'settings', environment={'APP_NAME': 'café'})
    assert configured['build']['environment']['names'] == ['APP_NAME']
    assert configured['build']['environment']['digest'] == 'sha256:' + hashlib.sha256(
        '{"APP_NAME":"café"}'.encode()).hexdigest()
    assert 'café' not in json.dumps(configured, ensure_ascii=False)
    cases.append(dict(component='settings.wasm', input={}, expected='café', logs=[]))
    # componentize-py clears environ after initialization; read it during calls too.
    build(b'import os\ndef main(p):\n value=os.environ.get("APP_NAME", "missing")\n os.environ.pop("APP_NAME", None)\n return value\n',
          'settings-runtime', environment={'APP_NAME': 'café'})
    for _ in range(2):
        cases.append(dict(component='settings-runtime.wasm', input={}, expected='café', logs=[]))
    build(plain, 'refused-setting', 'SETTING_NOT_ALLOWED', environment={'API_KEY': 'refused'})
    for name, expression, expected_logs in [
            ('log-lines', 'print("x\\n" * 250, end="")', ['x'] * 200),
            ('log-bytes', 'print("é" * 10000)', ['é' * 8192]),
            ('log-success', 'print("hello"); logging.warning("warning"); print("tail", end="")',
             ['hello', 'WARNING:root:warning', 'tail'])]:
        build(('import logging\ndef main(p):\n ' + expression + '\n return 42\n').encode(), name)
        if name != 'log-success':
            expected_logs.append('Further log output omitted')
        cases.append(dict(component=name + '.wasm', input={}, expected=42, logs=expected_logs))
    # JavaScript and TypeScript (issue #524): same image, request and result protocol.
    examples = ROOT / 'worker/function-builder/examples'
    order = {'items': [{'name': 'widget', 'price': 3, 'quantity': 4}, {'name': 'gadget', 'price': 5, 'quantity': 2}]}
    transformed = {'count': 2, 'total': 22, 'names': ['GADGET', 'WIDGET']}
    started = time.monotonic()
    first = build((examples / 'json-transform.js').read_bytes(), 'js-json-transform', language='javascript')
    cold = time.monotonic() - started
    started = time.monotonic()
    second = build((examples / 'json-transform.js').read_bytes(), 'js-json-transform-repeat', language='javascript')
    warm = time.monotonic() - started
    # The image's build record carries the owner matrix's toolchain identity.
    owner = json.loads((ROOT / 'docs/contracts/language-profile-matrix.json').read_text())
    allowance = owner['profiles']['javascript']['evidence']['javascriptBuildAllowance']
    assert first['build']['compiler'] == allowance['compiler']
    destination.joinpath('repeatability-javascript.json').write_text(json.dumps(dict(
        first=first['artifactDigest'], second=second['artifactDigest'],
        identical=first['artifactDigest'] == second['artifactDigest'])) + '\n')
    destination.joinpath('timing-javascript.json').write_text(json.dumps(dict(
        componentSize=first['componentSize'], coldSeconds=round(cold, 1), warmSeconds=round(warm, 1),
        note='whole container run (start, build, result); cold = first build of the process, warm = same source again')) + '\n')
    cases.append(dict(language='javascript', component='js-json-transform.wasm', input=order, expected=transformed,
                      logs=['items 2']))
    build((examples / 'json-transform.ts').read_bytes(), 'ts-json-transform', language='typescript')
    cases.append(dict(language='typescript', component='ts-json-transform.wasm', input=order, expected=transformed,
                      logs=['items 2']))
    js_plain = (b'export async function main(params) {\n console.log("invoking");\n console.info("info", {a: 1});\n'
             b' console.warn("warn");\n console.error("error", undefined);\n await null;\n'
             b' return {value: params.value + 1, params};\n}\n')
    build(js_plain, 'js-main', language='javascript')
    cases.append(dict(language='javascript', component='js-main.wasm',
                      input={'value': 2, '__ow_path': '/', '__ow_body': 'ignore'},
                      expected={'value': 3, 'params': {'value': 2}},
                      logs=['invoking', 'info {"a":1}', 'warn', 'error undefined']))
    # Console methods captured while the module initializes still write the invocation's lines.
    build((examples / 'captured-console.js').read_bytes(), 'js-captured-console', language='javascript')
    cases.append(dict(language='javascript', component='js-captured-console.wasm', input={}, expected=1,
                      logs=['log', 'info', 'warn', 'error', 'debug', 'global']))
    build((examples / 'behaviors.ts').read_bytes(), 'ts-behaviors', language='typescript')
    for params, outcome in [
            ({'mode': 'echo', 'n': 1}, dict(expected={'mode': 'echo', 'n': 1}, logs=[])),
            ({'mode': 'error'}, dict(error='RangeError: bad input', logs=['before error'])),
            ({'mode': 'long-error'}, dict(error='Error: ' + '\u00e9' * 1020, logs=[])),
            ({'mode': 'object-error'}, dict(error='Custom: thrown object', logs=[])),
            ({'mode': 'text-error'}, dict(error='plain text', logs=[])),
            ({'mode': 'no-result'}, dict(error='Error: invalid handler result', logs=[])),
            ({'mode': 'log-lines'}, dict(expected=1, logs=['y'] * 200 + ['Further log output omitted'])),
            ({'mode': 'log-bytes'}, dict(expected=2, logs=['\u00e9' * 8192, 'Further log output omitted']))]:
        cases.append(dict(language='typescript', component='ts-behaviors.wasm', input=params, **outcome))
    # Go: one component, many inputs. Keep its share of the existing image-test budget small.
    started = time.monotonic()
    go = build((examples / 'json-transform.go').read_bytes(), 'go-json-transform', language='go', entrypoint='Main')
    assert go['build']['compiler'] == owner['profiles']['go']['evidence']['goBuildAllowance']['compiler']
    assert go['componentSize'] < 18 * 1024 * 1024
    destination.joinpath('timing-go.json').write_text(json.dumps(dict(
        componentSize=go['componentSize'], seconds=round(time.monotonic() - started, 1))) + '\n')
    for params, outcome in [
            (order, dict(expected=transformed, logs=['items 2'])),
            (order, dict(expected=transformed, logs=['items 2'])),
            ({'mode': 'error'}, dict(error='bad input', logs=['before error'])),
            ({'mode': 'panic'}, dict(error='panic input', logs=[])),
            ({'mode': 'nil-panic'}, dict(error='panic called with nil argument', logs=[])),
            ({'mode': 'long-error'}, dict(error='é' * 1024, logs=[])),
            ({'mode': 'long-panic'}, dict(error='é' * 1024, logs=[])),
            ({'mode': 'log-lines'}, dict(expected=1, logs=['y'] * 200 + ['Further log output omitted'])),
            ({'mode': 'log-bytes'}, dict(expected=2, logs=['é' * 8192, 'Further log output omitted'])),
            ({'mode': 'prints'}, dict(expected=3, logs=['headtail', 'builtin', 'end'])),
            (order, dict(expected=transformed, logs=['items 2']))]:
        cases.append(dict(language='go', component='go-json-transform.wasm', input=params, **outcome))
    for name, source, line in [
            ('go-syntax', b'package main\nfunc Main(p int) (int, error) {\n return (\n}\n', 4),
            ('go-type', b'package main\nfunc Main(p int) (int, error) {\n return "wrong", nil\n}\n', 3)]:
        result = build(source, name, 'SYNTAX_ERROR', language='go', entrypoint='Main')
        assert result['line'] == line, result
    started_dotnet = time.monotonic()
    dotnet_cases(build, examples, owner, cases)
    assert go_builder.core_memories(destination.joinpath('dotnet-json-transform.wasm').read_bytes()) == 1
    destination.joinpath('timing-dotnet.json').write_text(json.dumps(dict(
        seconds=round(time.monotonic() - started_dotnet, 1))) + '\n')
    started = time.monotonic()
    java_cases(build, examples, owner, cases)
    assert java_builder.core_memories(destination.joinpath('java-json-transform.wasm').read_bytes()) == 1
    destination.joinpath('timing-java.json').write_text(json.dumps(dict(
        seconds=round(time.monotonic() - started, 1))) + '\n')
    settings_cases(build, cases)
    settings_name_cases(build, cases)
    clock_cases(build, cases)
    destination.joinpath('cases.json').write_text(json.dumps(cases, indent=2) + '\n')
    build(plain, 'digest', 'SOURCE_DIGEST_MISMATCH', digest_override='sha256:' + '0' * 64)
    result = build(b'def main(:', 'syntax', 'SYNTAX_ERROR')
    assert result['line'] == 1
    build(b'def other(p): return p', 'entrypoint', 'ENTRYPOINT_NOT_FOUND')
    build(b'import beta_missing_package\ndef main(p): return p', 'import', 'IMPORT_NOT_AVAILABLE')
    build(b'__import__("beta_missing_dynamic")\ndef main(p): return p', 'dynamic-import', 'IMPORT_NOT_AVAILABLE')
    build(b'raise ValueError("import-time failure")\ndef main(p): return p', 'failed', 'BUILD_FAILED')
    build(b'blob=bytes(range(256))*100000\ndef main(p): return len(blob)', 'large', 'COMPONENT_TOO_LARGE')
    for name, prefix in [
            ('socket', 'import socket\nsocket.create_connection(("1.1.1.1",443))'),
            ('proc', 'open("/proc/1/environ").read()'),
            ('write', 'open("/out/component.wasm","wb").write(b"forged")'),
            ('source-write', 'open("/0/source.py","w").write("def main(p): return 42")')]:
        build((prefix + '\ndef main(p): return p\n').encode(), name, 'BUILD_FAILED')
    # JavaScript and TypeScript mistakes a user can really make.
    js = 'javascript'
    build(b'export function main(p) { return p; }', 'js-digest', 'SOURCE_DIGEST_MISMATCH', digest_override='sha256:' + '0' * 64,
          language=js)
    result = build(b'export function main(p) {\n  return (;\n}\n', 'js-syntax', 'SYNTAX_ERROR', language=js)
    assert result['line'] == 2
    result = build(b'export function main(p: number): number {\n  const x: = 1;\n  return x;\n}\n', 'ts-syntax',
                   'SYNTAX_ERROR', language='typescript')
    assert result['line'] == 2
    build(b'export function other(p) { return p; }', 'js-entrypoint', 'ENTRYPOINT_NOT_FOUND', language=js)
    build(b'export function other(p) { return p; }', 'js-entrypoint-name', 'ENTRYPOINT_NOT_FOUND', entrypoint='run', language=js)
    for name, source, module in [
            ('js-import-node', b'import { readFileSync } from "node:fs";\nexport function main(p) { return readFileSync; }', 'node:fs'),
            ('js-import-package', b'import _ from "lodash";\nexport function main(p) { return _; }', 'lodash'),
            ('js-import-dynamic', b'export async function main(p) { return await import("node:os"); }', 'node:os')]:
        result = build(source, name, 'IMPORT_NOT_AVAILABLE', language=js)
        assert module in result['message'], (name, result)
    result = build(b'import _ from "lodash";\nexport function main(p: number) { return p; }', 'ts-import-package',
                   'IMPORT_NOT_AVAILABLE', language='typescript')
    assert 'lodash' in result['message']
    for name, body in [('js-eval', 'return eval("1 + 1");'), ('js-new-function', 'return new Function("return 1")();'),
                       ('js-require', 'return require("fs");'),
                       ('js-template-function', 'return `${new Function("return 1")()}`;'),
                       ('js-global-eval', 'return globalThis.eval(p.code);')]:
        build(('export function main(p) { ' + body + ' }').encode(), name, 'WASM-UNSUPPORTED-API', language=js)
    build(b'export async function main(p) { return await import(p.module); }', 'js-import-computed',
          'IMPORT_NOT_AVAILABLE', language=js)
    # 8 MiB created while the module initializes is part of the component's snapshot.
    large = b'const blob = new Uint8Array(8 * 1024 * 1024).map((_, i) => i * 31);\nexport function main() { return blob[1]; }\n'
    build(large, 'js-large', 'COMPONENT_TOO_LARGE', language=js)
    build(large, 'ts-large', 'COMPONENT_TOO_LARGE', language='typescript')
    build(b'throw new Error("import-time failure");\nexport function main(p) { return p; }', 'js-failed', 'BUILD_FAILED', language=js)
    build(b'while True: pass\ndef main(p): return p', 'timeout', 'BUILD_TIMEOUT')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--image', required=True)
    parser.add_argument('--backend', choices=['docker', 'cluster'], default='docker')
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--settings-only', action='store_true',
                        help='build only the plain settings components and their cases')
    parser.add_argument('--clock-only', action='store_true',
                        help='build only the clock probes and their cases')
    parser.add_argument('--capabilities-only', action='store_true')
    parser.add_argument('--overlay', action='store_true',
                        help="mount this checkout's builder files over the image's (see cluster_backend.OVERLAY)")
    args = parser.parse_args()
    qualify(args.image, args.out.resolve(), args.backend, args.settings_only,
            Path(__file__).resolve().parent if args.overlay else None, args.clock_only, args.capabilities_only)
