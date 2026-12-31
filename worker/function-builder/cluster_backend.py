"""Opt-in restricted fs-test pod harness. Never touches unlabelled objects."""
import base64
import json
import os
import subprocess
import sys
import time
import uuid


def command(*args, data=None, check=True):
    return subprocess.run(['kubectl', *args], input=data, capture_output=True, check=check,
                          timeout=45)


# The checkout's files that the image copies to /opt/function-builder and that decide what a build
# produces. Mounting them over a published image tries this checkout's builder without an image build.
OVERLAY = ('builder.py', 'js_builder.py', 'go_builder.py', 'java_builder.py', 'dotnet_builder.py',
           'check_source.mjs', 'wrapper.py.in', 'wrapper.go.in', 'wrapper.cs.in',
           'helper.go.in', 'helper.cs.in', 'Falcone.java', 'FalconeBridge.java',
           'FalconeJavaTool.java', 'FalconeDotnetCheck.cs', 'prepare_overlay.py', 'install_go_tools.py')


def build(image, inputs, output, language='python', overlay=None):
    if os.environ.get('FS_TEST_CLUSTER') != '1':
        raise ValueError('SKIP: FS_TEST_CLUSTER=1 is required for cluster qualification')
    mode = os.environ.get('FS_TEST_NAMESPACE_MODE', 'create')
    # This sandbox is authorized only for this shared staging namespace. Never
    # silently fall back from create mode or probe another existing namespace.
    if mode != 'shared':
        raise ValueError('FS_TEST_NAMESPACE_MODE=shared required; namespace creation is not authorized here')
    namespace = os.environ.get('FS_TEST_NAMESPACE')
    if namespace != 'in-falcone-staging':
        raise ValueError('FS_TEST_NAMESPACE must be the authorized in-falcone-staging namespace')
    run = uuid.uuid4().hex
    name = 'fs-test-builder-' + run[:12]
    labels = {'falcone.test/run': run}
    metadata = dict(name=name, namespace=namespace, labels=labels)
    objects = []
    def create(kind, body):
        # Also audit a possibly-created object after a transport failure. The
        # cleanup label check protects pre-existing or foreign objects.
        objects.append(kind.lower())
        command('create', '-f', '-', data=json.dumps(dict(apiVersion=(
            'networking.k8s.io/v1' if kind == 'NetworkPolicy' else 'v1'),
            kind=kind, metadata=metadata, **body)).encode())
    try:
        files = ({'python': 'source.py', 'javascript': 'source.js', 'typescript': 'source.ts', 'go': 'source.go', 'java': 'Function.java', 'dotnet': 'Function.cs'}[language], 'request.json')
        overlaid = OVERLAY if overlay else ()
        data = {name: base64.b64encode((directory / name).read_bytes()).decode()
                for directory, names in ((inputs, files), (overlay, overlaid)) for name in names}
        if overlay:
            matrix = json.loads((overlay.parents[1] / 'docs/contracts/language-profile-matrix.json').read_text())
            for owner_language in ('go', 'java', 'dotnet', 'javascript'):
                key = 'owner-' + owner_language + '.json'
                data[key] = base64.b64encode(json.dumps(matrix['profiles'][owner_language]).encode()).decode()
                overlaid += (key,)
        create('ConfigMap', {'binaryData': data})
        create('NetworkPolicy', {'spec': {'podSelector': {'matchLabels': labels},
                                         'policyTypes': ['Ingress', 'Egress'], 'ingress': [], 'egress': []}})
        mounts = [{'name': name, 'mountPath': path}
                  for name, path in [('output', '/out'), ('work', '/work'), ('tmp', '/tmp')]]
        # A subPath mount is a regular file; a mounted directory has links, which the builder refuses.
        mounts += [{'name': 'input', 'mountPath': directory + file, 'subPath': file, 'readOnly': True}
                   for directory, names in (('/in/', files), ('/opt/function-builder/', overlaid))
                   for file in names]
        create('Pod', {'spec': dict(automountServiceAccountToken=False, restartPolicy='Never',
            activeDeadlineSeconds=600,
            securityContext=dict(runAsNonRoot=True, runAsUser=65532, runAsGroup=65532, fsGroup=65532,
                                 seccompProfile={'type': 'RuntimeDefault'}),
            containers=[dict(name='build', image=image,
                env=[dict(name='FS_BUILDER_DIAGNOSTICS', value='1')],
                command=['/bin/sh', '-c', ('python -I -B /opt/function-builder/prepare_overlay.py && ' if overlay else '') + 'python -I -B ' + ('/work/overlay/' if overlay else '/opt/function-builder/') + 'builder.py build --language ' + language + ' --in /in --out /out; status=$?; echo "$status" > /work/exit; sleep 550'],
                securityContext=dict(readOnlyRootFilesystem=True, allowPrivilegeEscalation=False,
                                     capabilities={'drop': ['ALL']}),
                resources={'requests': {'cpu': '1', 'memory': '1Gi'}, 'limits': {'cpu': '2', 'memory': '4Gi'}},
                volumeMounts=mounts)],
            volumes=[{'name': 'input', 'configMap': {'name': name}},
                     *[{'name': volume, 'emptyDir': {'sizeLimit': size}}
                       for volume, size in [('output', '32Mi'), ('work', '2Gi'), ('tmp', '768Mi')]]])})
        deadline = time.monotonic() + 390
        while time.monotonic() < deadline:
            status = command('exec', '-n', namespace, name, '--', 'cat', '/work/exit', check=False)
            if status.returncode == 0:
                if status.stdout.strip() != b'0':
                    raise ValueError('cluster builder infrastructure failure')
                break
            time.sleep(2)
        else:
            raise ValueError('cluster builder deadline exceeded')
        command('cp', '--retries=3', namespace + '/' + name + ':/out/result.json', str(output / 'result.json'))
        result = json.loads((output / 'result.json').read_text())
        if result['status'] == 'succeeded':
            command('cp', '--retries=3', namespace + '/' + name + ':/out/component.wasm', str(output / 'component.wasm'))
    finally:
        # kubectl captures output; surface compiler failures before removing our pod.
        if 'pod' in objects:
            try:
                logs = command('logs', '-n', namespace, name, '--tail=200', check=False)
                print(logs.stdout.decode('utf-8', errors='replace'), file=sys.stderr, flush=True)
            except (subprocess.SubprocessError, OSError) as error:
                print('Could not retrieve builder diagnostics: ' + str(error), file=sys.stderr)
        for kind in reversed(objects):
            current = command('get', kind, name, '-n', namespace, '-o', 'json', check=False)
            if current.returncode == 0:
                record = json.loads(current.stdout)
                if record['metadata'].get('labels', {}).get('falcone.test/run') != run:
                    raise ValueError('refusing cleanup of object belonging to another run')
                command('delete', kind, name, '-n', namespace, '--wait=false')
