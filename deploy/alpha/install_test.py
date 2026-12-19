#!/usr/bin/env python3
"""Opt-in API-only alpha installation check. Exit 77 means visible SKIP, never PASS.

FS_TEST_CLUSTER=1; FS_ALPHA_PARAMETERS points to trusted installation parameters.
Without identity/JWKS parameters only the server-side render dry run is performed.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import socket
import time
import urllib.request
import uuid
sys.dont_write_bytecode = True
import render


def kubectl(*args, document=None, check=True):
    return subprocess.run(['kubectl', *args], input=None if document is None else json.dumps(document),
                          text=True, capture_output=True, check=check, timeout=180)


def cleanup(owned, run):
    errors = []
    for kind, name, namespace in reversed(owned):
        # Do not cascade-delete a namespace when an object could not be verified.
        if errors and kind == 'Namespace':
            continue
        flags = ['-n', namespace] if namespace else []
        try:
            obj = json.loads(kubectl('get', kind, name, *flags, '-o', 'json').stdout)
            if obj['metadata'].get('labels', {}).get('falcone.test/run') != run:
                raise ValueError(f'cleanup refused for {kind}/{name}: run label mismatch')
            kubectl('delete', kind, name, *flags, '--wait=true', '--timeout=60s')
        except (ValueError, KeyError, OSError, subprocess.SubprocessError) as error:
            errors.append(str(error))
    if errors:
        raise ValueError('; '.join(errors))


def connectivity_pod(namespace, name, run, image, labels, address, expect_connection):
    script = (
        'import socket,sys\n'
        'try:\n s=socket.create_connection((' + repr(address) + ',8080),5);s.close();connected=True\n'
        'except OSError:\n connected=False\n'
        'sys.exit(0 if connected == ' + repr(expect_connection) + ' else 1)\n'
    )
    return {'apiVersion': 'v1', 'kind': 'Pod', 'metadata': {
        'name': name, 'namespace': namespace,
        'labels': {**labels, 'falcone.test/run': run}}, 'spec': {
        'restartPolicy': 'Never', 'automountServiceAccountToken': False,
        'securityContext': {'runAsNonRoot': True, 'runAsUser': 65532,
                            'seccompProfile': {'type': 'RuntimeDefault'}},
        'containers': [{'name': 'probe', 'image': image, 'command': ['python3', '-c', script],
            'securityContext': {'allowPrivilegeEscalation': False,
                'readOnlyRootFilesystem': True, 'capabilities': {'drop': ['ALL']}},
            'resources': {'requests': {'cpu': '100m', 'memory': '64Mi'},
                          'limits': {'cpu': '1', 'memory': '128Mi'}}}]}}


def cross_namespace_check(p, run):
    """Only called in create mode, after namespace-create preflight and readiness."""
    other = 'fs-test-alpha-denied-' + run[:8]
    namespace = p['namespace']
    owned = []
    try:
        kubectl('create', '-f', '-', document={'apiVersion': 'v1', 'kind': 'Namespace',
            'metadata': {'name': other, 'labels': {'falcone.test/run': run,
                'pod-security.kubernetes.io/enforce': 'restricted'}}})
        owned.append(('Namespace', other, None))
        address = json.loads(kubectl('get', 'service', p['name'], '-n', namespace,
                                    '-o', 'json').stdout)['spec']['clusterIP']
        matrix = json.loads(render.MATRIX.read_text())
        image = matrix['profiles']['python']['evidence']['januaryAlphaAllowance']['compiler']['image']
        for ns, expect_connection in [(namespace, True), (other, False)]:
            pod = connectivity_pod(ns, p['name'] + '-client', run, image,
                                   p['dispatcher_pod_labels'], address, expect_connection)
            kubectl('create', '-f', '-', document=pod)
            owned.append(('Pod', pod['metadata']['name'], ns))
            kubectl('wait', '-n', ns, 'pod/' + pod['metadata']['name'],
                    '--for=jsonpath={.status.phase}=Succeeded', '--timeout=90s')
        print('PASS: allowed dispatcher peer connects; same labels in another namespace cannot connect')
    finally:
        cleanup(owned, run)


def main():
    if os.environ.get('FS_TEST_CLUSTER') != '1':
        print('SKIP: alpha install: FS_TEST_CLUSTER is unset; no cluster calls')
        return 77
    run = os.environ.get('FS_ALPHA_TEST_RUN', str(uuid.uuid4()))
    mode = os.environ.get('FS_TEST_NAMESPACE_MODE', 'create')
    if mode not in ('create', 'shared'):
        raise ValueError('FS_TEST_NAMESPACE_MODE must be create or shared')
    namespace = os.environ.get('FS_TEST_NAMESPACE') if mode == 'shared' else 'fs-test-alpha-' + run[:8]
    if not render.name(namespace):
        raise ValueError('FS_TEST_NAMESPACE required in shared mode')
    if os.environ.get('FS_ALPHA_PROOF') == '1':
        try:
            access = kubectl('auth', 'can-i', 'create', 'pods', '-n', namespace, check=False)
        except (OSError, subprocess.SubprocessError):
            print('SKIP: alpha Python proof: cluster API unavailable')
            return 77
        if access.returncode or access.stdout.strip() != 'yes':
            print('SKIP: alpha Python proof: cluster API unavailable or test Pod creation not authorized')
            return 77
    source = os.environ.get('FS_ALPHA_PARAMETERS')
    p = json.loads(Path(source or Path(__file__).with_name('parameters.example.json')).read_text())
    p.update(namespace=namespace, name='fs-test-alpha-' + run[:8], test_run=run)
    if not source:
        p.update(dispatcher_namespace=namespace, worker_image=os.environ.get('FS_TEST_WORKER_IMAGE', p['worker_image']))
    if mode == 'create':
        p['dispatcher_namespace'] = namespace
    objects = render.render(p)['items']
    owned = []
    try:
        if mode == 'create':
            allowed = kubectl('auth', 'can-i', 'create', 'namespaces', check=False)
            if allowed.returncode or allowed.stdout.strip() != 'yes':
                raise ValueError('namespace creation denied before mutation; set FS_TEST_NAMESPACE_MODE=shared and FS_TEST_NAMESPACE')
            kubectl('create', '-f', '-', document={'apiVersion': 'v1', 'kind': 'Namespace', 'metadata': {
                'name': namespace, 'labels': {'falcone.test/run': run,
                    'pod-security.kubernetes.io/enforce': 'restricted',
                    'pod-security.kubernetes.io/enforce-version': 'latest'}}})
            owned.append(('Namespace', namespace, None))
        for obj in objects:
            kubectl('create', '--dry-run=server', '-f', '-', document=obj)
        # Admission validates Pods, not just Deployment templates. No persistent Pod.
        pod = next(o for o in objects if o['kind'] == 'Deployment')['spec']['template']
        pod = {'apiVersion': 'v1', 'kind': 'Pod', 'metadata': {
            'name': p['name'], 'namespace': namespace, 'labels': {'falcone.test/run': run}}, 'spec': pod['spec']}
        # The account has not been installed during the dry run. Use the default
        # account for this non-persisted admission check, with token mount off.
        pod['spec'] = dict(pod['spec'])
        pod['spec'].pop('serviceAccountName')
        kubectl('create', '--dry-run=server', '-f', '-', document=pod)
        print('PASS: server-side object and restricted-posture Pod dry run')
        if os.environ.get('FS_ALPHA_FIXTURE') == 'stdin':
            import qualify_fetch
            return qualify_fetch.run(p, json.load(sys.stdin), run, kubectl, owned)
        if os.environ.get('FS_ALPHA_PROOF') == '1':
            reason = 'FS_ALPHA_PYTHON_ARTIFACT (operator artifact id, sha256 and component_path) unavailable; no component built'
            checks = ['Python execution and identity', 'first and second timings', 'raising handler',
                      'deadline overrun', 'recovery', 'wrong digest refused', 'pool readiness']
            for check in checks:
                print('SKIP: ' + check + ': ' + reason)
            print('SKIP: cross-namespace isolation: requires a separately authorized test namespace')
            output = Path(os.environ.get('FS_ALPHA_PROOF_OUTPUT', Path(__file__).resolve().parents[2] / 'target/alpha-python-proof.json'))
            output.parent.mkdir(parents=True, exist_ok=True)
            output.write_text(json.dumps({'worker_image': p['worker_image'], 'run': run,
                'status': 'SKIPPED', 'reason': reason, 'checks': checks}, indent=2) + '\n')
            return 77
        if not source:
            print('SKIP: signed fetch qualification: run cargo test --test execute_api_local alpha_fetcher_layout with FS_TEST_CLUSTER=1')
            print('SKIP: pool readiness: FS_ALPHA_PARAMETERS with reachable JWKS and public CA ConfigMap not supplied')
            print('SKIP: cross-namespace isolation: this account is authorized only in FS_TEST_NAMESPACE')
            return 77
        # CA ConfigMap must be operator-provisioned public data; never inspect Secrets.
        for obj in objects:
            kubectl('create', '-f', '-', document=obj)
            owned.append((obj['kind'], obj['metadata']['name'], namespace))
        kubectl('rollout', 'status', 'deployment/' + p['name'], '-n', namespace, '--timeout=120s')
        with socket.socket() as reservation:
            reservation.bind(('127.0.0.1', 0))
            port = reservation.getsockname()[1]
        forward = subprocess.Popen(['kubectl', 'port-forward', '-n', namespace,
                                    'deployment/' + p['name'], f'{port}:8081'],
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + 15
            while True:
                try:
                    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
                    with opener.open(f'http://127.0.0.1:{port}/readyz', timeout=5) as response:
                        if response.status != 200:
                            raise ValueError('readiness endpoint did not return 200')
                    break
                except OSError:
                    if forward.poll() is not None or time.monotonic() >= deadline:
                        raise ValueError('readiness port-forward unavailable') from None
                    time.sleep(0.2)
            print('PASS: pool ready and /readyz answered through API port-forward')
        finally:
            forward.terminate()
            forward.wait(timeout=10)
        if mode == 'create':
            cross_namespace_check(p, run)
            return 0
        print('SKIP: cross-namespace isolation: requires a separately authorized test namespace')
        return 77
    finally:
        cleanup(owned, run)


if __name__ == '__main__':
    try:
        sys.exit(main())
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        # Configuration contains policy only; never fetch or print credentials.
        print(f'FAIL: alpha install: {error}', file=sys.stderr)
        if isinstance(error, subprocess.CalledProcessError):
            print(error.stderr, file=sys.stderr)
        sys.exit(1)
