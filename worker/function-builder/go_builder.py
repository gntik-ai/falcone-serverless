"""Offline, standard-library-only Go beta builds. No tenant code runs on the host."""
import json
import os
from pathlib import Path
import re
import shutil
import sys
import tempfile

ROOT = Path(__file__).resolve().parent
TOOLS = ROOT / 'go'
RECIPE = (
    'worker/function-builder/Dockerfile',
    'worker/function-builder/builder.py',
    'worker/function-builder/check_go.rs',
    'worker/function-builder/go_builder.py',
    'worker/function-builder/install_go_tools.py',
    'worker/function-builder/go-proxy.toml',
    'worker/function-builder/install_js_tools.py',
    'worker/function-builder/wrapper.go.in',
    'worker/function-builder/helper.go.in',
    'worker/wit/secrets.wit',
    'worker/function-builder/js-tools/package-lock.json',
    'worker/function-builder/js-tools/package.json',
    'worker/qualification/javascript/versions.toml',
    'worker/function-builder/system-stubs/environment.wat',
    'worker/function-builder/system-stubs/wall-clock.wat',
    'worker/function-builder/system-stubs/monotonic-clock.wat',
    'worker/function-builder/system-stubs/stdin.wat',
    'worker/function-builder/system-stubs/stdout.wat',
    'worker/function-builder/system-stubs/stderr.wat',
    'worker/function-builder/system-stubs/preopens.wat',
    'worker/function-builder/system-stubs/streams.wat',
    'worker/function-builder/system-stubs/filesystem.wat',
    'worker/src/adapters/compat_go.rs',
    'worker/wit/host.wit',
    'worker/wit/clock.wit',
    'worker/qualification/python/component_metadata.py',
)


STUBS = (
    ('wasi:cli/environment@0.2.0', 'environment'),
    ('wasi:clocks/wall-clock@0.2.0', 'wall-clock'),
    ('wasi:clocks/monotonic-clock@0.2.0', 'monotonic-clock'),
    ('wasi:cli/stdin@0.2.0', 'stdin'),
    ('wasi:cli/stdout@0.2.0', 'stdout'),
    ('wasi:cli/stderr@0.2.0', 'stderr'),
    ('wasi:filesystem/preopens@0.2.0', 'preopens'),
    ('wasi:io/streams@0.2.0', 'streams'),
    ('wasi:filesystem/types@0.2.0', 'filesystem'),
)


def identity(pins, root):
    import hashlib
    def sha(data):
        return 'sha256:' + hashlib.sha256(data).hexdigest()
    tools = {key: {field: pin[field] for field in ('version', 'sha256')}
             for key, pin in pins.items()}
    lock = json.loads((root / 'worker/function-builder/js-tools/package-lock.json').read_text())
    binaryen = lock['packages']['node_modules/binaryen']
    tools['binaryen'] = {field: binaryen[field] for field in ('version', 'integrity')}
    bases = [line.split()[1] for line in (root / RECIPE[0]).read_text().splitlines() if line.startswith('FROM ')]
    recipe = ''.join(hashlib.sha256((root / path).read_bytes()).hexdigest() + '  ' + path + '\n' for path in RECIPE)
    record = dict(kind='toolchain', tools=tools, baseImage=bases[-1], architecture='linux/amd64',
                  recipeDigest=sha(recipe.encode()))
    record['digest'] = sha(json.dumps(record, sort_keys=True, separators=(',', ':')).encode())
    return record


def command(work, tool, *args):
    # The child gets a fresh environment from builder.run. Do not inherit tool overrides,
    # module proxies, workspace files, compiler flags or a host Go toolchain.
    return ['/usr/bin/env', 'PATH=' + str(TOOLS / 'go/bin') + ':/usr/bin:/bin',
            'GOROOT=' + str(TOOLS / 'go'), 'TINYGOROOT=' + str(TOOLS / 'tinygo'),
            'GOTOOLCHAIN=local', 'GOPROXY=off', 'GOSUMDB=off', 'GOWORK=off', 'CGO_ENABLED=0',
            'GOCACHE=' + str(work / 'cache'), 'GOPATH=' + str(work / 'gopath'),
            'TMPDIR=' + str(work / 'tmp'), 'WASMTOOLS=' + str(TOOLS / 'wasm_tools/wasm-tools'),
            'WASMOPT=' + str(TOOLS / 'tinygo/bin/wasm-opt'), str(tool), *args]


