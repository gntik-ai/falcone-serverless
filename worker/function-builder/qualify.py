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

ROOT = Path(__file__).resolve().parents[2]


def qualify(image, destination, backend="docker"):
    if backend == "cluster":
        import os
        if os.environ.get("FS_TEST_CLUSTER") != "1":
            print("SKIP: cluster builder qualification requires FS_TEST_CLUSTER=1")
            return
    destination.mkdir(parents=True, exist_ok=True)
    cases = []
    def build(source, name, expected_code=None, entrypoint='main', digest_override=None, environment=None):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            root.chmod(0o755)
            inputs, output = root / 'in', root / 'out'
            inputs.mkdir(mode=0o755)
            output.mkdir(mode=0o777)
            output.chmod(0o777)
            inputs.joinpath('source.py').write_bytes(source)
            inputs.joinpath('request.json').write_text(json.dumps(dict(version=1, language='python',
                environment=environment or {}, entrypoint=entrypoint, sourceDigest=digest_override or 'sha256:' + hashlib.sha256(source).hexdigest())))
            if backend == 'cluster':
                import cluster_backend
                cluster_backend.build(image, inputs, output)
            else:
                subprocess.run(['docker', 'run', '--rm', '--platform', 'linux/amd64', '--network', 'none',
                                '--read-only', '--cap-drop', 'ALL', '--security-opt', 'no-new-privileges',
                                '--pids-limit', '128', '--memory', '4g', '--cpus', '2',
                                '--tmpfs', '/tmp:rw,mode=1777,size=768m',
                                '--tmpfs', '/work:rw,mode=1777,size=2g',
                                '-v', str(inputs) + ':/in:ro', '-v', str(output) + ':/out', image,
                                'build', '--language', 'python', '--in', '/in', '--out', '/out'],
                               check=True, timeout=330)
            result = json.loads(output.joinpath('result.json').read_text())
            destination.joinpath(name + '.json').write_text(json.dumps(result, indent=2) + '\n')
            if expected_code:
                assert result['status'] == 'failed', (name, result)
                assert result['code'] == expected_code, (name, result)
                assert not output.joinpath('component.wasm').exists()
                return result
            assert result['status'] == 'succeeded', (name, result)
            data = output.joinpath('component.wasm').read_bytes()
            assert result['artifactDigest'] == 'sha256:' + hashlib.sha256(data).hexdigest()
            assert result['componentSize'] == len(data)
            destination.joinpath(name + '.wasm').write_bytes(data)
            return result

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
    build(b'while True: pass\ndef main(p): return p', 'timeout', 'BUILD_TIMEOUT')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--image', required=True)
    parser.add_argument('--backend', choices=['docker', 'cluster'], default='docker')
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    qualify(args.image, args.out.resolve(), args.backend)
