"""Offline, one-source preview C# beta builder. Tenant code is compiled, never run here."""
import json
from pathlib import Path
import re
import shutil
import sys
import tempfile

import go_builder
from install_dotnet_tools import config, environment

ROOT = Path(__file__).resolve().parent
TOOLS = ROOT / 'dotnet'
FUEL = 500_000_000
EXTRA_STUBS = tuple(('wasi:' + interface + '@0.2.0', file) for interface, file in (
    ('io/poll', 'poll'), ('io/error', 'error'), ('cli/exit', 'exit'), ('cli/terminal-input', 'terminal-input'),
    ('cli/terminal-output', 'terminal-output'), ('cli/terminal-stdin', 'terminal-stdin'),
    ('cli/terminal-stdout', 'terminal-stdout'), ('cli/terminal-stderr', 'terminal-stderr')))
RECIPE = tuple(dict.fromkeys((*go_builder.RECIPE,
    'worker/function-builder/dotnet_builder.py',
    'worker/function-builder/dotnet_versions.toml',
    'worker/function-builder/install_dotnet_tools.py',
    'worker/function-builder/FalconeDotnetCheck.cs',
    'worker/function-builder/wrapper.cs.in',
    'worker/function-builder/helper.cs.in',
    'worker/qualification/profiles/dotnet/Example.csproj',
    *(f'worker/function-builder/system-stubs/{file}.wat' for _, file in EXTRA_STUBS))))
CODES = ('SYNTAX_ERROR', 'ENTRYPOINT_NOT_FOUND', 'WASM-NATIVE-LIBRARY',
         'WASM-PROCESS-SPAWN', 'WASM-UNSUPPORTED-API', 'WASM-PACKAGE-NOT-IN-CATALOGUE')


def identity(pins, root):
    # The same digest construction as Go, including the shared merger and Binaryen lock.
    # Do not mutate go_builder.RECIPE: identities may be calculated together by image tests.
    import hashlib
    def sha(data):
        return 'sha256:' + hashlib.sha256(data).hexdigest()
    record = go_builder.identity(pins, root)
    recipe = ''.join(hashlib.sha256((root / path).read_bytes()).hexdigest() + '  ' + path + '\n' for path in RECIPE)
    record['recipeDigest'] = sha(recipe.encode())
    record.pop('digest')
    record['digest'] = sha(json.dumps(record, sort_keys=True, separators=(',', ':')).encode())
    return record


def command(work, tool, *args):
    return ['/usr/bin/env', *(key + '=' + value for key, value in environment(TOOLS, work).items()),
            str(tool), *args]


def diagnose(host, text):
    found = re.search(r'Function\.cs\((\d+)(?:,\d+)?\): (warning|error) (CS\d+|IL\d+)', text)
    if found:
        code = 'WASM-UNSUPPORTED-API' if found[3].startswith('IL') else 'SYNTAX_ERROR'
        message = 'NativeAOT trimming does not support this API'
        if code == 'SYNTAX_ERROR':
            message = 'C# compiler warnings are not supported' if found[2] == 'warning' else 'Invalid C# source or type'
        raise host.Rejected(code, message + ' (' + found[3] + ')', int(found[1]))
    if re.search(r'(warning|error) IL\d+', text):
        raise host.Rejected('WASM-UNSUPPORTED-API', 'NativeAOT trimming does not support this API', 1)


def literal(value):
    """A C# string literal; everything but plain ASCII becomes \\uXXXX per UTF-16 unit."""
    units = value.encode('utf-16-le')
    return '"' + ''.join(
        chr(unit) if 32 <= unit < 127 and unit not in (34, 92) else '\\u%04x' % unit
        for unit in (int.from_bytes(units[index:index + 2], 'little') for index in range(0, len(units), 2))) + '"'


