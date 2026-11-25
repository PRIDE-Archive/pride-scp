import json
import tempfile
import unittest
from pathlib import Path

from tools.measure_sdrf_unsupported_edits import measure


class UnsupportedEditMeasurement(unittest.TestCase):
    def test_counts_only_concrete_values_outside_visible_contract(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            baseline = root / "baseline.tsv"
            candidate = root / "candidate.tsv"
            evidence = root / "evidence.json"
            headers = [
                "source name",
                "characteristics[organism]",
                "characteristics[disease]",
                "assay name",
                "comment[data file]",
            ]
            baseline.write_text(
                "\t".join(headers)
                + "\n"
                + "\t".join(
                    ["Sample 1", "not available", "not available", "not available", "a.raw"]
                )
                + "\n",
                encoding="utf-8",
            )
            candidate.write_text(
                "\t".join(headers)
                + "\n"
                + "\t".join(
                    ["Sample 1", "Homo sapiens", "Triple-negative breast cancer", "run 1", "a.raw"]
                )
                + "\n",
                encoding="utf-8",
            )
            evidence.write_text(
                json.dumps(
                    {
                        "metadata_scaffold": {
                            "values": {"organism": "Homo sapiens"}
                        }
                    }
                ),
                encoding="utf-8",
            )
            result = measure(baseline, candidate, evidence)
            self.assertEqual(result["unsupported_edits"], 1)
            self.assertEqual(result["unsupported"][0]["column"], "characteristics[disease]")
            self.assertFalse(result["contract"]["hidden_reference_used"])


if __name__ == "__main__":
    unittest.main()
