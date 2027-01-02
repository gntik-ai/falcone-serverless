"""Audit-wrapper regression tests; these mocks do not replace the real audit."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
EXCEPTIONS = ['RUSTSEC-2026-0600', 'RUSTSEC-2026-0486', 'RUSTSEC-2024-0449']


class AuditTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        scripts = self.root / 'worker/scripts'
        scripts.mkdir(parents=True)
        for name in ('audit-dependencies.sh', 'audit-exceptions.txt'):
            shutil.copyfile(ROOT / 'worker/scripts' / name, scripts / name)
        shutil.copyfile(ROOT / 'Cargo.lock', self.root / 'Cargo.lock')
        self.script = scripts / 'audit-dependencies.sh'
        self.exceptions = scripts / 'audit-exceptions.txt'
        binary = self.root / 'bin'
        binary.mkdir()
        cargo = binary / 'cargo'
        cargo.write_text(f'#!{sys.executable}\n' + '''import json, os, sys
if sys.argv[1:] == ['audit', '--version']:
    print('cargo-audit ' + os.environ.get('FALCONE_AUDIT_TEST_VERSION', '0.22.1'))
else:
    print(json.dumps(sys.argv[1:]))
''')
        cargo.chmod(0o700)
        self.environment = dict(os.environ, PATH=str(binary) + os.pathsep + os.environ['PATH'])

    def run_wrapper(self, *args):
        return subprocess.run(['sh', str(self.script), *args], env=self.environment,
                              capture_output=True, text=True, timeout=10)

    def arguments(self, *options):
        result = self.run_wrapper(*options)
        self.assertEqual(result.returncode, 0, result.stderr)
        arguments = json.loads(result.stdout)
        self.assertEqual(arguments[:2], ['audit', '--file'])
        self.assertEqual(arguments[2], str(self.root / 'Cargo.lock'))
        self.assertIn('--deny', arguments)
        ignored = [arguments[index + 1] for index, value in enumerate(arguments) if value == '--ignore']
        self.assertEqual(ignored, EXCEPTIONS, 'no former Wasmtime exception may remain')
        return arguments

    def test_default_retains_fetching(self):
        arguments = self.arguments()
        self.assertNotIn('--no-fetch', arguments)
        self.assertNotIn('--stale', arguments)

    def test_offline_explicitly_disables_fetching_and_accepts_local_database(self):
        arguments = self.arguments('--offline')
        self.assertIn('--no-fetch', arguments)
        self.assertIn('--stale', arguments)

    def test_unknown_or_extra_options_are_refused(self):
        for options in [('--unknown',), ('--offline', '--unknown')]:
            with self.subTest(options=options):
                self.assertEqual(self.run_wrapper(*options).returncode, 2)

    def test_audit_tool_version_stays_exact(self):
        self.environment['FALCONE_AUDIT_TEST_VERSION'] = '0.22.0'
        result = self.run_wrapper('--offline')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('Expected cargo-audit 0.22.1', result.stderr)

    def test_former_engine_exception_fails_the_lockfile_check(self):
        self.exceptions.write_text('RUSTSEC-2026-0566|wasmtime|49.0.5|2027-01-31|former engine\n')
        result = self.run_wrapper('--offline')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('does not match lockfile', result.stderr)

    def test_expired_exception_still_fails_closed(self):
        self.exceptions.write_text('RUSTSEC-2026-0600|kube-client|3.1.0|2020-01-01|test expiry\n')
        result = self.run_wrapper('--offline')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('Expired audit exception', result.stderr)


if __name__ == '__main__':
    unittest.main()
