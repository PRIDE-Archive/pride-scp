import csv
import importlib.util
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parents[1]
SCRIPT = ROOT / "tools" / "score_sdrf_reference.py"
spec = importlib.util.spec_from_file_location("score_sdrf_reference", SCRIPT)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


def write(path, headers, rows):
    with path.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.writer(handle, delimiter="\t", lineterminator="\n")
        writer.writerow(headers)
        writer.writerows(rows)


class ScoreSdrfReference(unittest.TestCase):
    def test_normalized_values_grouping_and_missing_columns(self):
        headers = ["source name", "characteristics[organism]", "comment[label]",
                   "comment[file uri]", "comment[data file]", "characteristics[disease]"]
        reference = [
            ["s1", "Homo sapiens", "AC=MS:1002038;NT=label free sample", "https://x/a.raw", "a.raw", "normal"],
            ["s1", "Homo sapiens", "AC=MS:1002038;NT=label free sample", "https://x/b.raw", "b.raw", "normal"],
            ["s2", "Homo sapiens", "AC=MS:1002038;NT=label free sample", "https://x/c.raw", "c.raw", "cancer"],
        ]
        candidate_headers = headers[:-1]
        candidate = [
            ["A", "homo sapiens", "NT=label free sample;AC=MS:1002038", "ftp://x/a.raw", "a.raw"],
            ["B", "homo sapiens", "NT=label free sample;AC=MS:1002038", "ftp://x/b.raw", "b.raw"],
            ["C", "homo sapiens", "NT=label free sample;AC=MS:1002038", "ftp://x/c.raw", "c.raw"],
        ]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            write(root / "ref.tsv", headers, reference)
            write(root / "cand.tsv", candidate_headers, candidate)
            result = module.score([root / "ref.tsv"], root / "cand.tsv")
        columns = result["columns"]
        self.assertEqual(result["matched_rows"], 3)
        self.assertEqual(columns["characteristics[organism]"]["score"], 1.0)
        self.assertEqual(columns["comment[label]"]["score"], 1.0)
        self.assertEqual(columns["comment[file uri]"]["score"], 1.0)
        # The reference groups a.raw and b.raw under one source; the candidate does not.
        self.assertEqual(columns["source name"]["kind"], "grouping")
        self.assertEqual(columns["source name"]["recall"], 0.0)
        self.assertEqual(columns["characteristics[disease]"]["kind"], "missing")


if __name__ == "__main__":
    unittest.main()
