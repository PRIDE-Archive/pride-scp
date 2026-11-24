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


if __name__ == "__main__":
    unittest.main()
