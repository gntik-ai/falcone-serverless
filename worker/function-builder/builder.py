#!/usr/bin/env python3
"""One-source, offline beta builder and a separate credential-bearing uploader."""
import argparse
import ast
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import signal
import ssl
import stat
import subprocess
import sys
import tempfile
import time
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT))
MAX_SOURCE = 1024 * 1024
MAX_RESULT = 64 * 1024
# JSON may escape one byte of a setting as six, so 16 KiB of values needs more than 64 KiB.
MAX_REQUEST = 128 * 1024
MAX_SETTINGS = 32
MAX_SETTING_VALUE = 4 * 1024
MAX_SETTINGS_TOTAL = 16 * 1024
MAX_COMPONENT = 18 * 1024 * 1024
TIMEOUT = 300


class Rejected(Exception):
    def __init__(self, code, message, line=None):
        self.result = dict(version=1, status='failed', code=code, message=message)
        if line is not None:
            self.result['line'] = line
        super().__init__(code)


def digest(data):
    return 'sha256:' + hashlib.sha256(data).hexdigest()


def regular(directory, name, limit):
    """Resolve relative to an open directory; never follow links or block on a FIFO."""
    fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        item = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=fd)
    finally:
        os.close(fd)
    stream = os.fdopen(item, 'rb')
    info = os.fstat(stream.fileno())
    if not stat.S_ISREG(info.st_mode) or info.st_size > limit:
        stream.close()
        raise ValueError('invalid file type or size')
    return stream


def read(directory, name, limit):
    with regular(directory, name, limit) as stream:
        data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError('file too large')
    return data


def run(command, deadline, cwd, capture=False, diagnose=None):
    # Only trusted programs are executed. User source is initialized by the
    # compiler's embedded WASI Python, never imported by this host interpreter.
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise Rejected('BUILD_TIMEOUT', 'Build exceeded 300 seconds')
    with tempfile.TemporaryFile(dir='/tmp') as output:
        def report_failure():
            # Operator-only qualification switch, never a request setting. Keep raw tool
            # output out of result.json and normal tenant builds.
            if os.environ.get('FS_BUILDER_DIAGNOSTICS') == '1':
                size = output.seek(0, os.SEEK_END)
                output.seek(max(0, size - 65536))
                print(output.read().decode('utf-8', errors='replace'), file=sys.stderr, flush=True)

        process = subprocess.Popen(command, cwd=cwd, stdin=subprocess.DEVNULL,
                                   stdout=output, stderr=output, start_new_session=True,
                                   env={'PATH': str(ROOT / 'tools') + ':/usr/local/bin:/usr/bin:/bin',
                                        'HOME': '/tmp', 'TMPDIR': '/tmp',
                                        'PYTHONDONTWRITEBYTECODE': '1',
                                        'SOURCE_DATE_EPOCH': '0'})
        try:
            process.wait(timeout=max(0, deadline - time.monotonic()))
        except subprocess.TimeoutExpired:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()
            report_failure()
            raise Rejected('BUILD_TIMEOUT', 'Build exceeded 300 seconds') from None
        if time.monotonic() >= deadline:
            report_failure()
            raise Rejected('BUILD_TIMEOUT', 'Build exceeded 300 seconds')
        if process.returncode:
            report_failure()
            output.seek(0)
            diagnostic = output.read(65536).decode('utf-8', errors='replace')
            if diagnose is not None:
                diagnose(diagnostic)
            missing = re.search(r"ModuleNotFoundError: No module named '([A-Za-z0-9_.]{1,160})'", diagnostic)
            if missing:
                raise Rejected('IMPORT_NOT_AVAILABLE', 'Module not available: ' + missing[1])
            # Never return compiler diagnostics: they may contain guest text,
            # paths or environment values. Static diagnostics are handled first.
            raise Rejected('BUILD_FAILED', 'Component build failed')
        if capture:
            output.seek(0)
            data = output.read(MAX_RESULT + 1)
            if len(data) > MAX_RESULT:
                raise Rejected('UNSUPPORTED_IMPORTS', 'Component metadata exceeds limit')
            return data.decode('utf-8')


