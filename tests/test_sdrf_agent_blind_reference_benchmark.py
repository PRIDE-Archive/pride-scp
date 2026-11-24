import json
from pathlib import Path
import unittest

ROOT = Path(__file__).parents[1]
MANIFEST = ROOT / "resources" / "sdrf_agent_blind_reference_benchmark_v1.json"


class BlindReferenceBenchmark(unittest.TestCase):
    def test_reference_is_harness_only_and_not_visible_input(self):
        manifest = json.loads(MANIFEST.read_text())
        policy = manifest["reference_policy"]
        self.assertTrue(policy["reference_is_hidden_from_agent"])
        self.assertTrue(policy["reference_is_evaluation_only"])
        self.assertTrue(policy["comparison_happens_after_run"])
        case = manifest["cases"][0]
        self.assertEqual(case["accession"], "PXD061287")
        self.assertEqual(case["reference"]["visibility"], "harness_only")
        visible = {case["visible_candidate"]["path"], *case["visible_evidence"]}
        self.assertNotIn(case["reference"]["path"], visible)
        self.assertIn("unsupported_edits", case["comparison"]["report"])
        self.assertIn("abstentions", case["comparison"]["report"])

    def test_denovo_case_uses_only_file_identity_as_visible_candidate(self):
        manifest = json.loads(MANIFEST.read_text())
        case = next(item for item in manifest["cases"] if item["id"] == "pxd061287_deposited_sdrf_denovo")
        self.assertEqual(case["task"], "generate_from_project_evidence")
        self.assertEqual(case["reference"]["visibility"], "harness_only")
        self.assertEqual(case["visible_candidate"]["all_other_values"], "not available")
        self.assertEqual(
            case["visible_candidate"]["protected_columns"],
            ["source name", "comment[data file]", "comment[file uri]"],
        )
        self.assertIn("cell_recall", case["comparison"]["report"])
        execution = case["execution"]
        self.assertEqual(execution["entrypoint"], "pride-scp sdrf-agent")
        self.assertEqual(execution["candidate_role"], "resolved_sdrf_dir")
        self.assertEqual(execution["model_output"], "WorkspaceDelta_or_abstention")
        self.assertFalse(execution["legacy_one_edit_cap_applies"])

    def test_second_accession_smoke_case_is_explicitly_fail_closed(self):
        manifest = json.loads(MANIFEST.read_text())
        case = next(
            item for item in manifest["cases"] if item["id"] == "pxd020586_validated_sdrf_denovo_smoke"
        )
        self.assertEqual(case["accession"], "PXD020586")
        self.assertEqual(case["status"], "executed_partial_fail_closed")
        self.assertEqual(case["reference"]["visibility"], "harness_only")
        self.assertTrue(case["visible_candidate"]["candidate_is_file_identity_skeleton"])
        self.assertIn("reference_only_columns", case["comparison"]["report"])
        self.assertIn("partial output or abstention", case["limitation"])
        self.assertEqual(case["run"]["job_id"], "42001706")
        self.assertEqual(case["run"]["matched_rows"], 4050)


if __name__ == "__main__":
    unittest.main()
