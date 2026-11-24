import csv
import importlib.util
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).parents[1]
SCRIPT = ROOT / "tools" / "compare_sdrf_reference.py"

spec = importlib.util.spec_from_file_location("compare_sdrf_reference", SCRIPT)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class CompareSdrfReference(unittest.TestCase):
    def test_reports_row_and_cell_mismatches(self):
        headers = ["source name", "comment[data file]", "characteristics[condition]"]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            reference = root / "reference.tsv"
            candidate = root / "candidate.tsv"
            for path, condition in ((reference, "normal"), (candidate, "not available")):
                with path.open("w", newline="", encoding="utf-8") as handle:
                    writer = csv.writer(handle, delimiter="\t", lineterminator="\n")
                    writer.writerow(headers)
                    writer.writerow(["Sample 1", "one.raw", condition])
            result = module.compare(reference, candidate)
        self.assertEqual(result["matched_rows"], 1)
        self.assertEqual(result["mismatch_count"], 1)
        self.assertEqual(result["mismatches"][0]["column"], "characteristics[condition]")

    def test_reports_structural_column_differences(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            reference = root / "reference.tsv"
            candidate = root / "candidate.tsv"
            for path, headers in (
                (reference, ["comment[data file]", "characteristics[condition]"]),
                (candidate, ["comment[data file]"]),
            ):
                with path.open("w", newline="", encoding="utf-8") as handle:
                    writer = csv.writer(handle, delimiter="\t", lineterminator="\n")
                    writer.writerow(headers)
                    writer.writerow(["one.raw", "normal"][:len(headers)])
            result = module.compare(reference, candidate)
        self.assertEqual(result["reference_only_columns"], ["characteristics[condition]"])
        self.assertEqual(result["candidate_only_columns"], [])

    def test_compares_repeated_join_keys_by_occurrence(self):
        headers = ["comment[data file]", "characteristics[condition]"]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            reference = root / "reference.tsv"
            candidate = root / "candidate.tsv"
            for path, values in ((reference, ["normal", "disease"]), (candidate, ["normal", "not available"])):
                with path.open("w", newline="", encoding="utf-8") as handle:
                    writer = csv.writer(handle, delimiter="\t", lineterminator="\n")
                    writer.writerow(headers)
                    writer.writerows([["one.raw", value] for value in values])
            result = module.compare(reference, candidate)
        self.assertEqual(result["matched_rows"], 2)
        self.assertEqual(result["mismatch_count"], 1)
        self.assertEqual(result["mismatches"][0]["join_value"], "one.raw#2")
        self.assertEqual(result["reference_duplicate_join_keys"], ["one.raw"])


if __name__ == "__main__":
    unittest.main()
