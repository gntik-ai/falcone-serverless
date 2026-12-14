import unittest
import openshift as q


class Qualification(unittest.TestCase):
    def test_exact_patch(self):
        for value in ('4.20', '4.20.1+crio', '1.33.4', None):
            self.assertFalse(q.exact_version(value))
        self.assertTrue(q.exact_version('4.20.7'))

    def test_fixture_uses_scc_uid_and_no_bootstrap(self):
        obj = q.fixture('provided', 'fs-test-run', 'image@sha256:abc', 'deployer')
        pod = obj['spec']['template']['spec']
        self.assertNotIn('runAsUser', pod['securityContext'])
        self.assertNotIn('runtimeClassName', pod)
        self.assertEqual(pod['serviceAccountName'], 'deployer')
        self.assertFalse(pod['automountServiceAccountToken'])
        self.assertEqual(obj['metadata']['labels'], {q.LABEL: 'fs-test-run'})

    def test_no_access_is_unverified_and_read_only(self):
        calls = []
        def denied(*args, **kwargs):
            calls.append(args)
            return 1, ''
        report = q.qualify(denied, 'provided')
        self.assertTrue(all(p['status'] == 'unverified' for p in report['probes'].values()))
        self.assertTrue(all(args[0] in ('get', 'auth') for args in calls))

    def test_duplicates_and_missing_records_fail(self):
        log = '{"check":"run_valid","status":"passed"}\n'
        self.assertEqual(q.records(log)['run_valid']['status'], 'pass')
        self.assertEqual(q.records(log + log)['run_valid']['status'], 'fail')
        self.assertEqual(q.records(log)['compile_valid']['status'], 'fail')

    def test_uid_requires_runtime_evidence(self):
        pod = {'spec': {'securityContext': {'runAsUser': 100001}}}
        log = '{"check":"non_root_uid","reason":"uid=100001 gid=0 (effective)"}'
        self.assertTrue(q.uid_matches(pod, '100000/1000', log))
        self.assertFalse(q.uid_matches(pod, '200000/1000', log))
        self.assertFalse(q.uid_matches(pod, '100000/1000', ''))

class AdmissionFailure(unittest.TestCase):
    def test_denied_install_never_deletes_or_escalates(self):
        calls = []
        def cluster(*args, **kwargs):
            calls.append(args)
            if args[:2] == ('get', '--raw'):
                return 0, '{"gitVersion":"v1.33.6"}'
            if args[:2] == ('get', 'clusterversion.config.openshift.io'):
                return 0, '{"status":{"desired":{"version":"4.20.7"}}}'
            if args[:2] == ('get', 'namespace'):
                return 0, '{"metadata":{"annotations":{"openshift.io/sa.scc.uid-range":"100000/1000"}}}'
            if args[0] == 'auth':
                return 0, 'yes'
            return 1, ''
        report = q.qualify(cluster, 'provided', 'trusted@sha256:' + 'a' * 64)
        self.assertEqual(report['probes']['install']['status'], 'fail')
        self.assertEqual(len([c for c in calls if c[0] == 'create']), 1)
        self.assertFalse(any(c[0] in ('delete', 'patch', 'apply') for c in calls))


if __name__ == '__main__':
    unittest.main()
