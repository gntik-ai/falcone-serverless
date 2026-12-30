#!/usr/bin/env python3
"""Cluster-free alpha render regression checks, also run by cargo test."""
import hashlib
import contextlib
import io
import json
import os
import sys
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
sys.dont_write_bytecode = True
import install_test
import render
import test_fetch


def parameters():
    p = json.loads(Path(__file__).with_name('parameters.example.json').read_text())
    p.update(namespace='fs-test-alpha', name='fs-test-alpha',
             worker_image='registry.invalid/worker@sha256:' + 'a' * 64,
             dispatcher_namespace='falcone-dispatch')
    return p


class ApprovedMatrixTests(unittest.TestCase):
    def setUp(self):
        # The alpha deployment pin remains an operator decision. Exercise its
        # historical approved input while the current matrix awaits a new review.
        fixture = render.ROOT / 'docs/contracts/fixtures/language-profile-matrix/valid/revision-12.json'
        defaults = patch.object(render.render, '__defaults__', (fixture, render.PIN))
        defaults.start()
        self.addCleanup(defaults.stop)


class RenderTests(ApprovedMatrixTests):
    def test_current_matrix_requires_a_new_operator_pin(self):
        with self.assertRaisesRegex(ValueError, 'operator review required'):
            render.render(parameters(), matrix_path=render.MATRIX)

    def test_approved_pin_selects_matrix_version(self):
        with tempfile.TemporaryDirectory() as directory:
            pin_path = Path(directory) / 'pin.json'
            pin = json.loads(render.PIN.read_text())
            pin.update(matrix_version=json.loads(render.MATRIX.read_text())['matrixVersion'],
                       matrix_sha256=hashlib.sha256(render.MATRIX.read_bytes()).hexdigest())
            pin_path.write_text(json.dumps(pin))
            render.render(parameters(), matrix_path=render.MATRIX, pin_path=pin_path)
            pin['matrix_version'] = '11'
            pin_path.write_text(json.dumps(pin))
            with self.assertRaisesRegex(ValueError, 'allowance unavailable'):
                render.render(parameters(), matrix_path=render.MATRIX, pin_path=pin_path)

    def test_refusals(self):
        for key, value in [('namespace', ''), ('namespace', None),
                           ('worker_image', 'registry.invalid/worker:latest'),
                           ('fetcher_image', 'python:3.12-slim'),
                           ('fetcher_image', 'python:tag@sha256:' + 'a' * 64),
                           ('fetch_endpoint', ''), ('fetch_endpoint', 'http://192.0.2.11'),
                           ('fetch_credential_secret', ''), ('component_list_configmap', ''),
                           ('artifact_trust_roots', {}),
                           ('worker_image', 'registry.invalid/worker:tag@sha256:' + 'a' * 64),
                           ('profile', 'go-wasi-v1'), ('profile', None),
                           ('allowance_record', None), ('allowance_record', 'other'),
                           ('installation_scope', 'production'),
                           ('installation_scope', 'unknown'), ('installation_scope', None),
                           ('alpha_opt_in', False), ('alpha_opt_in', 'true'),
                           ('tenant', ''), ('workspace', ''),
                           ('dispatcher_pod_labels', {}), ('dispatcher_namespace', ''),
                           ('jwks_endpoint', 'https://identity.example.test/certs')]:
            with self.subTest(key=key, value=value):
                p = parameters()
                p[key] = value
                with self.assertRaises(ValueError):
                    render.render(p)

    def test_allowance_missing_or_changed(self):
        matrix = json.loads(render.MATRIX.read_text())
        del matrix['profiles']['python']['evidence']['januaryAlphaAllowance']
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'matrix.json'
            path.write_text(json.dumps(matrix))
            with self.assertRaises(ValueError):
                render.render(parameters(), matrix_path=path)
            with self.assertRaises(OSError):
                render.render(parameters(), pin_path=path.with_name('absent'))
            pin = path.with_name('pin.json')
            pin.write_text(json.dumps({'record': '58165de8',
                'matrix_sha256': render.hashlib.sha256(path.read_bytes()).hexdigest()}))
            with self.assertRaisesRegex(ValueError, 'allowance unavailable'):
                render.render(parameters(), matrix_path=path, pin_path=pin)

    def test_manifest_and_worker_contract(self):
        result = render.render(parameters())
        objects = {o['kind']: o for o in result['items']}
        self.assertEqual(set(objects), {'Deployment', 'Service', 'ServiceAccount', 'ConfigMap', 'NetworkPolicy'})
        dep = objects['Deployment']['spec']
        self.assertEqual(dep['replicas'], 1)
        pod = dep['template']['spec']
        self.assertFalse(pod['automountServiceAccountToken'])
        self.assertTrue(pod['securityContext']['runAsNonRoot'])
        self.assertEqual(pod['securityContext']['seccompProfile']['type'], 'RuntimeDefault')
        container = pod['containers'][0]
        mounts = {v['name']: v for v in container['volumeMounts']}
        self.assertNotIn('fetch-credential', mounts)
        self.assertTrue(mounts['artifacts']['readOnly'])
        self.assertTrue(mounts['artifact-trust-roots']['readOnly'])
        fetcher = pod['initContainers'][0]
        self.assertFalse(next(v for v in fetcher['volumeMounts'] if v['name'] == 'artifacts')['readOnly'])
        self.assertTrue(fetcher['securityContext']['readOnlyRootFilesystem'])
        self.assertFalse(fetcher['securityContext']['allowPrivilegeEscalation'])
        self.assertEqual(fetcher['securityContext']['capabilities']['drop'], ['ALL'])
        self.assertEqual(fetcher['securityContext']['runAsUser'], 65532)
        self.assertIn('limits', fetcher['resources'])
        security = container['securityContext']
        self.assertFalse(security['allowPrivilegeEscalation'])
        self.assertTrue(security['readOnlyRootFilesystem'])
        self.assertEqual(security['capabilities']['drop'], ['ALL'])
        self.assertEqual(container['resources']['requests']['memory'], container['resources']['limits']['memory'])
        for key, path in [('startupProbe', '/startupz'), ('readinessProbe', '/readyz'), ('livenessProbe', '/livez')]:
            self.assertEqual(container[key]['httpGet'], {'path': path, 'port': 'probes'})
            self.assertGreater(container[key]['timeoutSeconds'], 2)
        config = objects['ConfigMap']['data']['worker.toml']
        parsed = render.tomllib.loads(config)
        self.assertEqual(parsed['interactive_profiles'], ['python@1'])
        self.assertEqual(parsed['egress']['allow_list'], [])
        self.assertNotIn('job_profiles', parsed)
        self.assertEqual(parsed['service_identity']['execution_namespaces'], ['fs-test-alpha'])
        self.assertEqual(parsed['service_identity']['tenant'], parameters()['tenant'])
        policy = objects['NetworkPolicy']['spec']
        self.assertEqual(policy['policyTypes'], ['Ingress', 'Egress'])
        self.assertEqual(policy['ingress'][0]['ports'], [{'protocol': 'TCP', 'port': 8080}])
        peer = policy['ingress'][0]['from'][0]
        self.assertIn('namespaceSelector', peer)
        self.assertIn('podSelector', peer)
        self.assertEqual(len(policy['egress']), 2)
        for rule in policy['egress']:
            self.assertEqual(len(rule['to']), 1)
            self.assertIn('ipBlock', rule['to'][0])
        for obj in objects.values():
            self.assertIn('NON-PRODUCTION ALPHA', obj['metadata']['annotations']['falcone.dev/notice'])
        worker = os.environ.get('FS_ALPHA_CHECK_WORKER')
        if worker:
            with tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / 'worker.toml'
                path.write_text(config)
                subprocess.run([worker, '--check-config', str(path)], check=True, stdout=subprocess.DEVNULL)

    def test_dns_endpoint_is_pinned_without_dns_egress(self):
        p = parameters()
        p['jwks_endpoint'] = 'https://identity.example.test/certs'
        p['jwks_endpoint_ip'] = '192.0.2.20'
        objects = {o['kind']: o for o in render.render(p)['items']}
        self.assertEqual(objects['Deployment']['spec']['template']['spec']['hostAliases'],
                         [{'ip': '192.0.2.20', 'hostnames': ['identity.example.test']}])
        self.assertEqual(objects['NetworkPolicy']['spec']['egress'][0]['to'],
                         [{'ipBlock': {'cidr': '192.0.2.20/32'}}])

    def test_secret_roots_and_private_fetch_ca(self):
        p = parameters()
        p['artifact_trust_roots'] = {'kind': 'secret', 'name': p['fetch_credential_secret']}
        with self.assertRaisesRegex(ValueError, 'must not reuse'):
            render.render(p)
        p['artifact_trust_roots'] = {'kind': 'secret', 'name': 'public-roots'}
        p['fetch_ca_configmap'] = 'fetch-ca'
        p['fetch_endpoint'] = 'https://falcone.example.test'
        p['fetch_endpoint_ip'] = '192.0.2.30'
        objects = {o['kind']: o for o in render.render(p)['items']}
        pod = objects['Deployment']['spec']['template']['spec']
        volumes = {volume['name']: volume for volume in pod['volumes']}
        self.assertEqual(volumes['artifact-trust-roots']['secret'], {'secretName': 'public-roots', 'optional': True})
        self.assertEqual(volumes['fetch-ca']['configMap']['name'], 'fetch-ca')
        self.assertIn({'ip': '192.0.2.30', 'hostnames': ['falcone.example.test']}, pod['hostAliases'])
        self.assertNotIn('fetch-ca', [mount['name'] for mount in pod['containers'][0]['volumeMounts']])

    def test_run_label_propagates(self):
        p = parameters()
        p['test_run'] = 'unit-test'
        for obj in render.render(p)['items']:
            self.assertEqual(obj['metadata']['labels']['falcone.test/run'], 'unit-test')
            if obj['kind'] == 'Deployment':
                self.assertEqual(obj['spec']['template']['metadata']['labels']['falcone.test/run'], 'unit-test')


