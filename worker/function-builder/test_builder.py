"""Host-side validation and real TLS transport regressions; no user code imported."""
import argparse
import contextlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import logging
import os
from pathlib import Path
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

import builder
import clock_fixture

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'qualification/python'))


class BuilderTests(unittest.TestCase):
    def test_source_diagnostics(self):
        for source, code, line in [
                (b'def main(:', 'SYNTAX_ERROR', 1),
                (b'\x00', 'SYNTAX_ERROR', 1),
                (b'def other(p): return p', 'ENTRYPOINT_NOT_FOUND', None),
                (b'import unavailable_test_module\ndef main(p): return p', 'IMPORT_NOT_AVAILABLE', None)]:
            with self.subTest(code=code), self.assertRaises(builder.Rejected) as error:
                builder.validate_source(source, 'main')
            self.assertEqual(error.exception.result['code'], code)
            if line:
                self.assertEqual(error.exception.result['line'], line)
        self.assertTrue(builder.validate_source(b'class Handler:\n def handle(self, p): return p', 'main'))
        self.assertFalse(builder.validate_source(b'def main(p): return p', 'main'))

    def test_settings(self):
        values, evidence = builder.settings({'environment': {'APP_NAME': 'café'}})
        self.assertEqual(values['APP_NAME'], 'café')
        self.assertEqual(evidence['names'], ['APP_NAME'])
        self.assertNotIn('café', json.dumps(evidence))
        for entrypoint in ('ENTRYPOINT', 'IS_CLASS', 'ENVIRONMENT'):
            compile(builder.wrapper(entrypoint, False), '<trusted-wrapper>', 'exec')

    def test_settings_accepted(self):
        for environment in ({'mode_x': 'v'}, {'Mixed_Case9': 'v'}, {'_': 'v'}, {'mode_x': 'a', 'MODE_X': 'b'},
                            {'A': 'x' * 4096}, {'A': 'é' * 2048},
                            {name: 'x' * 4096 for name in ('a', 'b', 'c', 'd')},
                            {'n%d' % index: '' for index in range(32)}, {'n' * 65: ''}, {}):
            with self.subTest(names=list(environment)[:4]):
                values, evidence = builder.settings({'environment': environment})
                self.assertEqual(values, environment)
                self.assertEqual(evidence['names'], sorted(environment))

    def test_settings_refused_with_their_own_message(self):
        name_rule = ('Setting name must start with an ASCII letter or underscore and use only ASCII '
                     'letters, digits and underscore')
        secret_rule = ('Setting name must not contain SECRET, PASSWORD, TOKEN, KEY or CREDENTIAL '
                       'in any letter case')
        value = 'do-not-print'
        cases = [
            (None, 'Plain settings must be a JSON object'),
            ([], 'Plain settings must be a JSON object'),
            ({'n%d' % index: value for index in range(33)}, 'At most 32 plain settings are allowed'),
            ({'9a': value}, name_rule + ': 9a'),
            ({'a-b': value}, name_rule + ': a-b'),
            ({'é': value}, name_rule + ': é'),
            ({'a\n': value}, name_rule + ': a\n'),
            ({'': value}, name_rule + ': '),
            ({'-' * 64: value}, name_rule + ': ' + '-' * 64),
            ({'-' * 65: value}, name_rule),
            ({'\ud800': value}, name_rule),
            ({'a' * 62 + 'key': value}, secret_rule),
            ({'A': 1}, 'Setting value must be a string: A'),
            ({'A': None}, 'Setting value must be a string: A'),
            ({'A': value + '\x00'}, 'Setting value must not contain NUL: A'),
            ({'A': value + '\ud800'}, 'Setting value must be valid UTF-8 text: A'),
            ({'mode_x': 'x' * 4097}, 'Setting value must be at most 4 KiB as UTF-8: mode_x'),
            ({'A': 'é' * 2049}, 'Setting value must be at most 4 KiB as UTF-8: A'),
            ({**{name: 'x' * 4096 for name in 'abcd'}, 'e': 'x'},
             'Setting values together must be at most 16 KiB as UTF-8'),
        ]
        for name in ('api_key', 'Token_x', 'a_Secret', 'PassWord', 'credentials', 'API_KEY'):
            cases.append(({name: value}, secret_rule + ': ' + name))
        for environment, message in cases:
            with self.subTest(message=message), self.assertRaises(builder.Rejected) as error:
                builder.settings({'environment': environment})
            self.assertEqual(error.exception.result, dict(version=1, status='failed',
                                                          code='SETTING_NOT_ALLOWED', message=message))
            self.assertNotIn(value, message)
            self.assertNotIn('xxxx', message)

    def test_refused_setting_is_a_user_failure_without_compiler(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = b'def main(p): return p'
            (root / 'source.py').write_bytes(source)
            (root / 'request.json').write_text(json.dumps(dict(version=1, language='python',
                sourceDigest=builder.digest(source), environment={'ACCESS_TOKEN': 'refused'})))
            args = ['builder', 'build', '--language', 'python', '--in', str(root), '--out', str(root / 'out')]
            with patch.object(sys, 'argv', args), patch.object(builder, 'run') as tool:
                self.assertEqual(builder.main(), 0)
                tool.assert_not_called()
            result = json.loads((root / 'out/result.json').read_text())
            self.assertEqual(result['status'], 'failed')
            self.assertEqual(result['code'], 'SETTING_NOT_ALLOWED')
            self.assertNotIn('refused', json.dumps(result))

    def test_expired_deadline_never_starts_a_tool(self):
        with patch.object(builder.subprocess, 'Popen') as process:
            with self.assertRaises(builder.Rejected) as error:
                builder.run(['componentize-py'], 0, Path('.'))
            self.assertEqual(error.exception.result['code'], 'BUILD_TIMEOUT')
            process.assert_not_called()

    def test_qualification_diagnostics_are_opt_in_and_never_in_result(self):
        import time
        tool = [sys.executable, '-c', 'import sys; print("x" * 70000 + "tool error CS0001", file=sys.stderr); sys.exit(1)']
        for enabled in ('', '1'):
            output = io.StringIO()
            with patch.dict(os.environ, {'FS_BUILDER_DIAGNOSTICS': enabled}), contextlib.redirect_stderr(output):
                with self.assertRaises(builder.Rejected) as error:
                    builder.run(tool, time.monotonic() + 10, Path('.'))
            self.assertEqual('tool error CS0001' in output.getvalue(), enabled == '1')
            self.assertLessEqual(len(output.getvalue().encode()), 65537)
            self.assertNotIn('CS0001', json.dumps(error.exception.result))

    def test_timeout_wins_when_the_child_exits_during_cleanup(self):
        from unittest.mock import Mock
        process = Mock(pid=12345)
        process.wait.side_effect = [subprocess.TimeoutExpired('tool', 1), 0]
        with patch.object(builder.subprocess, 'Popen', return_value=process), patch.object(
                builder.time, 'monotonic', return_value=0), patch.object(
                builder.os, 'killpg', side_effect=ProcessLookupError):
            with self.assertRaises(builder.Rejected) as error:
                builder.run(['componentize-py'], 1, Path('.'))
            self.assertEqual(error.exception.result['code'], 'BUILD_TIMEOUT')

    def test_timeout_wins_over_a_late_success(self):
        from unittest.mock import Mock
        process = Mock(returncode=0)
        with patch.object(builder.subprocess, 'Popen', return_value=process), patch.object(
                builder.time, 'monotonic', side_effect=[0, 0, 2]):
            with self.assertRaises(builder.Rejected) as error:
                builder.run(['componentize-py'], 1, Path('.'))
            self.assertEqual(error.exception.result['code'], 'BUILD_TIMEOUT')

    def test_untrusted_files(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'regular').write_bytes(b'12345')
            (root / 'link').symlink_to(root / 'regular')
            (root / 'folder').mkdir()
            os.mkfifo(root / 'fifo')
            for name in ('regular', 'link', 'folder', 'fifo'):
                with self.subTest(name=name), self.assertRaises((ValueError, OSError)):
                    builder.read(root, name, 4)

    def test_import_export_check(self):
        from check_sample import inspect_wit
        allowance = {'entryPoint': 'falcone:host/handler@0.2.0#handle', 'imports': []}
        self.assertFalse(inspect_wit('world x {\n  import wasi:sockets/network@0.2.0;\n  export falcone:host/handler@0.2.0;\n}', allowance)['compatible'])
        self.assertFalse(inspect_wit('world x {\n  export extra: func();\n}', allowance)['compatible'])

    def test_failure_does_not_reuse_artifact(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'source.py').write_bytes(b'def main(p): return p')
            (root / 'request.json').write_text(json.dumps(dict(version=1, language='python', sourceDigest='bad')))
            out = root / 'out'
            out.mkdir()
            (out / 'component.wasm').write_bytes(b'stale')
            builder.build(argparse.Namespace(language='python', input=root, out=out))
            self.assertEqual(json.loads((out / 'result.json').read_text())['code'], 'SOURCE_DIGEST_MISMATCH')
            self.assertFalse((out / 'component.wasm').exists())

    def test_builder_reports_rejected_component_metadata(self):
        import shutil
        original_temporary_directory = tempfile.TemporaryDirectory
        with original_temporary_directory() as directory:
            root = Path(directory)
            repository = Path(__file__).resolve().parents[2]
            profile = json.loads((repository / 'docs/contracts/language-profile-matrix.json').read_text())['profiles']['python']
            (root / 'owner.json').write_text(json.dumps(profile))
            shutil.copyfile(builder.ROOT / 'wrapper.py.in', root / 'wrapper.py.in')
            shutil.copyfile(repository / 'worker/wit/host.wit', root / 'host.wit')
            shutil.copyfile(repository / 'worker/wit/clock.wit', root / 'clock.wit')
            source = b'def main(p): return p'
            (root / 'source.py').write_bytes(source)
            (root / 'request.json').write_text(json.dumps(dict(version=1, language='python', sourceDigest=builder.digest(source))))
            def temporary_directory(**kwargs):
                return original_temporary_directory(prefix=kwargs['prefix'], dir=root)
            def tool(command, *args, **kwargs):
                if command[0] == 'wac':
                    (args[1] / 'component.wasm').write_bytes(b'\x00asm\x0d\x00\x01\x00')
                if command[0] == 'wasm-tools':
                    return 'world bad {\n  import wasi:sockets/network@0.2.0;\n  export falcone:host/handler@0.2.0;\n}'
            with patch.object(builder, 'ROOT', root), patch.object(builder.tempfile, 'TemporaryDirectory', temporary_directory), patch.object(builder, 'run', tool):
                builder.build(argparse.Namespace(language='python', input=root, out=root / 'out'))
            result = json.loads((root / 'out/result.json').read_text())
            self.assertEqual(result['code'], 'UNSUPPORTED_IMPORTS')
            self.assertFalse((root / 'out/component.wasm').exists())

    def test_wrapper_handles_print_reserved_params_and_errors(self):
        # Compile the trusted generated wrapper with synthetic bindings. User
        # modules are represented by a fixture object, never imported from /out.
        import types
        exports = types.ModuleType('wit_world.exports')
        exports.Handler = object
        handler = types.ModuleType('wit_world.exports.handler')
        handler.HandlerError_Failed = lambda value: value
        class Err(Exception):
            pass
        source = types.ModuleType('source')
        source.main = lambda params: {'seen': params}
        bindings = types.ModuleType('componentize_py_types')
        bindings.Err = Err
        world = types.ModuleType('wit_world')
        world.exports = exports
        imports = types.ModuleType('wit_world.imports')
        records = []
        imports.logging = types.SimpleNamespace(Level=types.SimpleNamespace(INFO='info'),
            log=lambda severity, message, fields: records.append(message))
        imports.clock = clock_fixture.bindings()
        with clock_fixture.restored_time(), patch.dict('sys.modules', {'source': source, 'wit_world': world,
                        'wit_world.exports': exports, 'wit_world.exports.handler': handler,
                        'componentize_py_types': bindings, 'wit_world.imports': imports}), patch.object(logging.root, 'handlers', []), patch.multiple(
                logging, time=logging.time, logProcesses=logging.logProcesses,
                logThreads=logging.logThreads, logMultiprocessing=logging.logMultiprocessing,
                logAsyncioTasks=getattr(logging, 'logAsyncioTasks', True), create=True), contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            namespace = {}
            with patch.dict(os.environ, {}, clear=False):
                original_import = __import__
                def importing(name, *args, **kwargs):
                    if name == 'source':
                        self.assertEqual(os.environ['APP_NAME'], 'café')
                    return original_import(name, *args, **kwargs)
                with patch('builtins.__import__', importing):
                    exec(compile(builder.wrapper('main', False, {'APP_NAME': 'café'}),
                                 '<trusted-wrapper>', 'exec'), namespace)
            result = namespace['Handler']().handle(b'{"__ow_path":"/", "value":2}')
            self.assertEqual(json.loads(result), {'seen': {'value': 2}})
            def logged(_):
                import logging
                print('hello')
                logging.warning('warning')
                print('partial', end='')
                return 1
            namespace['_call'] = logged
            with patch.object(
                    os, 'getpid', side_effect=AssertionError('guest process metadata unavailable')):
                namespace['Handler']().handle(b'{}')
            self.assertEqual(records, ['hello', 'WARNING:root:warning', 'partial'])
            # One record per line: the worker's redaction test reads the same file.
            printed = json.loads((Path(__file__).resolve().parents[1]
                                  / 'tests/fixtures/multiline-secret-print.json').read_text())
            records.clear()
            namespace['_call'] = lambda _: print(printed['value'])
            namespace['Handler']().handle(b'{}')
            self.assertEqual(records, printed['records'])
            records.clear()
            namespace['_call'] = lambda _: print('é' * 10000)
            namespace['Handler']().handle(b'{}')
            self.assertEqual(records[-1], 'Further log output omitted')
            self.assertLessEqual(len(''.join(records[:-1]).encode()), 16384)
            records.clear()
            namespace['_call'] = lambda _: print('€' * 10000)
            namespace['Handler']().handle(b'{}')
            self.assertEqual(records, ['€' * 5461, 'Further log output omitted'])
            records.clear()
            namespace['_call'] = lambda _: print('x\n' * 250)
            namespace['Handler']().handle(b'{}')
            self.assertEqual(len(records), 201)
            records.clear()
            def fail(_):
                print('before error', end='')
                raise RuntimeError('x' * 4000)
            for value in (None, True, 3, 'hello', [1, 'two']):
                namespace['_call'] = lambda params, value=value: value
                self.assertEqual(json.loads(namespace['Handler']().handle(b'{}')), value)
            namespace['_call'] = fail
            with self.assertRaises(Err) as error:
                namespace['Handler']().handle(b'{}')
            self.assertLessEqual(len(str(error.exception).encode()), 2048)
            self.assertTrue(str(error.exception).startswith('RuntimeError:'))
            self.assertEqual(records, ['before error'])


class UploadTests(unittest.TestCase):
    def test_invalid_urls_are_rejected_before_credentials_are_read(self):
        for url in ('http://example.invalid/x', 'https://user@example.invalid/x',
                    'https://example.invalid:0/x', 'https://example.invalid/x#fragment'):
            with self.subTest(url=url), patch.object(Path, 'read_bytes') as read:
                with self.assertRaises(ValueError):
                    builder.upload(argparse.Namespace(url=url))
                read.assert_not_called()

    def test_real_tls_success_refusal_retries_redirect_and_connection_loss(self):
        def openssl(arguments, data=None):
            return subprocess.run(['openssl', *arguments], input=data, capture_output=True, check=True).stdout
        key = openssl(['genpkey', '-algorithm', 'RSA', '-pkeyopt', 'rsa_keygen_bits:2048'])
        cert = openssl(['req', '-new', '-x509', '-days', '1', '-key', '/dev/stdin',
                        '-subj', '/CN=localhost', '-addext', 'subjectAltName=DNS:localhost'], key)
        requests = []
        statuses = []
        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass
            def do_POST(self):
                body = self.rfile.read(int(self.headers['Content-Length']))
                requests.append((self.path, self.headers['Authorization'], body))
                status = statuses.pop(0)
                if status is None:
                    self.connection.shutdown(socket.SHUT_RDWR)
                    return
                self.send_response(status)
                if status == 302:
                    self.send_header('Location', 'https://other.invalid/leak')
                self.send_header('Content-Length', '0')
                self.end_headers()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            ca = root / 'ca.pem'
            ca.write_bytes(cert)
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            # Private key and the synthetic upload token stay only in memory.
            read_fd, write_fd = os.pipe()
            try:
                os.write(write_fd, key)
                os.close(write_fd)
                context.load_cert_chain(ca, '/dev/fd/' + str(read_fd))
            finally:
                os.close(read_fd)
            with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
                server.socket = context.wrap_socket(server.socket, server_side=True)
                thread = threading.Thread(target=server.serve_forever)
                thread.start()
                component = b'\x00asm\x0d\x00\x01\x00'
                (root / 'component.wasm').write_bytes(component)
                (root / 'result.json').write_text(json.dumps(dict(version=1, status='succeeded',
                    componentSize=len(component), artifactDigest=builder.digest(component))))
                original_read = Path.read_bytes
                def read(path):
                    if str(path) == 'memory-token':
                        return b'synthetic-test-value'
                    return original_read(path)
                args = argparse.Namespace(out=root, token_file='memory-token', ca_file=ca,
                                          url=f'https://localhost:{server.server_port}/exact/upload?build=one')
                try:
                    with patch.object(Path, 'read_bytes', read), patch.object(builder.time, 'sleep'):
                        for sequence, success in [([200], True), ([403], False), ([302], False),
                                                  ([503, 502, 201], True), ([500, 500, 500], False),
                                                  ([None, 200], True)]:
                            requests.clear()
                            statuses[:] = sequence
                            if success:
                                builder.upload(args)
                            else:
                                with self.assertRaises(ValueError):
                                    builder.upload(args)
                            self.assertEqual(len(requests), len(sequence))
                            for path, auth, body in requests:
                                self.assertEqual(path, '/exact/upload?build=one')
                                self.assertEqual(auth, 'Bearer synthetic-test-value')
                                self.assertIn(b'name="result.json"', body)
                                self.assertIn(component, body)
                        # Failure reports contain no component part.
                        (root / 'result.json').write_text('{"version":1,"status":"failed","code":"BUILD_FAILED","message":"failed"}')
                        statuses[:] = [200]
                        builder.upload(args)
                        self.assertNotIn(b'name="component.wasm"', requests[-1][2])
                finally:
                    server.shutdown()
                    thread.join()


class ClusterHarnessTests(unittest.TestCase):
    def test_dotnet_cluster_input_diagnostics_and_labelled_cleanup(self):
        import cluster_backend
        from subprocess import CompletedProcess
        created, deleted = [], []
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'Function.cs').write_text('public static class Function {}')
            (root / 'request.json').write_text('{}')
            def command(*args, data=None, **kwargs):
                if args[0] == 'create':
                    created.append(json.loads(data))
                elif args[0] == 'exec':
                    return CompletedProcess([], 0, stdout=b'0')
                elif args[0] == 'cp':
                    (root / 'result.json').write_text('{"status":"failed","code":"BUILD_FAILED"}')
                elif args[0] == 'logs':
                    return CompletedProcess([], 0, stdout=b'NativeAOT tool error')
                elif args[0] == 'get':
                    return CompletedProcess([], 0, stdout=json.dumps({'metadata': created[0]['metadata']}).encode())
                elif args[0] == 'delete':
                    deleted.append(args[1])
                return CompletedProcess([], 0, stdout=b'')
            diagnostics = io.StringIO()
            with patch.dict(os.environ, {'FS_TEST_CLUSTER': '1', 'FS_TEST_NAMESPACE_MODE': 'shared',
                                         'FS_TEST_NAMESPACE': 'in-falcone-staging'}, clear=True), patch.object(
                    cluster_backend, 'command', command), contextlib.redirect_stderr(diagnostics):
                cluster_backend.build('example', root, root, 'dotnet')
        self.assertIn('Function.cs', created[0]['binaryData'])
        self.assertEqual(created[2]['spec']['containers'][0]['env'],
                         [{'name': 'FS_BUILDER_DIAGNOSTICS', 'value': '1'}])
        self.assertIn('NativeAOT tool error', diagnostics.getvalue())
        self.assertEqual(deleted, ['pod', 'networkpolicy', 'configmap'])

    def test_gate_and_namespace_checks_precede_all_mutation(self):
        import cluster_backend
        for env, expected in [({}, 'FS_TEST_CLUSTER'),
                              ({'FS_TEST_CLUSTER': '1'}, 'FS_TEST_NAMESPACE_MODE'),
                              ({'FS_TEST_CLUSTER': '1', 'FS_TEST_NAMESPACE_MODE': 'shared',
                                'FS_TEST_NAMESPACE': 'other'}, 'FS_TEST_NAMESPACE')]:
            with patch.dict(os.environ, env, clear=True), patch.object(cluster_backend, 'command') as command:
                with self.assertRaisesRegex(ValueError, expected):
                    cluster_backend.build('example@sha256:unused', Path('.'), Path('.'))
                command.assert_not_called()

    def test_cluster_runtime_gate_and_namespace_checks(self):
        import cluster_runtime
        for env, expected in [({}, None), ({'FS_TEST_CLUSTER': '1'}, 'FS_TEST_NAMESPACE_MODE'),
                              ({'FS_TEST_CLUSTER': '1', 'FS_TEST_NAMESPACE_MODE': 'shared',
                                'FS_TEST_NAMESPACE': 'other'}, 'FS_TEST_NAMESPACE')]:
            with patch.dict(os.environ, env, clear=True), patch.object(cluster_runtime, 'command') as command:
                if expected:
                    with self.assertRaisesRegex(ValueError, expected):
                        cluster_runtime.qualify('image', '.', 'runner', 'compiler')
                else:
                    cluster_runtime.qualify('image', '.', 'runner', 'compiler')
                command.assert_not_called()

    def test_runtime_cleanup_refuses_a_foreign_object(self):
        import cluster_runtime
        from subprocess import CompletedProcess
        calls = []
        def command(*args, **kwargs):
            calls.append(args)
            if args[0] == 'create':
                raise ValueError('simulated create failure')
            return CompletedProcess([], 0, stdout=b'{"metadata":{"labels":{"falcone.test/run":"someone-else"}}}')
        with patch.dict(os.environ, {'FS_TEST_CLUSTER': '1', 'FS_TEST_NAMESPACE_MODE': 'shared',
                                     'FS_TEST_NAMESPACE': 'in-falcone-staging'}, clear=True), patch.object(
                cluster_runtime, 'command', command):
            with self.assertRaisesRegex(ValueError, 'another run'):
                cluster_runtime.qualify('image', '.', 'runner', 'compiler')
        self.assertFalse(any(call[0] == 'delete' for call in calls))

    def test_cleanup_refuses_an_object_without_our_label(self):
        import cluster_backend
        from subprocess import CompletedProcess
        calls = []
        def command(*args, **kwargs):
            calls.append(args)
            if args[0] == 'create' and len([c for c in calls if c[0] == 'create']) == 2:
                raise ValueError('simulated policy creation failure')
            if args[0] == 'get':
                return CompletedProcess([], 0, stdout=b'{"metadata":{"labels":{"falcone.test/run":"someone-else"}}}')
            return CompletedProcess([], 0, stdout=b'')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'source.py').write_bytes(b'def main(p): return p')
            (root / 'request.json').write_text('{}')
            with patch.dict(os.environ, {'FS_TEST_CLUSTER': '1', 'FS_TEST_NAMESPACE_MODE': 'shared',
                                         'FS_TEST_NAMESPACE': 'in-falcone-staging'}, clear=True), patch.object(
                    cluster_backend, 'command', command):
                with self.assertRaisesRegex(ValueError, 'another run'):
                    cluster_backend.build('example', root, root)
        self.assertFalse(any(call[0] == 'delete' for call in calls))



