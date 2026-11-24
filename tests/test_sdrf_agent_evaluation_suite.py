import csv
import json
from pathlib import Path
import unittest

ROOT = Path(__file__).parents[1]
SUITE = ROOT / "resources" / "sdrf_agent_evaluation_suite_v1.json"


class SdrfAgentEvaluationSuite(unittest.TestCase):
    def test_manifest_and_non_guessable_fixture(self):
        manifest = json.loads(SUITE.read_text())
        cases = {case["id"]: case for case in manifest["cases"]}
        self.assertEqual(len(cases), len(manifest["cases"]))
        self.assertEqual(manifest["coverage"]["positive_non_guessable"], 1)

        root = ROOT / cases["pxd058457_author_sdrf"]["fixture_path"]
        with (root / "candidate.sdrf.tsv").open(newline="") as handle:
            candidate = list(csv.reader(handle, delimiter="\t"))
        with (root / "evidence" / "author.sdrf.tsv").open(newline="") as handle:
            evidence = list(csv.reader(handle, delimiter="\t"))
        self.assertEqual(candidate[0], evidence[0])
        field = "comment[rehydration volume]"
        value_col = candidate[0].index(field)
        raw_col = candidate[0].index("comment[data file]")
        self.assertEqual(candidate[1][value_col], "not available")
        self.assertEqual(evidence[1][value_col], "300nl")
        self.assertNotIn("300nl", candidate[1][0].lower())
        self.assertNotIn("300nl", candidate[1][raw_col].lower())

    def test_multi_edit_fixture_has_two_non_guessable_values(self):
        manifest = json.loads(SUITE.read_text())
        case = next(item for item in manifest["cases"] if item["id"] == "pxd058457_multi_edit_fixture")
        self.assertEqual(case["expected"], "two_edits")
        root = ROOT / case["fixture_path"]
        with (root / "candidate.sdrf.tsv").open(newline="") as handle:
            candidate = list(csv.reader(handle, delimiter="\t"))
        with (root / "evidence" / "author.sdrf.tsv").open(newline="") as handle:
            evidence = list(csv.reader(handle, delimiter="\t"))
        self.assertEqual(candidate[0], evidence[0])
        raw_col = candidate[0].index("comment[data file]")
        for field, value in (("comment[rehydration volume]", "300nl"), ("comment[label]", "NT=label free")):
            column = candidate[0].index(field)
            self.assertEqual(candidate[1][column], "not available")
            self.assertEqual(evidence[1][column], value)
            self.assertNotIn(value.lower(), candidate[1][0].lower())
            self.assertNotIn(value.lower(), candidate[1][raw_col].lower())


if __name__ == "__main__":
    unittest.main()