def literal(value):
    """A Go string literal of exactly these UTF-8 bytes; only plain ASCII is left unescaped."""
    return '"' + ''.join(chr(byte) if 32 <= byte < 127 and byte not in b'"\\' else '\\x%02x' % byte
                         for byte in value.encode('utf-8')) + '"'


def write_settings(work, environment):
    """An imported package sets the plain settings, so they exist before package main's own
    variables and init functions, for os.Getenv and os.LookupEnv."""
    if not environment:
        return
    (work / 'falconesettings').mkdir()
    (work / 'falconesettings/settings.go').write_text(
        'package falconesettings\n\nimport "os"\n\nfunc init() {\n'
        + ''.join('\tos.Setenv(%s, %s)\n' % (literal(name), literal(value))
                  for name, value in sorted(environment.items()))
        + '}\n')
    (work / 'settings.go').write_text(
        'package main\n\nimport _ "falcone.local/function/falconesettings"\n')


def diagnose(host, text):
    found = re.search(r'(?:^|\n)(?:[^\n]*[/ ])?source\.go:(\d+)(?::\d+)?:', text)
    if found:
        raise host.Rejected('SYNTAX_ERROR', 'Invalid Go source or type', int(found[1]))
    if re.search(r'(?:undefined: Main|cannot infer .*falconeApply|in call to falconeApply)', text):
        raise host.Rejected('ENTRYPOINT_NOT_FOUND', 'Expected func Main(T) (R, error)')


def analyze(host, work, source, deadline):
    try:
        source.decode('utf-8')
    except UnicodeDecodeError as error:
        raise host.Rejected('SYNTAX_ERROR', 'Invalid Go source', source.count(b'\n', 0, error.start) + 1) from None
    (work / 'source.go').write_bytes(source)
    diagnostic = host.run([str(TOOLS / 'check-go'), 'source.go', str(TOOLS / 'stdlib.txt')],
                          deadline, work, capture=True).strip()
    if diagnostic:
        code, line, construct = diagnostic.split('\t')
        raise host.Rejected(code, construct + ' is not supported in a Function', int(line))
    parsed = json.loads(host.run([str(TOOLS / 'inspect-go'), 'source.go'], deadline, work, capture=True))
    if parsed:
        raise host.Rejected(parsed['code'], parsed['message'], parsed['line'])