class HttpHelperTests(unittest.TestCase):
    def test_only_helper_sources_select_the_http_specific_world(self):
        for source in [b'import falcone\ndef main(p): return p',
                       b'from falcone import *\ndef main(p): return http',
                       b'import falcone\ndef main(p): f = falcone; return f.http(p)',
                       b'import falcone\ndef main(p): return getattr(falcone, "http")',
                       b'from falcone import nope\ndef main(p): return p',
                       b'import falcone\ndef main(p): return falcone.http("GET", "https://allowed.test/")',
                       b'import falcone as f\ndef main(p): return f.http("GET", p)',
                       b'from falcone import http as fetch\ndef main(p): return fetch("GET", p)']:
            builder.validate_source(source, 'main')
            self.assertTrue(builder.uses_http(source))
        for source in [b'def main(p): return "falcone.http"', b'# falcone.http\ndef main(p): return p']:
            self.assertFalse(builder.uses_http(source))
        allowance = {'imports': ['falcone:host/cancellation@0.2.0', 'falcone:host/logging@0.2.0', 'falcone:host/http@0.2.0', 'falcone:host/storage@0.2.0'],
                     'sourceImports': ['falcone:host/cancellation@0.2.0', 'falcone:host/logging@0.2.0'],
                     'httpHelperImports': ['falcone:host/http@0.2.0']}
        self.assertEqual(builder.expected_imports(allowance, False)['imports'], allowance['imports'])
        self.assertEqual(builder.expected_imports(allowance, True)['imports'], allowance['sourceImports'] + allowance['httpHelperImports'])
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in ('host.wit', 'clock.wit'):
                (root / name).write_text((Path(__file__).resolve().parents[1] / 'wit' / name).read_text())
            with patch.object(builder, 'ROOT', root):
                plain = builder.source_world(root, False).read_text()
                http = builder.source_world(root, True).read_text()
            self.assertIn('    import logging;', plain)
            # Apart from the clock interface, a plain source's world is host.wit's.
            clock = (root / 'clock.wit').read_text().split('\n', 1)[1]
            self.assertEqual(plain.replace('    import clock;\n', '').replace(clock, ''),
                             (root / 'host.wit').read_text())
            self.assertIn('    import clock;', plain)
            self.assertIn('    import http;', http)
            for name in ['storage', 'events', 'workflows', 'invocation-context', 'cancellation', 'progress']:
                self.assertNotIn('    import ' + name + ';', http)
        self.assertNotIn('from wit_world.imports import http', builder.wrapper('main', False))
        self.assertIn('from wit_world.imports import http', builder.wrapper('main', False, use_http=True))

    def test_http_result_and_errors_are_sanitized(self):
        import types
        class Err(Exception):
            def __init__(self, value):
                self.value = value
        http = types.SimpleNamespace(Header=lambda name, value: (name, value))
        imported = types.ModuleType('wit_world.imports')
        imported.http = http
        modules = {'wit_world': types.ModuleType('wit_world'), 'wit_world.imports': imported}
        namespace = {'Err': Err, 'sys': types.SimpleNamespace(modules={})}
        with patch.dict(sys.modules, modules):
            exec(builder.HTTP_HELPER, namespace)
        http.request = lambda *args: types.SimpleNamespace(status=200, headers=[types.SimpleNamespace(name='x', value='y')], body=b'ok')
        self.assertEqual(namespace['_falcone_http']('GET', 'https://allowed.test/'),
                         {'status': 200, 'headers': [('x', 'y')], 'body': b'ok'})
        for tag, code in [('denied', 'HTTP_DENIED'), ('timeout', 'HTTP_TIMEOUT'),
                          ('limit-exceeded', 'HTTP_LIMIT'), ('cancelled', 'HTTP_FAILED')]:
            def fail(*args):
                raise Err(tag)
            http.request = fail
            with self.assertRaisesRegex(RuntimeError, '^' + code + '$'):
                namespace['_falcone_http']('GET', 'https://allowed.test/')