def validate_source(source, entrypoint):
    try:
        tree = ast.parse(source, filename='source.py')
    except (SyntaxError, UnicodeError) as error:
        raise Rejected('SYNTAX_ERROR', 'Invalid Python syntax', getattr(error, 'lineno', None) or 1) from None
    if not re.fullmatch(r'[A-Za-z_]\w*', entrypoint, flags=re.ASCII):
        raise Rejected('ENTRYPOINT_NOT_FOUND', 'Invalid entrypoint')
    functions = {node.name for node in tree.body if isinstance(node, ast.FunctionDef)}
    handlers = [node for node in tree.body if isinstance(node, ast.ClassDef)
                and node.name == 'Handler' and any(isinstance(item, ast.FunctionDef)
                and item.name == 'handle' for item in node.body)]
    is_class = entrypoint in ('main', 'handle') and entrypoint not in functions and bool(handlers)
    if entrypoint not in functions and not is_class:
        raise Rejected('ENTRYPOINT_NOT_FOUND', 'Entrypoint is not defined')
    # The bundled Python stdlib is the only supported package catalogue.
    # Do not resolve imports on the host or execute a user module to inspect it.
    for node in ast.walk(tree):
        modules = []
        if isinstance(node, ast.Import):
            modules = [alias.name for alias in node.names]
        elif isinstance(node, ast.ImportFrom):
            modules = [node.module or 'relative']
            if node.level:
                modules = ['relative']
        for module in modules:
            if module.split('.')[0] not in sys.stdlib_module_names and module != 'falcone':
                raise Rejected('IMPORT_NOT_AVAILABLE', 'Module not available: ' + module[:160])
    return is_class


def setting_refusal(rule, name=None):
    """A refusal says which rule was broken and, if it is short valid text, the name. Never a value."""
    if name is not None and len(name) <= 64 and not any('\ud800' <= char <= '\udfff' for char in name):
        rule += ': ' + name
    return Rejected('SETTING_NOT_ALLOWED', rule)


def settings(request):
    environment = request.get('environment', {})
    if not isinstance(environment, dict):
        raise setting_refusal('Plain settings must be a JSON object')
    if len(environment) > MAX_SETTINGS:
        raise setting_refusal('At most 32 plain settings are allowed')
    total = 0
    for name, value in environment.items():
        if not re.fullmatch(r'[A-Za-z_][A-Za-z0-9_]*', name):
            raise setting_refusal('Setting name must start with an ASCII letter or underscore and use '
                                  'only ASCII letters, digits and underscore', name)
        if any(word in name.upper() for word in ('SECRET', 'PASSWORD', 'TOKEN', 'KEY', 'CREDENTIAL')):
            raise setting_refusal('Setting name must not contain SECRET, PASSWORD, TOKEN, KEY or '
                                  'CREDENTIAL in any letter case', name)
        if not isinstance(value, str):
            raise setting_refusal('Setting value must be a string', name)
        if '\x00' in value:
            raise setting_refusal('Setting value must not contain NUL', name)
        try:
            size = len(value.encode('utf-8'))
        except UnicodeError:
            raise setting_refusal('Setting value must be valid UTF-8 text', name) from None
        if size > MAX_SETTING_VALUE:
            raise setting_refusal('Setting value must be at most 4 KiB as UTF-8', name)
        total += size
    if total > MAX_SETTINGS_TOTAL:
        raise setting_refusal('Setting values together must be at most 16 KiB as UTF-8')
    encoded = json.dumps(environment, sort_keys=True, ensure_ascii=False, separators=(',', ':')).encode()
    return environment, dict(names=sorted(environment), digest=digest(encoded))


