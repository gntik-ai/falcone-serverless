"""Offline, standard-library-only Java beta builds. No tenant code runs on the host.

The pinned javac and TeaVM turn one Function.java into a JavaScript module; from there the
JavaScript profile's own steps (js_builder.bundle) produce and check the component.
"""
import hashlib
import json
from pathlib import Path
import re
import sys
import tempfile

import js_builder

ROOT = Path(__file__).resolve().parent
TOOLS = ROOT / 'java'
RECIPE = (
    'worker/function-builder/Dockerfile',
    'worker/function-builder/builder.py',
    'worker/function-builder/java_builder.py',
    'worker/function-builder/FalconeBridge.java',
    'worker/function-builder/Falcone.java',
    'worker/wit/secrets.wit',
    'worker/function-builder/FalconeJavaTool.java',
    'worker/function-builder/install_java_tools.py',
    'worker/function-builder/install_js_tools.py',
    'worker/function-builder/install_tools.py',
    'worker/function-builder/java_versions.toml',
    'worker/function-builder/js_builder.py',
    'worker/function-builder/js-tools/package-lock.json',
    'worker/function-builder/js-tools/package.json',
    'worker/qualification/javascript/versions.toml',
    'worker/qualification/python/component_metadata.py',
    'worker/src/adapters/javascript/wrapper.mjs',
    'worker/wit/host.wit',
    'worker/wit/clock.wit',
)
# The JavaScript profile's tools that a Java build also runs.
JAVASCRIPT_TOOLS = (('jco', 'jco'), ('componentizeJs', 'componentize_js'), ('wasiVirt', 'wasi_virt'),
                    ('node', 'node'), ('esbuild', 'esbuild'), ('libatomic', 'libatomic'))
# Measured on Wasmtime 49.0.5: starting the module needs more than 100,000,000 fuel and json-transform
# passes at 110,000,000. The manifest carries twice that.
FUEL = 220_000_000
# The bounded 21-call quota probe exercises TeaVM's JSON bridge repeatedly. Keep
# plain builds at their old allowance; helper sources reserve twice that fuel.
HELPER_FUEL = 440_000_000
CODES = ('SYNTAX_ERROR', 'ENTRYPOINT_NOT_FOUND', 'IMPORT_NOT_AVAILABLE', 'WASM-NATIVE-LIBRARY',
         'WASM-PROCESS-SPAWN', 'WASM-UNSUPPORTED-API')
# The only user module export: the Java reply becomes a value or an Error named after its class.
GLUE = '''import { handle } from "./out/teavm.js";
export function main(params) {
  const reply = handle(JSON.stringify(params));
  if (reply[0] === 'R') return JSON.parse(reply.slice(1));
  const end = reply.indexOf('\\n');
  const error = new Error(reply.slice(end + 1));
  error.name = reply.slice(1, end);
  throw error;
}
'''


def identity(pins, javascript, root):
    def sha(data):
        return 'sha256:' + hashlib.sha256(data).hexdigest()
    tools = {key: {field: pin[field] for field in ('version', 'sha256')} for key, pin in pins.items()}
    for key, table in JAVASCRIPT_TOOLS:
        tools[key] = {field: javascript[table][field] for field in ('version', 'sha256')}
    bases = [line.split()[1] for line in (root / RECIPE[0]).read_text().splitlines() if line.startswith('FROM ')]
    recipe = ''.join(hashlib.sha256((root / path).read_bytes()).hexdigest() + '  ' + path + '\n' for path in RECIPE)
    record = dict(kind='toolchain', tools=tools, baseImage=bases[-1], architecture='linux/amd64',
                  recipeDigest=sha(recipe.encode()))
    record['digest'] = sha(json.dumps(record, sort_keys=True, separators=(',', ':')).encode())
    return record


