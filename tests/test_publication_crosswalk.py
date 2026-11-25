import csv
import json
import tempfile
import unittest
from pathlib import Path

from tools.build_publication_crosswalk import build


class PublicationCrosswalkTest(unittest.TestCase):
    def test_exact_same_line_mapping_only(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            text = root / "supplement.txt"
            text.write_text(
                "Sample 7\t20140113_OR8_RP_HP_B14B.raw\n"
                "20140113_OR8_RP_HP_B15B.raw\n"
                "triple-negative breast cancer samples were analysed.\n",
                encoding="utf-8",
            )
            manifest = root / "manifest.tsv"
            manifest.write_text(
                "accession\tpublication_content_text_path\n"
                f"PXD000001\t{text}\n",
                encoding="utf-8",
            )
            inventory = root / "files.json"
            inventory.write_text(
                json.dumps(
                    [
                        {"fileName": "20140113_OR8_RP_HP_B14B.raw"},
                        {"fileName": "20140113_OR8_RP_HP_B15B.raw"},
                    ]
                ),
                encoding="utf-8",
            )
            result = build(
                type(
                    "Args",
                    (),
                    {
                        "accession": "PXD000001",
                        "publication_manifest": str(manifest),
                        "raw_inventory": str(inventory),
                        "output_dir": str(root / "out"),
                    },
                )()
            )
            self.assertEqual(result["mappings"], 1)
            self.assertEqual(result["claims"], 2)
            with Path(result["crosswalk_tsv"]).open(newline="", encoding="utf-8") as handle:
                rows = list(csv.DictReader(handle, delimiter="\t"))
            self.assertEqual(rows[0]["source_name"], "Sample_7")
            packet = json.loads(Path(result["evidence_json"]).read_text(encoding="utf-8"))
            self.assertEqual(packet["unmapped_raw" if "unmapped_raw" in packet else "unmapped_raw_count"], 1)

    def test_does_not_guess_from_separate_lines(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            text = root / "supplement.txt"
            text.write_text("Sample 7\n20140113_OR8_RP_HP_B14B.raw\n", encoding="utf-8")
            manifest = root / "manifest.tsv"
            manifest.write_text(
                "accession\tpublication_content_text_path\nPXD000001\t" + str(text) + "\n",
                encoding="utf-8",
            )
            inventory = root / "files.json"
            inventory.write_text(json.dumps([{"fileName": "20140113_OR8_RP_HP_B14B.raw"}]), encoding="utf-8")
            result = build(
                type(
                    "Args",
                    (),
                    {
                        "accession": "PXD000001",
                        "publication_manifest": str(manifest),
                        "raw_inventory": str(inventory),
                        "output_dir": str(root / "out"),
                    },
                )()
            )
            self.assertEqual(result["mappings"], 0)


if __name__ == "__main__":
    unittest.main()