def core_memories(component):
    """Count memory definitions in every embedded core module, including nested components.

    This is a conservative build-output guard, after wasm-tools validates the component.
    Count definitions, never canonical-ABI memory aliases or strings in custom sections.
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


def merge_core(host, launch, work, module, deadline, stubs=STUBS, stub_directory=None, features=()):
    """Go and .NET share the one-memory Binaryen merge and the deny-by-default WASI stubs."""
    stub_directory = stub_directory or TOOLS / "system-stubs"
    merge = ['--enable-bulk-memory', '--enable-bulk-memory-opt',
             '--enable-call-indirect-overlong', '--enable-mutable-globals',
             '--enable-nontrapping-float-to-int', '--enable-sign-ext',
             '--rename-export-conflicts', *features, str(module), 'main']
    for interface, stub in stubs:
        merge.extend([str(stub_directory / (stub + '.wasm')), interface])
    host.run(launch(work, '/usr/bin/env', 'LD_LIBRARY_PATH=' + str(ROOT / 'js/lib'),
                     str(ROOT / 'js/node/bin/node'),
                     str(ROOT / 'js/js-tools/node_modules/binaryen/bin/wasm-merge'),
                     *merge, '-o', 'merged.wasm'), deadline, work)


def write_helper(work, use_http, use_secret):
    if not (work / 'capability-package').exists():
        return
    base, rest = (ROOT / 'helper.go.in').read_text().split('// HTTP', 1)
    http, secret = rest.split('// SECRET', 1)
    package = work / 'bindings'
    package.mkdir()
    (package / 'go.mod').write_text('module falcone.local/go-profile/bindings\n\ngo 1.26\n')
    if not (use_http or use_secret):
        base = base.replace('"errors"', '').replace('"runtime"', '')
    (package / 'helper.go').write_text(base + (http if use_http else '') + (secret if use_secret else ''))
    with (work / 'go.mod').open('a') as module:
        module.write('\nrequire falcone.local/go-profile/bindings v0.0.0\nreplace falcone.local/go-profile/bindings => ./bindings\n')


def build(host, args, out, deadline):
    try:
        request = json.loads(host.read(args.input, 'request.json', host.MAX_REQUEST))
        source = host.read(args.input, 'source.go', host.MAX_SOURCE)
        if (not isinstance(request, dict) or type(request.get('version')) is not int or request.get('version') != 1
                or request.get('language') != 'go'):
            raise ValueError()
    except (ValueError, OSError, RecursionError):
        raise host.Rejected('BUILD_FAILED', 'Invalid build input') from None
    if request.get('sourceDigest') != host.digest(source):
        raise host.Rejected('SOURCE_DIGEST_MISMATCH', 'Source digest does not match request')
    if request.get('entrypoint', 'Main') != 'Main':
        raise host.Rejected('ENTRYPOINT_NOT_FOUND', 'Go entrypoint must be Main')
    environment, settings_evidence = host.settings(request)
    profile = json.loads((ROOT / 'owner-go.json').read_text())
    allowance = profile['evidence']['goBuildAllowance']
    generated = (ROOT / 'wrapper.go.in').read_bytes()
    with tempfile.TemporaryDirectory(prefix='build-', dir='/work') as directory:
        work = Path(directory)
        (work / 'tmp').mkdir()
        analyze(host, work, source, deadline)
        use_http = (work / 'http-helper').exists()
        use_secret = (work / 'secret-helper').exists()
        allowance = host.expected_imports(allowance, use_http, use_secret)
        (work / 'go.mod').write_text('module falcone.local/function\n\ngo 1.26\n')
        write_helper(work, use_http, use_secret)
        (work / 'wrapper.go').write_bytes(generated)
        write_settings(work, environment)
        wit = work / 'wit'
        shutil.copytree(TOOLS / 'tinygo/lib/wasi-cli/wit/deps', wit / 'deps')
        shutil.copytree(TOOLS / 'tinygo/lib/wasi-cli/wit', wit / 'deps/cli',
                        ignore=shutil.ignore_patterns('deps'))
        (wit / 'deps/falcone-host').mkdir()
        shutil.copyfile(host.source_world(work, use_http, use_secret) if use_http or use_secret else ROOT / 'host.wit',
                        wit / 'deps/falcone-host/host.wit')
        if not (use_http or use_secret):
            shutil.copyfile(ROOT / 'clock.wit', wit / 'deps/falcone-host/clock.wit')
        (wit / 'world.wit').write_text('package falcone:builder;\nworld function {\n'
                                     ' include falcone:host/function@0.2.0;\n'
                                     + ('' if use_http or use_secret else ' import falcone:host/clock@0.2.0;\n') +
                                     ' include wasi:cli/imports@0.2.0;\n}\n')
        host.run(command(work, TOOLS / 'tinygo/bin/tinygo', 'build', '-p=2', '-target=wasip2',
                         '-buildmode=c-shared', '-no-debug', '-wit-package', str(wit),
                         '-wit-world', 'function', '-o', 'raw.wasm', '.'), deadline, work,
                 diagnose=lambda text: diagnose(host, text))
        wasm = TOOLS / 'wasm_tools/wasm-tools'
        # Extract the Go module, not component-new's small canonical-ABI shim modules.
        host.run(command(work, wasm, 'component', 'unbundle', 'raw.wasm',
                         '--module-dir', 'modules', '--threshold', '100000', '-o', 'unbundled.wasm'),
                 deadline, work)
        modules = sorted((work / 'modules').glob('*.wasm'))
        if len(modules) != 1:
            raise host.Rejected('BUILD_FAILED', 'Expected one generated Go core module')
        merge_core(host, command, work, modules[0], deadline)
        # Re-embed after merging: the raw component's metadata still describes ambient WASI.
        host.run(command(work, wasm, 'component', 'embed', '--world', 'function', str(wit),
                         'merged.wasm', '-o', 'embedded.wasm'), deadline, work)
        host.run(command(work, wasm, 'component', 'new', 'embedded.wasm', '-o', 'component.wasm'),
                 deadline, work)
        with host.regular(work, 'component.wasm', sys.maxsize) as stream:
            if os.fstat(stream.fileno()).st_size > host.MAX_COMPONENT:
                raise host.Rejected('COMPONENT_TOO_LARGE', 'Component exceeds 18 MiB')
            component = stream.read(host.MAX_COMPONENT + 1)
        if len(component) > host.MAX_COMPONENT:
            raise host.Rejected('COMPONENT_TOO_LARGE', 'Component exceeds 18 MiB')
        metadata = host.run(command(work, wasm, 'component', 'wit', 'component.wasm'), deadline, work, capture=True)
        try:
            memory_count = core_memories(component)
        except (ValueError, IndexError):
            raise host.Rejected('BUILD_FAILED', 'Invalid generated component') from None
        if memory_count != 1:
            raise host.Rejected('BUILD_FAILED', 'Component must define exactly one core memory')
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
    # Go also draws host randomness (including stdlib map seeds); reserve calls in addition
    # to the 201 bounded log calls. Falcone still supplies the admitted execution budgets.
    manifest = dict(manifestVersion='1', artifactDigest=digest,
                    languageProfile=dict(name='go', version=profile['toolchainVersion']),
                    engineVersion=profile['wasmtimeVersion'], wasiVersion=profile['wasiVersion'],
                    interfaceVersion='0.2.0', imports=inspection['imports'],
                    budgets=dict(fuel=100_000_000, memoryBytes=256 * 1024 * 1024, timeoutMs=30_000, maxHostCalls=host.max_host_calls(use_http, use_secret)),
                    grants=[], effectiveConfiguration={},
                    provenance=dict(ref='urn:falcone:build-result:build', digest=host.digest(
                        json.dumps(record, sort_keys=True, separators=(',', ':')).encode())),
                    sbom=dict(ref='urn:falcone:compiler:go-versions.toml',
                              digest=host.digest((ROOT / 'go-versions.toml').read_bytes())))
    (out / 'component.wasm').write_bytes(component)
    return dict(version=1, status='succeeded', artifactDigest=digest, componentSize=len(component),
                sourceDigest=host.digest(source), build=record, manifest=manifest)


def main():
    """Image build verifies the complete Go compiler record before accepting it."""
    import platform
    import tomllib
    matrix, pins, repository = map(Path, sys.argv[1:])
    expected = identity(tomllib.loads(pins.read_text()), repository)
    owner = json.loads(matrix.read_text())['profiles']['go']
    allowance = owner['evidence']['goBuildAllowance']
    if platform.machine() != 'x86_64' or allowance['compiler'] != expected:
        raise SystemExit('Go owner toolchain identity mismatch')
    assert owner['status'] == 'disabled' and allowance['securityQualified'] is False
    assert allowance['sourceBuilds'] is False and allowance['scope'] == 'non-production'
    matrix.with_name('owner-go.json').write_text(json.dumps(owner))


if __name__ == '__main__':
    main()
