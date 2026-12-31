"""The latest approval evidence (issue 566) must identify the exact checked-in bytes.

Earlier evidence files, such as issue-550.json and issue-555.json, stay as records of their own change.
"""
import hashlib
import json
from pathlib import Path
import unittest


class EvidenceTests(unittest.TestCase):
    def test_issue_566_digests_match_repository(self):
        root = Path(__file__).resolve().parents[2]
        evidence = json.loads((root / 'worker/function-builder/evidence/issue-566.json').read_text())
        for name, expected in evidence['digests'].items():
            with self.subTest(path=name):
                self.assertEqual(expected, 'sha256:' + hashlib.sha256((root / name).read_bytes()).hexdigest())
