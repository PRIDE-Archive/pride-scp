"""Network-free checks for pinned author reporter/well recovery."""
import copy
import hashlib
import importlib.util
import io
import json
import tempfile
import unittest
from unittest.mock import patch
from pathlib import Path

SPEC = importlib.util.spec_from_file_location("reticle_rows", Path(__file__).parents[1] / "tools/recover_reticle_author_rows.py")
mod = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(mod)


class RecoveryTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.names = {
            "data/MS2_500/file_sample_mapping.txt": "File Name\tPlate\tSample\nrun.raw\t1\t13\n",
            "results/scMS/MS2_500/meta.txt": (
                "File Name\tChannel\tPlate\tSample\tWell\tRow\tColumn\tSorted Population\n"
                "run.raw\t127N\t1\t13\tM1\tM\t1\tCD34-\n"
                "run.raw\t126\t1\t13\t\t\t\t\n"
            ),
        }

    def sources(self):
        tree = []
        for name, text in self.names.items():
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            data = text.encode()
            path.write_bytes(data)
            tree.append({"path": name, "type": "blob", "sha": hashlib.sha1(b"blob " + str(len(data)).encode() + b"\0" + data).hexdigest()})
        manifest = self.root / "tree.json"
        manifest.write_text(json.dumps({"sha": "a" * 40, "tree": tree}))
        return mod.Sources(self.root, manifest)

    def test_fetch_pins_revision_and_verifies_downloaded_sources(self):
        self.sources()
        tree_data = (self.root / "tree.json").read_bytes()
        urls = []

        def response(url, timeout):
            urls.append(url)
            self.assertEqual(timeout, 30)
            if "api.github.com" in url:
                return io.BytesIO(tree_data)
            name = url.split(mod.AUTHOR_COMMIT + "/", 1)[1]
            return io.BytesIO(self.names[name].encode())

        root, tree = self.root / "fetched", self.root / "fetched/tree.json"
        with patch.object(mod, "urlopen", side_effect=response):
            mod.fetch_sources(root, tree)
        recovered, _ = mod.recover(mod.Sources(root, tree), {"run.raw"})
        self.assertEqual(len(recovered), 2)
        self.assertTrue(all(mod.AUTHOR_COMMIT in url for url in urls))

    def test_fetch_rejects_incomplete_tree(self):
        with patch.object(mod, "urlopen", return_value=io.BytesIO(b'{"truncated":true}')):
            with self.assertRaisesRegex(ValueError, "tree is incomplete"):
                mod.fetch_sources(self.root, self.root / "tree.json")

    def test_recovers_explicit_wells_not_biology_from_filenames(self):
        rows, summary = mod.recover(self.sources(), {"run.raw", "unmapped.raw"})
        self.assertEqual(rows[0]["characteristics[cell identifier]"], "plate1_M1")
        self.assertNotIn("characteristics[cell identifier]", rows[1])
        self.assertNotIn("characteristics[biological replicate]", rows[0])
        self.assertEqual(summary["unmapped_raws"], ["unmapped.raw"])
        self.assertFalse(summary["submission_ready"])

    def test_tampered_blob_rejected(self):
        src = self.sources()
        (self.root / "results/scMS/MS2_500/meta.txt").write_text("changed")
        with self.assertRaisesRegex(ValueError, "blob mismatch"):
            mod.recover(src, {"run.raw"})

    def test_join_mismatch_rejected(self):
        self.names["results/scMS/MS2_500/meta.txt"] = self.names["results/scMS/MS2_500/meta.txt"].replace("127N\t1\t13", "127N\t2\t13")
        with self.assertRaisesRegex(ValueError, "join mismatch"):
            mod.recover(self.sources(), {"run.raw"})

    def test_duplicate_raw_channel_rejected(self):
        name = "results/scMS/MS2_500/meta.txt"
        self.names[name] += self.names[name].splitlines()[1] + "\n"
        with self.assertRaisesRegex(ValueError, "duplicate RAW/channel"):
            mod.recover(self.sources(), {"run.raw"})

    def test_foreign_raw_rejected(self):
        with self.assertRaisesRegex(ValueError, "absent from candidate"):
            mod.recover(self.sources(), {"other.raw"})

    def test_bad_well_rejected(self):
        name = "results/scMS/MS2_500/meta.txt"
        self.names[name] = self.names[name].replace("M1\tM\t1", "M2\tM\t1")
        with self.assertRaisesRegex(ValueError, "inconsistent well"):
            mod.recover(self.sources(), {"run.raw"})

    def test_projection_preserves_raw_scope_unknowns_and_noncell_channels(self):
        observations, _ = mod.recover(self.sources(), {"run.raw", "unmapped.raw"})
        rows = [
            {"comment[data file]": name, "source name": "unresolved_" + name, "comment[label]": "not available", "characteristics[cell identifier]": "not available", "characteristics[sample type]": "not available", "characteristics[biological replicate]": "not available"}
            for name in ["run.raw", "unmapped.raw"]
        ]
        original = copy.deepcopy(rows)
        output = mod.candidate_rows(list(rows[0]), rows, observations)
        self.assertEqual(len(output), 3)
        self.assertEqual(rows, original)
        self.assertEqual(output[-1], original[-1])
        self.assertEqual(output[1]["characteristics[cell identifier]"], "not available")
        self.assertTrue(all(r["characteristics[biological replicate]"] == "not available" for r in output))

    def test_protocol_fields_apply_only_to_explicit_cell_wells(self):
        observations, _ = mod.recover(self.sources(), {"run.raw"})
        protocol = {"accession": "PXD029320", "sampleProcessingProtocol": "Cell sorting was done on a FACSAria III instrument. Sorted at single-cell resolution. Protein lysates from the single cells were digested with 2 ng of Trypsin. Peptides were labeled with TMTPro reagents."}
        row = {"comment[data file]": "run.raw", "source name": "run_1", "comment[label]": "NT=TMT;AC=PRIDE:0000314", "characteristics[sample type]": "not available", "characteristics[cell identifier]": "not available", "characteristics[cells per well]": "not available", "characteristics[single cell isolation protocol]": "not available", "characteristics[biological replicate]": "not applicable", "comment[cleavage agent details]": "not available"}
        output = mod.candidate_rows(list(row), [row], observations, protocol)
        self.assertEqual(output[0]["characteristics[sample type]"], "single cell")
        self.assertEqual(output[0]["characteristics[cells per well]"], "1")
        self.assertEqual(output[0]["characteristics[single cell isolation protocol]"], "FACS")
        self.assertEqual(output[0]["comment[cleavage agent details]"], "NT=Trypsin;AC=MS:1001251")
        self.assertEqual(output[0]["characteristics[biological replicate]"], "not available")
        self.assertEqual(output[1]["characteristics[sample type]"], "not available")
        self.assertEqual(output[1]["comment[cleavage agent details]"], "not available")
        protocol["sampleProcessingProtocol"] = "trypsin mentioned without applicable scope"
        with self.assertRaisesRegex(ValueError, "does not support"):
            mod.candidate_rows(list(row), [row], observations, protocol)

    def test_noncell_reporter_with_well_rejected(self):
        name = "results/scMS/MS2_500/meta.txt"
        self.names[name] = self.names[name].replace("127N", "127C")
        with self.assertRaisesRegex(ValueError, "non-cell reporter"):
            mod.recover(self.sources(), {"run.raw"})

    def test_known_bulk_role_not_replaced_with_cell_identity(self):
        observations, _ = mod.recover(self.sources(), {"run.raw"})
        row = {"comment[data file]": "run.raw", "source name": "bulk", "comment[label]": "not available", "characteristics[sample type]": "bulk control"}
        with self.assertRaisesRegex(ValueError, "conflicting mapped sample role"):
            mod.candidate_rows(list(row), [row], observations)

    def test_concrete_conflict_rejected(self):
        observations, _ = mod.recover(self.sources(), {"run.raw"})
        row = {"comment[data file]": "run.raw", "source name": "original", "comment[label]": "label free sample"}
        with self.assertRaisesRegex(ValueError, "concrete conflict"):
            mod.candidate_rows(list(row), [row], observations)


if __name__ == "__main__":
    unittest.main()
