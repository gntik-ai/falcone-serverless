#!/usr/bin/env python3
"""Hermetic regression checks for the live proof's assertions."""
import copy
import os
import unittest
import sys
sys.dont_write_bytecode = True
from unittest.mock import patch
import proof
import install_test


class ProofTests(unittest.TestCase):
    def test_missing_cluster_gate_and_inaccessible_cluster_are_skips(self):
        with patch.dict(os.environ, {'FS_TEST_CLUSTER': ''}, clear=True), patch.object(install_test, 'kubectl') as kube:
            self.assertEqual(install_test.main(), 77)
            kube.assert_not_called()
        settings = {'FS_TEST_CLUSTER': '1', 'FS_ALPHA_PROOF': '1',
                    'FS_TEST_NAMESPACE_MODE': 'shared', 'FS_TEST_NAMESPACE': 'fs-test-shared'}
        with patch.dict(os.environ, settings, clear=True), patch.object(
                install_test, 'kubectl', side_effect=OSError('unreachable')) as kube:
            self.assertEqual(install_test.main(), 77)
            self.assertEqual(kube.call_args.args[:3], ('auth', 'can-i', 'create'))
            self.assertEqual(kube.call_count, 1)

    def test_scheduled_dispatcher_tokens_are_selected_only_after_their_issue_time(self):
        fixture = {'authorization': 'initial', 'authorizations': [
            {'not_before': 100, 'value': 'current'}, {'not_before': 160, 'value': 'future'}]}
        with patch.object(proof.time, 'time', return_value=130):
            self.assertEqual(proof.dispatcher_authorization(fixture), 'current')
        with patch.object(proof.time, 'time', return_value=160):
            self.assertEqual(proof.dispatcher_authorization(fixture), 'future')

    def fixture(self):
        return {'proof': {'input': proof.INPUT, 'expected': {'statusCode': 200, 'body': proof.EXPECTED},
                          'raise_input': {}}}

    def reply(self, endpoint, fixture, name, params, timeout_ms=30000, authorization=None):
        if authorization:
            return 401, {}, 0.01
        body = {'status': 'success', 'result': fixture['proof']['expected']}
        status = 200
        if name in ('raises', 'deadline'):
            status = 500 if name == 'raises' else 504
            body = {'status': 'failure', 'class': 'non_retryable' if name == 'raises' else 'retryable', 'result': {
                'code': 'execution_failed' if name == 'raises' else 'timeout',
                'detail': {'reason': 'handler_failed' if name == 'raises' else 'deadline_exceeded'}}}
        return status, body, 0.1

    def test_failure_checks_are_followed_by_success_and_both_timings_retained(self):
        records = []
        with patch.object(proof, 'execute', side_effect=self.reply):
            proof.exercise('unused', self.fixture(), records)
        self.assertEqual([r['case'] for r in records],
                         ['first', 'second', 'raises', 'after-raises', 'deadline', 'after-deadline'])
        self.assertTrue(all(r['seconds'] == 0.1 for r in records))

    def test_wrong_output_and_slow_second_result_fail(self):
        for fault in ('output', 'slow', 'failure', 'token'):
            def reply(*args, **kwargs):
                status, body, seconds = self.reply(*args, **kwargs)
                if fault == 'output' and args[2] == 'first':
                    body = {'status': 'success', 'result': {}}
                if fault == 'slow' and args[2] == 'second':
                    seconds = 31
                if fault == 'failure' and args[2] == 'raises':
                    body['result']['detail']['reason'] = 'invalid_input'
                if fault == 'token' and kwargs.get('authorization'):
                    status = 200
                return status, body, seconds
            with self.subTest(fault=fault), patch.object(proof, 'execute', side_effect=reply):
                with self.assertRaises(ValueError):
                    proof.exercise('unused', self.fixture(), [])

    def test_identity_and_envelope_are_required(self):
        request = {'version': '1', 'activation_id': 'act', 'attempt_id': 'att', 'attempt_number': 1,
                   'admitted_revision': 'rev', 'projection': {'artifact_digest': proof.PIN,
                   'interface_version': '0.2.0', 'engine_version': '48.0.12'}}
        body = {key: request[key] for key in ('version', 'activation_id', 'attempt_id', 'attempt_number')}
        body.update(type='result', logs=[], identity={'function_revision': 'rev', 'runtime_mode': 'wasm',
                    'language_profile': {'name': 'python', 'version': '1'}, 'artifact_digest': proof.PIN,
                    'interface_version': '0.2.0', 'wasmtime_version': '48.0.12'})
        proof.check_envelope(body, request)
        for key in body['identity']:
            changed = copy.deepcopy(body)
            del changed['identity'][key]
            with self.subTest(key=key), self.assertRaises(ValueError):
                proof.check_envelope(changed, request)


if __name__ == '__main__':
    unittest.main()