def falcone_helpers(source):
    """Which helpers of the `falcone` module the source uses: (http, secret).

    A use that does not name its helper keeps the HTTP helper, and takes the secret helper too
    when the source mentions `secret` anywhere.
    """
    tree = ast.parse(source)
    imports, names, aliases = False, set(), set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                if alias.name == 'falcone':
                    imports = True
                    aliases.add(alias.asname or 'falcone')
        elif isinstance(node, ast.ImportFrom) and node.module == 'falcone':
            imports = True
            names.update(alias.name for alias in node.names)
    if not imports:
        return False, False
    attributes = {}
    for node in ast.walk(tree):
        if isinstance(node, ast.Attribute) and isinstance(node.value, ast.Name) and node.value.id in aliases:
            attributes[node.value] = node.attr
    for node in ast.walk(tree):
        if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Load) and node.id in aliases:
            names.add(attributes.get(node, '*'))
    mentioned = any((isinstance(node, ast.Constant) and node.value == 'secret')
                    or (isinstance(node, ast.Attribute) and node.attr == 'secret') for node in ast.walk(tree))
    secret = 'secret' in names or ('*' in names and mentioned)
    # A source that imports the module and names nothing keeps the HTTP helper, as before.
    return not (secret and names <= {'secret'}), secret


def uses_http(source):
    return falcone_helpers(source)[0]


HTTP_HELPER = """
from wit_world.imports import http as _http
import types as _types
_falcone = _types.ModuleType('falcone')
def _falcone_http(method, url, headers=None, body=None):
    try:
        pairs = headers.items() if isinstance(headers, dict) else (headers or [])
        pairs = [_http.Header(name, value) for name, value in pairs]
        payload = body.encode('utf-8') if isinstance(body, str) else bytes(body or b'')
        result = _http.request(url, method, pairs, payload)
        return {'status': result.status, 'headers': [(h.name, h.value) for h in result.headers],
                'body': bytes(result.body)}
    except Err as error:
        value = error.value
        tag = (value if isinstance(value, str) else getattr(value, 'name', type(value).__name__))
        tag = tag.removeprefix('HostError_').lower().replace('_', '-')
        code = {'denied': 'HTTP_DENIED', 'timeout': 'HTTP_TIMEOUT',
                'limitexceeded': 'HTTP_LIMIT', 'limit-exceeded': 'HTTP_LIMIT'}.get(tag, 'HTTP_FAILED')
        raise RuntimeError(code) from None
    except Exception:
        raise RuntimeError('HTTP_FAILED') from None
_falcone.http = _falcone_http
sys.modules['falcone'] = _falcone
"""


SECRET_HELPER = """
from wit_world.imports import secrets as _secrets
import types as _types
_falcone_values = {}
def _falcone_secret(name):
    # One host read per name and invocation: every invocation runs in a fresh instance.
    if name not in _falcone_values:
        try:
            _falcone_values[name] = _secrets.get(name)
        except Err as error:
            value = error.value
            tag = (value if isinstance(value, str) else getattr(value, 'name', type(value).__name__))
            tag = tag.removeprefix('HostError_').lower()
            raise RuntimeError('SECRET_DENIED' if tag == 'denied' else 'SECRET_FAILED') from None
        except Exception:
            raise RuntimeError('SECRET_FAILED') from None
    return _falcone_values[name]
_falcone = sys.modules.get('falcone') or _types.ModuleType('falcone')
_falcone.secret = _falcone_secret
sys.modules['falcone'] = _falcone
"""


def source_world(work, use_http, use_secret=False):
    text = (ROOT / 'host.wit').read_text()
    if use_http or use_secret:
        interfaces = {'logging', 'http'} if use_http else {'logging'}
        text = re.sub(r'^    import ([a-z-]+);\n',
                      lambda match: match[0] if match[1] in interfaces else '', text, flags=re.M)
    # These interfaces live beside host.wit, outside world `function`. Every build may read
    # the clock; only a source that uses the secret helper may read a secret.
    for name in ['clock'] + (['secrets'] if use_secret else []):
        declared = (ROOT / (name + '.wit')).read_text().split('\n', 1)
        if not declared[0].startswith('package ') or text.count('    import logging;\n') != 1:
            raise RuntimeError('WIT anchor changed')
        text = text.replace('    import logging;\n', '    import logging;\n    import %s;\n' % name) + declared[1]
    path = work / 'source-host.wit'
    path.write_text(text)
    return path


