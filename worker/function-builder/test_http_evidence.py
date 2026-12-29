"""The newest approval evidence (issue 550) must identify the exact checked-in bytes.

evidence/issue-549.json stays as the record of the bytes approved then."""
import hashlib
import json
from pathlib import Path
import unittest


class EvidenceTests(unittest.TestCase):
    def test_issue_550_digests_match_repository(self):
        root = Path(__file__).resolve().parents[2]
        evidence = json.loads((root / 'worker/function-builder/evidence/issue-550.json').read_text())
        for name, expected in evidence['digests'].items():
            with self.subTest(path=name):
                self.assertEqual(expected, 'sha256:' + hashlib.sha256((root / name).read_bytes()).hexdigest())
