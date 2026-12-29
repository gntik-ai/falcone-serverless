#!/usr/bin/env python3
"""Render a fixed NON-PRODUCTION ALPHA Python worker pool (stdlib only).

JSON is a Kubernetes-compatible YAML representation. No cluster calls are made.
"""
import argparse
import hashlib
import ipaddress
import json
from pathlib import Path
import re
import tomllib
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[2]
MATRIX = ROOT / 'docs/contracts/language-profile-matrix.json'
PIN = Path(__file__).with_name('allowance-pin.json')
NOTICE = 'NON-PRODUCTION ALPHA ONLY; no production or security-qualification claim'
AUDIENCES = ('worker', 'compiler', 'falcone-internal', 'oci-shim',
             'image-intake', 'image-assembler', 'admission')


def require(condition, message):
    if not condition:
        raise ValueError(message)


def name(value):
    return isinstance(value, str) and len(value) <= 63 and re.fullmatch(
        r'[a-z0-9](?:[a-z0-9-]*[a-z0-9])?', value)


def render(p, matrix_path=MATRIX, pin_path=PIN):
    require(p.get('installation_scope') == 'non-production',
            'installation_scope must explicitly be non-production')
    require(p.get('alpha_opt_in') is True, 'alpha_opt_in must be true')
    require(p.get('profile') == 'python-wasi-v1', 'only python-wasi-v1 is admitted')
    require(p.get('allowance_record') == '58165de8', 'allowance record 58165de8 required')
    require(name(p.get('namespace')), 'namespace is required (DNS label)')
    require(name(p.get('name')), 'name is required (DNS label, at most 63 characters)')
    image = p.get('worker_image', '')
    require(isinstance(image, str) and re.fullmatch(r'[a-z0-9][a-z0-9./:_-]*@sha256:[0-9a-f]{64}', image)
            and ':' not in image.split('@')[0].rsplit('/', 1)[-1],
            'worker_image must be repository@sha256:digest, never a tag')
    fetch_image = p.get('fetcher_image', '')
    require(isinstance(fetch_image, str) and re.fullmatch(r'[a-z0-9][a-z0-9./:_-]*@sha256:[0-9a-f]{64}', fetch_image)
            and ':' not in fetch_image.split('@')[0].rsplit('/', 1)[-1],
            'fetcher_image must be repository@sha256:digest, never a tag')
    for key in ('fetch_credential_secret', 'component_list_configmap'):
        require(name(p.get(key)), f'{key} is required (DNS label)')
    roots = p.get('artifact_trust_roots', {})
    require(isinstance(roots, dict) and roots.get('kind') in ('configMap', 'secret')
            and name(roots.get('name')), 'artifact_trust_roots kind and name required')
    require(roots['kind'] != 'secret' or roots['name'] != p['fetch_credential_secret'],
            'artifact trust roots must not reuse the fetch credential Secret')
    if p.get('fetch_ca_configmap'):
        require(name(p['fetch_ca_configmap']), 'fetch_ca_configmap must be a DNS label')
    pin = json.loads(Path(pin_path).read_text())
    raw = Path(matrix_path).read_bytes()
    require(pin.get('record') == p['allowance_record'] and
            hashlib.sha256(raw).hexdigest() == pin.get('matrix_sha256'),
            'allowance pin missing or matrix bytes changed; operator review required')
    matrix = json.loads(raw)
    python = matrix['profiles']['python']
    allowance = python.get('evidence', {}).get('januaryAlphaAllowance', {})
    require(matrix['matrixVersion'] == pin.get('matrix_version') and python['status'] == 'disabled'
            and python['id'] == p['profile'] and allowance.get('scope') == 'non-production'
            and allowance.get('readiness') == 'pinned'
            and allowance.get('profile') == p['profile']
            and allowance.get('securityQualified') is False
            and allowance.get('sourceBuilds') is False,
            'pinned Python non-production allowance unavailable')
    for key in ('tenant', 'workspace', 'pool_id', 'dispatcher_client_id',
                'issuer', 'falcone_api_endpoint', 'falcone_dispatcher_endpoint', 'identity_ca_configmap'):
        require(isinstance(p.get(key), str) and p[key].strip(), f'{key} is required')
    audiences = p.get('audiences', {})
    require(isinstance(audiences, dict) and set(audiences) == set(AUDIENCES)
            and all(isinstance(v, str) and v.strip() for v in audiences.values())
            and len(set(audiences.values())) == len(AUDIENCES), 'distinct audiences required')
    require(name(p['identity_ca_configmap']), 'identity_ca_configmap must be a DNS label')
    require(name(p.get('dispatcher_namespace')), 'dispatcher_namespace required')
    require(isinstance(p.get('dispatcher_pod_labels'), dict) and bool(p['dispatcher_pod_labels']) and
            all(isinstance(k, str) and isinstance(v, str) and k and v
                for k, v in p['dispatcher_pod_labels'].items()), 'dispatcher pod labels required')
    # Pin DNS names through hostAliases, avoiding any broad DNS egress grant.
    egress = []
    host_aliases = []
    for key in ('jwks_endpoint', 'fetch_endpoint'):
        url = urlsplit(p.get(key, ''))
        require(url.scheme == 'https' and url.hostname and not url.username
                and not url.password and not url.fragment and not url.query, f'{key} must be HTTPS')
        if key == 'fetch_endpoint':
            require(url.path in ('', '/'), 'fetch_endpoint must be an origin')
        try:
            address = ipaddress.ip_address(url.hostname)
        except ValueError as error:
            try:
                address = ipaddress.ip_address(p.get(key + '_ip', ''))
            except ValueError:
                raise ValueError(f'{key}_ip required for DNS endpoint (no broad DNS egress)') from error
            host_aliases.append({'ip': str(address), 'hostnames': [url.hostname]})
        egress.append({'to': [{'ipBlock': {'cidr': f'{address}/{address.max_prefixlen}'}}],
                       'ports': [{'protocol': 'TCP', 'port': url.port or 443}]})
    q = json.dumps  # JSON strings are valid TOML basic strings for these policy values.
    config = '\n'.join([
        '# ' + NOTICE, 'version = 2', 'listen_port = 8080', 'control_port = 8082',
        'probe_port = 8081', 'startup_probe_path = "/startupz"',
        'readiness_probe_path = "/readyz"', 'concurrency = 1',
        'interactive_profiles = ["python@1"]',
        'default_wall_clock_ms = 300000', 'max_wall_clock_ms = 600000',
        'default_memory_bytes = 536870912', 'max_memory_bytes = 536870912',
        'cache_path = "/var/cache/falcone-worker"', 'artifact_path = "/var/lib/falcone/artifacts"',
        'pool_id = ' + q(p['pool_id']),
        'falcone_api_endpoint = ' + q(p['falcone_api_endpoint']),
        'falcone_dispatcher_endpoint = ' + q(p['falcone_dispatcher_endpoint']),
        '[egress]', 'allow_list = []', '[service_identity]',
        'dispatcher_client_id = ' + q(p['dispatcher_client_id']),
        'namespace = ' + q(p['namespace']), 'execution_namespaces = [' + q(p['namespace']) + ']',
        'tenant = ' + q(p['tenant']), 'workspace = ' + q(p['workspace']),
        '[service_identity.audiences]',
        *[q(k) + ' = ' + q(audiences[k]) for k in AUDIENCES],
        '[[service_identity.issuers]]', 'issuer = ' + q(p['issuer']),
        'jwks_endpoint = ' + q(p['jwks_endpoint']),
        'ca_certificate_path = "/etc/falcone/identity-ca/ca.der"', '',
    ])
    tomllib.loads(config)
    sizing = json.loads(Path(__file__).with_name('sizing.json').read_text())
    require(sizing['component_digest'] == allowance['compiler']['componentDigest'],
            'sizing component differs from pinned allowance')
    labels = {'app.kubernetes.io/name': p['name'], 'falcone.dev/alpha': p['name']}
    if p.get('test_run'):
        labels['falcone.test/run'] = p['test_run']
    def obj(kind, spec=None, **extra):
        result = {'apiVersion': {'Deployment': 'apps/v1', 'NetworkPolicy': 'networking.k8s.io/v1'}.get(kind, 'v1'),
                  'kind': kind, 'metadata': {'name': p['name'], 'namespace': p['namespace'],
                  'labels': labels.copy(), 'annotations': {'falcone.dev/notice': NOTICE,
                  'falcone.dev/allowance-record': '58165de8',
                  'falcone.dev/sizing-component': sizing['component_digest'],
                  'falcone.dev/sizing-status': sizing['status']}}}
        if spec is not None:
            result['spec'] = spec
        result.update(extra)
        return result
    probe = lambda path: {'httpGet': {'path': path, 'port': 'probes'},
                          'timeoutSeconds': 5, 'periodSeconds': 10, 'failureThreshold': 3}
    startup = probe('/startupz')
    startup['failureThreshold'] = 60
    pod = {'automountServiceAccountToken': False, 'serviceAccountName': p['name'],
           'terminationGracePeriodSeconds': 35,
           'securityContext': {'runAsNonRoot': True, 'seccompProfile': {'type': 'RuntimeDefault'},
                               'fsGroup': 65532},
           'containers': [{'name': 'worker', 'image': image, 'imagePullPolicy': 'IfNotPresent',
               'args': ['serve', '/etc/falcone/worker/worker.toml'],
               'ports': [{'name': 'execute', 'containerPort': 8080},
                         {'name': 'probes', 'containerPort': 8081}],
               'securityContext': {'allowPrivilegeEscalation': False,
                   'readOnlyRootFilesystem': True, 'capabilities': {'drop': ['ALL']}},
               'resources': {'requests': {'cpu': '1', 'memory': sizing['memory']},
                             'limits': {'cpu': '2', 'memory': sizing['memory']}},
               'startupProbe': startup, 'readinessProbe': probe('/readyz'),
               'livenessProbe': probe('/livez'),
               'volumeMounts': [{'name': key, 'mountPath': path, **({'readOnly': True} if ro else {})}
                  for key, path, ro in [('config', '/etc/falcone/worker', True),
                      ('identity-ca', '/etc/falcone/identity-ca', True),
                      ('artifact-trust-roots', '/etc/falcone/artifact-trust-roots', True),
                      ('cache', '/var/cache/falcone-worker', False),
                      ('artifacts', '/var/lib/falcone/artifacts', True), ('tmp', '/tmp', False)]]}],
           'volumes': [{'name': 'config', 'configMap': {'name': p['name']}},
                       {'name': 'identity-ca', 'configMap': {'name': p['identity_ca_configmap']}},
                       {'name': 'cache', 'emptyDir': {'sizeLimit': sizing['cache']}},
                       {'name': 'artifacts', 'emptyDir': {'sizeLimit': '64Mi'}},
                       {'name': 'tmp', 'emptyDir': {'sizeLimit': '64Mi'}}]}
    pod['volumes'].extend([
        {'name': 'artifact-trust-roots', roots['kind']: {
            ('secretName' if roots['kind'] == 'secret' else 'name'): roots['name'], 'optional': True}},
        {'name': 'fetch-credential', 'secret': {'secretName': p['fetch_credential_secret']}},
        {'name': 'components', 'configMap': {'name': p['component_list_configmap']}},
    ])
    fetcher = {'name': 'component-fetcher', 'image': fetch_image,
        'command': ['python3', '-B', '/etc/falcone/worker/fetch.py'],
        'env': [{'name': 'FALCONE_FETCH_ENDPOINT', 'value': p['fetch_endpoint']}],
        'securityContext': {'runAsNonRoot': True, 'runAsUser': 65532,
            'allowPrivilegeEscalation': False, 'readOnlyRootFilesystem': True,
            'capabilities': {'drop': ['ALL']}},
        'resources': {'requests': {'cpu': '100m', 'memory': '32Mi'},
                      'limits': {'cpu': '500m', 'memory': '128Mi'}},
        'volumeMounts': [{'name': key, 'mountPath': path, 'readOnly': ro}
            for key, path, ro in [('config', '/etc/falcone/worker', True),
                ('fetch-credential', '/etc/falcone/fetch-credential', True),
                ('components', '/etc/falcone/components', True),
                ('artifacts', '/var/lib/falcone/artifacts', False)]]}
    if p.get('fetch_ca_configmap'):
        pod['volumes'].append({'name': 'fetch-ca', 'configMap': {'name': p['fetch_ca_configmap']}})
        fetcher['volumeMounts'].append({'name': 'fetch-ca', 'mountPath': '/etc/falcone/fetch-ca', 'readOnly': True})
        fetcher['env'].append({'name': 'FALCONE_FETCH_CA', 'value': '1'})
    pod['initContainers'] = [fetcher]
    if host_aliases:
        pod['hostAliases'] = host_aliases
    return {'apiVersion': 'v1', 'kind': 'List', 'items': [
        obj('ServiceAccount', automountServiceAccountToken=False),
        obj('ConfigMap', data={'worker.toml': config, 'fetch.py': Path(__file__).with_name('fetch.py').read_text()}),
        obj('Deployment', {'replicas': 1, 'strategy': {'type': 'Recreate'},
            'selector': {'matchLabels': labels.copy()}, 'template': {
                'metadata': {'labels': labels.copy(), 'annotations': {'falcone.dev/notice': NOTICE}}, 'spec': pod}}),
        obj('Service', {'selector': labels.copy(), 'ports': [
            {'name': 'execute', 'port': 8080, 'targetPort': 'execute'}]}),
        obj('NetworkPolicy', {'podSelector': {'matchLabels': labels.copy()},
            'policyTypes': ['Ingress', 'Egress'], 'ingress': [{'from': [{
                'namespaceSelector': {'matchLabels': {'kubernetes.io/metadata.name': p['dispatcher_namespace']}},
                'podSelector': {'matchLabels': p['dispatcher_pod_labels']}}],
                'ports': [{'protocol': 'TCP', 'port': 8080}]}], 'egress': egress})]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('parameters', type=Path)
    args = parser.parse_args()
    try:
        print(json.dumps(render(json.loads(args.parameters.read_text())), indent=2))
    except (ValueError, KeyError, OSError) as error:
        parser.exit(2, f'alpha render refused: {error}\n')


if __name__ == '__main__':
    main()
