import importlib.util
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parents[1]
SPEC = importlib.util.spec_from_file_location(
    "check_sdrf_automated_ci_gate", ROOT / "tools" / "check_sdrf_automated_ci_gate.py"
)
GATE = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(GATE)


class AutomatedCiGateTest(unittest.TestCase):
    def _inputs(self, root: Path) -> tuple[Path, Path, Path]:
        candidate = root / "candidate.sdrf.tsv"
        candidate.write_text(
            "source name\tcomment[data file]\n"
            "sample_1\tone.raw\n"
            "sample_2\ttwo.raw\n",
            encoding="utf-8",
        )
        evidence = root / "evidence.json"
        evidence.write_text('{"source":"publication"}\n', encoding="utf-8")
        inventory = root / "raw.txt"
        inventory.write_text("one.raw\ntwo.raw\n", encoding="utf-8")
        return candidate, evidence, inventory

    def test_passes_with_zero_exit_upstream_validator(self):
        with tempfile.TemporaryDirectory() as directory:
            candidate, evidence, inventory = self._inputs(Path(directory))
            result = GATE.evaluate(
                candidate,
                evidence,
                [sys.executable, "-c", "import sys; sys.exit(0)"],
                inventory,
            )
        self.assertTrue(result["pass"])
        self.assertTrue(result["machine_approved"])
        self.assertTrue(result["science_approved"])
        self.assertTrue(result["submission_allowed"])
        self.assertEqual(result["validator"]["returncode"], 0)

    def test_validator_warnings_do_not_fail_ci_gate(self):
        with tempfile.TemporaryDirectory() as directory:
            candidate, evidence, inventory = self._inputs(Path(directory))
            result = GATE.evaluate(
                candidate,
                evidence,
                [
                    sys.executable,
                    "-c",
                    "import sys; print('warning', file=sys.stderr); sys.exit(0)",
                ],
                inventory,
            )
        self.assertTrue(result["pass"])
        self.assertIn("warning", result["validator"]["stderr"])

    def test_nonzero_upstream_validator_fails_ci_gate(self):
        with tempfile.TemporaryDirectory() as directory:
            candidate, evidence, inventory = self._inputs(Path(directory))
            result = GATE.evaluate(
                candidate,
                evidence,
                [sys.executable, "-c", "import sys; sys.exit(3)"],
                inventory,
            )
        self.assertFalse(result["pass"])
        self.assertIn("upstream_validator_failed", result["failures"])

    def test_duplicate_rows_fail_before_validator(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            candidate, evidence, inventory = self._inputs(root)
            candidate.write_text(
                "source name\tcomment[data file]\n"
                "sample_1\tone.raw\n"
                "sample_2\tone.raw\n",
                encoding="utf-8",
            )
            result = GATE.evaluate(
                candidate,
                evidence,
                [sys.executable, "-c", "raise SystemExit('must not run')"],
                inventory,
            )
        self.assertFalse(result["pass"])
        self.assertIn("duplicate_data_file_rows", result["failures"])
        self.assertIsNone(result["validator"]["returncode"])

    def test_launcher_wrapper_writes_flags(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            candidate, evidence, _ = self._inputs(root)
            validator = root / "validator"
            validator.write_text("#!/usr/bin/env bash\nexit 0\n", encoding="utf-8")
            validator.chmod(0o755)
            output = root / "output"
            completed = subprocess.run(
                [
                    "bash",
                    str(ROOT / "tools/run_sdrf_automated_ci_gate.sh"),
                    str(candidate),
                    str(evidence),
                    str(output),
                ],
                env={**os.environ, "VALIDATOR": str(validator)},
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertEqual(completed.returncode, 0, completed.stderr)
            self.assertTrue((output / "automated-ci.json").is_file())
            self.assertIn(
                "SUBMISSION_ALLOWED=YES",
                (output / "SAFETY_FLAGS.txt").read_text(encoding="utf-8"),
            )

        with tempfile.TemporaryDirectory() as directory:
            candidate, evidence, _ = self._inputs(Path(directory))
            flags = Path(directory) / "SAFETY_FLAGS.txt"
            completed = subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "tools/check_sdrf_automated_ci_gate.py"),
                    str(candidate),
                    str(evidence),
                    "--validator",
                    sys.executable,
                    "--validator-arg=-c",
                    "--validator-arg=import sys; sys.exit(0)",
                    "--flags-output",
                    str(flags),
                ],
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertEqual(completed.returncode, 0, completed.stderr)
            flag_text = flags.read_text(encoding="utf-8")
            self.assertIn("SCIENCE_APPROVED=YES", flag_text)
            self.assertIn("APPROVAL_MODE=automated_ci", flag_text)


if __name__ == "__main__":
    unittest.main()
