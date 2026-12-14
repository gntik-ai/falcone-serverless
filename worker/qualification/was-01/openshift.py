#!/usr/bin/env python3
"""Operator-only OpenShift WAS-01 evidence. No RBAC or namespace mutations."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import time
import uuid

CHECKS = ('engine_config', 'compile_valid', 'load_executable_memory', 'run_valid',
          'interrupt_epoch', 'interrupt_fuel', 'root_fs_read_only', 'tmp_writable', 'non_root_uid')
LABEL = 'falcone.test/run'


def result(status='unverified', evidence=None):
    return {'status': status, 'evidence': evidence}


def exact_version(value):
    return isinstance(value, str) and re.fullmatch(r'4\.20\.\d+', value) is not None


def fixture(namespace, run, image, account):
    path = Path(__file__).parents[1] / 'manifests/fixture/deployment.json'
    obj = json.loads(path.read_text())
    obj['metadata'] = {'name': run, 'namespace': namespace, 'labels': {LABEL: run}}
    spec = obj['spec']
    spec['selector']['matchLabels'] = {LABEL: run}
    spec['template']['metadata']['labels'] = {LABEL: run}
    pod = spec['template']['spec']
    pod['serviceAccountName'] = account
    pod['containers'][0]['image'] = image
    return obj


def records(log):
    parsed = [json.loads(line) for line in log.splitlines() if line.strip()]
    return {check: result('pass' if len(found := [r for r in parsed if r.get('check') == check]) == 1
                         and found[0].get('status') == 'passed' else 'fail') for check in CHECKS}


def uid_matches(pod, uid_range, log):
    start, count = map(int, uid_range.split('/'))
    uid = pod['spec']['securityContext']['runAsUser']
    reported = [re.match(r'uid=(\d+)\b', r.get('reason', '')) for r in
                map(json.loads, log.splitlines()) if r.get('check') == 'non_root_uid']
    return (start > 0 and start <= uid < start + count and len(reported) == 1
            and reported[0] is not None and int(reported[0][1]) == uid)


class Kubectl:
    def __init__(self, namespace):
        self.namespace = namespace

    def __call__(self, *args, obj=None):
        # Never echo stderr, kubeconfig, identity credentials, or raw runner logs.
        try:
            p = subprocess.run(['kubectl', '--request-timeout=30s', '-n', self.namespace, *args],
                               input=json.dumps(obj) if obj else None, text=True,
                               stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=40)
            return p.returncode, p.stdout
        except (OSError, subprocess.TimeoutExpired):
            return 2, ''


def qualify(k, namespace, image=None, account='default', operator_version=None):
    run = 'fs-test-was01-' + uuid.uuid4().hex[:16]
    probes = {c: result() for c in (*CHECKS, 'install', 'restricted-v2', 'namespace-uid',
                                   'pod-storage', 'cleanup', 'openshift-version', 'kubernetes-version')}
    report = {'schema': 'falcone.was01.openshift/v1', 'namespace': namespace, 'run': run,
              'fixture_image': image, 'pins': (Path(__file__).with_name('versions.toml').read_text()),
              'probes': probes}
    code, text = k('get', '--raw', '/version')
    if code == 0:
        value = json.loads(text).get('gitVersion')
        if isinstance(value, str) and re.fullmatch(r'v\d+\.\d+\.\d+[^\s]*', value):
            probes['kubernetes-version'] = result('pass', value)
    code, text = k('get', 'clusterversion.config.openshift.io', 'version', '-o', 'json')
    version = json.loads(text).get('status', {}).get('desired', {}).get('version') if code == 0 else None
    source = 'ClusterVersion'
    if code != 0:
        version, source = operator_version, 'operator'
    if exact_version(version):
        probes['openshift-version'] = result('pass', {'version': version, 'source': source})
    elif version is not None:
        probes['openshift-version'] = result('fail')
    for resource in ('deployments.apps', 'services', 'leases.coordination.k8s.io', 'pods', 'pods/log'):
        for verb in ('get', 'list', 'create', 'update', 'delete'):
            code, answer = k('auth', 'can-i', verb, resource)
            probes[f'can-{verb}-{resource}'] = result('pass' if code == 0 and answer.strip() == 'yes'
                                                     else 'unverified', 'yes' if code == 0 and answer.strip() == 'yes' else 'no-or-unavailable')
    code, text = k('get', 'namespace', namespace, '-o', 'json')
    ns = json.loads(text) if code == 0 else {}
    uid_range = ns.get('metadata', {}).get('annotations', {}).get('openshift.io/sa.scc.uid-range')
    # Missing OpenShift evidence or fixture is never permission to try a different posture.
    if not exact_version(version) or not uid_range or not image:
        return report
    obj = fixture(namespace, run, image, account)
    code, _ = k('create', '-f', '-', obj=obj)
    probes['install'] = result('pass' if code == 0 else 'fail')
    if code != 0:
        return report  # Never delete an object we did not create.
    try:
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            code, text = k('get', 'pods', '-l', f'{LABEL}={run}', '-o', 'json')
            pods = json.loads(text).get('items', []) if code == 0 else []
            if len(pods) == 1:
                pod = pods[0]
                name = pod['metadata']['name']
                code, log = k('logs', name, '-c', 'runner', '--limit-bytes=65536')
                if code == 0:
                    try:
                        observed = records(log)
                        if all(any(r.get('check') == check for r in map(json.loads, log.splitlines()))
                               for check in CHECKS):
                            break
                    except (ValueError, KeyError, TypeError):
                        pass
            time.sleep(2)
        else:
            probes['install'] = result('fail', 'runner-timeout')
            return report
        probes.update(observed)
        probes['restricted-v2'] = result('pass' if pod['metadata'].get('annotations', {}).get('openshift.io/scc') == 'restricted-v2' else 'fail')
        try:
            valid_uid = uid_matches(pod, uid_range, log)
        except (ValueError, KeyError, TypeError):
            valid_uid = False
        probes['namespace-uid'] = result('pass' if valid_uid else 'fail')
        spec = pod['spec']
        container = spec['containers'][0]
        storage = (container['securityContext'].get('readOnlyRootFilesystem') is True
                   and any(v.get('name') == 'tmp' and 'emptyDir' in v for v in spec.get('volumes', []))
                   and {'name': 'tmp', 'mountPath': '/tmp'} in container.get('volumeMounts', []))
        probes['pod-storage'] = result('pass' if storage else 'fail')
    finally:
        code, text = k('get', 'deployment', run, '-o', 'json')
        if code == 0 and json.loads(text).get('metadata', {}).get('labels', {}).get(LABEL) == run:
            code, _ = k('delete', 'deployment', run, '--wait=true', '--timeout=30s')
            probes['cleanup'] = result('pass' if code == 0 else 'fail')
        else:
            probes['cleanup'] = result('fail', 'ownership-not-confirmed')
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--namespace', required=True)
    parser.add_argument('--service-account', default='default')
    parser.add_argument('--operator-openshift-version')
    parser.add_argument('--image')
    parser.add_argument('--report', required=True)
    args = parser.parse_args()
    if args.image and not re.fullmatch(r'[^\s@]+@sha256:[0-9a-f]{64}', args.image):
        parser.error('image must be digest pinned')
    if args.operator_openshift_version and not exact_version(args.operator_openshift_version):
        parser.error('operator version must be an exact 4.20 patch')
    report = qualify(Kubectl(args.namespace), args.namespace, args.image, args.service_account,
                     args.operator_openshift_version)
    Path(args.report).write_text(json.dumps(report, indent=2) + '\n')
    return 1 if any(p['status'] == 'fail' for p in report['probes'].values()) else 0


if __name__ == '__main__':
    raise SystemExit(main())
