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

    def test_revision_11_adds_only_dotnet_and_refreshes_the_shared_recipes(self):
        owner = (ROOT / 'docs/contracts/language-profile-matrix.json').read_bytes()
        mirror = (ROOT / 'worker/src/adapters/language-profile-matrix.json').read_bytes()
        self.assertEqual(owner, mirror)
        self.assertEqual(self.matrix['matrixVersion'], '11')
        self.assertEqual(self.allowance['windowStart'], '2026-12-23')
        self.assertEqual(self.allowance['windowEndExclusive'], '2027-02-01')
        # Reconstruct revision 10: only .NET's allowance and shared compiler digests change.
        previous = json.loads(owner)
        previous['matrixVersion'] = '10'
        self.assertEqual(list(previous['profiles']['dotnet']['evidence']), ['dotnetBuildAllowance'])
        previous['profiles']['dotnet']['evidence'] = {}
        for language, key, recipe, digest in (
                ('javascript', 'javascriptBuildAllowance',
                 'sha256:133528532825cef072e25bd589a6b64d954263118e4e303d0f7b8ee7d02868ac',
                 'sha256:a9fa3a3b63eab07db1bade44ab75b67dc7a873a1319b328e5bccd02891816cf6'),
                ('go', 'goBuildAllowance',
                 'sha256:0c6a30bd186d787bc00ac8b5ab0fe93a8e60237b82da49e507635247e7ab7eb6',
                 'sha256:e4a170dff3b30d48c34c936d54839edd6c51813207192d1cdf7148241acef10b'),
                ('java', 'javaBuildAllowance',
                 'sha256:a7b42014c09eacc675090a017135422f2bd18fe887abc84529d23e386f4030eb',
                 'sha256:b120d565f06fa8f7391881caaa834b165ea5109862a71686c49b66abe6418945'),
        ):
            compiler = previous['profiles'][language]['evidence'][key]['compiler']
            compiler['recipeDigest'] = recipe
            compiler['digest'] = digest
        self.assertEqual(hashlib.sha256((json.dumps(previous, indent=2) + '\n').encode()).hexdigest(),
                         '4405bb639485e4ed0e65f9423bcd947398c0cd3072661bcdc635d4f40de7b561')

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
        self.assertEqual(self.matrix['matrixVersion'], '11')

    def test_stub_wasi_removes_wasi_but_extra_export_still_blocks_pinning(self):
        result = inspect_wit((HERE / 'evidence/stub-sample.wit').read_text(), self.allowance)
        saved = json.loads((HERE / 'evidence/stub-sample-inspection.json').read_text())
        for field in ('imports', 'exports', 'errors', 'compatible'):
            self.assertEqual(result[field], saved[field])
        self.assertEqual(set(result['imports']), set(self.allowance['imports']))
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
        self.assertEqual(set(result['imports']), set(self.allowance['imports']))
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
        self.assertEqual(set(wrapped['imports']), set(self.allowance['imports']))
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
