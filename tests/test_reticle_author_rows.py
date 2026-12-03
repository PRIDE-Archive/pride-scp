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
        self.add_standard()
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
        recovered, _ = mod.recover(mod.Sources(root, tree), {"run.raw", "standard.raw"})
        self.assertEqual(len(recovered), 3)
        self.assertTrue(any(url.endswith("100x/mapping.csv") for url in urls))
        self.assertTrue(all(mod.AUTHOR_COMMIT in url for url in urls))

    def add_standard(self, raw="standard.raw"):
        self.names["data/diluted_sample/100x/mapping.csv"] = (
            "file,method,it,quant it,cells\n" + raw + ",MS2,500,500,100\n"
        )

    def test_standard_projection_preserves_every_other_field(self):
        self.add_standard()
        observations, summary = mod.recover(self.sources(), {"run.raw", "standard.raw", "other.raw"})
        standard = observations[-1]
        self.assertEqual(summary["standard_raws"], 1)
        self.assertEqual(summary["reporter_observations"], 2)
        self.assertEqual(summary["unmapped_raws"], ["other.raw"])
        self.assertTrue(standard["mapping_ref"].endswith("100x/mapping.csv#L2"))
        base = {"comment[data file]": "standard.raw", "source name": "original-source",
                "characteristics[sample type]": "not available",
                "characteristics[cells per well]": "not available",
                "characteristics[cell identifier]": "not available",
                "characteristics[biological replicate]": "not applicable",
                "comment[label]": "TMTpro"}
        other = dict(base, **{"comment[data file]": "other.raw"})
        original = copy.deepcopy([base, other])
        output = mod.candidate_rows(list(base), [base, other], [standard])
        expected = dict(base, **{"characteristics[sample type]": "standard"})
        self.assertEqual(output, [expected, other])
        self.assertEqual([base, other], original)
        for role in ["single cell", "bulk control"]:
            with self.subTest(role=role), self.assertRaisesRegex(ValueError, "conflicting mapped sample role"):
                mod.candidate_rows(list(base), [dict(base, **{"characteristics[sample type]": role})], [standard])

    def test_standard_foreign_overlap_and_conflicting_context_rejected(self):
        for raw, replacement, error in [
            ("foreign.raw", None, "absent from candidate"),
            ("run.raw", None, "overlapping"),
            ("standard.raw", ",200", "conflicting standard"),
        ]:
            with self.subTest(raw=raw, replacement=replacement):
                self.add_standard(raw)
                if replacement:
                    name = "data/diluted_sample/100x/mapping.csv"
                    self.names[name] = self.names[name].replace(",100", replacement)
                with self.assertRaisesRegex(ValueError, error):
                    mod.recover(self.sources(), {"run.raw", "standard.raw"})

    def test_duplicate_standard_scope_rejected(self):
        self.add_standard()
        name = "data/diluted_sample/100x/mapping.csv"
        self.names[name] += self.names[name].splitlines()[1] + "\n"
        with self.assertRaisesRegex(ValueError, "overlapping"):
            mod.recover(self.sources(), {"run.raw", "standard.raw"})

    def test_tampered_standard_mapping_rejected(self):
        self.add_standard()
        sources = self.sources()
        (self.root / "data/diluted_sample/100x/mapping.csv").write_text("changed")
        with self.assertRaisesRegex(ValueError, "blob mismatch"):
            mod.recover(sources, {"run.raw", "standard.raw"})

    def test_cross_map_standard_overlap_rejected(self):
        self.add_standard()
        self.names["data/diluted_sample/200x/mapping.csv"] = self.names[
            "data/diluted_sample/100x/mapping.csv"].replace(",100", ",200")
        with self.assertRaisesRegex(ValueError, "overlapping"):
            mod.recover(self.sources(), {"run.raw", "standard.raw"})

    def test_standard_concrete_cell_identity_rejected(self):
        self.add_standard()
        observations, _ = mod.recover(self.sources(), {"run.raw", "standard.raw"})
        row = {"comment[data file]": "standard.raw", "source name": "original",
               "characteristics[cell identifier]": "plate1_A1"}
        with self.assertRaisesRegex(ValueError, "concrete cell identity"):
            mod.candidate_rows(list(row), [row], [observations[-1]])

    def test_real_local_hash_verified_counts(self):
        root = Path(__file__).parents[1] / "work/pxd029320_recovery_20261203"
        tree = root / "author_repository_tree.json"
        candidate = root / "PXD029320.v177-baseline.sdrf.tsv"
        if not tree.exists() or not candidate.exists():
            self.skipTest("local pinned author evidence not available")
        sources = mod.Sources(root / "author_sources", tree)
        self.assertEqual(sources.commit, mod.AUTHOR_COMMIT)
        import csv
        with candidate.open() as handle:
            reader = csv.DictReader(handle, delimiter="\t")
            headers, rows = reader.fieldnames, list(reader)
        observations, summary = mod.recover(sources, {r["comment[data file]"] for r in rows})
        self.assertEqual((summary["mapped_raws"], summary["reporter_observations"],
                          summary["standard_raws"], summary["well_mapped_observations"]),
                         (58, 928, 36, 812))
        self.assertEqual(len(summary["unmapped_raws"]), 3)
        output = mod.candidate_rows(headers, rows, observations)
        self.assertEqual(len(output), 967)
        standards = {o["raw_file"] for o in observations if o.get("author_sample_role") == "diluted standard"}
        for base in rows:
            if base["comment[data file]"] in standards:
                expected = dict(base, **{"characteristics[sample type]": "standard"})
                self.assertIn(expected, output)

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
