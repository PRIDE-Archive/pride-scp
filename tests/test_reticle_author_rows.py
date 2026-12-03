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

    def manuscript(self):
        path = Path(__file__).parents[1] / "work/pxd029320_recovery_20261203/manuscript/reticle-primary.txt"
        if not path.exists():
            self.skipTest("local reviewed manuscript unavailable")
        return path

    def test_manuscript_gate_rejects_arbitrary_or_tampered_text(self):
        original = self.manuscript().read_bytes()
        for data in (original + b"changed", b"PXD029320 " + mod.MANUSCRIPT_DOI.encode(), b"foreign manuscript"):
            path = self.root / "manuscript.txt"
            path.write_bytes(data)
            with self.subTest(data=data[-20:]), self.assertRaisesRegex(ValueError, "SHA256 mismatch"):
                mod.recover(self.sources(), {"run.raw"}, path)

    def preparation_inputs(self):
        primary = self.manuscript()
        reference = primary.with_name("schoof-2021-primary.txt")
        project = Path(__file__).parents[1] / "work/python/pride_project_cache/projects/PXD029320.json"
        if not reference.exists() or not project.exists():
            self.skipTest("local reviewed reference or project unavailable")
        return primary, reference, json.loads(project.read_text())

    def test_standard_chain_requires_pins_sections_and_complete_preparation(self):
        primary, reference, protocol = self.preparation_inputs()
        proof = mod.standard_preparation_proof(primary, reference, protocol)
        self.assertEqual(proof["reference"]["doi"], mod.REFERENCE_DOI)
        changed_path = self.root / "reference.txt"
        changed_path.write_bytes(reference.read_bytes() + b"tamper")
        with self.assertRaisesRegex(ValueError, "SHA256 mismatch"):
            mod.standard_preparation_proof(primary, changed_path, protocol)
        for missing_primary, missing_protocol in ((None, protocol), (primary, None)):
            with self.assertRaisesRegex(ValueError, "requires primary manuscript and project protocol"):
                mod.standard_preparation_proof(missing_primary, reference, missing_protocol)
        for claim in (mod.REFERENCE_DOI,
                      "Mass spectrometry sample preparation of MS3 bulk data.",
                      "Mass spectrometry sample preparation of single-cell samples.",
                      "MS3 bulk data was treated the same as a booster plate",
                      "For the booster plates, the amount of trypsin",
                      "was increased to 10 ng", "was labeled so that an equal number of wells"):
            changed = reference.read_bytes().replace(claim.encode(), b"missing")
            changed_path.write_bytes(changed)
            with self.subTest(claim=claim), patch.object(mod, "REFERENCE_TEXT_SHA256", hashlib.sha256(changed).hexdigest()):
                with self.assertRaisesRegex(ValueError, "chain proof missing"):
                    mod.standard_preparation_proof(primary, changed_path, protocol)
        for claim in ("Sample Preparation of Diluted Standard", "described (7)",
                      "MS3 reference library", "7. Schoof, E. M.", "A bulk-sorted OCI-AML8227 carrier was added"):
            changed = primary.read_bytes().replace(claim.encode(), b"missing")
            changed_path.write_bytes(changed)
            with self.subTest(claim=claim), patch.object(mod, "MANUSCRIPT_TEXT_SHA256", hashlib.sha256(changed).hexdigest()):
                with self.assertRaisesRegex(ValueError, "chain proof missing"):
                    mod.standard_preparation_proof(changed_path, reference, protocol)
        missing = copy.deepcopy(protocol)
        missing["sampleProcessingProtocol"] = " ".join(missing["sampleProcessingProtocol"].split()).casefold().replace(
            "for the carrier plates, the amount of trypsin was increased to 10 ng", "missing")
        with self.assertRaisesRegex(ValueError, "supporting carrier trypsin"):
            mod.standard_preparation_proof(primary, reference, missing)

    def test_real_standard_chain_only_changes_39_standard_enzymes(self):
        import csv
        primary, reference, protocol = self.preparation_inputs()
        evidence = primary.parent.parent
        with (evidence / "PXD029320.v177-baseline.sdrf.tsv").open() as handle:
            reader = csv.DictReader(handle, delimiter="\t")
            headers, rows = reader.fieldnames, list(reader)
        sources = mod.Sources(evidence / "author_sources", evidence / "author_repository_tree.json")
        inventory = {row["comment[data file]"] for row in rows}
        previous_observations, _ = mod.recover(sources, inventory, primary)
        observations, summary = mod.recover(sources, inventory, primary, reference, protocol)
        previous = mod.candidate_rows(headers, rows, previous_observations, protocol)
        output = mod.candidate_rows(headers, rows, observations, protocol)
        self.assertEqual(len(output), 967)
        standards = [o for o in observations if "standard_preparation_source" in o]
        self.assertEqual(len(standards), 39)
        self.assertEqual(summary["standard_preparation_proof"]["reference"]["text_sha256"], mod.REFERENCE_TEXT_SHA256)
        self.assertTrue(all(o.get("author_sample_role") == "diluted standard" for o in standards))
        self.assertTrue(all("standard_preparation_source" not in o for o in observations if o.get("author_channel")))
        self.assertEqual(sum(r[mod.CLEAVAGE_AGENT] == mod.TRYPSIN for r in output), 909)
        self.assertEqual(sum(r[mod.CLEAVAGE_AGENT] == "not available" for r in output), 58)
        for before, after in zip(previous, output):
            if after["characteristics[sample type]"] == "standard":
                self.assertEqual(before[mod.CLEAVAGE_AGENT], "not available")
                self.assertEqual(after[mod.CLEAVAGE_AGENT], mod.TRYPSIN)
                self.assertEqual({k: v for k, v in before.items() if k != mod.CLEAVAGE_AGENT},
                                 {k: v for k, v in after.items() if k != mod.CLEAVAGE_AGENT})
            else:
                self.assertEqual(before, after)
        conflicting = copy.deepcopy(rows)
        raw = standards[0]["raw_file"]
        next(r for r in conflicting if r["comment[data file]"] == raw)[mod.CLEAVAGE_AGENT] = "NT=Lys-C;AC=MS:1001309"
        with self.assertRaisesRegex(ValueError, "concrete conflict"):
            mod.candidate_rows(headers, conflicting, observations, protocol)
        with self.assertRaisesRegex(ValueError, "supporting carrier trypsin"):
            mod.candidate_rows(headers, rows, observations)

    def test_manuscript_requires_doi_accession_section_and_assertion(self):
        original = self.manuscript().read_bytes()
        for claim in (mod.MANUSCRIPT_DOI, "PXD029320", "Experimental Design and Statistical Rationale",
                      "single cells were measured for each method representing biological"):
            changed = original.replace(claim.encode(), b"missing")
            path = self.root / "missing-proof.txt"
            path.write_bytes(changed)
            # Isolate the semantic gate from the independently tested byte gate.
            with patch.object(mod, "MANUSCRIPT_TEXT_SHA256", hashlib.sha256(changed).hexdigest()):
                with self.subTest(claim=claim), self.assertRaisesRegex(ValueError, "proof missing"):
                    mod.manuscript_proof(path)

    def test_canonical_population_ids_order_repetition_and_conflict(self):
        name = "results/scMS/MS2_500/meta.txt"
        self.names[name] += (
            "run.raw\t128N\t1\t13\tN1\tN\t1\tCD34-\n"
            "run.raw\t128C\t1\t13\tM1\tM\t1\tCD34-\n"
            "run.raw\t129N\t1\t13\tA1\tA\t1\tCD34+CD38+\n"
            "run.raw\t127C\t1\t13\t\t\t\t\n"
        )
        observations, _ = mod.recover(self.sources(), {"run.raw"}, self.manuscript())
        ids = {o["author_channel"]: o.get(mod.BIOLOGICAL_REPLICATE) for o in observations}
        self.assertEqual(ids, {"127N": "2", "126": None, "128N": "3", "128C": "2", "129N": "1", "127C": None})
        lines = self.names[name].splitlines()
        self.names[name] = "\n".join(lines[:1] + list(reversed(lines[1:]))) + "\n"
        reordered, _ = mod.recover(self.sources(), {"run.raw"}, self.manuscript())
        self.assertEqual(ids, {o["author_channel"]: o.get(mod.BIOLOGICAL_REPLICATE) for o in reordered})
        self.names[name] = self.names[name].replace("128C\t1\t13\tM1\tM\t1\tCD34-", "128C\t1\t13\tM1\tM\t1\tCD34+CD38-")
        with self.assertRaisesRegex(ValueError, "population conflict"):
            mod.recover(self.sources(), {"run.raw"}, self.manuscript())
        self.names[name] = self.names[name].replace("CD34+CD38-", "unknown population")
        with self.assertRaisesRegex(ValueError, "unsupported explicit sorted population"):
            mod.recover(self.sources(), {"run.raw"}, self.manuscript())

    def test_biological_projection_preserves_noncell_and_rejects_concrete_conflict(self):
        self.add_standard()
        name = "results/scMS/MS2_500/meta.txt"
        self.names[name] += "run.raw\t127C\t1\t13\t\t\t\t\n"
        observations, _ = mod.recover(self.sources(), {"run.raw", "standard.raw"}, self.manuscript())
        row = {"comment[data file]": "run.raw", "source name": "original",
               "characteristics[cell identifier]": "not available",
               "characteristics[sample type]": "not available",
               mod.BIOLOGICAL_REPLICATE: "not applicable", "comment[label]": "TMTpro"}
        standard = dict(row, **{"comment[data file]": "standard.raw"})
        output = mod.candidate_rows(list(row), [row, standard], observations)
        self.assertEqual([r[mod.BIOLOGICAL_REPLICATE] for r in output], ["1", "not applicable", "not applicable", "not applicable"])
        for value in ("7", "pooled"):
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, "concrete conflict"):
                mod.candidate_rows(list(row), [dict(row, **{mod.BIOLOGICAL_REPLICATE: value}), standard], observations)
        matching = dict(row, **{mod.BIOLOGICAL_REPLICATE: "1"})
        self.assertEqual(mod.candidate_rows(list(row), [matching, standard], observations)[0][mod.BIOLOGICAL_REPLICATE], "1")

    def test_real_hash_verified_biological_units(self):
        import csv
        evidence = self.manuscript().parent.parent
        with (evidence / "PXD029320.v177-baseline.sdrf.tsv").open() as handle:
            reader = csv.DictReader(handle, delimiter="\t")
            headers, rows = reader.fieldnames, list(reader)
        observations, summary = mod.recover(
            mod.Sources(evidence / "author_sources", evidence / "author_repository_tree.json"),
            {r["comment[data file]"] for r in rows}, self.manuscript())
        cells = [o for o in observations if "source name" in o]
        self.assertEqual(len(cells), 812)
        self.assertTrue(all(o[mod.BIOLOGICAL_REPLICATE].isdigit() for o in cells))
        self.assertEqual({int(o[mod.BIOLOGICAL_REPLICATE]) for o in cells}, set(range(1, 813)))
        self.assertTrue(all(o["biological_unit_source"]["text_sha256"] == mod.MANUSCRIPT_TEXT_SHA256 for o in cells))
        self.assertTrue(all(o["biological_replicate_index_provenance"]["identity"] == o["source name"] for o in cells))
        self.assertTrue(all(mod.BIOLOGICAL_REPLICATE not in o for o in observations if "source name" not in o))
        output = mod.candidate_rows(headers, rows, observations)
        self.assertEqual(len(output), 967)
        self.assertEqual(sum(r[mod.BIOLOGICAL_REPLICATE].isdigit() for r in output), 812)
        self.assertEqual(summary["biological_unit_proof"]["doi"], mod.MANUSCRIPT_DOI)

    def test_fetch_pins_revision_and_verifies_downloaded_sources(self):
        self.add_standard()
        self.add_closeout()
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
        recovered, _ = mod.recover(mod.Sources(root, tree), {"run.raw", "standard.raw", "a.raw", "b.raw", "c.raw"})
        self.assertEqual(len(recovered), 6)
        self.assertTrue(any(url.endswith("100x/mapping.csv") for url in urls))
        self.assertTrue(any(url.endswith(mod.CLOSEOUT_NOTEBOOK) for url in urls))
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
                         (58, 928, 39, 812))
        self.assertEqual(summary["unmapped_raws"], [])
        output = mod.candidate_rows(headers, rows, observations)
        self.assertEqual(len(output), 967)
        standards = {o["raw_file"] for o in observations if o.get("author_sample_role") == "diluted standard"}
        for base in rows:
            if base["comment[data file]"] in standards:
                expected = dict(base, **{"characteristics[sample type]": "standard"})
                self.assertIn(expected, output)

    def add_closeout(self, extra=""):
        code = "psms_closeout = pd.read_table(" + repr(mod.CLOSEOUT_TABLE) + ")\n"
        code += "df['Spectrum File'] = df['Spectrum File'].replace({'a.raw': '4', 'b.raw': 'No Close-Out', 'c.raw': '10'})\n" + extra
        self.names[mod.CLOSEOUT_NOTEBOOK] = json.dumps({"cells": [{"cell_type": "code", "source": [code]}]})

    def test_closeout_ast_only_and_scope_rejections(self):
        self.add_closeout("raise RuntimeError('must not execute')")
        observations, summary = mod.recover(self.sources(), {"run.raw", "a.raw", "b.raw", "c.raw"})
        self.assertEqual(summary["standard_raws"], 3)
        self.assertEqual([o["author_closeout"] for o in observations[-3:]], ["4", "No Close-Out", "10"])
        with self.assertRaisesRegex(ValueError, "absent from candidate"):
            mod.recover(self.sources(), {"run.raw"})
        self.add_standard("a.raw")
        with self.assertRaisesRegex(ValueError, "overlapping"):
            mod.recover(self.sources(), {"run.raw", "a.raw", "b.raw", "c.raw"})
        del self.names[mod.STANDARD_MAPS[0]]
        for old, new in [(mod.CLOSEOUT_TABLE, "../foreign/RETICLE_closeout_PSMs.txt"),
                         ("'c.raw': '10'", "'a.raw': '10'"),
                         ("'c.raw': '10'", "'c.raw': dangerous()")]:
            self.add_closeout()
            self.names[mod.CLOSEOUT_NOTEBOOK] = self.names[mod.CLOSEOUT_NOTEBOOK].replace(old, new)
            with self.subTest(new=new), self.assertRaises(ValueError):
                mod.recover(self.sources(), {"run.raw", "a.raw", "b.raw", "c.raw"})

    def test_real_carriers_preserve_all_cells_and_unknown_127c(self):
        root = Path(__file__).parents[1]
        evidence = root / "work/pxd029320_recovery_20261203"
        project = root / "work/python/pride_project_cache/projects/PXD029320.json"
        if not project.exists() or not (evidence / "author_repository_tree.json").exists() or not (evidence / "PXD029320.v177-baseline.sdrf.tsv").exists():
            self.skipTest("local deposited protocol unavailable")
        import csv
        sources = mod.Sources(evidence / "author_sources", evidence / "author_repository_tree.json")
        with (evidence / "PXD029320.v177-baseline.sdrf.tsv").open() as handle:
            reader = csv.DictReader(handle, delimiter="\t")
            headers, rows = reader.fieldnames, list(reader)
        observations, summary = mod.recover(sources, {r["comment[data file]"] for r in rows})
        protocol = json.loads(project.read_text())
        output = mod.candidate_rows(headers, rows, observations, protocol)
        without_carrier = copy.deepcopy(protocol)
        without_carrier["sampleProcessingProtocol"] = without_carrier["sampleProcessingProtocol"].replace("TMTPro-126", "unspecified")
        previous = mod.candidate_rows(headers, rows, observations, without_carrier)
        cells = lambda data: [r for r in data if r["characteristics[sample type]"] == "single cell"]
        self.assertEqual(cells(output), cells(previous))
        self.assertEqual(len(cells(output)), 812)
        from collections import Counter
        counts = Counter(r["characteristics[sample type]"] for r in output)
        self.assertEqual((counts["standard"], counts["carrier"]), (39, 58))
        self.assertEqual(len(output), 967)
        for claim in ["TMTPro-126", "the carrier plate was pooled and desalted",
                      "14 single cells plus the equivalent of 200 carrier channel cells"]:
            missing = copy.deepcopy(protocol)
            missing["sampleProcessingProtocol"] = missing["sampleProcessingProtocol"].replace(claim, "unspecified")
            rejected = mod.candidate_rows(headers, rows, observations, missing)
            self.assertFalse(any(r["characteristics[sample type]"] == "carrier" for r in rejected))
        foreign = dict(protocol, accession="PXD999999")
        with self.assertRaisesRegex(ValueError, "does not support"):
            mod.candidate_rows(headers, rows, observations, foreign)
        for row in output:
            if row["characteristics[sample type]"] == "carrier":
                self.assertEqual(row["characteristics[biological replicate]"], "pooled")
                self.assertEqual(row["characteristics[cell identifier]"], "carrier")
                self.assertEqual(row["characteristics[cells per well]"], "not available")
            if row["comment[label]"] == "NT=TMT127C;AC=PRIDE:0000518":
                self.assertEqual(row["characteristics[sample type]"], "not available")
        for field, value in [("characteristics[biological replicate]", "1"),
                             ("characteristics[cell identifier]", "cell123")]:
            changed = copy.deepcopy(rows)
            raw = next(o["raw_file"] for o in observations if o.get("author_channel") == "126")
            next(r for r in changed if r["comment[data file]"] == raw)[field] = value
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "concrete conflict"):
                mod.candidate_rows(headers, changed, observations, protocol)

    def test_carrier_requires_every_explicit_protocol_claim(self):
        claims = [
            "the 500-cell carrier plate wells were labeled with 13 mM of TMTPro-126 reagent in each well",
            "the carrier plate was pooled and desalted",
            "14 single cells plus the equivalent of 200 carrier channel cells",
        ]
        protocol = {"accession": "PXD029320", "sampleProcessingProtocol":
                    "sorted at single-cell resolution. Cell sorting was done on a FACSAria III instrument. "
                    "protein lysates from the single cells were digested with 2 ng of Trypsin. "
                    "peptides were labeled with TMTPro reagents. " + ". ".join(claims)}
        name = "results/scMS/MS2_500/meta.txt"
        self.names[name] += "run.raw\t127C\t1\t13\t\t\t\t\n"
        observations, _ = mod.recover(self.sources(), {"run.raw"})
        row = {"comment[data file]": "run.raw", "source name": "original",
               "characteristics[sample type]": "not available",
               "characteristics[cell identifier]": "not available",
               "characteristics[biological replicate]": "not applicable",
               "characteristics[cells per well]": "not available", "comment[label]": "TMTpro"}
        original = copy.deepcopy(row)
        output = mod.candidate_rows(list(row), [row], observations, protocol)
        self.assertEqual(row, original)
        self.assertEqual(output[1]["characteristics[sample type]"], "carrier")
        self.assertEqual(output[1]["characteristics[biological replicate]"], "pooled")
        self.assertEqual(output[1]["characteristics[cell identifier]"], "carrier")
        self.assertEqual(output[1]["characteristics[cells per well]"], "not available")
        self.assertEqual(output[2]["characteristics[sample type]"], "not available")
        self.assertEqual(output[2]["characteristics[cell identifier]"], "not available")
        for claim in claims:
            missing = dict(protocol, sampleProcessingProtocol=protocol["sampleProcessingProtocol"].replace(claim, ""))
            with self.subTest(missing=claim):
                result = mod.candidate_rows(list(row), [row], observations, missing)
                self.assertEqual(result[1]["characteristics[sample type]"], "not available")
        with self.assertRaisesRegex(ValueError, "does not support"):
            mod.candidate_rows(list(row), [row], observations, dict(protocol, accession="PXD000000"))
        for field, value in [("characteristics[sample type]", "single cell"),
                             ("characteristics[cell identifier]", "concrete"),
                             ("characteristics[biological replicate]", "1")]:
            with self.subTest(field=field), self.assertRaises(ValueError):
                mod.candidate_rows(list(row), [dict(row, **{field: value})], observations, protocol)

    def test_closeout_notebook_hash_and_separate_cell_scope(self):
        self.add_closeout()
        sources = self.sources()
        (self.root / mod.CLOSEOUT_NOTEBOOK).write_text("tampered")
        with self.assertRaisesRegex(ValueError, "blob mismatch"):
            mod.recover(sources, {"run.raw", "a.raw", "b.raw", "c.raw"})
        notebook = json.loads(self.names[mod.CLOSEOUT_NOTEBOOK])
        read, mapping = notebook["cells"][0]["source"][0].splitlines()
        notebook["cells"] = [{"cell_type": "code", "source": [read]},
                             {"cell_type": "code", "source": [mapping]}]
        self.names[mod.CLOSEOUT_NOTEBOOK] = json.dumps(notebook)
        with self.assertRaisesRegex(ValueError, "no exact literal"):
            mod.recover(self.sources(), {"run.raw", "a.raw", "b.raw", "c.raw"})

    def test_carrier_enzyme_requires_its_own_preparation_evidence(self):
        observations, _ = mod.recover(self.sources(), {"run.raw"})
        text = (
            "Cell sorting was done on a FACSAria III instrument. Sorted at single-cell resolution. "
            "Protein lysates from the single cells were digested with 2 ng of Trypsin. "
            "Peptides were labeled with TMTPro reagents. "
            "The 500-cell carrier plate wells were labeled with 13 mM of TMTPro-126 reagent in each well. "
            "The carrier plate was pooled and desalted. "
            "14 single cells plus the equivalent of 200 carrier channel cells. "
        )
        digest = "For the carrier plates, the amount of trypsin was increased to 10 ng."
        row = {"comment[data file]": "run.raw", "source name": "run_1",
               "comment[label]": "not available", "characteristics[sample type]": "not available",
               "characteristics[cell identifier]": "not available", "characteristics[cells per well]": "not available",
               "characteristics[biological replicate]": "not applicable", "comment[cleavage agent details]": "not available"}
        for has_digest in (False, True):
            protocol = {"accession": "PXD029320", "sampleProcessingProtocol": text + (digest if has_digest else "")}
            output = mod.candidate_rows(list(row), [row], observations, protocol)
            cell, carrier = output
            self.assertEqual(cell["comment[cleavage agent details]"], "NT=Trypsin;AC=MS:1001251")
            self.assertEqual(carrier["characteristics[sample type]"], "carrier")
            self.assertEqual(carrier["characteristics[biological replicate]"], "pooled")
            self.assertEqual(carrier["characteristics[cells per well]"], "not available")
            self.assertEqual(carrier["comment[cleavage agent details]"],
                             "NT=Trypsin;AC=MS:1001251" if has_digest else "not available")

    def test_closeout_tampering_rejected(self):
        self.add_closeout()
        sources = self.sources()
        (self.root / mod.CLOSEOUT_NOTEBOOK).write_text("{}")
        with self.assertRaisesRegex(ValueError, "blob mismatch"):
            mod.recover(sources, {"run.raw", "a.raw", "b.raw", "c.raw"})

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
