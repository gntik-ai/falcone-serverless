"""Run-local alpha fetch qualification, reached from the Rust signed-fixture test.

No signing key or bearer is written to a local file. TLS keys are generated in
the stand-in's memory and supplied to openssl over stdin, never mounted or logged.
"""
import base64
import contextlib
import json
import os
from pathlib import Path
import socket
import ssl
import subprocess
import time
import urllib.error
import urllib.request

import render

SERVER = '''import base64,json,os,pathlib,ssl,subprocess
from http.server import BaseHTTPRequestHandler,HTTPServer
root=pathlib.Path('/tmp/public');root.mkdir()
fixture=json.loads(pathlib.Path('/fixture/fixture.json').read_text())
artifact=fixture['artifact']
def openssl(args, data=None):
    return subprocess.run(['openssl',*args],input=data,check=True,capture_output=True).stdout
ca_key=openssl(['genpkey','-algorithm','RSA','-pkeyopt','rsa_keygen_bits:2048'])
cert=openssl(['req','-new','-x509','-days','1','-key','/dev/stdin','-subj','/CN=run-local-alpha-ca','-addext','basicConstraints=critical,CA:TRUE','-addext','keyUsage=critical,keyCertSign,cRLSign'],ca_key)
(root/'ca.pem').write_bytes(cert)
key=openssl(['genpkey','-algorithm','RSA','-pkeyopt','rsa_keygen_bits:2048'])
csr=openssl(['req','-new','-key','/dev/stdin','-subj','/CN=alpha-standin.invalid','-addext','subjectAltName=DNS:alpha-standin.invalid','-addext','basicConstraints=critical,CA:FALSE','-addext','extendedKeyUsage=serverAuth'],key)
(root/'server.csr').write_bytes(csr)
leaf=openssl(['x509','-req','-days','1','-in',str(root/'server.csr'),'-CA',str(root/'ca.pem'),'-CAkey','/dev/stdin','-set_serial','1','-copy_extensions','copy'],ca_key)
(root/'server.pem').write_bytes(leaf)
del ca_key
context=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
read_fd,write_fd=os.pipe()
os.write(write_fd,key);os.close(write_fd)
try: context.load_cert_chain(str(root/'server.pem'),'/dev/fd/'+str(read_fd))
finally: os.close(read_fd)
del key
class Handler(BaseHTTPRequestHandler):
    def log_message(self,*args): pass
    def do_GET(self):
        path='/v1/platform/functions/test-function/components/'+artifact['digest']
        body=None
        if self.path=='/jwks': body=json.dumps(fixture['jwks']).encode()
        elif self.headers.get('Authorization')=='Bearer alpha-test-only':
            if self.path in (path, path.replace(artifact['digest'], 'sha256:'+'0'*64)): body=(root/'component.wasm').read_bytes()
            elif self.path==path+'.signature.json': body=json.dumps(artifact['evidence']).encode()
        self.send_response(200 if body is not None else 404)
        body=body if body is not None else b'not found'
        self.send_header('Content-Length',str(len(body)))
        self.send_header('Content-Type','application/wasm' if self.path==path else 'application/json')
        self.end_headers();self.wfile.write(body)
class Server(HTTPServer):
    def shutdown_request(self,request):
        try:
            request.settimeout(2)
            request.unwrap().close()
        except OSError: request.close()
server=Server(('0.0.0.0',8443),Handler)
server.socket=context.wrap_socket(server.socket,server_side=True)
print(json.dumps({'certificate':base64.b64encode(cert).decode()}),flush=True)
server.serve_forever()
'''



