import csv
import importlib.util
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).parents[1]
SCRIPT = ROOT / "tools" / "stage_denovo_sdrf.py"

spec = importlib.util.spec_from_file_location("stage_denovo_sdrf", SCRIPT)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class StageDenovoSdrf(unittest.TestCase):
    def test_allows_missing_optional_file_uri(self):
        headers = ["source name", "comment[data file]", "characteristics[condition]"]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            reference = root / "reference.tsv"
            output = root / "visible"
            with reference.open("w", newline="", encoding="utf-8") as handle:
                writer = csv.writer(handle, delimiter="\t", lineterminator="\n")
                writer.writerow(headers)
                writer.writerow(["pooled", "one.raw", "normal"])
            lock = module.stage(reference, output)
            with (output / "candidate.sdrf.tsv").open(newline="", encoding="utf-8") as handle:
                rows = list(csv.reader(handle, delimiter="\t"))
        self.assertEqual(lock["protected_columns"], ["source name", "comment[data file]"])
        self.assertEqual(rows[1], ["pooled", "one.raw", "not available"])

    def test_preserves_identity_and_masks_metadata(self):
        headers = ["source name", "comment[data file]", "comment[file uri]", "characteristics[condition]"]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            reference = root / "reference.tsv"
            output = root / "visible"
            with reference.open("w", newline="", encoding="utf-8") as handle:
                writer = csv.writer(handle, delimiter="\t", lineterminator="\n")
                writer.writerow(headers)
                writer.writerow(["Sample 1", "one.raw", "ftp://example/one.raw", "normal"])
            lock = module.stage(reference, output)
            with (output / "candidate.sdrf.tsv").open(newline="", encoding="utf-8") as handle:
                rows = list(csv.reader(handle, delimiter="\t"))
        self.assertEqual(lock["row_count"], 1)
        self.assertTrue(lock["reference_is_not_copied"])
        self.assertEqual(rows[1][:3], ["Sample 1", "one.raw", "ftp://example/one.raw"])
        self.assertEqual(rows[1][3], "not available")


if __name__ == "__main__":
    unittest.main()