def command(work):
    # builder.run gives the child a fresh environment: no CLASSPATH or JAVA_TOOL_OPTIONS.
    return [str(TOOLS / 'jdk/bin/java'), '-Xmx1g', '-Xss8m', '-XX:+UseSerialGC', '-XX:-UsePerfData',
            '-Djava.io.tmpdir=' + str(work), '-Duser.language=en', '-Dfile.encoding=UTF-8',
            '-cp', str(TOOLS / 'lib/*') + ':' + str(TOOLS / 'tool'), 'FalconeJavaTool',
            str(work), str(ROOT / 'FalconeBridge.java'), str(TOOLS / 'lib')]


def core_memories(component):
    """Count memory definitions in every embedded core module, including nested components.

    The worker allows one memory. Same guard as go_builder.core_memories, kept here so that the
    Go build recipe does not change; test_java_builder holds the two together.
    """
    def uint(data, offset):
        value = 0
        for shift in range(0, 35, 7):
            byte = data[offset]
            offset += 1
            value |= (byte & 127) << shift
            if byte < 128:
                return value, offset
        raise ValueError('invalid section length')

    def count(data, depth=0):
        if depth > 64 or data[:4] != b'\0asm' or data[4:8] not in (b'\x01\0\0\0', b'\x0d\0\x01\0'):
            raise ValueError('invalid component header')
        core = data[4:8] == b'\x01\0\0\0'
        offset, total = 8, 0
        while offset < len(data):
            section = data[offset]
            size, start = uint(data, offset + 1)
            offset = start + size
            if offset > len(data):
                raise ValueError('invalid section length')
            if core and section == 5:
                memories, _ = uint(data, start)
                total += memories
            elif not core and section in (1, 4):
                total += count(data[start:offset], depth + 1)
        return total
    return count(component)


def literal(value):
    """A Java string literal. It never emits \\u, which javac would expand before reading the
    literal: controls are octal escapes and other non-ASCII characters are written as themselves."""
    escapes = {'"': '\\"', '\\': '\\\\'}
    return '"' + ''.join(
        escapes.get(char) or ('\\%03o' % ord(char) if ord(char) < 32 or ord(char) == 127 else char)
        for char in value) + '"'


def write_settings(work, environment):
    """The class FalconeJavaTool puts behind System.getenv(name). Users cannot declare or see it."""
    if not environment:
        return
    (work / 'FalconeSettings.java').write_text(
        'public final class FalconeSettings {\n'
        '    public static String get(String name) {\n'
        '        switch (name) {\n'
        + ''.join('            case %s: return %s;\n' % (literal(name), literal(value))
                  for name, value in sorted(environment.items()))
        + '            default: return null;\n        }\n    }\n}\n', encoding='utf-8')


def translate(host, work, source, deadline, environment=None):
    """Check and compile Function.java; on success work/out/teavm.js is the TeaVM module."""
    try:
        source.decode('utf-8')
    except UnicodeDecodeError as error:
        raise host.Rejected('SYNTAX_ERROR', 'Invalid Java source', source.count(b'\n', 0, error.start) + 1) from None
    (work / 'Function.java').write_bytes(source)
    write_settings(work, environment)
    host.run(command(work), deadline, work)
    if (work / 'diagnostic').exists():
        code, line, construct = host.read(work, 'diagnostic', 4096).decode('utf-8').split('\t')
        if code not in CODES:
            raise host.Rejected('BUILD_FAILED', 'Component build failed')
        message = {'SYNTAX_ERROR': construct,
                   'ENTRYPOINT_NOT_FOUND': 'Expected class Function with ' + construct
                   if construct.startswith('public ') else 'Expected class Function in the default package',
                   'IMPORT_NOT_AVAILABLE': 'Not available: ' + construct}.get(
                       code, construct + ' is not supported in a Function')
        raise host.Rejected(code, message, int(line))


