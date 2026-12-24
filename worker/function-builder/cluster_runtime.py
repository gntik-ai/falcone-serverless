#!/usr/bin/env python3
"""Execute builder regression components with trusted worker binaries in staging.

Only repository-built test-runner and compile-child executables may be supplied.
Components remain untrusted and are validated/compiled by the worker test runner.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import uuid

from cluster_backend import command


def qualify(image, cases, runner, compiler):
    if os.environ.get('FS_TEST_CLUSTER') != '1':
        print('SKIP: cluster worker qualification requires FS_TEST_CLUSTER=1')
        return
    if os.environ.get('FS_TEST_NAMESPACE_MODE', 'create') != 'shared':
        raise ValueError('FS_TEST_NAMESPACE_MODE=shared required; namespace creation is not authorized here')
    namespace = os.environ.get('FS_TEST_NAMESPACE')
    if namespace != 'in-falcone-staging':
        raise ValueError('FS_TEST_NAMESPACE must be the authorized in-falcone-staging namespace')
    run = uuid.uuid4().hex
    name = 'fs-test-builder-runtime-' + run[:12]
    labels = {'falcone.test/run': run}
    metadata = dict(name=name, namespace=namespace, labels=labels)
    objects = []
    def create(kind, body):
        objects.append(kind)
        command('create', '-f', '-', data=json.dumps(dict(
            apiVersion='networking.k8s.io/v1' if kind == 'NetworkPolicy' else 'v1',
            kind=kind, metadata=metadata, **body)).encode())
    try:
        create('NetworkPolicy', {'spec': {'podSelector': {'matchLabels': labels},
            'policyTypes': ['Ingress', 'Egress'], 'ingress': [], 'egress': []}})
        create('Pod', {'spec': dict(automountServiceAccountToken=False, restartPolicy='Never',
            activeDeadlineSeconds=7200,
            securityContext=dict(runAsNonRoot=True, runAsUser=65532, runAsGroup=65532,
                                 fsGroup=65532, seccompProfile={'type': 'RuntimeDefault'}),
            containers=[dict(name='runtime', image=image, command=['sleep', '7150'],
                securityContext=dict(readOnlyRootFilesystem=True, allowPrivilegeEscalation=False,
                                     capabilities={'drop': ['ALL']}),
                resources={'requests': {'cpu': '1', 'memory': '1Gi'},
                           'limits': {'cpu': '2', 'memory': '6Gi'}},
                volumeMounts=[{'name': 'work', 'mountPath': '/work'},
                              {'name': 'tmp', 'mountPath': '/tmp'}])],
            volumes=[{'name': volume, 'emptyDir': {'sizeLimit': '3Gi'}}
                     for volume in ('work', 'tmp')])})
        # Poll short API calls so an unreachable pod still reaches cleanup.
        import time
        deadline = time.monotonic() + 180
        while time.monotonic() < deadline:
            record = json.loads(command('get', 'pod', name, '-n', namespace, '-o', 'json').stdout)
            if any(item.get('type') == 'Ready' and item.get('status') == 'True'
                   for item in record.get('status', {}).get('conditions', [])):
                break
            time.sleep(2)
        else:
            raise ValueError('cluster runtime pod did not become ready')
        for source, target in ((cases, 'cases'), (runner, 'runner'), (compiler, 'compile-child')):
            command('cp', '--retries=3', str(Path(source).resolve()),
                    namespace + '/' + name + ':/work/' + target)
        command('exec', '-n', namespace, name, '--', 'chmod', '500',
                '/work/runner', '/work/compile-child')
        # Run through the Kubernetes API; no pod networking or dispatcher token.
        subprocess.run(['kubectl', 'exec', '-n', namespace, name, '--', 'env',
            'FS_BUILDER_CASES=/work/cases', 'FS_BUILDER_COMPILE_CHILD=/work/compile-child',
            '/work/runner', '--ignored', '--nocapture'], check=True, timeout=6900)
    finally:
        for kind in reversed(objects):
            current = command('get', kind, name, '-n', namespace, '-o', 'json', check=False)
            if current.returncode == 0:
                record = json.loads(current.stdout)
                if record['metadata'].get('labels', {}).get('falcone.test/run') != run:
                    raise ValueError('refusing cleanup of object belonging to another run')
                command('delete', kind, name, '-n', namespace, '--wait=false')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ('image', 'cases', 'runner', 'compiler'):
        parser.add_argument('--' + option, required=True)
    args = parser.parse_args()
    qualify(args.image, args.cases, args.runner, args.compiler)