class InstallSafetyTests(ApprovedMatrixTests):
    def setUp(self):
        super().setUp()
        self.output = contextlib.redirect_stdout(io.StringIO())
        self.output.__enter__()
        self.addCleanup(self.output.__exit__, None, None, None)

    def environment(self, mode='shared'):
        return {'FS_TEST_CLUSTER': '1', 'FS_TEST_NAMESPACE_MODE': mode,
                'FS_TEST_NAMESPACE': 'in-falcone-staging',
                'FS_ALPHA_TEST_RUN': 'unit-test',
                'FS_TEST_WORKER_IMAGE': parameters()['worker_image']}

    def test_unset_gate_is_skip_without_cluster_calls(self):
        with patch.dict(os.environ, {}, clear=True), patch.object(install_test, 'kubectl') as kube:
            self.assertEqual(install_test.main(), 77)
            kube.assert_not_called()

    def test_shared_missing_identity_only_dry_runs(self):
        with patch.dict(os.environ, self.environment(), clear=True), patch.object(install_test, 'kubectl') as kube:
            self.assertEqual(install_test.main(), 77)
            self.assertEqual(kube.call_count, 6)
            for call in kube.call_args_list:
                self.assertEqual(call.args[:2], ('create', '--dry-run=server'))
                doc = call.kwargs['document']
                self.assertNotEqual(doc['kind'], 'Namespace')
                self.assertEqual(doc['metadata']['namespace'], 'in-falcone-staging')
                self.assertEqual(doc['metadata']['labels']['falcone.test/run'], 'unit-test')

    def test_namespace_denial_precedes_every_mutation(self):
        denied = subprocess.CompletedProcess([], 1, stdout='no', stderr='')
        with patch.dict(os.environ, self.environment('create'), clear=True), patch.object(
                install_test, 'kubectl', return_value=denied) as kube:
            with self.assertRaisesRegex(ValueError, 'FS_TEST_NAMESPACE_MODE=shared'):
                install_test.main()
            self.assertEqual(kube.call_count, 1)
            self.assertEqual(kube.call_args.args, ('auth', 'can-i', 'create', 'namespaces'))

    def test_install_failure_cleans_only_owned_objects(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / 'parameters.json'
            source.write_text(json.dumps(parameters()))
            env = self.environment()
            env['FS_ALPHA_PARAMETERS'] = str(source)
            def fake(*args, **kwargs):
                if args[:2] == ('rollout', 'status'):
                    raise subprocess.CalledProcessError(1, args)
                return subprocess.CompletedProcess(args, 0, stdout=json.dumps({
                    'metadata': {'labels': {'falcone.test/run': 'unit-test'}}}), stderr='')
            with patch.dict(os.environ, env, clear=True), patch.object(install_test, 'kubectl', side_effect=fake) as kube:
                with self.assertRaises(subprocess.CalledProcessError):
                    install_test.main()
                deletes = [c for c in kube.call_args_list if c.args[0] == 'delete']
                self.assertEqual(len(deletes), 5)
                for call in deletes:
                    self.assertIn('fs-test-alpha-unit-tes', call.args)
                    self.assertIn('in-falcone-staging', call.args)
                    self.assertNotIn('Namespace', call.args)

    def test_cleanup_refuses_foreign_label_but_continues_own_deletions(self):
        def fake(*args, **kwargs):
            label = 'other-run' if args[2] == 'foreign' else 'unit-test'
            return subprocess.CompletedProcess(args, 0, stdout=json.dumps({
                'metadata': {'labels': {'falcone.test/run': label}}}), stderr='')
        with patch.object(install_test, 'kubectl', side_effect=fake) as kube:
            with self.assertRaisesRegex(ValueError, 'run label mismatch'):
                install_test.cleanup([('Pod', 'owned', 'fs-test'),
                                      ('Pod', 'foreign', 'fs-test')], 'unit-test')
            deletes = [c.args for c in kube.call_args_list if c.args[0] == 'delete']
            self.assertEqual(len(deletes), 1)
            self.assertEqual(deletes[0][2], 'owned')

    def test_connectivity_pod_is_restricted_and_script_parses(self):
        pod = install_test.connectivity_pod('fs-test-other', 'client', 'run',
            parameters()['worker_image'], {'app': 'dispatcher'}, '192.0.2.1', False)
        self.assertEqual(pod['metadata']['labels']['falcone.test/run'], 'run')
        self.assertFalse(pod['spec']['automountServiceAccountToken'])
        self.assertTrue(pod['spec']['securityContext']['runAsNonRoot'])
        compile(pod['spec']['containers'][0]['command'][2], '<probe>', 'exec')


def load_tests(loader, tests, pattern):
    tests.addTests(loader.loadTestsFromModule(test_fetch))
    return tests


if __name__ == '__main__':
    unittest.main(verbosity=2)
