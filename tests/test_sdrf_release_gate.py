import json
import unittest
from pathlib import Path

from tools.check_sdrf_agent_release_gate import evaluate


ROOT = Path(__file__).parents[1]
MANIFEST = ROOT / "resources" / "sdrf_agent_blind_reference_benchmark_v1.json"


class SdrfReleaseGate(unittest.TestCase):
    def test_current_benchmark_is_fail_closed(self):
        result = evaluate(json.loads(MANIFEST.read_text()))
        self.assertFalse(result["pass"])
        self.assertGreaterEqual(len(result["accessions"]), 2)
        self.assertFalse(result["science_approved"])
        self.assertFalse(result["submission_allowed"])
        self.assertTrue(any(item["code"] == "case_failed" for item in result["failures"]))

    def test_two_clean_accessions_pass(self):
        def case(accession):
            return {
                "id": accession.lower(),
                "accession": accession,
                "task": "generate_from_project_evidence",
                "reference": {"visibility": "harness_only"},
                "hidden_from_agent": ["reference.sdrf.tsv"],
                "run": {
                    "locally_valid": True,
                    "validation_errors": 0,
                    "unsupported_edits": 0,
                    "reference_rows": 2,
                    "matched_rows": 2,
                    "candidate_only_rows": 0,
                    "duplicate_join_keys": 0,
                },
            }

        result = evaluate({"cases": [case("PXD000001"), case("PXD000002")]})
        self.assertTrue(result["pass"])
        self.assertEqual(result["accessions"], ["PXD000001", "PXD000002"])
        self.assertFalse(result["science_approved"])
        self.assertFalse(result["submission_allowed"])


if __name__ == "__main__":
    unittest.main()
