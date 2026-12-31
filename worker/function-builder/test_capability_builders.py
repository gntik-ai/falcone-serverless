"""Conditional capability facades and the shared import/budget contract (#566)."""
import json
from pathlib import Path
import tempfile
import unittest

import builder
import go_builder
import qualify

ROOT = Path(__file__).resolve().parents[2]


class CapabilityBuilderTests(unittest.TestCase):
    def test_owner_lists_preserve_plain_world_and_add_only_selected_helpers(self):
        matrix = json.loads((ROOT / 'docs/contracts/language-profile-matrix.json').read_text())
        old = json.loads((ROOT / 'docs/contracts/fixtures/language-profile-matrix/valid/revision-17.json').read_text())
        for language in ('go', 'java', 'dotnet'):
            allowance = matrix['profiles'][language]['evidence'][language + 'BuildAllowance']
            self.assertEqual(allowance['imports'], old['profiles'][language]['evidence'][language + 'BuildAllowance']['imports'])
            for http, secret in ((False, False), (True, False), (False, True), (True, True)):
                imports = builder.expected_imports(allowance, http, secret)['imports']
                self.assertEqual('falcone:host/secrets@0.2.0' in imports, secret)
                self.assertEqual(builder.max_host_calls(http, secret), 1024 + 20*http + 16*secret)
                if http or secret:
                    self.assertNotIn('falcone:host/storage@0.2.0', imports)
                    self.assertIn('falcone:host/cancellation@0.2.0', imports)
                    self.assertEqual('falcone:host/http@0.2.0' in imports, http)

    def test_go_supplies_only_selected_host_calls(self):
        for http, secret in ((False, False), (True, False), (False, True), (True, True)):
            with tempfile.TemporaryDirectory() as directory:
                work = Path(directory)
                (work / 'go.mod').write_text('module falcone.local/function\n')
                go_builder.write_helper(work, http, secret)
                self.assertFalse((work / 'bindings').exists())
                (work / 'capability-package').touch()
                go_builder.write_helper(work, http, secret)
                text = (work / 'bindings/helper.go').read_text()
                self.assertEqual('func HTTP(' in text, http)
                self.assertEqual('func Secret(' in text, secret)
                self.assertEqual('wasmimport falcone:host/http' in text, http)
                self.assertEqual('wasmimport falcone:host/secrets' in text, secret)
                self.assertIn('type Response struct', text)
                self.assertIn('=> ./bindings', (work / 'go.mod').read_text())

    def test_qualification_contains_each_runtime_acceptance_case(self):
        owner = json.loads((ROOT / 'docs/contracts/language-profile-matrix.json').read_text())
        def build(source, name, **kwargs):
            language = kwargs['language']
            allowance = owner['profiles'][language]['evidence'][language + 'BuildAllowance']
            return dict(componentSize=100, manifest=dict(imports=allowance['imports' if language == 'java' else 'sourceImports'], budgets=dict(maxHostCalls=1060, fuel=500_000_000)))
        build.measurements = {}
        cases = []
        qualify.capability_cases(build, cases)
        for language in ('go', 'java', 'dotnet'):
            selected = [case for case in cases if case['language'] == language]
            self.assertEqual(len(selected), 12 if language == 'java' else 11)
            self.assertEqual({case['expected']['error'] for case in selected if isinstance(case['expected'], dict) and 'error' in case['expected']},
                             {'HTTP_DENIED', 'HTTP_TIMEOUT', 'HTTP_LIMIT', 'HTTP_FAILED', 'SECRET_DENIED'})
            self.assertTrue(any(case['expected'] == {'secret': 'café'} for case in selected))
            large = [case for case in selected if 'large' in case['input']]
            self.assertEqual(len(large), 3 if language == 'java' else 2)
            for case in large:
                self.assertEqual(case['fuel'], 500_000_000)
                self.assertIn(case['expected']['length'], (65536, 1047000))
                self.assertEqual(case['expected']['headerCount'], 32)
            self.assertEqual(selected[-1]['expected'], 42)

