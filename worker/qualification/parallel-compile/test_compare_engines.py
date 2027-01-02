import unittest
from compare_engines import summarize


class ComparisonTests(unittest.TestCase):
    def runs(self, after=1.15):
        return [dict(language=language, threads=4, engine=engine, wall_seconds=seconds,
                     exit_code=0, output_bytes=10, component_sha256='c' * 64, component_bytes=100)
                for language in ('python', 'javascript')
                for engine, seconds in [('49.0.5', 1.0), ('48.0.12', after)]
                for _ in range(5)]

    def test_inclusive_fifteen_percent_boundary(self):
        self.assertTrue(all(row['passed'] for row in summarize(self.runs())))
        self.assertFalse(any(row['passed'] for row in summarize(self.runs(1.151))))

    def test_failed_or_empty_output_never_establishes_compatibility(self):
        for field, value in [('exit_code', 1), ('output_bytes', 0)]:
            runs = self.runs()
            runs[0][field] = value
            self.assertFalse(summarize(runs)[1]['passed'])

    def test_different_components_cannot_be_compared(self):
        runs = self.runs()
        runs[0]['component_sha256'] = 'd' * 64
        self.assertFalse(summarize(runs)[1]['passed'])

    def test_fewer_than_five_or_unmatched_runs_fail(self):
        self.assertFalse(summarize(self.runs()[1:])[1]['passed'])
        self.assertFalse(summarize(self.runs()[:5])[0]['passed'])


if __name__ == '__main__':
    unittest.main()
