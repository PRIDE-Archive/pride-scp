import csv
import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).parents[1]


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


field_review = load("build_sdrf_field_review", ROOT / "tools" / "build_sdrf_field_review.py")
approval = load("check_sdrf_approval_manifest", ROOT / "tools" / "check_sdrf_approval_manifest.py")


class SdrfApprovalTools(unittest.TestCase):
    def test_field_review_groups_mismatches_and_stays_fail_closed(self):
        comparison = {
            "reference_rows": 2,
            "candidate_rows": 2,
            "matched_rows": 2,
            "mismatch_count": 3,
            "candidate_only_rows": [],
            "reference_only_rows": [],
            "candidate_only_columns": ["comment[sdrf annotation tool]"],
            "reference_only_columns": [],
            "mismatches": [
                {"column": "characteristics[disease]", "join_value": "a.raw", "reference_value": "Disease", "candidate_value": "not available"},
                {"column": "characteristics[disease]", "join_value": "b.raw", "reference_value": "Disease", "candidate_value": "not available"},
                {"column": "comment[label]", "join_value": "a.raw", "reference_value": "label", "candidate_value": "not available"},
            ],
        }
        result = field_review.build_review(comparison, accession="PXD000001")
        self.assertEqual(result["fields"][0]["column"], "characteristics[disease]")
        self.assertEqual(result["fields"][0]["mismatch_count"], 2)
        self.assertTrue(result["review_required"])
        self.assertFalse(result["science_approved"])
        self.assertFalse(result["submission_allowed"])

    def test_approval_manifest_requires_explicit_review_and_hash(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            candidate = root / "PXD000001.sdrf.tsv"
            evidence = root / "evidence.json"
            candidate.write_text("comment[data file]\na.raw\n", encoding="utf-8")
            evidence.write_text("{}\n", encoding="utf-8")
            digest = hashlib.sha256(candidate.read_bytes()).hexdigest()
            evidence_digest = hashlib.sha256(evidence.read_bytes()).hexdigest()
            manifest = root / "approval.tsv"
            fields = [
                "accession", "candidate_path", "candidate_sha256", "review_status",
                "science_approved", "submission_allowed", "reviewer", "reviewed_at",
                "evidence_reviewed", "evidence_manifest_path", "evidence_manifest_sha256", "validation_errors",
                "unsupported_edits", "candidate_only_rows", "duplicate_join_keys",
            ]
            with manifest.open("w", newline="", encoding="utf-8") as handle:
                writer = csv.DictWriter(handle, fieldnames=fields, delimiter="\t")
                writer.writeheader()
                writer.writerow({
                    "accession": "PXD000001",
                    "candidate_path": str(candidate),
                    "candidate_sha256": digest,
                    "review_status": "approved",
                    "science_approved": "YES",
                    "submission_allowed": "YES",
                    "reviewer": "reviewer@example.org",
                    "reviewed_at": "2026-11-25T17:00:00Z",
                    "evidence_reviewed": "YES",
                    "evidence_manifest_path": str(evidence),
                    "evidence_manifest_sha256": evidence_digest,
                    "validation_errors": "0",
                    "unsupported_edits": "0",
                    "candidate_only_rows": "0",
                    "duplicate_join_keys": "0",
                })
            result = approval.evaluate(manifest)
        self.assertTrue(result["pass"])
        self.assertTrue(result["science_approved"])
        self.assertTrue(result["submission_allowed"])

    def test_approval_manifest_rejects_unreviewed_candidate(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            candidate = root / "candidate.tsv"
            candidate.write_text("x\n", encoding="utf-8")
            manifest = root / "approval.tsv"
            manifest.write_text(
                "accession\tcandidate_path\tcandidate_sha256\treview_status\tscience_approved\tsubmission_allowed\t"
                "reviewer\treviewed_at\tevidence_reviewed\tevidence_manifest_path\tevidence_manifest_sha256\tvalidation_errors\t"
                "unsupported_edits\tcandidate_only_rows\tduplicate_join_keys\n"
                f"PXD000001\t{candidate}\t{'0' * 64}\tpending\tNO\tNO\t\t\tNO\t{root / 'missing-evidence.json'}\t{'0' * 64}\t1\t1\t1\t1\n",
                encoding="utf-8",
            )
            result = approval.evaluate(manifest)
        self.assertFalse(result["pass"])
        self.assertFalse(result["science_approved"])
        self.assertTrue(any("candidate_sha256_mismatch" in reason for reason in result["failures"][0]["reasons"]))


if __name__ == "__main__":
    unittest.main()