def expected_imports(allowance, use_http, use_secret=False):
    imports = list(allowance['imports'])
    if use_http or use_secret:
        imports = (allowance['sourceImports']
                   + (allowance['httpHelperImports'] if use_http else [])
                   + (allowance['secretsHelperImports'] if use_secret else []))
    return dict(allowance, imports=imports)


def max_host_calls(use_http, use_secret):
    """1024 for the log lines, the handler and clock reads (each read is one host call, and 201
    of the 1024 are the log lines' share); more only for the helpers the source uses: 20 HTTP
    calls, and one read for each of the 16 secrets a call may name."""
    return 1024 + (20 if use_http else 0) + (16 if use_secret else 0)


def wrapper(entrypoint, is_class, environment=None, use_logging=True, use_http=False, use_secret=False):
    values = dict(ENTRYPOINT=entrypoint, IS_CLASS=is_class, ENVIRONMENT=environment or {}, USE_LOGGING=use_logging)
    generated = re.sub(r'\b(?:ENTRYPOINT|IS_CLASS|ENVIRONMENT|USE_LOGGING)\b',
                  lambda match: repr(values[match[0]]), (ROOT / 'wrapper.py.in').read_text())
    helpers = (HTTP_HELPER if use_http else '') + (SECRET_HELPER if use_secret else '')
    if helpers:
        generated = generated.replace('import source\n', helpers + '\nimport source\n')
    return generated


def build(args):
    out = Path(args.out)
    out.mkdir(exist_ok=True)
    # A Job supplies a fresh volume; never reuse an old successful artifact.
    for name in ('component.wasm', 'result.json', '.result.json.tmp'):
        (out / name).unlink(missing_ok=True)
    deadline = time.monotonic() + TIMEOUT
    try:
        if args.language == 'python':
            result = build_python(args, out, deadline)
        elif args.language in ('javascript', 'typescript'):
            import js_builder
            result = js_builder.build(sys.modules[__name__], args, out, deadline)
        elif args.language == 'go':
            import go_builder
            result = go_builder.build(sys.modules[__name__], args, out, deadline)
        elif args.language == 'dotnet':
            import dotnet_builder
            result = dotnet_builder.build(sys.modules[__name__], args, out, deadline)
        elif args.language == 'java':
            import java_builder
            result = java_builder.build(sys.modules[__name__], args, out, deadline)
        else:
            raise Rejected('BUILD_FAILED', 'Language is not supported')
    except Rejected as error:
        (out / 'component.wasm').unlink(missing_ok=True)
        result = error.result
    (out / '.result.json.tmp').write_text(json.dumps(result, sort_keys=True, separators=(',', ':')) + '\n')
    os.replace(out / '.result.json.tmp', out / 'result.json')


