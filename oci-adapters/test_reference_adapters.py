"""Offline real-process regressions. Only repository-authored functions execute here."""
import concurrent.futures
import contextlib
import http.client
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import tempfile
import time
import unittest
import unittest.mock

ROOT = Path(__file__).resolve().parent.parent
PINS = {'python': '6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0',
        'node': 'a74d637856659a6f5bb7e8e815a0c9c0be1901711ae0d0279c1e8a53e8d0c27e'}


def pinned(source):
    stages = set()
    image = re.compile(r'[^\s@$]+@sha256:[0-9a-f]{64}')
    for line in re.sub(r'\\\r?\n', ' ', source).splitlines():
        words = line.split()
        if not words or words[0].startswith('#'):
            continue
        if words[0].upper() == 'FROM':
            target = words[1]
            if target not in stages and not image.fullmatch(target):
                return False
            if len(words) == 4 and words[2].upper() == 'AS':
                stages.add(words[3])
        if words[0].upper() == 'COPY':
            for word in words[1:]:
                if word.startswith('--from='):
                    target = word[7:]
                    if target not in stages and not image.fullmatch(target):
                        return False
    return True


class Adapters(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        for tool in ('python3', 'node'):
            if not shutil.which(tool):
                raise AssertionError(f'{tool} is required; regressions cannot be skipped')

    def command(self, language, source, entry=None):
        cmd = ([shutil.which('python3'), '-B', str(ROOT / 'oci-adapters/python/adapter.py')]
               if language == 'python' else [shutil.which('node'), str(ROOT / 'oci-adapters/node/adapter.mjs')])
        return cmd + [str(source)] + ([entry] if entry else [])

    @contextlib.contextmanager
    def process(self, language, source=None, entry=None):
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        if source is None:
            source = ROOT / f'oci-adapters/{language}/example.{"py" if language == "python" else "mjs"}'
        proc = subprocess.Popen(self.command(language, source, entry), env={**os.environ, 'PORT': str(port), 'PYTHONDONTWRITEBYTECODE': '1'}, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        try:
            for _ in range(150):
                if proc.poll() is not None:
                    self.fail(proc.stderr.read().decode())
                try:
                    if self.request(port, 'GET', '/healthz')[0] == 200:
                        break
                except OSError:
                    time.sleep(.02)
            else:
                self.fail('startup timeout')
            yield port, proc
        finally:
            if proc.poll() is None:
                proc.terminate()
            proc.wait(timeout=10)
            proc.stderr.close()

    def request(self, port, method='POST', path='/invoke', body=None):
        conn = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
        try:
            conn.request(method, path, body=body, headers={'Content-Type': 'application/json'})
            response = conn.getresponse()
            return response.status, json.loads(response.read())
        finally:
            conn.close()

    def packet(self, params, deadline='2030-01-02T03:04:05Z'):
        return json.dumps(dict(params=params, context=dict(handle='opaque', invocationId='call', deadline=deadline)), ensure_ascii=False, separators=(',', ':')).encode()

    def call(self, port, params, deadline='2030-01-02T03:04:05Z'):
        return self.request(port, body=self.packet(params, deadline))

    def test_static(self):
        for lang in ('java', 'dotnet', 'python', 'node'):
            self.assertTrue(pinned((ROOT / f'oci-adapters/{lang}/Containerfile').read_text()), lang)
        for bad in ('from python:3.14', 'COPY \\'+ '\n --from=node:26 /a /b', 'FROM python:3.14 AS runtime', 'FROM python@sha256:abc', 'FROM ${BASE}', 'FROM absent AS qualification', 'FROM runtime', 'COPY --from=absent /a /b', 'COPY --from=node:26 /a /b', 'COPY --from=node@sha256:abc /a /b'):
            self.assertFalse(pinned(bad), bad)
        proposals = json.loads((ROOT / 'oci-adapters/proposed-bases.json').read_text())
        for lang, digest in PINS.items():
            entry = next(p['entry'] for p in proposals if p['entry']['name'] == lang + '-oci')
            self.assertEqual(entry['digest'], 'sha256:' + digest)
            self.assertEqual(entry['source']['reference'], lang + '@sha256:' + digest)
            self.assertEqual(entry['lifecycle']['status'], 'draft')
            self.assertIn(f'FROM {lang}@sha256:{digest} AS runtime', (ROOT / f'oci-adapters/{lang}/Containerfile').read_text())
        lock = json.loads((ROOT / 'oci-adapters/node/package-lock.json').read_text())
        self.assertEqual(len(lock['packages']), 3)
        for name, package in lock['packages'].items():
            self.assertRegex(package['version'], r'^\d+\.\d+\.\d+$')
            if name:
                self.assertRegex(package['integrity'], r'^sha512-[A-Za-z0-9+/]+==$')
        self.assertEqual((ROOT / 'oci-adapters/python/requirements.txt').read_text(),
                         'numpy==2.6.0 --hash=sha256:36bd76d5de4638a9e9557e867de74853b309235e7fb4861a41ad8cc88b8c800a\n')
        expected = {
            'node_modules/@node-rs/crc32': 'sha512-gOYKFwkojSdWrSmreCcGocRcAXSpRkNZYxv6nscmtddSWBKVGypdMbfLxu5qgmymdaCNApajuwZblYEfs7HswA==',
            'node_modules/@node-rs/crc32-linux-x64-gnu': 'sha512-DFd0eV47MAykz4PQDcBSlEvY3CtXqPt2gkBpvPngCpOUoIJgEk9tKtPjEgUwLatMkvsy4fEvAg7gckGickOyEw=='
        }
        for name, integrity in expected.items():
            self.assertEqual(lock['packages'][name]['integrity'], integrity)
            self.assertEqual(lock['packages'][name]['version'], '1.10.8')
        self.assertEqual(len(lock['packages']['node_modules/@node-rs/crc32']['optionalDependencies']), 13)
        for lang in PINS:
            stages = (ROOT / f'oci-adapters/{lang}/Containerfile').read_text().split('FROM runtime AS example')[0]
            self.assertNotIn('npm ci', stages)
            self.assertNotIn('pip install', stages)

    def test_fixtures_and_protocol(self):
        for lang in PINS:
            with self.subTest(language=lang), self.process(lang) as (port, proc):
                for method, path in [('GET', '/invoke'), ('POST', '/missing'), ('PUT', '/invoke'), ('DELETE', '/invoke'), ('PATCH', '/invoke')]:
                    self.assertIn(self.request(port, method, path)[0], (404, 405))
                self.assertEqual(self.request(port, body=b'{')[0], 400)
                valid = json.loads(self.packet({}))
                for invalid in ({}, {'params': {}}, {**valid, 'extra': 1},
                                {**valid, 'context': {**valid['context'], 'credential': 'forbidden'}},
                                {**valid, 'context': {**valid['context'], 'handle': ''}},
                                {**valid, 'context': {**valid['context'], 'invocationId': 12}}):
                    self.assertEqual(self.request(port, body=json.dumps(invalid).encode())[0], 400)
                for d in ('2026-10-31T12:00:00Z', '2026-10-31T12:00:00.5Z', '2026-10-31T12:00:00.123456789Z', '2000-02-29T00:00:00Z', '2026-12-31T23:59:60Z'):
                    self.assertEqual(self.call(port, {}, d)[0], 200)
                for d in ('2026-10-31T12:00:00+01:00', '2026-10-31T12:00:00', '2026-10-31T12:00:00.Z', '2026-10-31T12:00:00.12345678901Z', '2026-13-31T12:00:00Z', '2026-02-30T00:00:00Z', '1900-02-29T00:00:00Z', '2030-02-30T00:00:00Z', '2030-01-02T03:04:05+00:00', '2030-01-02T03:04:05.1234567890Z', '2026-10-31T24:00:00Z', 'bad'):
                    self.assertEqual(self.call(port, {}, d)[0], 400)
                for fixture in ('json-transform', 'text-regex', 'hash-sha256'):
                    base = ROOT / 'worker/qualification/profiles/javascript/workloads' / fixture
                    code, response = self.call(port, json.loads((base / 'input.json').read_text()))
                    self.assertEqual(code, 200)
                    self.assertEqual(response['status'], 'success')
                    self.assertEqual(response['result'], json.loads((base / 'expected.json').read_text()))
                self.assertEqual(self.call(port, {'__ow_path': '/', 'keep': {'__ow_x': 1}})[1]['result'], {'keep': {'__ow_x': 1}})
                # Verify the real process owns only the loopback listening socket.
                inodes = set()
                owner = proc.pid
                if lang == 'python':
                    owner = int(Path(f'/proc/{proc.pid}/task/{proc.pid}/children').read_text().split()[0])
                for fd in Path(f'/proc/{owner}/fd').iterdir():
                    try:
                        link = os.readlink(fd)
                        if link.startswith('socket:['):
                            inodes.add(link[8:-1])
                    except FileNotFoundError:
                        pass
                listeners = []
                for table in ('tcp', 'tcp6'):
                    for row in Path('/proc/net/' + table).read_text().splitlines()[1:]:
                        cols = row.split()
                        if cols[3] == '0A' and cols[9] in inodes:
                            listeners.append(cols[1])
                self.assertEqual(listeners, [f'0100007F:{port:04X}'])
                with socket.create_connection(('127.0.0.1', port)) as sock:
                    sock.sendall(b'POST /invoke HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{}')
                    sock.shutdown(socket.SHUT_WR)
                    sock.settimeout(3)
                    try:
                        self.assertNotIn(b'"status":"success"', sock.recv(4096))
                    except ConnectionResetError:
                        pass

    def test_boundaries_logs_errors_and_isolation(self):
        sources = {
            'python': '''import time
from pathlib import Path
def special(p):
 Path(__file__+'.called').write_text('called')
 if isinstance(p,str): return len(p)
 if p.get('op')=='big': return 'x'*6000000
 if p.get('op')=='error': raise ValueError('MARKER'+('z'*p.get('size',0)))
 if p.get('op')=='sleep': time.sleep(20)
 print(p.get('log',''))
 return p.get('id')
''',
            'node': '''import {writeFileSync} from 'node:fs';
export async function special(p) {
 writeFileSync(new URL(import.meta.url.split('?')[0]+'.called'), 'called');
 if (typeof p === 'string') return p.length;
 if (p.op === 'big') return 'x'.repeat(6000000);
 if (p.op === 'error') throw Error('MARKER'+'z'.repeat(p.size??0));
 if (p.op === 'late') setTimeout(() => console.log('LATE'), 20);
 if (p.op === 'pause') await new Promise(r=>setTimeout(r,60));
 if (p.op === 'sleep') await new Promise(r=>setTimeout(r,20000));
 console.log(p.log??''); return p.id??null;
}'''}
        with tempfile.TemporaryDirectory() as temp:
            for lang, source in sources.items():
                path = Path(temp) / ('source.py' if lang == 'python' else 'source.mjs')
                path.write_text(source)
                with self.subTest(language=lang), self.process(lang, path, 'special') as (port, proc):
                    code, envelope = self.call(port, 'x'*5999998)
                    self.assertEqual(code, 200)
                    self.assertEqual(envelope['status'], 'success')
                    self.assertEqual(envelope['result'], 5999998)
                    marker = Path(str(path)+'.called')
                    marker.unlink()
                    self.assertEqual(self.call(port, 'x'*5999999)[0], 413)
                    self.assertFalse(marker.exists(), 'oversized params reached Function')
                    with socket.create_connection(('127.0.0.1', port)) as short:
                        short.sendall(b'POST /invoke HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{}')
                        short.shutdown(socket.SHUT_WR)
                        short.settimeout(3)
                        try:
                            short.recv(4096)
                        except ConnectionResetError:
                            pass
                    self.assertFalse(marker.exists(), 'short body reached Function')
                    self.assertEqual(self.call(port, {'op':'big'})[1]['status'], 'error')
                    logs = self.call(port, {'log':'é'*256000})[1]['logs']
                    self.assertLessEqual(len(logs.encode()), 256000)
                    self.assertTrue(logs.endswith('[TRUNCATED]'))
                    for size in (0, 3000):
                        response = self.call(port, {'op':'error','size':size})[1]
                        self.assertEqual(response['status'], 'error')
                        self.assertNotIn('MARKER', response['result'])
                        self.assertIn('MARKER', response['logs'])
                        self.assertNotIn('Traceback', response['logs'])
                        self.assertNotIn(' at ', response['logs'])
                        self.assertLessEqual(len(response['logs'].rstrip('\n')), 2000)
                    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
                        responses = list(pool.map(lambda i: self.call(port, {'id':i,'log':str(i)})[1], (111,222)))
                    for i, response in zip((111,222), responses):
                        self.assertEqual(response['result'], i)
                        self.assertEqual(response['logs'], str(i)+'\n')
                    if lang == 'node':
                        self.call(port, {'op':'late', 'log':'first'})
                        self.assertEqual(self.call(port, {'op':'pause', 'log':'second'})[1]['logs'], 'second\n')
                    # In-flight shutdown is bounded even when the function does not return.
                    sock = socket.create_connection(('127.0.0.1', port))
                    body = self.packet({'op':'sleep'})
                    sock.sendall(f'POST /invoke HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {len(body)}\r\n\r\n'.encode()+body)
                    time.sleep(.1)
                    proc.terminate()
                    proc.wait(timeout=10)
                    sock.close()

    def test_review_regressions(self):
        with tempfile.TemporaryDirectory() as temp:
            for lang in PINS:
                with self.process(lang) as (port, _):
                    with socket.create_connection(('127.0.0.1', port)) as sock:
                        sock.sendall(b'GET /healthz HTTP/1.1\r\nHost: localhost\r\n\r\n')
                        raw = b''
                        while chunk := sock.recv(4096):
                            raw += chunk
                        headers, body = raw.split(b'\r\n\r\n', 1)
                        self.assertTrue(headers.startswith(b'HTTP/1.1 200 '))
                        self.assertIn(b'content-length: ' + str(len(body)).encode(), headers.lower())
                        self.assertIn(b'connection: close', headers.lower())
                        self.assertNotIn(b'transfer-encoding:', headers.lower())
                    if lang == 'python':
                        with socket.create_connection(('127.0.0.1', port)):
                            self.assertEqual(self.call(port, {})[0], 200)
                    nested = b'{"params":' + b'['*200000 + b'0' + b']'*200000 + b',"context":' + json.dumps(json.loads(self.packet({}))['context']).encode() + b'}'
                    self.assertEqual(self.request(port, body=nested)[0], 400)
                    self.assertEqual(self.call(port, {})[0], 200)
            sources = {
                'python': """import logging
from logging import Handler
def main(p):
 logging.basicConfig(level=logging.INFO)
 logging.info('INFO')
 logger = logging.getLogger('named')
 if not logger.handlers: logger.addHandler(logging.StreamHandler())
 logger.propagate = False
 logger.warning('NAMED')
 return 1
""",
                'node': """let calls = 0;
console.log('INIT');
export async function main(p) {
 await new Promise(r => setTimeout(r, 2100));
 console.log({a: 1n});
 return ++calls;
}
export default () => 99;
"""}
            for lang, source in sources.items():
                path = Path(temp) / ('source.py' if lang == 'python' else 'source.mjs')
                path.write_text(source)
                with self.process(lang, path) as (port, _):
                    for i in (1, 2):
                        response = self.call(port, {})[1]
                        self.assertEqual(response['status'], 'success')
                        self.assertEqual(response['result'], 1 if lang == 'python' else i)
                        if lang == 'python':
                            self.assertEqual(response['logs'].count('INFO:root:INFO'), 1)
                            self.assertEqual(response['logs'].count('NAMED'), 1)
                        else:
                            self.assertIn('[object Object]', response['logs'])
                            self.assertEqual('INIT' in response['logs'], i == 1)
                if lang == 'python':
                    path.write_text('class Handler:\n def handle(self, data): return b\"99\"\ndef main(p): return 1\ndef special(p): return 2\n')
                    for entry, expected in [('main', 1), ('special', 2)]:
                        with self.process(lang, path, entry) as (port, _):
                            self.assertEqual(self.call(port, {})[1]['result'], expected)
                if lang == 'node':
                    with self.process(lang, path, 'missing') as (port, _):
                        self.assertEqual(self.call(port, {})[1]['status'], 'error')

    def test_module_identity_and_error_log_budget(self):
        sources = {
            'python': """from dataclasses import dataclass
import pickle
@dataclass
class P:
 x: int
def main(p):
 if p == 'pickle': return pickle.loads(pickle.dumps(P(3))).x
 print('é'*300000 if p == 'large' else 'partial', end='')
 raise ValueError('MARKER' + 'z'*3000)
""",
            'node': """export function main(p) {
 console.log('é'.repeat(300000));
 throw Error('MARKER' + 'z'.repeat(3000));
}"""}
        with tempfile.TemporaryDirectory() as temp:
            for lang, source in sources.items():
                path = Path(temp) / ('source.py' if lang == 'python' else 'source.mjs')
                path.write_text(source)
                with self.subTest(language=lang), self.process(lang, path) as (port, _):
                    if lang == 'python':
                        for _ in range(2):
                            response = self.call(port, 'pickle')[1]
                            self.assertEqual(response['status'], 'success')
                            self.assertEqual(response['result'], 3)
                        logs = self.call(port, 'partial')[1]['logs']
                        self.assertTrue(logs.startswith('partial\nValueError: MARKER'))
                    response = self.call(port, 'large')[1]
                    self.assertEqual(response['status'], 'error')
                    self.assertEqual(response['result'], 'handler failed')
                    logs = response['logs']
                    self.assertLessEqual(len(logs.encode()), 256000)
                    self.assertTrue(logs.endswith('[TRUNCATED]'))
                    diagnostic = logs.split('\n')[-2]
                    self.assertTrue(diagnostic.startswith('ValueError: MARKER' if lang == 'python' else 'Error: MARKER'))
                    self.assertEqual(len(diagnostic), 2000)
                    self.assertNotIn('Traceback', logs)
                    self.assertNotIn(' at ', logs)

    def test_function_failures_keep_serving(self):
        sources = {
            'python': """import sys, threading, time
class Broken(Exception):
 def __str__(self): raise RuntimeError('format failed')
def main(p):
 if p == 'exit': sys.exit('MARK')
 if p == 'broken': raise Broken()
 if p == 'late':
  def late():
   time.sleep(.15)
   print('FROM CALL ONE')
  threading.Thread(target=late).start()
 if p == 'pause': time.sleep(.3)
 print('CURRENT')
 return 1
""",
            'node': """export async function main(p) {
 if (p === 'reject') Promise.reject(new Error('MARK'));
 if (p === 'during') {
  setTimeout(() => { throw new Error('MARK'); }, 10);
  await new Promise(r => setTimeout(r, 80));
 }
 if (p === 'late') setTimeout(() => { throw new Error('LATE'); }, 30);
 if (p === 'lateReject') setTimeout(() => Promise.reject(new Error('LATE')), 30);
 if (p === 'pause') await new Promise(r => setTimeout(r, 150));
 console.log('CURRENT'); return 1;
}"""}
        with tempfile.TemporaryDirectory() as temp:
            for lang, source in sources.items():
                path = Path(temp) / ('source.py' if lang == 'python' else 'source.mjs')
                path.write_text(source)
                with self.subTest(language=lang), self.process(lang, path) as (port, proc):
                    for op in (('exit', 'broken') if lang == 'python' else ('reject', 'during')):
                        response = self.call(port, op)[1]
                        self.assertEqual(response['status'], 'error')
                        self.assertEqual(response['result'], 'handler failed')
                        self.assertIn('Broken' if op == 'broken' else 'MARK', response['logs'])
                        self.assertNotIn('Traceback', response['logs'])
                        self.assertNotIn(' at ', response['logs'])
                        self.assertEqual(self.call(port, 'ok')[1]['status'], 'success')
                    for op in (('late',) if lang == 'python' else ('late', 'lateReject')):
                        self.assertEqual(self.call(port, op)[1]['status'], 'success')
                        response = self.call(port, 'pause')[1]
                        self.assertEqual(response['status'], 'success')
                        self.assertEqual(response['logs'], 'CURRENT\n')
                        self.assertEqual(self.call(port, 'ok')[1]['result'], 1)
                    proc.terminate()
                    proc.wait(timeout=10)
                    self.assertEqual(proc.stderr.read(), b'')

    def test_supervisor_reports_signal_crash(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / 'crash.mjs'
            path.write_text("export function main() { process.kill(process.pid, 'SIGKILL'); }")
            with unittest.mock.patch.dict(os.environ, {'FALCONE_ADAPTER_SUPERVISE': '1'}):
                with self.process('node', path) as (port, proc):
                    with self.assertRaises((http.client.RemoteDisconnected, ConnectionResetError)):
                        self.call(port, {})
                    self.assertEqual(proc.wait(timeout=5), 137)

    def test_supervised_shutdown(self):
        with tempfile.TemporaryDirectory() as temp:
            for lang, code in [('python', 'from pathlib import Path\ndef main(p):\n Path(__file__+".started").touch()\n return sum(range(10**10))\n'),
                               ('node', 'export function main(p) { while(true) {} }')]:
                path = Path(temp) / ('busy.py' if lang == 'python' else 'busy.mjs')
                path.write_text(code)
                with unittest.mock.patch.dict(os.environ, {'FALCONE_ADAPTER_SUPERVISE': '1'}):
                    for busy in (False, True):
                        with self.process(lang, path) as (port, proc):
                            with socket.create_connection(('127.0.0.1', port)) as sock:
                                if busy:
                                    body = self.packet({})
                                    sock.sendall(f'POST /invoke HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {len(body)}\r\n\r\n'.encode() + body)
                                    if lang == 'python':
                                        started = Path(str(path) + '.started')
                                        for _ in range(100):
                                            if started.exists():
                                                break
                                            time.sleep(.02)
                                        self.assertTrue(started.exists(), 'native call did not start')
                                    time.sleep(.2)
                                proc.terminate()
                                proc.wait(timeout=8)

    def test_listen_failure(self):
        for lang in PINS:
            with self.process(lang) as (port, _):
                result = subprocess.run(self.command(lang, '/unused'),
                                        env={**os.environ, 'PORT': str(port)},
                                        capture_output=True, timeout=5)
                self.assertNotEqual(result.returncode, 0)
                self.assertTrue(result.stderr)
                self.assertEqual(self.request(port, 'GET', '/healthz')[0], 200)

    def test_node_streams_and_chatty_logging(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / 'logs.mjs'
            path.write_text("""export function main(p) {
 if (p === 'chatty') {
  for (let i=0; i<100000; i++) console.log('x');
 } else {
  console.dir({a:1});
  process.stdout.write('OUT');
  process.stderr.write(Buffer.from('ERR'));
 }
 return 1;
}""")
            with self.process('node', path) as (port, _):
                self.assertEqual(self.call(port, 'streams')[1]['logs'], '{"a":1}\nOUTERR')
                # The request's five-second timeout catches the previous quadratic
                # capture (about 43 seconds for this 200 KB invocation).
                response = self.call(port, 'chatty')[1]
                self.assertEqual(response['status'], 'success')
                self.assertEqual(response['logs'], 'x\n'*100000)
                self.assertEqual(self.call(port, 'streams')[1]['logs'], '{"a":1}\nOUTERR')

    def test_missing_port(self):
        for lang in PINS:
            env = dict(os.environ)
            env.pop('PORT', None)
            result = subprocess.run(self.command(lang, '/unused'), env=env, capture_output=True, timeout=3)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b'PORT', result.stderr)

    def test_class_and_default(self):
        with tempfile.TemporaryDirectory() as temp:
            for lang, source in [('python', 'class Handler:\n def handle(self, data): return data\n'), ('node', 'export default async function(p) { return p; }\n')]:
                path = Path(temp) / ('source.py' if lang == 'python' else 'source.mjs')
                path.write_text(source)
                with self.process(lang, path) as (port, _):
                    result = self.call(port, {'__ow_x':1, 'v':2})[1]['result']
                    self.assertEqual(result, {'__ow_x':1, 'v':2} if lang == 'python' else {'v':2})