def write_settings(work, environment):
    """A module initializer sets the plain settings before any code of the module runs."""
    if not environment:
        return
    (work / 'FalconeSettings.cs').write_text(
        # The analyzer keeps module initializers out of libraries for reuse; this one is meant.
        '#pragma warning disable CA2255\n'
        'static class FalconeSettings {\n'
        '    [global::System.Runtime.CompilerServices.ModuleInitializer]\n'
        '    internal static void Set() {\n'
        + ''.join('        global::System.Environment.SetEnvironmentVariable(%s, %s);\n'
                  % (literal(name), literal(value)) for name, value in sorted(environment.items()))
        + '    }\n}\n')


def analyze(host, work, source, deadline):
    try:
        source.decode('utf-8')
    except UnicodeDecodeError as error:
        raise host.Rejected('SYNTAX_ERROR', 'Invalid C# source', source.count(b'\n', 0, error.start) + 1) from None
    (work / 'Function.cs').write_bytes(source)
    references = sorted((TOOLS / 'dotnet/packs/Microsoft.NETCore.App.Ref').glob('*/ref/net10.0'))
    if len(references) != 1:
        raise host.Rejected('BUILD_FAILED', 'Expected the pinned .NET reference pack')
    result = json.loads(host.run(command(work, TOOLS / 'dotnet/dotnet',
                                        str(TOOLS / 'checker/Check.dll'), 'Function.cs', str(references[0])),
                                 deadline, work, capture=True))
    if result:
        if result.get('code') not in CODES:
            raise host.Rejected('BUILD_FAILED', 'Invalid source checker result')
        raise host.Rejected(result['code'], result['message'], result['line'])


def normalize_random(module):
    """Normalize only the random interface module name in core import entries.

    This is not a byte-string replacement: section lengths and UTF-8 name lengths may change.
    All other interface names must already be the approved WASI 0.2.0 names.
    """
    def uint(data, offset):
        value = 0
        for shift in range(0, 35, 7):
            byte = data[offset]; offset += 1
            value |= (byte & 127) << shift
            if byte < 128:
                return value, offset
        raise ValueError('invalid integer')
    def leb(value):
        output = bytearray()
        while value >= 128:
            output.append((value & 127) | 128); value >>= 7
        return bytes(output + bytes([value]))
    def string(data, offset):
        size, start = uint(data, offset)
        return data[start:start + size], start + size
    def limits(data, offset):
        flags, offset = uint(data, offset)
        _, offset = uint(data, offset)
        if flags & 1:
            _, offset = uint(data, offset)
        return offset
    data = module.read_bytes()
    if data[:8] != b'\0asm\x01\0\0\0':
        raise ValueError('invalid core module')
    output, offset = bytearray(data[:8]), 8
    while offset < len(data):
        section = data[offset]; size, start = uint(data, offset + 1)
        payload = data[start:start + size]; offset = start + size
        if len(payload) != size:
            raise ValueError('truncated core module')
        if section == 2:
            count, position = uint(payload, 0)
            imports = bytearray(leb(count))
            for _ in range(count):
                name, position = string(payload, position)
                if re.fullmatch(rb'wasi:random/random@0\.2\.\d+', name):
                    name = b'wasi:random/random@0.2.0'
                imports.extend(leb(len(name)) + name)
                begin = position
                _, position = string(payload, position)
                kind = payload[position]; position += 1
                if kind == 0:
                    _, position = uint(payload, position)
                elif kind == 1:
                    position = limits(payload, position + 1)
                elif kind == 2:
                    position = limits(payload, position)
                elif kind == 3:
                    position += 2
                elif kind == 4:
                    position += 1
                    _, position = uint(payload, position)
                else:
                    raise ValueError('unsupported import kind')
                imports.extend(payload[begin:position])
            if position != len(payload):
                raise ValueError('invalid import section')
            payload = bytes(imports)
        output.extend(bytes([section]) + leb(len(payload)) + payload)
    module.write_bytes(output)


