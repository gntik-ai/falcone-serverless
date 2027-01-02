"""Compatibility rejection is evidence, never runtime qualification."""
import hashlib
import importlib.util
import json
from pathlib import Path
import unittest

from check_sample import ROOT, inspect_wit

HERE = Path(__file__).resolve().parent


class SampleTests(unittest.TestCase):
    def setUp(self):
        self.matrix = json.loads((ROOT / 'docs/contracts/language-profile-matrix.json').read_text())
        self.allowance = self.matrix['profiles']['python']['evidence']['januaryAlphaAllowance']

    def imports_before_the_clock(self):
        # The recorded samples were built before revision 16 added the clock interface.
        return set(self.allowance['imports']) - {'falcone:host/clock@0.2.0'}

    def test_revision_16_adds_only_the_clock_and_conditional_helpers(self):
        owner = (ROOT / 'docs/contracts/language-profile-matrix.json').read_bytes()
        mirror = (ROOT / 'worker/src/adapters/language-profile-matrix.json').read_bytes()
        self.assertEqual(owner, mirror)
        self.assertEqual(self.matrix['matrixVersion'], '19')
        self.assertEqual(self.allowance['windowStart'], '2026-12-23')
        self.assertEqual(self.allowance['windowEndExclusive'], '2027-02-01')
        previous = json.loads(owner)
        previous['matrixVersion'] = '11'
        for profile in previous['profiles'].values():
            profile['wasmtimeVersion'] = '49.0.5'
        for language in ('go', 'java', 'dotnet'):
            profile = previous['profiles'][language]
            profile['allowedInterfaces'].remove('falcone:host/secrets@0.2.0')
            record = profile['evidence'][language + 'BuildAllowance']
            for field in ('sourceImports', 'httpHelperImports', 'secretsHelperImports'):
                record.pop(field)
        for language, key in [('python', 'januaryAlphaAllowance'), ('javascript', 'javascriptBuildAllowance'),
                              ('go', 'goBuildAllowance'), ('java', 'javaBuildAllowance'),
                              ('dotnet', 'dotnetBuildAllowance')]:
            profile = previous['profiles'][language]
            record = profile['evidence'][key]
            for values in (profile['allowedInterfaces'], record['imports'], record.get('sourceImports')):
                if values is not None:
                    self.assertEqual(values.pop(), 'falcone:host/clock@0.2.0')
        for language, key in [('python', 'januaryAlphaAllowance'), ('javascript', 'javascriptBuildAllowance')]:
            allowance = previous['profiles'][language]['evidence'][key]
            self.assertEqual(allowance.pop('sourceImports'), ['falcone:host/cancellation@0.2.0', 'falcone:host/logging@0.2.0'])
            self.assertEqual(allowance.pop('httpHelperImports'), ['falcone:host/http@0.2.0'])
            self.assertEqual(allowance.pop('secretsHelperImports'), ['falcone:host/secrets@0.2.0'])
            previous['profiles'][language]['allowedInterfaces'].remove('falcone:host/secrets@0.2.0')
        for language, key, recipe, digest in [('javascript', 'javascriptBuildAllowance', 'sha256:135b9d3b1cdf5104ee8819e880a1110b37849790f3cc04ff6522b13b488e9433', 'sha256:3615193ef66bfa77c8d6af17c7d72f5f7c27ca888c1bb7c9903607275e745dad'), ('go', 'goBuildAllowance', 'sha256:f852cfaeb7bb9c3c05cbc91322b20bebb908d98ed854d5e4de577c8424e8e82e', 'sha256:5dc159fbb152b1b39186213ea0302b6a5458a995ffbede8b9163c12c2f55524f'), ('java', 'javaBuildAllowance', 'sha256:f525aa13ac37691f3758d53d779aca007faa452279586ab63f581ba769fc9542', 'sha256:b0bbb1ac32213407128526e69ab1962484aea4d1a10a914ac24fab3002a243f6'), ('dotnet', 'dotnetBuildAllowance', 'sha256:3d6e763bcdc771fbcaec09ca4756963f4376e6d71eb5e1d4ed76db80a0db479a', 'sha256:a425c9d2db900c62e320a7284529c63aa617425a590b95f085a02aa1caae739d')]:
            compiler = previous['profiles'][language]['evidence'][key]['compiler']
            compiler['recipeDigest'] = recipe
            compiler['digest'] = digest
        self.assertEqual(hashlib.sha256((json.dumps(previous, indent=2) + '\n').encode()).hexdigest(),
                         '70b3e34115d2cd7694344580a17c85d96eeaa2e00e3d2d5910b974b33d7919a3')

    def test_measured_component_is_rejected_without_widening_allowance(self):
        result = inspect_wit((HERE / 'evidence/sample.wit').read_text(), self.allowance)
        saved = json.loads((HERE / 'evidence/sample-inspection.json').read_text())
        for field in ('imports', 'exports', 'errors', 'compatible'):
            self.assertEqual(result[field], saved[field])
        self.assertFalse(result['compatible'])
        self.assertEqual(len(result['imports']), 33)
        self.assertIn('wasi:sockets/network@0.2.9', result['imports'])
        self.assertEqual(result['exports'], ['exports', 'falcone:host/handler@0.2.0'])
        self.assertIsInstance(self.allowance['compiler'], dict)
        self.assertEqual(self.allowance['readiness'], 'pinned')
        self.assertEqual(self.matrix['matrixVersion'], '19')

    def test_stub_wasi_removes_wasi_but_extra_export_still_blocks_pinning(self):
        result = inspect_wit((HERE / 'evidence/stub-sample.wit').read_text(), self.allowance)
        saved = json.loads((HERE / 'evidence/stub-sample-inspection.json').read_text())
        for field in ('imports', 'exports', 'errors', 'compatible'):
            self.assertEqual(result[field], saved[field])
        self.assertEqual(set(result['imports']), self.imports_before_the_clock())
        self.assertEqual(result['exports'], ['exports', 'falcone:host/handler@0.2.0'])
        self.assertFalse(result['compatible'])
        self.assertEqual(saved['componentSize'], 18444322)
        self.assertEqual(saved['componentDigest'],
                         'sha256:cdf0291e36dbe103f10a25c708155d6db3037aee7ca541d7aefd8cb25d270e5c')
        self.assertEqual(saved['evidenceKind'], 'non-production-compatibility-only')
        evidence = json.loads((HERE / 'evidence/verification.json').read_text())
        self.assertEqual(evidence['stubRebuild']['flag'], '--stub-wasi')
        self.assertTrue(evidence['stubRebuild']['supported'])
        self.assertTrue(evidence['stubRebuild']['podDeleted'])
        self.assertIn('administrator-stated', evidence['recipeCommitVerification'])
        self.assertEqual(evidence['imageConfigDigest'],
                         'sha256:50b6ed74b6bb52d31c35b4b7746eb9895b38e2845545be0654289454fe965b96')
        self.assertEqual(self.matrix['profiles']['python']['status'], 'disabled')
        self.assertFalse(self.allowance['securityQualified'])
        self.assertFalse(self.allowance['sourceBuilds'])
        self.assertIsInstance(self.allowance['compiler'], dict)

    def test_explicit_world_generated_bindings_still_reject_extra_export(self):
        result = inspect_wit((HERE / 'evidence/bindings-sample.wit').read_text(), self.allowance)
        saved = json.loads((HERE / 'evidence/bindings-sample-inspection.json').read_text())
        for field in ('imports', 'exports', 'errors', 'compatible'):
            self.assertEqual(result[field], saved[field])
        self.assertEqual(set(result['imports']), self.imports_before_the_clock())
        self.assertEqual(result['exports'], ['exports', 'falcone:host/handler@0.2.0'])
        self.assertFalse(result['compatible'])
        self.assertEqual(saved['componentSize'], 18353583)
        self.assertEqual(saved['componentDigest'],
                         'sha256:45f1e304bef921ba6e8981ad0d9d5dc642ffd23306bb40ceabeaf9c676603143')
        evidence = json.loads((HERE / 'evidence/verification.json').read_text())
        self.assertTrue(evidence['bindingsRebuild']['podDeleted'])
        self.assertIn('-d worker/wit -w function',
                      evidence['bindingsRebuild']['commands'][1])
        self.assertIsInstance(self.allowance['compiler'], dict)
        self.assertEqual(self.allowance['readiness'], 'pinned')

    def test_evidence_references_exact_repository_bytes(self):
        evidence = json.loads((HERE / 'evidence/verification.json').read_text())
        for name, digest in evidence['sha256'].items():
            self.assertEqual(hashlib.sha256((HERE / name).read_bytes()).hexdigest(), digest)
        self.assertEqual(evidence['readiness'], 'pinned')
        self.assertEqual(evidence['evidenceKind'], 'non-production-compatibility-only')
        self.assertTrue(evidence['podDeleted'])

    def test_wrap_keeps_only_the_handler_without_widening_imports(self):
        inner = inspect_wit((HERE / 'evidence/wrap-inner.wit').read_text(), self.allowance)
        wrapped = inspect_wit((HERE / 'evidence/wrapped-sample.wit').read_text(), self.allowance)
        self.assertFalse(inner['compatible'])
        self.assertIn('    init: func(', (HERE / 'evidence/wrap-inner.wit').read_text())
        self.assertTrue(wrapped['compatible'])
        self.assertEqual(set(wrapped['imports']), self.imports_before_the_clock())
        self.assertEqual(wrapped['exports'], ['falcone:host/handler@0.2.0'])
        for name, result in [('wrap-inner', inner), ('wrapped-sample', wrapped)]:
            saved = json.loads((HERE / f'evidence/{name}-inspection.json').read_text())
            for field in ('imports', 'exports', 'errors', 'compatible'):
                self.assertEqual(result[field], saved[field])
            self.assertGreater(saved['componentSize'], 0)
            self.assertEqual(saved['evidenceKind'], 'non-production-compatibility-only')
        evidence = json.loads((HERE / 'evidence/verification.json').read_text())['wrapRebuild']
        self.assertTrue(evidence['podDeleted'])
        self.assertFalse(evidence['innerDigestRepeatsBuild3'])
        self.assertTrue(evidence['innerExportsHasInit'])
        self.assertEqual(evidence['wacVersion'], '0.12.0')
        self.assertEqual(evidence['fallback'], None)
        self.assertEqual(evidence['compositionDigests'][0], evidence['compositionDigests'][1])
        self.assertEqual(evidence['compositionDigests'][0],
                         json.loads((HERE / 'evidence/wrapped-sample-inspection.json').read_text())['componentDigest'])
        self.assertIsInstance(self.allowance['compiler'], dict)
        self.assertEqual(self.allowance['readiness'], 'pinned')

    def test_pins_match_measured_evidence_and_repository_inputs(self):
        evidence = json.loads((HERE / 'evidence/verification.json').read_text())
        measured = json.loads((HERE / 'evidence/wrapped-sample-inspection.json').read_text())
        compiler = self.allowance['compiler']
        self.assertEqual(compiler['image'], evidence['image'])
        self.assertNotEqual(compiler['image'].split('@')[1], compiler['baseImage'].split('@')[1])
        self.assertEqual(compiler['baseImage'], 'docker.io/library/python@' +
                         evidence['base']['linux_amd64_manifest_digest'])
        self.assertEqual(compiler['architecture'], 'linux/amd64')
        self.assertEqual(compiler['recipeCommit'], evidence['administratorStatement']['recipeCommit'])
        self.assertEqual(compiler['requirementsDigest'], 'sha256:' +
                         hashlib.sha256((HERE / 'requirements.lock').read_bytes()).hexdigest())
        for field in ('componentDigest', 'componentSize', 'evidenceKind'):
            self.assertEqual(compiler[field], measured[field])
        self.assertGreater(compiler['componentSize'], 0)
        self.assertEqual(self.matrix['profiles']['python']['testedExamples'], ['json-transform'])
        self.assertEqual(evidence['wrapRebuild']['workerEngineOutput'],
                         {'count': 2, 'names': ['a', 'b'], 'total': 5})
        self.assertEqual(evidence['wrapRebuild']['workerEngineStatus'], 'PASS')
        self.assertEqual(evidence['publisherArtifactAccess']['provenance'], 'administrator-stated')
        self.assertTrue(evidence['smoke'].startswith('SKIP:'))

    def test_import_and_export_ceiling(self):
        good = ('world root {\n  import falcone:host/storage@0.2.0;\n'
                '  export falcone:host/handler@0.2.0;\n}\n')
        self.assertTrue(inspect_wit(good, self.allowance)['compatible'])
        for bad in (good.replace('world root {', 'world root {\n  import surprise: func();'),
                    good.replace('storage@0.2.0', 'storage@0.3.0'),
                    good.replace('storage@0.2.0', 'wasi:filesystem/types@0.2.9'),
                    good.replace('handler@0.2.0', 'handler@0.3.0'),
                    good.replace('  export falcone:host/handler@0.2.0;\n', ''),
                    good.replace('world root {', 'world root {\n  export exports: interface {\n  }')):
            self.assertFalse(inspect_wit(bad, self.allowance)['compatible'])

    def test_sample_cases(self):
        sample = ROOT / 'worker/qualification/profiles/python/examples/json-transform'
        spec = importlib.util.spec_from_file_location('sample_handler', sample / 'handler.py')
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        for case in json.loads((sample / 'cases.json').read_text())['cases']:
            result = module.Handler().handle(json.dumps(case['params']).encode())
            self.assertEqual(json.loads(result), case['expected'])
        self.assertEqual(json.loads((sample / 'request.json').read_text()),
                         json.loads((sample / 'cases.json').read_text())['cases'][0]['params'])


if __name__ == '__main__':
    unittest.main()