def build(host, args, out, deadline):
    Rejected, digest = host.Rejected, host.digest
    try:
        request = json.loads(host.read(args.input, 'request.json', host.MAX_REQUEST))
        source = host.read(args.input, 'Function.java', host.MAX_SOURCE)
        if (not isinstance(request, dict) or type(request.get('version')) is not int or request.get('version') != 1
                or request.get('language') != 'java'):
            raise ValueError()
    except (ValueError, OSError, RecursionError):
        raise Rejected('BUILD_FAILED', 'Invalid build input') from None
    if request.get('sourceDigest') != digest(source):
        raise Rejected('SOURCE_DIGEST_MISMATCH', 'Source digest does not match request')
    if request.get('entrypoint', 'main') != 'main':
        raise Rejected('ENTRYPOINT_NOT_FOUND', 'Java entrypoint must be main')
    environment, settings_evidence = host.settings(request)
    profile = json.loads((ROOT / 'owner-java.json').read_text())
    allowance = profile['evidence']['javaBuildAllowance']
    with tempfile.TemporaryDirectory(prefix='build-', dir='/work') as directory:
        work = Path(directory)
        translate(host, work, source, deadline, environment)
        use_http = (work / 'http-helper').exists()
        use_secret = (work / 'secret-helper').exists()
        (work / 'glue.mjs').write_text(GLUE)
        host.run([str(js_builder.TOOLS / 'esbuild'), 'glue.mjs', '--bundle', '--platform=neutral',
                  '--outfile=user.mjs'] + js_builder.COMMON, deadline, work)
        component, wrapper, imports = js_builder.bundle(host, work, 'main', deadline, allowance)
    try:
        memory_count = core_memories(component)
    except (ValueError, IndexError):
        raise Rejected('BUILD_FAILED', 'Invalid generated component') from None
    if memory_count != 1:
        raise Rejected('BUILD_FAILED', 'Component must define exactly one core memory')
    artifact_digest = digest(component)
    record = dict(profile=profile['id'], language='java', engine=allowance['engine'],
                  javascriptProfile=allowance['javascriptProfile'], compiler=allowance['compiler'],
                  wasmtimeVersion=profile['wasmtimeVersion'], entryPoint=allowance['entryPoint'], typeChecked=True,
                  wrapper=dict(originalEntryPoint='main', digest=digest(
                      (ROOT / 'FalconeBridge.java').read_bytes() + (GLUE + wrapper).encode())),
                  wasmTools='1.240.0')
    if environment:
        record['environment'] = settings_evidence
    manifest = dict(manifestVersion='1', artifactDigest=artifact_digest,
                    languageProfile=dict(name='java', version=profile['toolchainVersion']),
                    engineVersion=profile['wasmtimeVersion'], wasiVersion=profile['wasiVersion'],
                    interfaceVersion='0.2.0', imports=imports,
                    budgets=dict(fuel=HELPER_FUEL if use_http or use_secret else FUEL, memoryBytes=256 * 1024 * 1024, timeoutMs=30_000, maxHostCalls=host.max_host_calls(use_http, use_secret)),
                    grants=[], effectiveConfiguration={},
                    provenance=dict(ref='urn:falcone:build-result:build',
                                    digest=digest(json.dumps(record, sort_keys=True,
                                                             separators=(',', ':')).encode())),
                    sbom=dict(ref='urn:falcone:compiler:java-versions.toml',
                              digest=digest((ROOT / 'java_versions.toml').read_bytes())))
    (out / 'component.wasm').write_bytes(component)
    return dict(version=1, status='succeeded', artifactDigest=artifact_digest, componentSize=len(component),
                sourceDigest=digest(source), build=record, manifest=manifest)


def main():
    """Image build verifies the complete Java compiler record before accepting it."""
    import platform
    import tomllib
    matrix, pins, javascript, repository = map(Path, sys.argv[1:])
    expected = identity(tomllib.loads(pins.read_text()), tomllib.loads(javascript.read_text()), repository)
    owner = json.loads(matrix.read_text())['profiles']['java']
    allowance = owner['evidence']['javaBuildAllowance']
    if platform.machine() != 'x86_64' or allowance['compiler'] != expected:
        raise SystemExit('Java owner toolchain identity mismatch; expected:\n' + json.dumps(expected, indent=2))
    assert owner['status'] == 'disabled' and allowance['securityQualified'] is False
    assert allowance['sourceBuilds'] is False and allowance['scope'] == 'non-production'
    matrix.with_name('owner-java.json').write_text(json.dumps(owner))


if __name__ == '__main__':
    main()