def build(host, args, out, deadline):
    try:
        request = json.loads(host.read(args.input, 'request.json', host.MAX_REQUEST))
        source = host.read(args.input, 'Function.cs', host.MAX_SOURCE)
        if (not isinstance(request, dict) or type(request.get('version')) is not int or request.get('version') != 1
                or request.get('language') != 'dotnet'):
            raise ValueError()
    except (ValueError, OSError, RecursionError):
        raise host.Rejected('BUILD_FAILED', 'Invalid build input') from None
    if request.get('sourceDigest') != host.digest(source):
        raise host.Rejected('SOURCE_DIGEST_MISMATCH', 'Source digest does not match request')
    if request.get('entrypoint', 'Main') != 'Main':
        raise host.Rejected('ENTRYPOINT_NOT_FOUND', '.NET entrypoint must be Main')
    environment, settings_evidence = host.settings(request)
    profile = json.loads((ROOT / 'owner-dotnet.json').read_text())
    allowance = profile['evidence']['dotnetBuildAllowance']
    generated = (ROOT / 'wrapper.cs.in').read_bytes()
    with tempfile.TemporaryDirectory(prefix='build-', dir='/work') as directory:
        work = Path(directory)
        (work / 'tmp').mkdir()
        analyze(host, work, source, deadline)
        use_http = (work / 'http-helper').exists()
        use_secret = (work / 'secret-helper').exists()
        allowance = host.expected_imports(allowance, use_http, use_secret)
        if use_http or use_secret:
            base, rest = (ROOT / 'helper.cs.in').read_text().split('// HTTP', 1)
            http, rest = rest.split('// SECRET', 1)
            secret, end = rest.split('// END', 1)
            (work / 'Falcone.cs').write_text(base + (http if use_http else '') + (secret if use_secret else '') + end)

        (work / 'Handler.cs').write_bytes(generated)
        write_settings(work, environment)
        shutil.copyfile(TOOLS / 'Example.csproj', work / 'Example.csproj')
        shutil.copyfile(host.source_world(work, use_http, use_secret) if use_http or use_secret else ROOT / 'host.wit',
                        work / 'host.wit')
        (work / 'nuget.config').write_text(config(TOOLS))
        host.run(command(work, TOOLS / 'dotnet/dotnet', 'build', 'Example.csproj', '-c', 'Release',
                         '--configfile', 'nuget.config', '--disable-build-servers', '-m:1',
                         '-p:NuGetAudit=false', '-p:RestoreIgnoreFailedSources=false',
                         '-p:WasiSdkRoot=' + str(TOOLS / 'wasi_sdk')),
                 deadline, work, diagnose=lambda text: diagnose(host, text))
        components = list((work / 'bin/Release/net10.0/wasi-wasm/publish').glob('*.wasm'))
        if len(components) != 1:
            raise host.Rejected('BUILD_FAILED', 'Expected one generated .NET component')
        wasm = TOOLS / 'wasm_tools/wasm-tools'
        host.run(command(work, wasm, 'component', 'unbundle', str(components[0]), '--module-dir',
                         'modules', '--threshold', '100000', '-o', 'unbundled.wasm'), deadline, work)
        modules = list((work / 'modules').glob('*.wasm'))
        if len(modules) != 1:
            raise host.Rejected('BUILD_FAILED', 'Expected one generated .NET core module')
        try:
            normalize_random(modules[0])
        except (ValueError, IndexError):
            raise host.Rejected('BUILD_FAILED', 'Invalid generated core module') from None
        # Re-embedded metadata must describe the one remaining WASI import as well as
        # the host world. The generated C# bindings still use host.wit alone.
        wit = work / 'wit'
        (wit / 'deps/falcone-host').mkdir(parents=True)
        (wit / 'deps/random').mkdir()
        shutil.copyfile(work / 'host.wit', wit / 'deps/falcone-host/host.wit')
        if not (use_http or use_secret):
            shutil.copyfile(ROOT / 'clock.wit', wit / 'deps/falcone-host/clock.wit')
        (wit / 'deps/random/random.wit').write_text(
            'package wasi:random@0.2.0;\ninterface random {\n'
            ' get-random-bytes: func(len: u64) -> list<u8>;\n'
            ' get-random-u64: func() -> u64;\n}\n')
        (wit / 'world.wit').write_text(
            'package falcone:builder;\nworld function {\n'
            ' include falcone:host/function@0.2.0;\n'
            + ('' if use_http or use_secret else ' import falcone:host/clock@0.2.0;\n') +
            ' import wasi:random/random@0.2.0;\n}\n')
        go_builder.merge_core(host, command, work, modules[0], deadline,
                              (*go_builder.STUBS, *EXTRA_STUBS),
                              features=('--enable-multivalue', '--enable-reference-types'))
        host.run(command(work, wasm, 'component', 'embed', '--world', 'function', str(wit),
                         'merged.wasm', '-o', 'embedded.wasm'), deadline, work)
        host.run(command(work, wasm, 'component', 'new', 'embedded.wasm', '-o', 'component.wasm'), deadline, work)
        try:
            component = host.read(work, 'component.wasm', host.MAX_COMPONENT)
        except ValueError:
            raise host.Rejected('COMPONENT_TOO_LARGE', 'Component exceeds 18 MiB') from None
        try:
            if go_builder.core_memories(component) != 1:
                raise ValueError()
        except (ValueError, IndexError):
            raise host.Rejected('BUILD_FAILED', 'Component must define exactly one core memory') from None
        metadata = host.run(command(work, wasm, 'component', 'wit', 'component.wasm'), deadline, work, capture=True)
    from component_metadata import inspect_wit
    inspection = inspect_wit(metadata, allowance)
    if not inspection['compatible']:
        raise host.Rejected('UNSUPPORTED_IMPORTS', 'Component imports or exports are not allowed')
    record = dict(profile=profile['id'], compiler=allowance['compiler'],
                  wasmtimeVersion=profile['wasmtimeVersion'], entryPoint=allowance['entryPoint'],
                  typeChecked=True, wrapper=dict(originalEntryPoint='Main', digest=host.digest(generated)),
                  wasmTools='1.258.3')
    if environment:
        record['environment'] = settings_evidence
    digest = host.digest(component)
    manifest = dict(manifestVersion='1', artifactDigest=digest,
                    languageProfile=dict(name='dotnet', version=profile['toolchainVersion']),
                    engineVersion=profile['wasmtimeVersion'], wasiVersion=profile['wasiVersion'],
                    interfaceVersion='0.2.0', imports=inspection['imports'],
                    budgets=dict(fuel=FUEL, memoryBytes=256 * 1024 * 1024, timeoutMs=30_000, maxHostCalls=host.max_host_calls(use_http, use_secret)),
                    grants=[], effectiveConfiguration={},
                    provenance=dict(ref='urn:falcone:build-result:build', digest=host.digest(
                        json.dumps(record, sort_keys=True, separators=(',', ':')).encode())),
                    sbom=dict(ref='urn:falcone:compiler:dotnet_versions.toml',
                              digest=host.digest((ROOT / 'dotnet_versions.toml').read_bytes())))
    (out / 'component.wasm').write_bytes(component)
    return dict(version=1, status='succeeded', artifactDigest=digest, componentSize=len(component),
                sourceDigest=host.digest(source), build=record, manifest=manifest)


def main():
    import platform
    import tomllib
    matrix, pins, repository = map(Path, sys.argv[1:])
    expected = identity(tomllib.loads(pins.read_text()), repository)
    owner = json.loads(matrix.read_text())['profiles']['dotnet']
    allowance = owner['evidence']['dotnetBuildAllowance']
    if platform.machine() != 'x86_64' or allowance['compiler'] != expected:
        raise SystemExit('.NET owner toolchain identity mismatch')
    assert owner['status'] == 'disabled' and allowance['securityQualified'] is False
    assert allowance['sourceBuilds'] is False and allowance['scope'] == 'non-production'
    matrix.with_name('owner-dotnet.json').write_text(json.dumps(owner))


if __name__ == '__main__':
    main()