@contextlib.contextmanager
def forward(namespace, target, remote):
    with socket.socket() as reservation:
        reservation.bind(('127.0.0.1', 0))
        port = reservation.getsockname()[1]
    process = subprocess.Popen(['kubectl', 'port-forward', '-n', namespace, target,
                                f'{port}:{remote}'], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 15
        while True:
            try:
                with socket.create_connection(('127.0.0.1', port), 1):
                    break
            except OSError:
                if process.poll() is not None or time.monotonic() >= deadline:
                    raise ValueError('qualification port-forward unavailable') from None
                time.sleep(0.2)
        yield f'http://127.0.0.1:{port}'
    finally:
        process.terminate()
        process.wait(timeout=10)


def run(p, fixture, run_id, kubectl, owned):
    namespace = p['namespace']
    prefix = p['name']
    labels = {'falcone.test/run': run_id}

    def create(kind, suffix, **fields):
        name = prefix + suffix
        object_labels = dict(labels)
        if kind == 'Pod':
            object_labels['falcone.test/standin'] = prefix
        document = {'apiVersion': 'networking.k8s.io/v1' if kind == 'NetworkPolicy' else 'v1', 'kind': kind,
                    'metadata': {'name': name, 'namespace': namespace, 'labels': object_labels}, **fields}
        kubectl('create', '-f', '-', document=document)
        owned.append((kind, name, namespace))
        return name

    # The stand-in receives only public signed fixture material and public JWKS.
    public_artifact = {key: value for key, value in fixture['artifact'].items() if key != 'component'}
    source = create('ConfigMap', '-standin', data={'fixture.json': json.dumps({
        'artifact': public_artifact, 'jwks': fixture['jwks']})})
    create('NetworkPolicy', '-standin', spec={
        'podSelector': {'matchLabels': {'falcone.test/run': run_id, 'falcone.test/standin': prefix}},
        'policyTypes': ['Ingress'], 'ingress': [{'from': [{'podSelector': {
            'matchLabels': {'falcone.test/run': run_id}}}],
            'ports': [{'protocol': 'TCP', 'port': 8443}]}]})
    security = {'allowPrivilegeEscalation': False, 'readOnlyRootFilesystem': True,
                'capabilities': {'drop': ['ALL']}}
    pod = create('Pod', '-standin', spec={
        'restartPolicy': 'Never', 'automountServiceAccountToken': False,
        'securityContext': {'runAsNonRoot': True, 'runAsUser': 65532,
                            'seccompProfile': {'type': 'RuntimeDefault'}},
        'containers': [{'name': 'standin', 'image': p['fetcher_image'],
            'command': ['python3', '-B', '-c', SERVER], 'securityContext': security,
            'resources': {'requests': {'cpu': '100m', 'memory': '64Mi'},
                          'limits': {'cpu': '1', 'memory': '128Mi'}},
            'volumeMounts': [{'name': 'fixture', 'mountPath': '/fixture', 'readOnly': True},
                             {'name': 'tmp', 'mountPath': '/tmp'}]}],
        'volumes': [{'name': 'fixture', 'configMap': {'name': source}},
                    {'name': 'tmp', 'emptyDir': {'sizeLimit': '64Mi'}}]})
    kubectl('wait', '-n', namespace, 'pod/' + pod, '--for=condition=Ready', '--timeout=120s')
    address = json.loads(kubectl('get', 'pod', pod, '-n', namespace, '-o', 'json').stdout)['status']['podIP']
    deadline = time.monotonic() + 20
    while True:
        lines = kubectl('logs', pod, '-n', namespace).stdout.splitlines()
        certificates = [json.loads(line)['certificate'] for line in lines if line.startswith('{"certificate":')]
        if certificates:
            certificate = base64.b64decode(certificates[0]).decode()
            break
        if time.monotonic() >= deadline:
            raise ValueError('stand-in did not produce its run-local public certificate')
        time.sleep(0.2)
    # Stream public component bytes through the API, avoiding the ConfigMap size limit.
    subprocess.run(['kubectl', 'exec', '-i', '-n', namespace, pod, '--', 'python3', '-c',
        "import sys,pathlib;pathlib.Path('/tmp/public/component.wasm').write_bytes(sys.stdin.buffer.read())"],
        input=bytes(fixture['artifact']['component']), check=True, capture_output=True, timeout=180)
    ca = create('ConfigMap', '-ca', data={'ca.pem': certificate}, binaryData={
        'ca.der': base64.b64encode(ssl.PEM_cert_to_DER_cert(certificate)).decode()})
    artifact = fixture['artifact']
    roots = create('ConfigMap', '-roots', data={
        artifact['evidence']['key_id'] + '.json': json.dumps(artifact['root'])})
    # Dummy run-local credential: never read an operator Secret or persist a bearer locally.
    credential = create('Secret', '-credential', stringData={'token': 'alpha-test-only'})
    components = create('ConfigMap', '-components', data={'components.json': json.dumps([
        {'action_id': 'test-function', 'digest': artifact['digest']}])})
    failed = create('ConfigMap', '-failed', data={'components.json': json.dumps([
        {'action_id': 'absent-function', 'digest': artifact['digest']}])})
    mismatch = create('ConfigMap', '-mismatch', data={'components.json': json.dumps([
        {'action_id': 'test-function', 'digest': 'sha256:' + '0' * 64}])})
    p = dict(p, tenant='tenant-credential-canary', workspace='workspace-credential-canary',
        dispatcher_client_id='test-dispatcher', issuer='https://realm.invalid/realms/test',
        jwks_endpoint='https://alpha-standin.invalid:8443/jwks', jwks_endpoint_ip=address,
        fetch_endpoint='https://alpha-standin.invalid:8443', fetch_endpoint_ip=address,
        fetch_ca_configmap=ca, identity_ca_configmap=ca, fetch_credential_secret=credential,
        audiences={key: 'test-' + key for key in render.AUDIENCES})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    records = []
    proof = fixture.get('proof')

    def save_report(status):
        output = Path(os.environ.get('FS_ALPHA_PROOF_OUTPUT', Path(__file__).resolve().parents[2] / 'target/alpha-python-proof.json'))
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(json.dumps({'worker_image': p['worker_image'], 'artifact_id': proof['artifact_id'],
            'sha256': artifact['digest'], 'run': run_id, 'status': status,
            'cross_namespace': 'SKIPPED: separately authorized namespace required',
            'records': records}, indent=2) + '\n')
    if proof:
        import proof as assertions
        if artifact['digest'] != assertions.PIN and ('input' not in proof or 'expected' not in proof or 'raise_input' not in proof):
            raise ValueError('custom artifact requires input, expected envelope result and raise_input')
        proof.setdefault('input', assertions.INPUT)
        proof.setdefault('expected', {'statusCode': 200, 'body': assertions.EXPECTED})
        proof.setdefault('raise_input', {})
    for case in (('signed', 'mismatch') if proof else ('signed', 'no-root', 'failed-fetch')):
        params = dict(p, name=prefix + '-' + case, component_list_configmap=(mismatch if case == 'mismatch' else failed if case == 'failed-fetch' else components),
                      artifact_trust_roots={'kind': 'configMap', 'name': prefix + '-absent' if case == 'no-root' else roots})
        for document in render.render(params)['items']:
            kubectl('create', '-f', '-', document=document)
            owned.append((document['kind'], document['metadata']['name'], namespace))
        kubectl('rollout', 'status', 'deployment/' + params['name'], '-n', namespace, '--timeout=120s')
        with forward(namespace, 'deployment/' + params['name'], 8081) as endpoint:
            with opener.open(endpoint + '/readyz', timeout=10) as response:
                if response.status != 200:
                    raise ValueError('worker readiness failed')
        request = fixture['request']
        request['projection']['language_profile'] = {'name': 'python', 'version': '1'}
        request['deadline'] = time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(time.time() + 120))
        with forward(namespace, 'deployment/' + params['name'], 8080) as endpoint:
            if proof and case == 'signed':
                try:
                    assertions.exercise(endpoint, fixture, records)
                finally:
                    save_report('INCOMPLETE')
                print('PASS: Python execution, runtime identity, failure recovery and timings')
                continue
            if case == 'mismatch':
                request = json.loads(json.dumps(request))
                for key in ('artifact_digest', 'component_digest'):
                    request['projection'][key] = 'sha256:' + '0' * 64
            call = urllib.request.Request(endpoint + '/v1/execute', data=json.dumps(request).encode(),
                headers={'Authorization': assertions.dispatcher_authorization(fixture) if proof else fixture['authorization'], 'Content-Type': 'application/json'})
            try:
                response = opener.open(call, timeout=90)
            except urllib.error.HTTPError as error:
                response = error
            with response:
                body = json.load(response)
                result = body.get('result', body)
                expected = {'signed': (200, None), 'no-root': (422, 'artifact_signature_invalid'),
                            'mismatch': (500, 'execution_failed'), 'failed-fetch': (500, 'execution_failed')}[case]
                if (response.status, result.get('code')) != expected:
                    raise ValueError('unexpected worker response in ' + case)
                if case in ('mismatch', 'failed-fetch') and result.get('detail', {}).get('reason') != 'artifact_unavailable':
                    raise ValueError('unexpected missing-artifact reason')
                if proof:
                    assertions.check_envelope(body, request)
                    if body.get('status') != 'failure' or body.get('logs') != []:
                        raise ValueError('wrong digest executed a handler')
                    records.append({'case': case, 'http_status': response.status, 'envelope': body})
                    save_report('EXECUTION_CHECKS_PASSED')
        print('PASS: restricted worker alpha ' + case + ': ' + str(expected))
    print('SKIP: cross-namespace isolation: this account is authorized only in FS_TEST_NAMESPACE')
    return 77
