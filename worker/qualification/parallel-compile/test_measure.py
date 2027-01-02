"""Exercise benchmark failure reporting with real, isolated child processes."""
import json
import signal
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from measure import measure


class MeasurementTests(unittest.TestCase):
    def run_child(self, source, component=b"component", **limits):
        with tempfile.TemporaryDirectory() as directory:
            child = Path(directory) / "compiler"
            child.write_text(f"#!{sys.executable}\n{source}\n")
            child.chmod(0o700)
            return measure(child, component, 4, **limits)

    def test_limit_exit_before_input_finishes_retains_resource_evidence(self):
        result = self.run_child("import sys; sys.exit(66)", b"x" * (1024 * 1024))
        self.assertEqual(result["exit_code"], 66)
        self.assertEqual(result["output_bytes"], 0)
        self.assertGreater(result["highest_rss_kib"], 0)
        self.assertGreater(result["cpu_seconds"], 0)

    def test_deadline_kills_and_reaps_the_child(self):
        result = self.run_child(
            "import sys, time; sys.stdin.buffer.read(); time.sleep(60)",
            wall_seconds=0.1,
        )
        self.assertEqual(result["exit_code"], -signal.SIGKILL)
        self.assertLess(result["wall_seconds"], 5)

    def test_success_records_the_complete_output(self):
        result = self.run_child(
            "import sys; sys.stdout.buffer.write(sys.stdin.buffer.read())"
        )
        self.assertEqual(result["exit_code"], 0)
        self.assertEqual(result["output_bytes"], len(b"component"))
        self.assertEqual(
            result["output_sha256"],
            "6985ca1f4daa5a584a28eae043a239cb96689af1337ea13afb63e00c2bf512fa",
        )

    def test_identical_failed_outputs_do_not_pass_byte_comparison(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            child = root / "compiler"
            child.write_text(f"#!{sys.executable}\nimport sys; sys.exit(66)\n")
            child.chmod(0o700)
            component = root / "component.wasm"
            component.write_bytes(b"x" * (1024 * 1024))
            result = subprocess.run(
                [sys.executable, str(Path(__file__).with_name("measure.py")),
                 "--child", str(child), "--python", str(component),
                 "--javascript", str(component)],
                capture_output=True, text=True, timeout=10,
            )
            self.assertEqual(result.returncode, 1, result.stderr)
            records = [json.loads(line) for line in result.stdout.splitlines()]
            self.assertEqual(sum("run" in record for record in records), 18)
            summaries = [record for record in records if "run" not in record]
            self.assertEqual(len(summaries), 2)
            for record in summaries:
                self.assertFalse(record["all_compiles_succeeded"])
                self.assertFalse(record["all_output_bytes_equal"])

    def test_byte_difference_is_diagnostic_when_every_compile_succeeds(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            child = root / "compiler"
            child.write_text(
                f"#!{sys.executable}\n"
                "import sys; sys.stdin.buffer.read(); print(sys.argv[1])\n"
            )
            child.chmod(0o700)
            component = root / "component.wasm"
            component.write_bytes(b"component")
            result = subprocess.run(
                [sys.executable, str(Path(__file__).with_name("measure.py")),
                 "--child", str(child), "--component", str(component)],
                capture_output=True, text=True, timeout=10,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            summary = json.loads(result.stdout.splitlines()[-1])
            self.assertTrue(summary["all_compiles_succeeded"])
            self.assertFalse(summary["all_output_bytes_equal"])
            self.assertEqual(summary["distinct_outputs_by_threads"], {"1": 1, "2": 1, "4": 1})


if __name__ == "__main__":
    unittest.main()
