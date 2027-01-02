"""Standard-library reference implementation of ctr-oci-function-contract v1."""
import ast
import contextlib
import contextvars
import threading
import datetime
import http.server
import io
import json
import logging
import os
import re
import importlib.util
import sys
import signal
import subprocess
import time

LIMIT = 6_000_000


def encode(value):
    return json.dumps(value, ensure_ascii=False, allow_nan=False, separators=(',', ':')).encode()


class Logs(io.TextIOBase):
    def __init__(self):
        self.active = True
        self.data = b''
        self.truncated = False

    def write(self, text):
        if not self.active:
            return len(text)
        raw = text.encode('utf-8', errors='replace')
        if not self.truncated:
            self.data += raw[:256000]
            if len(self.data) >= 256000:
                self.data = self.data[:255989].decode('utf-8', errors='ignore').encode() + b'[TRUNCATED]'
                self.truncated = True
        return len(text)

    def error(self, message):
        # Preserve the diagnostic even when ordinary output filled the budget.
        output = self.data.removesuffix(b'[TRUNCATED]') if self.truncated else self.data
        diagnostic = (message[:2000] + '\n').encode('utf-8', errors='replace')
        separator = b'\n' if output and not output.endswith(b'\n') else b''
        truncated = self.truncated or len(output + separator + diagnostic) > 256000
        suffix = b'[TRUNCATED]' if truncated else b''
        budget = 256000 - len(diagnostic) - (1 if output else 0) - len(suffix) if truncated else len(output)
        output = output[:budget].decode('utf-8', errors='ignore').encode()
        separator = b'\n' if output and not output.endswith(b'\n') else b''
        self.data = output + separator + diagnostic + suffix

    def value(self):
        return self.data.decode('utf-8')


class Sink(io.TextIOBase):
    current = contextvars.ContextVar('invocation_logs', default=None)

    def write(self, text):
        logs = self.current.get()
        return logs.write(text) if logs else len(text)


sink = Sink()

# Python 3.12 does not inherit context variables in new threads. Capture at
# start (including subclasses) so late writes retain their original invocation.
thread_start = threading.Thread.start


def start_with_context(thread, *args, **kwargs):
    context = contextvars.copy_context()
    run = thread.run
    thread.run = lambda: context.run(run)
    return thread_start(thread, *args, **kwargs)


threading.Thread.start = start_with_context


def invoke(raw):
    try:
        request = json.loads(raw.decode('utf-8'), parse_constant=lambda _: (_ for _ in ()).throw(ValueError()))
        if not isinstance(request, dict) or set(request) != {'params', 'context'}:
            return 400, None
        c = request['context']
        if not isinstance(c, dict) or set(c) != {'handle', 'invocationId', 'deadline'}:
            return 400, None
        if not all(isinstance(c[k], str) for k in c):
            return 400, None
        if not 1 <= len(c['handle']) <= 4096 or not 1 <= len(c['invocationId']) <= 256:
            return 400, None
        d = c['deadline']
        if not re.fullmatch(r'\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{1,9})?Z', d, re.ASCII):
            return 400, None
        if int(d[11:13]) > 23:
            return 400, None
        # Validate the calendar using second 59 for the contract's leap second.
        datetime.datetime.fromisoformat((d[:17] + '59' + d[19:] if d[17:19] == '60' else d).replace('Z', '+00:00'))
        params = request['params']
        data = encode(params)
        if len(data) > LIMIT:
            return 413, None
    except (ValueError, TypeError, UnicodeError, RecursionError):
        return 400, None
    logs = Logs()
    status, result = 'success', None
    token = sink.current.set(logs)
    # Each Wasm invocation starts with fresh logging configuration. Keep the stream
    # itself stable so retained StreamHandlers always target the active invocation.
    for logger in [logging.getLogger()] + list(logging.Logger.manager.loggerDict.values()):
        if isinstance(logger, logging.Logger):
            logger.handlers = []
            logger.setLevel(logging.WARNING if logger is logging.getLogger() else logging.NOTSET)
            logger.disabled = False
            logger.propagate = True
    with contextlib.redirect_stdout(sink), contextlib.redirect_stderr(sink):
        try:
            spec = importlib.util.spec_from_file_location('source', sys.argv[1])
            module = importlib.util.module_from_spec(spec)
            sys.modules['source'] = module
            spec.loader.exec_module(module)
            source = vars(module)
            name = sys.argv[2] if len(sys.argv) > 2 else 'main'
            with open(sys.argv[1], encoding='utf-8') as file:
                tree = ast.parse(file.read())
            class_handler = name in ('main', 'handle') and not any(isinstance(n, ast.FunctionDef) and n.name == name for n in tree.body) and any(isinstance(n, ast.ClassDef) and n.name == 'Handler' and any(isinstance(m, ast.FunctionDef) and m.name == 'handle' for m in n.body) for n in tree.body)
            if class_handler:
                result = json.loads(bytes(source['Handler']().handle(data)))
            else:
                if isinstance(params, dict):
                    params = {k: v for k, v in params.items() if not k.startswith('__ow_')}
                result = source[sys.argv[2] if len(sys.argv) > 2 else 'main'](params)
            if len(encode(result)) > LIMIT:
                raise ValueError('result exceeds limit')
        except BaseException as error:
            status, result = 'error', 'handler failed'
            message = type(error).__name__
            try:
                message += ': ' + str(error)
            except BaseException:
                pass
            logs.error(message)
        finally:
            logs.active = False
            sink.current.reset(token)
    return 200, dict(status=status, result=result, logs=logs.value())


