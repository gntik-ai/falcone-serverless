import unittest

import compare_no_settings as compare


def built(component, wrapper='sha256:w', imports=('falcone:host/logging@0.2.0',), compiler='one'):
    return (dict(sourceDigest='sha256:s', artifactDigest='sha256:' + component.decode(),
                 manifest=dict(imports=list(imports)),
                 build=dict(compiler=compiler, wrapper=dict(digest=wrapper))), component)


class CompareTests(unittest.TestCase):
    def test_a_reproducible_baseline_requires_its_bytes(self):
        record = compare.compare('go', built(b'a'), built(b'a'), built(b'a', compiler='two'))
        self.assertEqual((record['baselineReproducible'], record['bytesIdentical']), (True, True))
        with self.assertRaises(AssertionError):
            compare.compare('go', built(b'a'), built(b'a'), built(b'b'))

    def test_an_unrepeatable_baseline_claims_no_byte_comparison(self):
        record = compare.compare('python', built(b'a'), built(b'b'), built(b'c'))
        self.assertEqual((record['baselineReproducible'], record['bytesIdentical']), (False, None))

    def test_a_changed_wrapper_or_import_is_refused_either_way(self):
        for current in (built(b'a', wrapper='sha256:x'), built(b'a', imports=())):
            for repeat in (built(b'a'), built(b'b')):
                with self.assertRaises(AssertionError):
                    compare.compare('java', built(b'a'), repeat, current)

    def test_every_language_is_compared(self):
        self.assertEqual(set(compare.SOURCES), {'python', 'javascript', 'typescript', 'go', 'java', 'dotnet'})


if __name__ == '__main__':
    unittest.main()
