"""Hermetic transport tests. HTTP replaces TLS only at the connection factory."""
import contextlib
import hashlib
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch
import shutil
import socket
import ssl
import subprocess

import fetch
import qualify_fetch


def deliver_fixture(fixture, directory):
    """Exercise the same writer with a run-generated signed component for Rust."""
    component = bytes(fixture['component'])
    evidence = json.dumps(fixture['evidence']).encode()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            expected = '/v1/platform/functions/test-function/components/' + fixture['digest']
            if self.headers.get('Authorization') != 'Bearer dummy' or self.path not in (expected, expected + '.signature.json'):
                self.send_error(404)
                return
            body = evidence if self.path.endswith('.signature.json') else component
            self.send_response(200)
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            factory = lambda host, port, **_: http.client.HTTPConnection(host, port, timeout=1)
            with patch.object(fetch.http.client, 'HTTPSConnection', factory):
                fetch.fetch_one(f'https://127.0.0.1:{server.server_port}', 'dummy', {
                    'action_id': 'test-function', 'digest': fixture['digest']}, Path(directory))
        finally:
            server.shutdown()
            thread.join()


class FetchTests(unittest.TestCase):
    def test_init_retry_discards_uncatchable_kill_leftovers(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            staging = root / '.fetch-killed'
            staging.mkdir()
            (staging / 'component').write_bytes(b'partial')
            (root / ('a' * 64 + '.signature.json')).write_bytes(b'old evidence')
            fetch.reset_directory(root)
            self.assertEqual(list(root.iterdir()), [])

    @unittest.skipUnless(shutil.which('openssl'), 'openssl unavailable for run-local HTTPS stand-in')
    def test_real_https_standin_keeps_keys_in_memory_and_serves_digest_paths(self):
        component = b'\x00asm\x0d\x00\x01\x00'
        digest = 'sha256:' + hashlib.sha256(component).hexdigest()
        fixture = {'artifact': {'digest': digest,
                               'evidence': {'test': 'opaque evidence'}}, 'jwks': {'keys': []}}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'fixture.json').write_text(json.dumps(fixture))
            artifacts = root / 'artifacts'
            artifacts.mkdir()
            with socket.socket() as reservation:
                reservation.bind(('127.0.0.1', 0))
                port = reservation.getsockname()[1]
            script = qualify_fetch.SERVER.replace("pathlib.Path('/tmp/public')", f'pathlib.Path({str(root / "public")!r})').replace(
                "pathlib.Path('/fixture/fixture.json')", f'pathlib.Path({str(root / "fixture.json")!r})').replace(
                "('0.0.0.0',8443)", repr(('127.0.0.1', port)))
            server = subprocess.Popen(['python3', '-B', '-c', script], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            try:
                self.assertIn(b'certificate', server.stdout.readline())
                (root / 'public/component.wasm').write_bytes(component)
                context = ssl.create_default_context(cafile=str(root / 'public/ca.pem'))
                resolver = socket.getaddrinfo
                def resolve(host, *args, **kwargs):
                    return resolver('127.0.0.1' if host == 'alpha-standin.invalid' else host, *args, **kwargs)
                with patch.object(socket, 'getaddrinfo', resolve):
                    fetch.fetch_one(f'https://alpha-standin.invalid:{port}', 'alpha-test-only', {
                        'digest': digest, 'action_id': 'test-function'}, artifacts, context)
                    with self.assertRaises(ValueError):
                        fetch.fetch_one(f'https://alpha-standin.invalid:{port}', 'alpha-test-only', {
                            'digest': 'sha256:' + '0' * 64, 'action_id': 'test-function'}, artifacts, context)
                    self.assertFalse((artifacts / ('0' * 64 + '.wasm')).exists())
                self.assertEqual((artifacts / (digest[7:] + '.wasm')).read_bytes(), component)
                self.assertEqual(json.loads((artifacts / (digest[7:] + '.signature.json')).read_bytes()), fixture['artifact']['evidence'])
                for file in root.rglob('*'):
                    if file.is_file():
                        self.assertNotIn(b'PRIVATE KEY', file.read_bytes())
            finally:
                server.terminate()
                server.communicate(timeout=10)

    def test_configuration_errors_and_transport_errors_never_log_credentials(self):
        import io
        import os
        sentinel = 'dummy-credential-never-log'
        def contents(path):
            if str(path).endswith('/token'):
                return sentinel
            return json.dumps([{'action_id': 'one', 'digest': 'sha256:' + 'a' * 64}])
        output = io.StringIO()
        with patch.dict(os.environ, {'FALCONE_FETCH_ENDPOINT': 'https://falcone.invalid'}, clear=True), patch.object(
                Path, 'read_text', contents), patch.object(fetch, 'reset_directory'), patch.object(
                fetch, 'fetch_one', side_effect=ValueError(sentinel)), contextlib.redirect_stdout(output):
            fetch.main()
        self.assertNotIn(sentinel, output.getvalue())
        self.assertEqual(output.getvalue(), 'component fetch failed; artifact unavailable\n')

    def test_scoped_pair_and_failures(self):
        component = b'\x00asm\x0d\x00\x01\x00'
        hex_digest = hashlib.sha256(component).hexdigest()
        digest = 'sha256:' + hex_digest
        evidence = json.dumps({'test': 'evidence stays opaque to fetcher'}).encode()
        mode = 'match'
        requests = []

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                requests.append((self.path, self.headers.get('Authorization')))
                signature = self.path.endswith('.signature.json')
                body = evidence if signature else component
                if mode == 'mismatch' and not signature:
                    body = b'wrong'
                status = {'refused': 403, 'failed': 502, 'redirect': 302}.get(mode, 200)
                if mode == 'signature-refused' and signature:
                    status = 403
                self.send_response(status)
                interrupted = mode == 'interrupted' or (mode == 'signature-interrupted' and signature)
                if mode != 'missing-length':
                    self.send_header('Content-Length', str(len(body) + (100 if interrupted else 0)))
                self.end_headers()
                self.wfile.write(body)
                self.close_connection = True

        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(thread.join)
        self.addCleanup(server.shutdown)
        factory = lambda host, port, **_: http.client.HTTPConnection(host, port, timeout=1)
        entry = {'action_id': 'function-one', 'digest': digest}
        endpoint = f'https://127.0.0.1:{server.server_port}'
        with tempfile.TemporaryDirectory() as directory, patch.object(fetch.http.client, 'HTTPSConnection', factory):
            root = Path(directory)
            for mode in ('match', 'mismatch', 'refused', 'failed', 'redirect', 'signature-refused',
                         'interrupted', 'signature-interrupted', 'missing-length', 'unreachable', 'publish-interrupted'):
                with self.subTest(mode=mode):
                    for file in root.iterdir():
                        file.unlink()
                    address = 'https://127.0.0.1:0' if mode == 'unreachable' else endpoint
                    if mode == 'match':
                        fetch.fetch_one(address, 'dummy', entry, root)
                        self.assertEqual((root / (hex_digest + '.wasm')).read_bytes(), component)
                        self.assertEqual((root / (hex_digest + '.signature.json')).read_bytes(), evidence)
                        self.assertEqual(len(list(root.iterdir())), 2)
                        self.assertTrue(all(b'dummy' not in file.read_bytes() for file in root.iterdir()))
                    else:
                        replace = fetch.os.replace
                        def publish(source, target):
                            if str(target).endswith('.wasm'):
                                raise InterruptedError()
                            return replace(source, target)
                        fault = patch.object(fetch.os, 'replace', publish) if mode == 'publish-interrupted' else contextlib.nullcontext()
                        with fault, self.assertRaises((ValueError, OSError, http.client.HTTPException)):
                            fetch.fetch_one(address, 'dummy', entry, root)
                        self.assertEqual(list(root.iterdir()), [])
            for limit in ('MAX_COMPONENT', 'MAX_SIGNATURE'):
                mode = 'match'
                with patch.object(fetch, limit, 1), self.assertRaises(ValueError):
                    fetch.fetch_one(endpoint, 'dummy', entry, root)
                self.assertEqual(list(root.iterdir()), [])
        self.assertEqual(requests[0], ('/v1/platform/functions/function-one/components/' + digest, 'Bearer dummy'))
        self.assertEqual(requests[1][0], requests[0][0] + '.signature.json')

    def test_termination_cleans_staging_and_pair(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with patch.object(fetch, 'download', side_effect=InterruptedError()):
                with self.assertRaises(InterruptedError):
                    fetch.fetch_one('https://localhost', 'dummy', {
                        'digest': 'sha256:' + 'a' * 64, 'action_id': 'one'}, root)
            self.assertEqual(list(root.iterdir()), [])


if __name__ == '__main__':
    unittest.main(verbosity=2)
