import csv
import importlib.util
from pathlib import Path
import sys
import unittest


ROOT = Path(__file__).resolve().parents[1]
SCRIPTS = ROOT / "scripts"
sys.path.insert(0, str(SCRIPTS))
SCRIPT = SCRIPTS / "repair_release20_revoked_sdrfs.py"
SPEC = importlib.util.spec_from_file_location("repair_release20_revoked_sdrfs", SCRIPT)
MODULE = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(MODULE)


class Pxd062702RepairRegression(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        path = ROOT / "work" / "release20_repair3_v5" / "candidates" / "PXD062702" / "PXD062702.sdrf.tsv"
        with path.open(newline="", encoding="utf-8") as handle:
            reader = csv.DictReader(handle, delimiter="\t")
            cls.headers = reader.fieldnames or []
            cls.rows = list(reader)

    def test_source_grounded_row_classes_are_not_project_broadcast(self):
        rows = [dict(row) for row in self.rows]
        changes = []
        MODULE.repair_062702(rows, changes)

        hela = next(row for row in rows if "DDAtop20" in row["comment[data file]"])
        xenopus = next(row for row in rows if "2024_02_14_BS05_V6" in row["comment[data file]"])

        self.assertEqual(hela["characteristics[organism]"], "Homo sapiens")
        self.assertEqual(xenopus["characteristics[organism]"], "Xenopus laevis")
        self.assertNotEqual(hela["characteristics[organism]"], xenopus["characteristics[organism]"])
        self.assertEqual(hela["comment[proteomics data acquisition method]"], "NT=Data-dependent acquisition;AC=PRIDE:0000627")
        self.assertEqual(xenopus["comment[proteomics data acquisition method]"], "NT=Data-dependent acquisition;AC=PRIDE:0000627")
        self.assertEqual(hela["comment[instrument]"], "NT=Q Exactive Plus;AC=MS:1002634")
        self.assertEqual(xenopus["comment[instrument]"], "NT=Q Exactive Plus;AC=MS:1002634")

    def test_wwa_rows_are_dda_and_label_free_without_invented_label(self):
        rows = [dict(row) for row in self.rows]
        changes = []
        MODULE.repair_062702(rows, changes)

        wwa = next(row for row in rows if "WWA" in row["comment[data file]"])
        self.assertEqual(wwa["comment[proteomics data acquisition method]"], "NT=Data-dependent acquisition;AC=PRIDE:0000627")
        self.assertEqual(wwa["comment[instrument]"], "NT=Orbitrap Fusion Lumos;AC=MS:1002732")
        self.assertEqual(wwa["comment[label]"], "label free sample")
        self.assertNotIn("TMT", wwa["comment[label]"])

    def test_missing_source_fields_remain_fail_closed(self):
        rows = [dict(row) for row in self.rows]
        changes = []
        MODULE.repair_062702(rows, changes)

        for row in rows:
            self.assertEqual(row["comment[carrier channel]"], "not applicable")
            self.assertEqual(row["comment[reference channel]"], "not applicable")
            self.assertEqual(row["comment[fraction identifier]"], "1")
            self.assertNotIn("publication", row["comment[label]"])


if __name__ == "__main__":
    unittest.main()
