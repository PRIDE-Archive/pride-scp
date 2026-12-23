"""CodeRabbit PR #20 review scenarios for tools/ and scripts/.

One test per review thread (``test_cr_<thread id suffix>_*``). Each test
builds the scenario described in the thread and calls the production code
path the thread points at. Network access is mocked.
"""

import argparse
import csv
import importlib.util
import json
import os
import stat
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import zlib
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))


def load(name):
    spec = importlib.util.spec_from_file_location(f"cr_{name}", ROOT / "tools" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


DEPOSITOR = load("fetch_depositor_sources")
ROWS = load("extract_depositor_row_metadata")
SEARCH = load("fetch_search_parameters")
RAW = load("raw_header_instruments")
LABELS = load("run_labels")

TRYPSIN = "NT=Trypsin;AC=MS:1001251"
LYSC = "NT=Lys-C;AC=MS:1001309"
HUMAN_MOUSE = [("Homo sapiens", "human", "9606"), ("Mus musculus", "mouse", "10090")]


def read_tsv(path):
    with open(path, newline="", encoding="utf-8") as handle:
        return list(csv.DictReader(handle, delimiter="\t"))


def thermo_header(*lines):
    return ("Finnigan\n" + "\n".join(lines) + "\n").encode("utf-16le")


class DepositorSupplementRefresh(unittest.TestCase):
    """GWkB5: an incomplete Europe PMC refresh keeps existing supplement evidence."""

    def run_refresh(self, records, supplement):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            snapshot, root = tmp / "snap", tmp / "out"
            (snapshot / "projects").mkdir(parents=True)
            (snapshot / "files").mkdir()
            (snapshot / "projects" / "PXD1.json").write_text(json.dumps({"references": [{"pubmedID": "1"}, {"pubmedID": "2"}]}))
            (snapshot / "files" / "PXD1.json").write_text("[]")
            evidence = root / "PXD1" / "PXD1.supplement.evidence.txt"
            evidence.parent.mkdir(parents=True)
            evidence.write_text("previous", encoding="utf-8")
            args = argparse.Namespace(reuse=False, max_table_mb=1, max_supplement_mb=1)
            with mock.patch.multiple(
                DEPOSITOR,
                write_referenced_protocol=mock.Mock(return_value="none"),
                write_listed_cell_lines=mock.Mock(return_value=(0, "none")),
                data_inventory=mock.Mock(return_value={}),
                pride_tables=mock.Mock(return_value=[]),
                large_result_tables=mock.Mock(return_value=[]),
                spectronaut_experiments=mock.Mock(return_value=[]),
                curated_publication_evidence=mock.Mock(return_value=""),
                europe_pmc_records=mock.Mock(return_value=records),
                supplement_tables=mock.Mock(side_effect=supplement),
                extract_accession=mock.Mock(return_value={}),
            ):
                DEPOSITOR.fetch_accession("PXD1", snapshot, root, args)
            return evidence.read_text(encoding="utf-8") if evidence.exists() else None

    def test_cr_7GWkB5_failed_or_partial_refresh_keeps_supplement_evidence(self):
        ok = lambda pmcid: {"status": "ok", "pmcid": pmcid, "query": pmcid}
        new_doc = lambda pmcid, *_: ([("methods.pdf.txt", b"new methods")], "ok")
        # (a) Europe PMC unavailable for every reference.
        failed = [{"status": "error:URLError", "query": "1"}, {"status": "error:URLError", "query": "2"}]
        self.assertEqual(self.run_refresh(failed, new_doc), "previous")
        # (b) One reference fails, the other succeeds: partial collection.
        partial = [ok("PMC1"), {"status": "error:URLError", "query": "2"}]
        self.assertEqual(self.run_refresh(partial, new_doc), "previous")
        # (b') The supplement download itself fails.
        self.assertEqual(self.run_refresh([ok("PMC1")], lambda *_: ([], "error:timeout")), "previous")
        # (c) A complete refresh replaces the evidence.
        replaced = self.run_refresh([ok("PMC1"), ok("PMC2")], new_doc)
        self.assertIn("new methods", replaced)
        self.assertNotIn("previous", replaced)


class FileColumnSelection(unittest.TestCase):
    """GWlpY: explicit raw filenames outrank short sample-token hits."""

    def test_cr_7GWlpY_explicit_filename_column_beats_short_tokens(self):
        names = [
            "pilot_sample01.raw", "pilot_sample02.raw", "pilot_sample03.raw",
            "QE_001.raw", "QE_002.raw", "QE_003.raw",
        ]
        known = {n.lower(): n for n in names}
        stems = ROWS.stem_index(known)
        table = [
            ["Sample ID", "Raw file"],
            ["SAMPLE01", "QE_001.raw"],
            ["SAMPLE02", "QE_002.raw"],
            ["SAMPLE03", "QE_003.raw"],
        ]
        # Both columns score three hits; the Raw file column names the runs.
        self.assertEqual(ROWS.file_column(table, known, stems), (0, 1))
        self.assertEqual(LABELS.acquisition_file_column(table, known, stems, set(names)), (0, 1))
        # Short tokens still work when no stronger file column exists.
        only_ids = [["Sample ID"], ["SAMPLE01"], ["SAMPLE02"], ["SAMPLE03"]]
        self.assertEqual(ROWS.file_column(only_ids, known, stems), (0, 0))
        self.assertEqual(LABELS.acquisition_file_column(only_ids, known, stems, set(names)), (0, 0))


class DuplicateFactorColumns(unittest.TestCase):
    """GWlpa: duplicate factor headers feed the conflict check."""

    def test_cr_7GWlpa_disagreeing_duplicate_factor_columns_conflict(self):
        with tempfile.TemporaryDirectory() as tmp:
            design = Path(tmp) / "design.tsv"
            design.write_text(
                "Raw file\tfactor value[dose]\tfactor value[dose]\n"
                "a.raw\t10\t20\n"
                "b.raw\t10\t10\n"
                "c.raw\t7\t\n",
                encoding="utf-8",
            )
            known = {n: n for n in ("a.raw", "b.raw", "c.raw")}
            rows, conflicts = ROWS.extract("PXD1", [design], known)
        dose = {r["data_file"]: r["value"] for r in rows if r["field"] == "factor value[dose]"}
        self.assertNotIn("a.raw", dose)  # 10 vs 20: not silently 20
        self.assertTrue(any("a.raw factor value[dose]" in c for c in conflicts))
        self.assertEqual(dose.get("b.raw"), "10")  # agreeing duplicates
        self.assertEqual(dose.get("c.raw"), "7")  # one filled column


class PublicationEnzymes(unittest.TestCase):
    """GWlpf: only positive digestion statements about the deposited samples."""

    def test_cr_7GWlpf_comparison_clause_is_not_sample_digestion(self):
        comparison = "Unlike samples digested with trypsin, our samples were digested with chymotrypsin."
        self.assertNotIn(TRYPSIN, SEARCH.publication_enzyme_values(comparison))
        # Chymotrypsin has no supported publication term: unresolved.
        self.assertEqual(SEARCH.publication_enzyme_values(comparison), set())
        self.assertEqual(SEARCH.publication_enzyme_values("The samples were digested with trypsin."), {TRYPSIN})
        self.assertEqual(
            SEARCH.publication_enzyme_values("Proteins were digested with Lys-C and then digested with trypsin."),
            {TRYPSIN, LYSC},
        )

    def test_cr_7IGpOq_positive_digestion_survives_comparison(self):
        self.assertEqual(SEARCH.publication_enzyme_values("Samples were digested with trypsin instead of Lys-C."), {TRYPSIN})
        self.assertEqual(SEARCH.publication_enzyme_values("Samples were digested with trypsin rather than Lys-C."), {TRYPSIN})
        self.assertEqual(SEARCH.publication_enzyme_values("Samples were digested with trypsin compared with Lys-C."), {TRYPSIN})
        self.assertEqual(SEARCH.publication_enzyme_values("Unlike samples digested with trypsin, these samples were not digested."), set())
        self.assertEqual(SEARCH.publication_enzyme_values("The samples were digested with trypsin."), {TRYPSIN})
        self.assertEqual(SEARCH.publication_enzyme_values("Compared with samples digested with trypsin, these samples were not digested."), set())


class FastaReportOrganism(unittest.TestCase):
    """GWlpl: a mixed FASTA keeps the report ambiguous."""

    def test_cr_7GWlpl_mixed_fasta_keeps_report_ambiguous(self):
        mixed = "Databases: Homo_sapiens.fasta; Homo_sapiens_Mus_musculus.fasta"
        self.assertIsNone(SEARCH.archive_report_organism(mixed, HUMAN_MOUSE))
        self.assertEqual(SEARCH.archive_report_organism("Database: Homo_sapiens.fasta", HUMAN_MOUSE), "Homo sapiens")
        self.assertEqual(SEARCH.archive_report_organism("Database: Mus_musculus.fasta", HUMAN_MOUSE), "Mus musculus")


class DBSequenceRecords(unittest.TestCase):
    """GWlpt: self-closing DBSequence records vote independently."""

    def test_cr_7GWlpt_self_closing_records_are_independent_and_linear(self):
        human = "".join(f'<DBSequence id="H{i}" accession="sp|P{i}|X_HUMAN"/>' for i in range(10))
        mouse = '<DBSequence id="M1" accession="sp|Q1|Y_MOUSE"><cvParam name="protein description" value="mouse"/></DBSequence>'
        # Ten human records then one paired mouse record: 10:1 margin, human.
        self.assertEqual(SEARCH.mzid_organism(human + mouse, HUMAN_MOUSE), "Homo sapiens")
        # A paired record first does not swallow the self-closing ones.
        self.assertEqual(SEARCH.mzid_organism(mouse + human, HUMAN_MOUSE), "Homo sapiens")
        # A truncated preview with no closing tag is parsed without rescanning.
        preview = "".join(f'<DBSequence id="H{i}" accession="sp|P{i}|X_HUMAN"/>' for i in range(4000))
        preview += '<DBSequence id="open" accession="sp|Q9|Z_MOUSE">'
        start = time.perf_counter()
        self.assertEqual(SEARCH.mzid_organism(preview, HUMAN_MOUSE), "Homo sapiens")
        self.assertLess(time.perf_counter() - start, 0.5)


class MzidSourceStems(unittest.TestCase):
    """GWlpy: result filename only when spectra references do not resolve."""

    def test_cr_7GWlpy_spectra_reference_wins_over_result_name(self):
        inventory = {"a": ["a.raw"], "b": ["b.raw"]}
        self.assertEqual(SEARCH.mzid_source_stems("b.mzid", ["a"], inventory), ["a"])
        # No usable spectra reference: fall back to the result name.
        self.assertEqual(SEARCH.mzid_source_stems("b.mzid", [], inventory), ["b"])
        self.assertEqual(SEARCH.mzid_source_stems("search_b.mzid.gz", ["unknown"], inventory), ["b"])


class Deflate64Cap(unittest.TestCase):
    """GWlp2: the Deflate64 extractor output is capped while it is read."""

    def fake_zip(self):
        name = b"member.txt"
        payload = b"\x00" * 16
        header = struct.pack("<4s5H3L2H", b"PK\x03\x04", 20, 0, 9, 0, 0, 0, len(payload), 1 << 30, len(name), 0)
        return header + name + payload, len(payload)

    def read_with_extractor(self, script, limit):
        blob, csize = self.fake_zip()
        with tempfile.TemporaryDirectory() as tmp:
            unzip = Path(tmp) / "unzip"
            unzip.write_text(f"#!{sys.executable}\nimport sys\n{script}\n")
            unzip.chmod(unzip.stat().st_mode | stat.S_IEXEC)
            result = {}

            def run():
                try:
                    result["value"] = SEARCH.read_member("http://x/a.zip", 9, csize, 0, limit)
                except Exception as err:  # noqa: BLE001 - recorded for the assertion
                    result["error"] = err

            with mock.patch.object(SEARCH.archives, "fetch", side_effect=lambda _u, start, length: blob[start:start + length]), \
                    mock.patch.object(SEARCH.shutil, "which", side_effect=lambda n: str(unzip) if n == "unzip" else None):
                worker = threading.Thread(target=run, daemon=True)
                worker.start()
                worker.join(15)
            return worker.is_alive(), result

    def test_cr_7GWlp2_deflate64_output_is_capped_during_extraction(self):
        # An extractor that never stops writing must hit the cap quickly.
        alive, result = self.read_with_extractor("while True:\n    sys.stdout.buffer.write(b'x' * 65536)", 1 << 20)
        self.assertFalse(alive, "extraction did not stop at the output cap")
        self.assertIsInstance(result.get("error"), ValueError)
        self.assertIn("larger than the limit", str(result["error"]))
        alive, result = self.read_with_extractor("sys.stdout.buffer.write(b'col\\tvalue\\n')", 1 << 20)
        self.assertFalse(alive)
        self.assertEqual(result.get("value"), b"col\tvalue\n")


class MzidHeadInflation(unittest.TestCase):
    """GWlp8: the inflation limit is enforced before the early Inputs exit."""

    def read_head(self, body, limit):
        gz = zlib.compressobj(9, zlib.DEFLATED, 16 + zlib.MAX_WBITS)
        data = gz.compress(body) + gz.flush()
        with mock.patch.object(SEARCH.archives, "fetch", side_effect=lambda _u, start, length: data[start:start + length]):
            return SEARCH.read_mzid_head("http://x/a.mzid.gz", len(data), True, limit)

    def test_cr_7GWlp8_oversized_step_with_inputs_tag_is_an_error(self):
        oversized = b"<MzIdentML>" + b"A" * 100_000 + b"</Inputs>"
        with self.assertRaises(ValueError):
            self.read_head(oversized, 1000)  # 4 * limit = 4000 bytes
        small = b"<MzIdentML>" + b"A" * 100 + b"</Inputs>" + b"B" * 100
        self.assertIn(b"</Inputs>", self.read_head(small, 1 << 20))


class SearchEvidenceHttps(unittest.TestCase):
    """GWlqB: search evidence keeps HTTPS for PRIDE mirror locations."""

    def test_cr_7GWlqB_pride_locations_resolve_to_https(self):
        ftp = {"publicFileLocations": [{"value": "ftp://ftp.pride.ebi.ac.uk/pride/data/archive/2020/01/PXD1/x y.mzid"}]}
        https = {"publicFileLocations": [{"value": "https://ftp.pride.ebi.ac.uk/pride/data/archive/2020/01/PXD1/x.mzid"}]}
        self.assertEqual(SEARCH.file_url(ftp), "https://ftp.pride.ebi.ac.uk/pride/data/archive/2020/01/PXD1/x%20y.mzid")
        self.assertEqual(SEARCH.file_url(https), "https://ftp.pride.ebi.ac.uk/pride/data/archive/2020/01/PXD1/x.mzid")
        self.assertFalse(SEARCH.file_url(ftp).startswith("http://"))


class ArchiveEvidenceCap(unittest.TestCase):
    """GWlqH: evidence members in one ZIP are capped and the omission recorded."""

    def test_cr_7GWlqH_evidence_members_are_capped_and_marked_truncated(self):
        members = [(f"run{i}/experimentalDesign.txt", 0, 10, i * 100) for i in range(50)]
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            snapshot, root = tmp / "snap", tmp / "out"
            (snapshot / "files").mkdir(parents=True)
            (snapshot / "files" / "PXD1.json").write_text(json.dumps([{
                "fileName": "txt.zip", "fileSizeBytes": 5000,
                "publicFileLocations": [{"value": "ftp://ftp.pride.ebi.ac.uk/pride/data/archive/PXD1/txt.zip"}],
            }]))
            args = argparse.Namespace(reuse=False, max_member_mb=1, max_zips=5, max_mzid=5, max_pepxml=5, max_members=100)
            read = mock.Mock(return_value=b"Name\tFraction\na\t1\n")
            with mock.patch.object(SEARCH, "zip_members", return_value=members), \
                    mock.patch.object(SEARCH, "read_member", read), \
                    mock.patch.object(SEARCH, "extract_accession", return_value={}):
                SEARCH.fetch_accession("PXD1", snapshot, root, args)
            manifest = read_tsv(root / "PXD1" / "sources" / "search_manifest.tsv")
        self.assertLessEqual(read.call_count, 10)
        self.assertTrue(any(r["status"].startswith("truncated:") for r in manifest))


class PublicationEnzymeGaps(unittest.TestCase):
    """GWlqN: a publication-only enzyme fills runs named by enzyme-less searches."""

    def run_extract(self, mzid_enzyme_block):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            files = tmp / "files" / "PXD1.json"
            files.parent.mkdir()
            files.write_text(json.dumps([{"fileName": "a.raw"}, {"fileName": "b.raw"}]))
            acc = tmp / "PXD1"
            sources = acc / "sources"
            sources.mkdir(parents=True)
            (sources / "search_b.mzid").write_text(
                "<MzIdentML><AnalysisProtocolCollection><SpectrumIdentificationProtocol>"
                f"{mzid_enzyme_block}</SpectrumIdentificationProtocol></AnalysisProtocolCollection>"
                '<Inputs><SpectraData id="s" location="C:/data/a.raw"/></Inputs></MzIdentML>'
            )
            with (sources / "search_manifest.tsv").open("w") as handle:
                handle.write("url\tmember\tfile\tstatus\nhttp://x/b.mzid\t\tsearch_b.mzid\tok\n")
            (acc / "PXD1.publication.evidence.txt").write_text("The samples were digested with trypsin.")
            SEARCH.extract_accession("PXD1", files, acc, tmp / "missing_project.json")
            out = acc / "PXD1.search_params.row_metadata.tsv"
            rows = read_tsv(out) if out.exists() else []
        return {r["data_file"]: r["value"] for r in rows if r["field"] == SEARCH.ENZYME_FIELD}

    def test_cr_7GWlqN_enzyme_less_search_run_gets_publication_enzyme(self):
        enzymes = self.run_extract("")
        self.assertEqual(enzymes.get("b.raw"), TRYPSIN)  # not named by the search
        self.assertEqual(enzymes.get("a.raw"), TRYPSIN)  # named, but no enzyme evidence
        # A conflicting search enzyme for a.raw is not overwritten.
        lysc = ('<Enzymes><Enzyme id="e"><EnzymeName><cvParam accession="MS:1001309" name="Lys-C"/>'
                "</EnzymeName></Enzyme></Enzymes>")
        enzymes = self.run_extract(lysc)
        self.assertNotEqual(enzymes.get("a.raw"), TRYPSIN)


class RawHeaderRecovery(unittest.TestCase):
    """GWlqR / GWlqY / GWlqe: RAW header corroboration."""

    def run_headers(self, instruments, files):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            snapshot, root = tmp / "snap", tmp / "out"
            (snapshot / "projects").mkdir(parents=True)
            (snapshot / "files").mkdir()
            (snapshot / "projects" / "PXD1.json").write_text(json.dumps({"instruments": [{"name": n} for n in instruments]}))
            (snapshot / "files" / "PXD1.json").write_text(json.dumps([
                {"fileName": name, "publicFileLocations": [{"value": f"ftp://ftp.pride.ebi.ac.uk/PXD1/{name}"}]}
                for name, _ in files
            ]))
            headers = {name: data for name, data in files}
            fetch = mock.Mock(side_effect=lambda url, _s, _l: headers[url.rsplit("/", 1)[-1]])
            with mock.patch.object(RAW.archive_tool, "fetch", fetch):
                RAW.instruments_for("PXD1", snapshot, root, 4096, 1)
            out = root / "PXD1" / "PXD1.raw_header.row_metadata.tsv"
            rows = read_tsv(out) if out.exists() else []
        return {r["data_file"]: r["value"] for r in rows}, fetch.call_count

    def test_cr_7GWlqR_missing_or_stale_project_models_reach_header_recovery(self):
        qe_hf = thermo_header("Q Exactive HF - Orbitrap MS")
        two = [("a.raw", qe_hf), ("b.raw", qe_hf)]
        for listed in ([], ["Orbitrap Elite"]):
            values, reads = self.run_headers(listed, two)
            self.assertEqual(reads, 2, listed)
            self.assertEqual(values, {"a.raw": "NT=Q Exactive HF;AC=MS:1002523", "b.raw": "NT=Q Exactive HF;AC=MS:1002523"}, listed)
        # The two-header requirement still holds for an unlisted model.
        values, _ = self.run_headers([], [("a.raw", qe_hf)])
        self.assertEqual(values, {})

    def test_cr_7GWlqY_duplicate_inventory_record_is_one_raw_file(self):
        bare = thermo_header("Q Exactive HF")
        listed = ["Orbitrap Fusion", "Q Exactive"]
        values, _ = self.run_headers(listed, [("a.raw", bare), ("a.raw", bare)])
        self.assertEqual(values, {})
        values, _ = self.run_headers(listed, [("a.raw", bare), ("b.raw", bare)])
        self.assertEqual(set(values), {"a.raw", "b.raw"})

    def test_cr_7GWlqe_both_header_formats_corroborate_one_model(self):
        listed = ["Orbitrap Fusion", "Q Exactive"]
        values, _ = self.run_headers(listed, [
            ("a.raw", thermo_header("Q Exactive HF MS")),
            ("b.raw", thermo_header("Q Exactive HF")),
        ])
        self.assertEqual(values.get("b.raw"), "NT=Q Exactive HF;AC=MS:1002523")
        self.assertEqual(values.get("a.raw"), "NT=Q Exactive HF;AC=MS:1002523")
        # A standalone unlisted header stays unresolved.
        values, _ = self.run_headers(listed, [("b.raw", thermo_header("Q Exactive HF"))])
        self.assertEqual(values, {})


class RunLabelDash(unittest.TestCase):
    """GWlqk: a retained dash does not turn a numeric column into run labels."""

    def test_cr_7GWlqk_dash_does_not_make_numeric_measurements_labels(self):
        names = ["a.raw", "b.raw", "c.raw"]
        known = {n: n for n in names}
        stems = ROWS.stem_index(known)
        table = [
            ["Raw file", "Drug dose", "Treatment"],
            ["a.raw", "-", "-"],
            ["b.raw", "10", "+"],
            ["c.raw", "20", "+"],
        ]
        labels = LABELS.table_labels(table, known, stems, set(names))
        columns = {t[1] for t in labels}
        self.assertNotIn("Drug dose", columns)
        self.assertIn("Treatment", columns)
        self.assertIn(("a.raw", "Treatment", "-"), {t[:3] for t in labels})


class SubmitBundleStaging(unittest.TestCase):
    """GWnTA: each submission stages and checksums its own bundle."""

    def test_cr_7GWnTA_bundle_is_staged_inside_the_run_directory(self):
        script = (ROOT / "work/random100_20261215/submit_cod_on.sh").read_text()
        self.assertEqual(subprocess.run(["bash", "-n", "-c", script]).returncode, 0)
        self.assertIn('rsync -a --delete "$G/bundle/" "$REMOTE:$R/bundle/"', script)
        self.assertIn("INPUT_BUNDLE='$R/bundle'", script)
        self.assertIn("sha256sum bundle/bundle.sha256", script)
        self.assertNotIn("$BASE/bundle", script)
        self.assertNotIn("../bundle", script)


class SbatchToolsBind(unittest.TestCase):
    """GedQ6: a relative tools directory is made absolute before binding."""

    def test_cr_7GedQ6_relative_tools_dir_becomes_absolute(self):
        sbatch = (ROOT / "scripts/slurm/sdrf_agent.sbatch").read_text().splitlines()
        normalize = [line for line in sbatch if line.startswith("if") and "PRIDE_SCP_TOOLS_DIR=$(cd" in line]
        self.assertEqual(len(normalize), 1, "no tools-dir normalization in sdrf_agent.sbatch")
        bind_at = next(i for i, line in enumerate(sbatch) if line.startswith("for d in ") and "INPUT_BUNDLE" in line)
        self.assertLess(sbatch.index(normalize[0]), bind_at)
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "tools").mkdir()
            out = subprocess.run(
                ["bash", "-c", f"PRIDE_SCP_TOOLS_DIR=tools; {normalize[0]}; printf %s \"$PRIDE_SCP_TOOLS_DIR\""],
                cwd=tmp, capture_output=True, text=True, check=True,
            ).stdout
        self.assertTrue(os.path.isabs(out))
        self.assertEqual(Path(out).resolve(), (Path(tmp) / "tools").resolve())


if __name__ == "__main__":
    unittest.main()