class SecretHelperTests(unittest.TestCase):
    def test_each_helper_is_selected_only_by_its_use(self):
        for source, expected in [
                (b'import falcone\ndef main(p): return falcone.secret("A")', (False, True)),
                (b'import falcone as f\ndef main(p): return f.secret("A")', (False, True)),
                (b'from falcone import secret\ndef main(p): return secret("A")', (False, True)),
                (b'import falcone\ndef main(p): return falcone.http("GET", falcone.secret("A"))', (True, True)),
                (b'import falcone\ndef main(p): return getattr(falcone, "secret")("A")', (True, True)),
                (b'from falcone import *\ndef main(p): return secret("A")', (True, False)),
                (b'import falcone\ndef main(p): return falcone.http("GET", p)', (True, False)),
                (b'def main(secret): return "falcone.secret"', (False, False))]:
            with self.subTest(source=source):
                builder.validate_source(source, 'main')
                self.assertEqual(builder.falcone_helpers(source), expected)

    def test_world_imports_and_host_call_budget_follow_the_helpers(self):
        allowance = {'imports': ['falcone:host/cancellation@0.2.0', 'falcone:host/logging@0.2.0',
                                 'falcone:host/http@0.2.0', 'falcone:host/storage@0.2.0'],
                     'sourceImports': ['falcone:host/cancellation@0.2.0', 'falcone:host/logging@0.2.0'],
                     'httpHelperImports': ['falcone:host/http@0.2.0'],
                     'secretsHelperImports': ['falcone:host/secrets@0.2.0']}
        source = allowance['sourceImports']
        self.assertEqual(builder.expected_imports(allowance, False, True)['imports'],
                         source + allowance['secretsHelperImports'])
        self.assertEqual(builder.expected_imports(allowance, True, True)['imports'],
                         source + allowance['httpHelperImports'] + allowance['secretsHelperImports'])
        self.assertEqual([builder.max_host_calls(*helpers) for helpers in
                          [(False, False), (True, False), (False, True), (True, True)]], [1024, 1044, 1040, 1060])
        wit = Path(__file__).resolve().parents[1] / 'wit'
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            with patch.object(builder, 'ROOT', wit):
                plain = builder.source_world(work, False, False).read_text()
                self.assertIn('    import clock;', plain)
                self.assertNotIn('import secrets', plain)
                secret = builder.source_world(work, False, True).read_text()
            self.assertIn('    import secrets;', secret)
            self.assertIn('interface secrets {', secret)
            self.assertNotIn('    import http;', secret)
        self.assertNotIn('import secrets', builder.wrapper('main', False, use_http=True))
        self.assertIn('import secrets as _secrets', builder.wrapper('main', False, use_secret=True))

    def test_value_is_read_once_per_name_and_errors_are_sanitized(self):
        import types
        class Err(Exception):
            def __init__(self, value):
                self.value = value
        reads = []
        def get(name):
            reads.append(name)
            if name == 'OTHER':
                raise Err('denied')
            if name == 'BROKEN':
                raise ValueError('internal detail')
            return 'value of ' + name
        imported = types.ModuleType('wit_world.imports')
        imported.secrets = types.SimpleNamespace(get=get)
        modules = {'wit_world': types.ModuleType('wit_world'), 'wit_world.imports': imported}
        loaded = {}
        namespace = {'Err': Err, 'sys': types.SimpleNamespace(modules=loaded)}
        with patch.dict(sys.modules, modules):
            exec(builder.SECRET_HELPER, namespace)
        secret = loaded['falcone'].secret
        self.assertEqual([secret('A'), secret('A'), secret('B')], ['value of A', 'value of A', 'value of B'])
        self.assertEqual(reads, ['A', 'B'])
        for name, code in [('OTHER', 'SECRET_DENIED'), ('BROKEN', 'SECRET_FAILED')]:
            with self.assertRaisesRegex(RuntimeError, '^' + code + '$'):
                secret(name)


if __name__ == '__main__':
    unittest.main()
