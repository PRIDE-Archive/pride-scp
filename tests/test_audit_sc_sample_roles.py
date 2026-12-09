import contextlib
import csv
import importlib.util
import io
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).parents[1]
SCRIPT = ROOT / "tools" / "audit_sc_sample_roles.py"

spec = importlib.util.spec_from_file_location("audit_sc_sample_roles", SCRIPT)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)

HEADERS = [
    "source name",
    "characteristics[organism]",
    "characteristics[organism part]",
    "characteristics[cell type]",
    "characteristics[sample type]",
    "characteristics[cells per well]",
    "characteristics[phenotype]",
    "comment[data file]",
]


def write_sdrf(directory, rows):
    path = Path(directory) / "x.sdrf.tsv"
    with path.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.writer(handle, delimiter="\t", lineterminator="\n")
        writer.writerow(HEADERS)
        writer.writerows(rows)
    return path


def codes(findings):
    return sorted({(f["level"], f["code"]) for f in findings})


class AuditScSampleRoles(unittest.TestCase):
    """Positive and negative cases from the reviews in issue 6793."""

    def test_reviewed_contradictions_are_found(self):
        rows = [
            # PXD015175: 1000 cells in one well.
            ["a", "Xenopus laevis", "embryo", "blastomere", "single cell", "1000", "x", "1000cells_run1.raw"],
            # PXD063566: HeLa digest with frog cell identity.
            ["b", "Homo sapiens", "embryo", "Xenopus laevis blastomere", "bulk control", "0", "x", "BS01_HeLa200pg_rep1.d"],
            # PXD010489, PXD046863: library fractions.
            ["c", "Homo sapiens", "muscle", "fiber", "single cell", "1", "x", "HuSec_LibTM_F1.raw"],
            ["d", "Homo sapiens", "muscle", "fiber", "single cell", "1", "x", "21min_DDA_Lib_Fr10_S2-B2.d"],
            # PXD045500, PXD081782: species mixes and digest masses.
            ["e", "Homo sapiens", "muscle", "fiber", "single cell", "1", "x", "HT_0ngH_200ngY_iso1_rep0.raw"],
            ["f", "Homo sapiens", "muscle", "fiber", "single cell", "1", "x", "FASP_10ug_run1.raw"],
            ["g", "Homo sapiens", "muscle", "fiber", "single cell", "1", "x", "Hela_P1_250pgWet_rep1.raw"],
        ]
        with tempfile.TemporaryDirectory() as directory:
            findings = module.audit(write_sdrf(directory, rows))
        by_row = {}
        for f in findings:
            by_row.setdefault(f["row"], set()).add(f["code"])
        self.assertEqual(by_row[2], {"multicell_single_cell"})
        self.assertEqual(by_row[3], {"organism_identity"})
        for row in range(4, 9):
            self.assertEqual(by_row[row], {"named_non_cell_run"}, row)

    def test_single_cell_runs_and_method_names_pass(self):
        rows = [
            ["a", "Homo sapiens", "not applicable", "HeLa cell", "single cell", "1", "x", "Hela_P1_SC_DIA250pg_rep1.raw"],
            ["b", "Homo sapiens", "not applicable", "HeLa cell", "single cell", "1", "x", "Hela_P1_SC_0.2ng.raw"],
            ["c", "Homo sapiens", "not applicable", "HeLa cell", "pooled", "40", "x", "run_40cells.raw"],
            ["d", "Homo sapiens", "not applicable", "HeLa cell", "single cell", "not available", "x", "21min_DDA_S2-B2.d"],
            ["e", "Homo sapiens", "not applicable", "HeLa cell", "bulk control", "not applicable", "x", "LibTM_F1.raw"],
        ]
        with tempfile.TemporaryDirectory() as directory:
            self.assertEqual(module.audit(write_sdrf(directory, rows)), [])

    def test_uniform_identity_and_unsplit_condition_are_warnings(self):
        rows = [
            ["a", "Homo sapiens", "Macrophage", "x", "single cell", "1", "x", "Hela_P1_SC.raw"],
            ["b", "Mus musculus", "Macrophage", "x", "single cell", "1", "x", "GateP2_S_SC.raw"],
            ["c", "Homo sapiens", "Macrophage", "x", "single cell", "1", "x", "P1_100secPLUS1.raw"],
            ["d", "Homo sapiens", "Macrophage", "x", "single cell", "1", "x", "P1_100secMIN1.raw"],
        ]
        with tempfile.TemporaryDirectory() as directory:
            path = write_sdrf(directory, rows)
            self.assertEqual(
                codes(module.audit(path)),
                [("warning", "uniform_identity"), ("warning", "unsplit_condition")],
            )
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(module.main([str(path)]), 0)
                self.assertEqual(module.main(["--strict", str(path)]), 1)
            # A phenotype that follows the split clears the warning.
            rows[2][6], rows[3][6] = "COX-positive", "COX-negative"
            path = write_sdrf(directory, rows)
            self.assertEqual(codes(module.audit(path)), [("warning", "uniform_identity")])

    def test_gradient_minutes_are_not_a_condition(self):
        rows = [
            ["a", "Homo sapiens", "x", "x", "single cell", "1", "x", "run_21min_plus_a.raw"],
            ["b", "Homo sapiens", "x", "x", "single cell", "1", "x", "run_30min_b.raw"],
        ]
        with tempfile.TemporaryDirectory() as directory:
            self.assertEqual(module.audit(write_sdrf(directory, rows)), [])


if __name__ == "__main__":
    unittest.main()