def build_python(args, out, deadline):
    try:
        request = json.loads(read(args.input, 'request.json', MAX_REQUEST))
        source = read(args.input, 'source.py', MAX_SOURCE)
        if (not isinstance(request, dict) or type(request.get('version')) is not int or request.get('version') != 1
                or request.get('language') != args.language):
            raise ValueError()
    except (ValueError, OSError, RecursionError):
        raise Rejected('BUILD_FAILED', 'Invalid build input') from None
    if request.get('sourceDigest') != digest(source):
        raise Rejected('SOURCE_DIGEST_MISMATCH', 'Source digest does not match request')
    entrypoint = request.get('entrypoint', 'main')
    if not isinstance(entrypoint, str):
        raise Rejected('ENTRYPOINT_NOT_FOUND', 'Invalid entrypoint')
    environment, settings_evidence = settings(request)
    is_class = validate_source(source, entrypoint)
    use_logging = any(
        (isinstance(node, ast.Import) and any(alias.name.split('.')[0] == 'logging' for alias in node.names))
        or (isinstance(node, ast.ImportFrom) and (node.module or '').split('.')[0] == 'logging')
        for node in ast.walk(ast.parse(source)))
    use_http, use_secret = falcone_helpers(source)
    generated = wrapper(entrypoint, is_class, environment, use_logging, use_http, use_secret)
    with tempfile.TemporaryDirectory(prefix='build-', dir='/work') as directory:
        work = Path(directory)
        world = source_world(work, use_http, use_secret)
        app = work / 'app'
        app.mkdir()
        run(['componentize-py', '-d', str(world), '-w', 'function',
             'bindings', str(app)], deadline, work)
        (app / 'source.py').write_bytes(source)
        (app / 'sample_app.py').write_text(generated)
        # Guest preopens include only app and compiler-created stdlib/helper
        # directories. Protect the copied source and generated bindings too.
        for path in app.rglob('*'):
            path.chmod(0o555 if path.is_dir() else 0o444)
        app.chmod(0o555)
        try:
            run(['componentize-py', '-d', str(world), '-w', 'function',
                 'componentize', '--stub-wasi', '-p', str(app), 'sample_app',
                 '-o', 'inner.wasm'], deadline, work)
            run(['wac', 'compose', str(ROOT / 'sample.wac'), '--dep',
                 'falcone:python-sample=inner.wasm', '-o', 'component.wasm'], deadline, work)
            run(['wasm-tools', 'strip', '--delete', '^(name|component-name)$',
                 'component.wasm', '-o', 'component.wasm'], deadline, work)
            with regular(work, 'component.wasm', sys.maxsize) as component_file:
                if os.fstat(component_file.fileno()).st_size > MAX_COMPONENT:
                    raise Rejected('COMPONENT_TOO_LARGE', 'Component exceeds 18 MiB')
                component = component_file.read(MAX_COMPONENT + 1)
                if len(component) > MAX_COMPONENT:
                    raise Rejected('COMPONENT_TOO_LARGE', 'Component exceeds 18 MiB')
            wit = run(['wasm-tools', 'component', 'wit', 'component.wasm'],
                      deadline, work, capture=True)
            from component_metadata import inspect_wit
            profile = json.loads((ROOT / 'owner.json').read_text())
            allowance = expected_imports(profile['evidence']['januaryAlphaAllowance'], use_http, use_secret)
            inspection = inspect_wit(wit, allowance)
            if (not inspection['compatible'] or sorted(inspection['imports'])
                    != sorted(allowance['imports'])):
                raise Rejected('UNSUPPORTED_IMPORTS', 'Component imports or exports are not allowed')
            artifact_digest = digest(component)
            build_record = dict(profile=profile['id'], compilerImage=allowance['compiler']['image'],
                                componentizePy=allowance['componentizePy'], cpython=allowance['cpython'],
                                wasmtimeVersion=profile['wasmtimeVersion'], entryPoint=allowance['entryPoint'],
                                wrapper=dict(originalEntryPoint=entrypoint, digest=digest(generated.encode())),
                                environment=settings_evidence,
                                wac='0.12.0', wasmTools='1.240.0')
            # Scope, grants and execution policy must be filled by Falcone,
            # never chosen by a source compiler. See README integration boundary.
            manifest = dict(manifestVersion='1', artifactDigest=artifact_digest,
                            languageProfile=dict(name='python', version=profile['toolchainVersion']),
                            engineVersion=profile['wasmtimeVersion'], wasiVersion=profile['wasiVersion'],
                            interfaceVersion='0.2.0', imports=inspection['imports'],
                            budgets=dict(fuel=100_000_000, memoryBytes=256 * 1024 * 1024,
                                         timeoutMs=30_000, maxHostCalls=max_host_calls(use_http, use_secret)),
                            grants=[], effectiveConfiguration={},
                            provenance=dict(ref='urn:falcone:build-result:build',
                                            digest=digest(json.dumps(build_record, sort_keys=True,
                                                                     separators=(',', ':')).encode())),
                            sbom=dict(ref='urn:falcone:compiler:requirements.lock',
                                      digest=digest((ROOT / 'requirements.lock').read_bytes())))
            result = dict(version=1, status='succeeded', artifactDigest=artifact_digest,
                          componentSize=len(component), sourceDigest=digest(source),
                          build=build_record, manifest=manifest)
            (out / 'component.wasm').write_bytes(component)
        finally:
            # TemporaryDirectory must be able to remove the protected tree.
            app.chmod(0o755)
            for path in app.rglob('*'):
                if path.is_dir():
                    path.chmod(0o755)
    return result


