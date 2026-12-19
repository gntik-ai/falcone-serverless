"""Assertions for #505. Reports contain public identity/results, never credentials."""
import copy
import json
import time
import urllib.error
import urllib.request

INPUT = {'items': [{'name': 'a', 'qty': 2}, {'name': 'b', 'qty': 3}]}
EXPECTED = {'count': 2, 'names': ['a', 'b'], 'total': 5}
PIN = 'sha256:f63d6873ef71b0759698011967748a3fd57bb4ca19db29fd76ec5e3e64139d1f'


def dispatcher_authorization(fixture):
    eligible = [entry for entry in fixture.get('authorizations', []) if entry['not_before'] <= time.time()]
    return max(eligible, key=lambda entry: entry['not_before'])['value'] if eligible else fixture['authorization']


def check_envelope(body, request):
    for key in ('version', 'activation_id', 'attempt_id', 'attempt_number'):
        if body.get(key) != request[key]:
            raise ValueError('result envelope mismatch: ' + key)
    identity = body.get('identity', {})
    expected = {'function_revision': request['admitted_revision'], 'runtime_mode': 'wasm',
                'language_profile': {'name': 'python', 'version': '1'},
                'artifact_digest': request['projection']['artifact_digest'],
                'interface_version': request['projection']['interface_version']}
    if body.get('type') != 'result' or not isinstance(body.get('logs'), list):
        raise ValueError('missing result envelope or logs')
    if any(identity.get(key) != value for key, value in expected.items()):
        raise ValueError('activation runtime identity mismatch')
    if identity.get('wasmtime_version') != request['projection']['engine_version']:
        raise ValueError('activation engine identity mismatch')


def execute(endpoint, fixture, name, params, timeout_ms=30000, authorization=None):
    request = copy.deepcopy(fixture['request'])
    request['params'] = {'__ow_path': '/alpha-proof', **params}
    request['activation_id'] = 'act-alpha-' + name
    request['attempt_id'] = 'att-alpha-' + name
    request['credential']['activation'] = request['activation_id']
    request['credential']['attempt'] = request['attempt_id']
    request['invocation']['invocation_key'] = 'inv-alpha-' + name
    request['deadline'] = time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(time.time() + max(30, timeout_ms / 1000)))
    request['projection']['budgets']['timeout_ms'] = timeout_ms
    call = urllib.request.Request(endpoint + '/v1/execute', data=json.dumps(request).encode(),
        headers={'Authorization': authorization or dispatcher_authorization(fixture), 'Content-Type': 'application/json'})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    start = time.monotonic()
    try:
        response = opener.open(call, timeout=max(31, timeout_ms / 1000 + 1))
    except urllib.error.HTTPError as error:
        response = error
    with response:
        body = json.load(response)
        status = response.status
    elapsed = time.monotonic() - start
    if authorization is None:
        check_envelope(body, request)
    return status, body, elapsed


def exercise(endpoint, fixture, records):
    config = fixture['proof']
    def call(name, params, timeout_ms=30000):
        status, body, elapsed = execute(endpoint, fixture, name, params, timeout_ms)
        records.append({'case': name, 'http_status': status, 'seconds': elapsed, 'envelope': body})
        return status, body, elapsed

    status, _, _ = execute(endpoint, fixture, 'unauthorized', config['input'], authorization='Bearer invalid')
    if status != 401:
        raise ValueError('invalid dispatcher token was accepted')
    for name in ('first', 'second', 'raises', 'after-raises', 'deadline', 'after-deadline'):
        params = config['raise_input'] if name == 'raises' else config['input']
        status, body, elapsed = call(name, params, 600000 if name == 'first' else 1 if name == 'deadline' else 30000)
        if name in ('raises', 'deadline'):
            expected = (500, 'execution_failed') if name == 'raises' else (504, 'timeout')
            reasons = ('handler_failed', 'guest_trapped') if name == 'raises' else ('deadline_exceeded',)
            actual = (status, body.get('result', {}).get('code'), body.get('result', {}).get('detail', {}).get('reason'))
            failure_class = 'non_retryable' if name == 'raises' else 'retryable'
            if body.get('status') != 'failure' or body.get('class') != failure_class or actual[:2] != expected or actual[2] not in reasons:
                raise ValueError('unexpected v1 failure: ' + name)
        elif status != 200 or body.get('status') != 'success' or 'class' in body or body.get('result') != config['expected']:
            raise ValueError('unexpected Python result: ' + name)
        if name == 'second' and elapsed > 30:
            raise ValueError('second result exceeded dispatch HTTP deadline')