class Server(http.server.HTTPServer):
    allow_reuse_address = True


class Request(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    timeout = 2

    def log_message(self, *args):
        pass

    def send_error(self, code, message=None, explain=None):
        self.reply(404 if code == 501 else code, None)

    def do_GET(self):
        self.reply(200 if self.path == '/healthz' else 404, {})

    def do_POST(self):
        if self.path != '/invoke':
            self.reply(404, None)
            return
        self.connection.settimeout(2)
        try:
            lengths = self.headers.get_all('Content-Length', [])
            if len(lengths) != 1 or not re.fullmatch('[0-9]+', lengths[0]) or self.headers.get('Transfer-Encoding') or self.headers.get_content_type() != 'application/json':
                self.reply(400, None)
                return
            size = int(lengths[0])
            if size > 8_000_000:
                self.reply(413, None)
                return
            raw = self.rfile.read(size)
            if len(raw) != size:
                self.reply(400, None)
                return
            self.connection.settimeout(None)
            self.reply(*invoke(raw))
        except (OSError, ValueError):
            self.close_connection = True

    def reply(self, code, value):
        raw = encode(value)
        self.send_response(code)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(raw)))
        self.send_header('Connection', 'close')
        self.end_headers()
        self.wfile.write(raw)
        self.close_connection = True


if __name__ == '__main__':
    # Keep signal handling outside the interpreter executing tenant code. This
    # parent also handles SIGTERM as PID 1; the ordinary child retains SIG_DFL.
    if not os.environ.get('FALCONE_ADAPTER_CHILD'):
        child = subprocess.Popen([sys.executable, '-B', *sys.argv],
                                 env={**os.environ, 'FALCONE_ADAPTER_CHILD': '1'})

        stopping = False

        def stop(*_):
            global stopping
            stopping = True

        signal.signal(signal.SIGTERM, stop)
        while child.poll() is None and not stopping:
            time.sleep(.05)
        if stopping:
            child.terminate()
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
            sys.exit(0)

        code = child.wait()
        sys.exit(code if code >= 0 else 128 - code)
    port = os.environ.get('PORT', '')
    if not re.fullmatch('[0-9]+', port) or not 1 <= int(port) <= 65535:
        sys.__stderr__.write('PORT required: decimal 1..65535\n')
        sys.exit(1)
    with Server(('127.0.0.1', int(port)), Request) as server:
        sys.stdout = sys.stderr = sink
        server.serve_forever()