def upload(args):
    address = urlsplit(args.url)
    if (address.scheme != 'https' or not address.hostname or address.username is not None
            or address.password is not None or address.fragment):
        raise ValueError('an exact HTTPS URL is required')
    if address.port is not None and not 1 <= address.port <= 65535:
        raise ValueError('invalid HTTPS port')
    # Credential mounts may be projected-volume symlinks. They are trusted input
    # supplied by the Job, unlike all contents of /out.
    token = Path(args.token_file).read_bytes()
    if not 1 <= len(token) <= 8192 or any(byte < 33 or byte > 126 for byte in token):
        raise ValueError('invalid upload token')
    context = ssl.create_default_context(cafile=args.ca_file)
    result_bytes = read(args.out, 'result.json', MAX_RESULT)
    result = json.loads(result_bytes)
    if not isinstance(result, dict) or type(result.get('version')) is not int or result.get('version') != 1 or result.get('status') not in ('failed', 'succeeded'):
        raise ValueError('invalid build result')
    # Single multipart POST to the exact URL; no inferred paths and no redirects.
    # Snapshot all untrusted bytes into an unnamed private spool before sending
    # any credential, so a still-running builder cannot race the upload.
    boundary = 'falcone-' + os.urandom(24).hex()
    with tempfile.TemporaryFile(dir='/tmp') as body:
        def part(name, content_type, stream):
            body.write((f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"; '
                        f'filename="{name}"\r\nContent-Type: {content_type}\r\n\r\n').encode())
            total, hash_state = 0, hashlib.sha256()
            while chunk := stream.read(65536):
                total += len(chunk)
                if total > MAX_COMPONENT:
                    raise ValueError('component too large')
                body.write(chunk)
                hash_state.update(chunk)
            body.write(b'\r\n')
            return total, 'sha256:' + hash_state.hexdigest()
        import io
        part('result.json', 'application/json', io.BytesIO(result_bytes))
        if result['status'] == 'succeeded':
            with regular(args.out, 'component.wasm', MAX_COMPONENT) as stream:
                size, artifact_digest = part('component.wasm', 'application/wasm', stream)
            if size != result.get('componentSize') or artifact_digest != result.get('artifactDigest'):
                raise ValueError('component integrity mismatch')
        body.write(f'--{boundary}--\r\n'.encode())
        length = body.tell()
        for attempt in range(3):
            connection = http.client.HTTPSConnection(address.hostname, address.port or 443,
                                                     timeout=30, context=context)
            try:
                body.seek(0)
                connection.request('POST', (address.path or '/') + ('?' + address.query if address.query else ''),
                                   body=body, headers={'Authorization': 'Bearer ' + token.decode('ascii'),
                                                      'Content-Type': 'multipart/form-data; boundary=' + boundary,
                                                      'Content-Length': str(length)})
                response = connection.getresponse()
                if 200 <= response.status < 300:
                    return
                if response.status < 500 or response.status > 599:
                    raise ValueError('upload refused')
            except (OSError, http.client.HTTPException):
                pass
            finally:
                connection.close()
            if attempt < 2:
                time.sleep(attempt + 1)
        raise ValueError('upload failed after three attempts')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    build_parser = commands.add_parser('build')
    build_parser.add_argument('--language', required=True)
    build_parser.add_argument('--in', dest='input', required=True)
    build_parser.add_argument('--out', required=True)
    upload_parser = commands.add_parser('upload')
    for option in ('out', 'url', 'token-file', 'ca-file'):
        upload_parser.add_argument('--' + option, required=True)
    args = parser.parse_args()
    try:
        (build if args.command == 'build' else upload)(args)
    except Exception:
        # Broken image, invalid upload data or upload transport failure. Never
        # leak arbitrary exception text (including paths, TLS details or tokens).
        print('Builder infrastructure or upload failure', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
