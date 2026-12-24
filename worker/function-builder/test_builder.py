"""Host-side validation and real TLS transport regressions; no user code imported."""
import argparse
import contextlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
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

    def test_expired_deadline_never_starts_a_tool(self):
        with patch.object(builder.subprocess, 'Popen') as process:
            with self.assertRaises(builder.Rejected) as error:
                builder.run(['componentize-py'], 0, Path('.'))
            self.assertEqual(error.exception.result['code'], 'BUILD_TIMEOUT')
            process.assert_not_called()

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
        with patch.dict('sys.modules', {'source': source, 'wit_world': world,
                        'wit_world.exports': exports, 'wit_world.exports.handler': handler,
                        'componentize_py_types': bindings}), contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            namespace = {}
            exec(compile(builder.wrapper('main', False), '<trusted-wrapper>', 'exec'), namespace)
            result = namespace['Handler']().handle(b'{"__ow_path":"/", "value":2}')
            self.assertEqual(json.loads(result), {'seen': {'value': 2}})
            def fail(_):
                raise RuntimeError('x' * 4000)
            for value in (None, True, 3, 'hello', [1, 'two']):
                namespace['_call'] = lambda params, value=value: value
                self.assertEqual(json.loads(namespace['Handler']().handle(b'{}')), value)
            namespace['_call'] = fail
            with self.assertRaises(Err) as error:
                namespace['Handler']().handle(b'{}')
            self.assertLessEqual(len(str(error.exception).encode()), 2048)
            self.assertTrue(str(error.exception).startswith('RuntimeError:'))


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


if __name__ == "__main__":
    unittest.main()
