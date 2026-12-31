import argparse
import csv
import html
import gzip
import http.server
import importlib.util
import io
import json
import tempfile
import threading
import unittest
from unittest.mock import patch
import zipfile
from pathlib import Path
from types import SimpleNamespace


ROOT = Path(__file__).resolve().parents[1]


def load(name: str):
    spec = importlib.util.spec_from_file_location(name, ROOT / "tools" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    assert spec and spec.loader
    spec.loader.exec_module(module)
    return module


ARCHIVE = load("list_archive_members")
RAR = load("list_rar_7z_members")
ROWS = load("extract_depositor_row_metadata")
RAW_HEADER = load("raw_header_instruments")
SEARCH = load("fetch_search_parameters")
DEPOSITOR = load("fetch_depositor_sources")

def load_stage(name: str):
    import sys
    sys.path.insert(0, str(ROOT / "python" / "stages"))
    spec = importlib.util.spec_from_file_location(name, ROOT / "python" / "stages" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    assert spec and spec.loader
    spec.loader.exec_module(module)
    return module

# Stage 03 imports requests; the CI job runs the tests with the standard
# library only, so its tests are skipped when requests is not installed.
try:
    STAGE03 = load_stage("03_resolve_publication_content")
except ModuleNotFoundError as error:
    if error.name != "requests":
        raise
    STAGE03 = None


class DepositorSourceTest(unittest.TestCase):
    def test_search_sources_use_https_pride_ranges(self):
        # Search evidence assigns row values; keep transport integrity
        # (CodeRabbit PR #20: do not downgrade PRIDE locations to HTTP).
        item = {
            "publicFileLocations": [
                {"value": "ftp://ftp.pride.ebi.ac.uk/pride/data/archive/PXD/file.mzid.gz"}
            ]
        }
        self.assertEqual(
            SEARCH.file_url(item),
            "https://ftp.pride.ebi.ac.uk/pride/data/archive/PXD/file.mzid.gz",
        )

    def test_curated_publication_evidence_is_explicit_and_scoped(self):
        evidence = DEPOSITOR.curated_publication_evidence("PXD007190")
        self.assertIn("10.1016/j.jprot.2018.07.014", evidence)
        self.assertIn("digested with trypsin", evidence)
        pxd035400 = DEPOSITOR.curated_publication_evidence("PXD035400")
        self.assertIn("10.1073/pnas.2208457119", pxd035400)
        self.assertIn("trypsin was added", pxd035400)

    def test_publication_methods_accepts_europe_pmc_reference(self):
        project = {"references": [{"pubmedID": "123"}]}
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "PXD999999.json"
            path.write_text(json.dumps(project), encoding="utf-8")
            record = {"pmcid": "PMC123"}
            with patch.object(SEARCH.depositor, "europe_pmc_records", return_value=[record]), \
                 patch.object(SEARCH.depositor, "download", return_value=(b"samples were digested with trypsin", "ok")):
                self.assertEqual(
                    SEARCH.deposited_publication_enzyme_values("PXD999999", path),
                    {"NT=Trypsin;AC=MS:1001251"},
                )

    def test_docx_text_and_document_selection(self):
        xml = b'<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>First paragraph</w:t></w:r></w:p><w:p><w:r><w:t>Second paragraph</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>Table cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>'
        with io.BytesIO() as handle:
            with zipfile.ZipFile(handle, "w") as archive:
                archive.writestr("word/document.xml", xml)
            self.assertEqual(DEPOSITOR.docx_text(handle.getvalue()), "First paragraph\nSecond paragraph\nTable cell")
        files = [
            {"fileName": "metadata/design.docx", "fileSizeBytes": 10, "publicFileLocations": [{"value": "ftp://x/docx"}]},
            {"fileName": "metadata/report.pdf", "fileSizeBytes": 10, "publicFileLocations": [{"value": "ftp://x/pdf"}]},
            {"fileName": "metadata/sdrf.pdf", "fileSizeBytes": 10, "publicFileLocations": [{"value": "ftp://x/sdrf"}]},
            {"fileName": "RAW.pdf", "fileCategory": {"value": "RAW"}, "fileSizeBytes": 10, "publicFileLocations": [{"value": "ftp://x/raw"}]},
            {"fileName": "search.pdf", "fileCategory": {"value": "SEARCH"}, "fileSizeBytes": 10, "publicFileLocations": [{"value": "ftp://x/search"}]},
        ]
        self.assertEqual([name for name, _ in DEPOSITOR.pride_documents(files, 20)], ["metadata/design.docx", "metadata/report.pdf"])

    def test_pdf_text_extracts_searchable_supplementary_methods(self):
        result = SimpleNamespace(returncode=0, stdout=b"Trypsin digestion\n", stderr=b"")
        with patch.object(DEPOSITOR.subprocess, "run", return_value=result) as run:
            self.assertEqual(DEPOSITOR.pdf_text(b"pdf"), b"Trypsin digestion\n")
        self.assertEqual(run.call_args.args[0], ["pdftotext", "-layout", "-", "-"])

    def test_pdf_text_fails_closed_when_converter_is_unavailable(self):
        with patch.object(DEPOSITOR.subprocess, "run", side_effect=FileNotFoundError):
            self.assertIsNone(DEPOSITOR.pdf_text(b"pdf"))


class RawHeaderInstrumentTest(unittest.TestCase):
    @staticmethod
    def header(*strings: str) -> bytes:
        return b"\x01\xa1" + "\x00".join(("Finnigan",) + strings).encode("utf-16le")

    def test_method_entry_names_the_exact_model(self):
        text = RAW_HEADER.header_text(self.header("Thermo EASY-nLC", "LTQ Orbitrap XL MS"))
        self.assertEqual(
            RAW_HEADER.header_instrument(text, ["LTQ Orbitrap", "Q Exactive"], RAW_HEADER.MODEL_TERMS),
            "NT=LTQ Orbitrap XL;AC=MS:1000556",
        )

    def test_q_exactive_model(self):
        text = RAW_HEADER.header_text(self.header("Q Exactive HF - Orbitrap MS"))
        self.assertEqual(
            RAW_HEADER.header_instrument(text, ["Q Exactive"], RAW_HEADER.MODEL_TERMS),
            "NT=Q Exactive HF;AC=MS:1002523",
        )

    def test_instrument_name_line_counts_only_for_a_project_instrument(self):
        text = RAW_HEADER.header_text(self.header("Orbitrap Exploris 480", "Full MS"))
        project = ["Orbitrap Exploris 480", "Q Exactive HF"]
        self.assertEqual(
            RAW_HEADER.header_instrument(text, project, RAW_HEADER.MODEL_TERMS),
            "NT=Orbitrap Exploris 480;AC=MS:1003028",
        )
        self.assertIsNone(RAW_HEADER.header_instrument(text, ["Q Exactive HF"], RAW_HEADER.MODEL_TERMS))

    def test_instrument_serial_is_not_a_model(self):
        # Waters MassLynx _HEADER.TXT (PXD001484) records the instrument
        # serial, not the model. A serial must never select a model, even when
        # the project lists one Waters model.
        text = "$$ Acquired Date: 06-May-2012\n$$ Instrument: HAA114\n$$ MS Method: 60min_enhanced-20cps.EXP\n"
        for project in (["Q-Tof Premier"], ["Q-Tof Ultima"], []):
            self.assertIsNone(
                RAW_HEADER.header_instrument(
                    text, project, RAW_HEADER.MODEL_TERMS, allow_unlisted_exact_model=True
                )
            )
        self.assertEqual(
            RAW_HEADER.raw_files([{"fileName": "JowitaL__050412_49.raw.zip", "publicFileLocations": [{"value": "ftp://x/y.raw.zip"}]}]),
            [],
        )

    def test_exact_unlisted_model_can_be_read_as_consensus_candidate(self):
        text = RAW_HEADER.header_text(self.header("Thermo Orbitrap Fusion", "Orbitrap Fusion"))
        self.assertIsNone(
            RAW_HEADER.header_instrument(
                text, ["LTQ Orbitrap Elite", "Q Exactive"], RAW_HEADER.MODEL_TERMS
            )
        )
        self.assertEqual(
            RAW_HEADER.header_instrument(
                text,
                ["LTQ Orbitrap Elite", "Q Exactive"],
                RAW_HEADER.MODEL_TERMS,
                allow_unlisted_exact_model=True,
            ),
            "NT=Orbitrap Fusion;AC=MS:1002416",
        )
    def test_exact_unlisted_model_recovery_survives_other_method_entries(self):
        text = RAW_HEADER.header_text(self.header("Thermo EASY-nLC", "Orbitrap Fusion", "Full MS"))
        self.assertEqual(
            RAW_HEADER.header_instrument(
                text, ["LTQ Orbitrap Elite", "Q Exactive"], RAW_HEADER.MODEL_TERMS,
                allow_unlisted_exact_model=True,
            ),
            "NT=Orbitrap Fusion;AC=MS:1002416",
        )

    def test_raw_files_deduplicates_case_insensitive_names(self):
        files = [
            {"fileName": "sample.RAW", "publicFileLocations": [{"value": "ftp://example/a.raw"}]},
            {"fileName": "SAMPLE.raw", "publicFileLocations": [{"value": "ftp://example/b.raw"}]},
        ]
        self.assertEqual(RAW_HEADER.raw_files(files), [("sample.RAW", "ftp://example/a.raw")])


class BinarySearchEnzymeTest(unittest.TestCase):
    def test_pd_processing_parameter_not_enzyme_catalogue(self):
        body = b"Enzymes Trypsin LysC Chymotrypsin\x00ProcessingNodeParameters Enzyme Name Trypsin/P (Full)"
        self.assertEqual(SEARCH.parse_pd_binary(body), "NT=Trypsin/P;AC=MS:1001313")

    def test_pd_colon_parameter(self):
        self.assertEqual(
            SEARCH.parse_pd_binary(b"Enzyme: Trypsin[Full] MaxMissedCleavages: 2"),
            "NT=Trypsin;AC=MS:1001251",
        )

    def test_spectronaut_uses_values_not_choices(self):
        body = "CHOICES{Trypsin/P, Lys-C} VALUES{Trypsin/P}".encode("utf-16le")
        self.assertEqual(SEARCH.parse_sne_binary(body), "NT=Trypsin;AC=MS:1001251")

    def test_unknown_or_missing_binary_enzyme_fails_closed(self):
        self.assertIsNone(SEARCH.parse_pd_binary(b"Enzymes Trypsin LysC"))
        self.assertIsNone(SEARCH.parse_sne_binary(b"CHOICES{Trypsin/P}"))


class ProteinPilotSummaryTest(unittest.TestCase):
    SHEET = (
        '<sheetData><row r="16"><c r="H16" t="s"><v>1</v></c>'
        '<c r="I16" s="129" t="str"><f ca="1">\'Curated Metadata\'!M18</f><v>Trypsin</v></c></row>'
        '<row r="18"><c r="H18" t="s"><v>2</v></c><c r="I18" t="str"><v>TripleTOF 5600</v></c></row>'
        '<row r="19"><c r="H19" t="s"><v>9</v></c><c r="I19" t="str"><v>Lys-C</v></c></row></sheetData>'
    )

    def test_digestion_row_gives_the_enzyme(self):
        pairs = SEARCH.proteinpilot_summary_rows(self.SHEET, ["Sample Type", "Digestion", "Instrument"])
        self.assertEqual(pairs, [("Digestion", "Trypsin"), ("Instrument", "TripleTOF 5600")])
        text = "".join(f"{a}\t{b}\n" for a, b in pairs)
        self.assertEqual(SEARCH.parse_proteinpilot_summary(text), "NT=Trypsin;AC=MS:1001251")

    def test_missing_unknown_or_conflicting_digestion_fails_closed(self):
        self.assertIsNone(SEARCH.parse_proteinpilot_summary("Instrument\tTripleTOF 5600\n"))
        self.assertIsNone(SEARCH.parse_proteinpilot_summary("Digestion\tTrypsin + Pepsin mix\n"))
        self.assertIsNone(SEARCH.parse_proteinpilot_summary("Digestion\tTrypsin\nDigestion\tLys-C\n"))


class RawHeaderInstrumentMoreTest(unittest.TestCase):
    def test_no_or_two_models_and_other_vendors_give_nothing(self):
        two = RAW_HEADER.header_text(b"\x01\xa1" + "\x00".join(("Finnigan", "Orbitrap Elite MS", "Q Exactive - Orbitrap MS")).encode("utf-16le"))
        self.assertIsNone(RAW_HEADER.header_instrument(two, [], RAW_HEADER.MODEL_TERMS))


class _RangeHandler(http.server.BaseHTTPRequestHandler):
    payload = b""

    def log_message(self, *args):
        pass

    def do_HEAD(self):
        self.send_response(200)
        self.send_header("Content-Length", str(len(self.payload)))
        self.end_headers()

    def do_GET(self):
        start, _, end = self.headers["Range"].removeprefix("bytes=").partition("-")
        body = self.payload[int(start): int(end) + 1]
        self.send_response(206)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def zip_bytes(members: dict[str, bytes]) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_STORED) as zf:
        for name, data in members.items():
            zf.writestr(name, data)
    return buf.getvalue()


class ArchiveMemberListingTest(unittest.TestCase):
    def serve(self, payload: bytes) -> str:
        handler = type("H", (_RangeHandler,), {"payload": payload})
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        return f"http://127.0.0.1:{server.server_port}/a.zip"

    def test_explicit_peak_archive_is_retained(self):
        path = Path(tempfile.mkstemp()[1])
        self.addCleanup(path.unlink)
        path.write_text(json.dumps([
            {"fileName": "peaks.rar", "fileCategory": {"value": "PEAK"}, "publicFileLocations": [{"value": "ftp://ftp.pride.ebi.ac.uk/x/peaks.rar"}]},
            {"fileName": "run.raw", "fileCategory": {"value": "RAW"}},
        ]))
        self.assertEqual(RAR.archive_records(path), [])
        self.assertEqual(len(RAR.archive_records(path, {"peaks.rar"})), 1)

        self.assertEqual(
            ARCHIVE.http_url("https://ftp.pride.ebi.ac.uk/pride/data/x.zip"),
            "http://ftp.pride.ebi.ac.uk/pride/data/x.zip",
        )
        self.assertEqual(ARCHIVE.http_url("https://example.org/x.zip"), "https://example.org/x.zip")

    def test_acquisition_units_group_bruker_directories(self):
        units = ARCHIVE.acquisition_units(
            [
                "sc/cell1.d/analysis.tdf",
                "sc/cell1.d/analysis.tdf_bin",
                "sc/cell2.d/",
                "runs/sample.raw",
                "notes.txt",
            ]
        )
        self.assertEqual(
            units,
            [("cell1.d", "sc/cell1.d"), ("cell2.d", "sc/cell2.d"), ("sample.raw", "runs/sample.raw")],
        )

    def test_central_directory_and_local_header_walk_agree(self):
        payload = zip_bytes({"sc/cell1.d/analysis.tdf": b"x" * 100, "sc/b.raw": b"y" * 50})
        url = self.serve(payload)
        size = ARCHIVE.remote_size(url)
        self.assertEqual(ARCHIVE.central_directory_names(url, size), ["sc/cell1.d/analysis.tdf", "sc/b.raw"])
        names, status, _ = ARCHIVE.local_header_names(url, size, None, False)
        self.assertEqual(names, ["sc/cell1.d/analysis.tdf", "sc/b.raw"])
        self.assertEqual(status, "true")

    def test_http_range_refusal_is_a_bounded_failure(self):
        class NoRange(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                self.send_response(200)
                self.send_header("Content-Length", "1")
                self.end_headers()
                self.wfile.write(b"x")

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), NoRange)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        with self.assertRaisesRegex(RuntimeError, "server did not honor range"):
            ARCHIVE.fetch_http(f"http://127.0.0.1:{server.server_port}/x", 0, 1, timeout=1, retries=1)

    def test_short_range_body_resumes_from_received_bytes(self):
        # PRIDE FTP under load ends 206 bodies early; the retry must ask only
        # for the missing tail and return the exact requested bytes.
        payload = bytes(range(256)) * 4
        ranges = []

        class Short(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                lo, hi = map(int, self.headers["Range"].split("=")[1].split("-"))
                ranges.append((lo, hi))
                body = payload[lo : hi + 1]
                cut = body[: len(body) // 3] if len(ranges) == 1 else body
                self.send_response(206)
                self.send_header("Content-Range", f"bytes {lo}-{hi}/{len(payload)}")
                self.send_header("Content-Length", str(len(cut)))
                self.end_headers()
                self.wfile.write(cut)

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Short)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        with patch.object(ARCHIVE.time, "sleep"):
            data = ARCHIVE.fetch_http(f"http://127.0.0.1:{server.server_port}/x", 100, 600, timeout=2, retries=3)
        self.assertEqual(data, payload[100:700])
        self.assertEqual(ranges, [(100, 699), (300, 699)])

    def test_http_404_does_not_backoff_or_retry(self):
        error = ARCHIVE.urllib.error.HTTPError("http://example/x", 404, "missing", {}, None)
        with patch.object(ARCHIVE.urllib.request, "urlopen", side_effect=error), patch.object(ARCHIVE.time, "sleep") as sleep:
            with self.assertRaisesRegex(RuntimeError, "range read failed"):
                ARCHIVE.fetch_http("http://example/x", 0, 1, timeout=1, retries=3)
        sleep.assert_not_called()

    def test_declared_size_avoids_unbounded_head_request(self):
        self.assertEqual(ARCHIVE.remote_size("http://127.0.0.1:1/x", 123, timeout=1), 123)

    def test_truncated_archive_drops_the_cut_off_unit(self):
        full = zip_bytes(
            {
                "sc/cell1.d/analysis.tdf": b"a" * 64,
                "sc/cell2.d/analysis.tdf": b"b" * 64,
                "sc/cell2.d/analysis.tdf_bin": b"c" * 4096,
            }
        )
        cut = full[: full.index(b"c" * 4096) + 100]
        url = self.serve(cut)
        size = ARCHIVE.remote_size(url)
        self.assertIsNone(ARCHIVE.central_directory_names(url, size))
        names, status, _ = ARCHIVE.local_header_names(url, size, None, False)
        self.assertEqual(status, "truncated_archive")
        self.assertEqual(names, ["sc/cell1.d/analysis.tdf"])


def xlsx_bytes(rows: list[list[str]], merges: list[str]) -> bytes:
    def ref(r: int, c: int) -> str:
        return f"{chr(65 + c)}{r + 1}"

    cells = "".join(
        f"<row r=\"{r + 1}\">"
        + "".join(
            f"<c r=\"{ref(r, c)}\" t=\"inlineStr\"><is><t>{v}</t></is></c>" for c, v in enumerate(row) if v
        )
        + "</row>"
        for r, row in enumerate(rows)
    )
    merge_xml = "".join(f"<mergeCell ref=\"{m}\"/>" for m in merges)
    ns = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"
    rel_ns = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as zf:
        zf.writestr(
            "xl/workbook.xml",
            f"<workbook xmlns=\"{ns}\" xmlns:r=\"{rel_ns}\"><sheets>"
            f"<sheet name=\"Fig 1\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>",
        )
        zf.writestr(
            "xl/_rels/workbook.xml.rels",
            "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">"
            "<Relationship Id=\"rId1\" Target=\"worksheets/sheet1.xml\" Type=\"ws\"/></Relationships>",
        )
        zf.writestr(
            "xl/worksheets/sheet1.xml",
            f"<worksheet xmlns=\"{ns}\"><sheetData>{cells}</sheetData><mergeCells>{merge_xml}</mergeCells></worksheet>",
        )
    return buf.getvalue()


class DepositorRowMetadataTest(unittest.TestCase):
    def test_explicit_factor_columns_are_preserved_as_row_fields(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "design.tsv"
            path.write_text(
                "data file\tfactor value[DHX35 variant]\tfactor value[ATP treatment]\n"
                "minus1WT.raw\tWT\tabsence of ATP\n"
                "plus1mut.raw\tK83A\tpresence of ATP\n"
            )
            out, conflicts = ROWS.extract(
                "PXD000001",
                [path],
                {"minus1wt.raw": "minus1WT.raw", "plus1mut.raw": "plus1mut.raw"},
            )
        self.assertEqual(conflicts, [])
        got = {(r["data_file"], r["field"]): r["value"] for r in out}
        self.assertEqual(got[("minus1WT.raw", "factor value[DHX35 variant]")], "WT")
        self.assertEqual(got[("minus1WT.raw", "factor value[ATP treatment]")], "absence of ATP")
        self.assertEqual(got[("plus1mut.raw", "factor value[DHX35 variant]")], "K83A")
        self.assertEqual(got[("plus1mut.raw", "factor value[ATP treatment]")], "presence of ATP")

    def test_sdrf_cleavage_agent_column_gives_psi_ms_terms(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "srdf.tsv"
            path.write_text(
                "comment[data file]\tcomment[cleavage agent details]\n"
                "a\tAsp-N\nb\tAlpha lytic protease\nc\tNT=Trypsin;AC=MS:1001251\nd\tTrypsin + magic\n"
            )
            known = {f"{x}.raw": f"{x}.raw" for x in "abcd"}
            out, conflicts = ROWS.extract("PXD000001", [path], known)
        self.assertEqual(conflicts, [])
        got = {r["data_file"]: r["value"] for r in out if r["field"] == "cleavage_agent"}
        self.assertEqual(
            got,
            {
                "a.raw": "NT=Asp-N;AC=MS:1001304",
                "b.raw": "NT=AlphaLP;AC=MS:1003434",
                "c.raw": "NT=Trypsin;AC=MS:1001251",
            },
        )

    def test_file_linked_organism_claims_are_scoped_and_mixtures_fail_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "organisms.tsv"
            path.write_text(
                "data file\torganism\n"
                "human_01.raw\tHomo sapiens\n"
                "mouse_01.raw\tMus musculus\n"
                "mix_01.raw\tHomo sapiens + Saccharomyces cerevisiae\n"
            )
            known = {name: name for name in ("human_01.raw", "mouse_01.raw", "mix_01.raw")}
            out, conflicts = ROWS.extract("PXD000001", [path], known)
        self.assertEqual(conflicts, [])
        organisms = {r["data_file"]: r["value"] for r in out if r["field"] == "organism"}
        self.assertEqual(
            organisms,
            {
                "human_01.raw": "Homo sapiens",
                "mouse_01.raw": "Mus musculus",
                "mix_01.raw": "Homo sapiens + Saccharomyces cerevisiae",
            },
        )

    def test_file_linked_organism_claim_conflicts_are_dropped(self):
        with tempfile.TemporaryDirectory() as tmp:
            first = Path(tmp) / "first.tsv"
            second = Path(tmp) / "second.tsv"
            first.write_text("data file\torganism\na.raw\tHomo sapiens\n")
            second.write_text("data file\tspecies\nA.RAW\tMus musculus\n")
            out, conflicts = ROWS.extract("PXD000001", [first, second], {"a.raw": "a.raw"})
        self.assertFalse([r for r in out if r["field"] == "organism"])
        self.assertEqual(len(conflicts), 1)
        self.assertIn("a.raw", conflicts[0])

    def test_wide_result_table_maps_declared_fasta_species_to_experiment_files(self):
        header = [
            "Gene names",
            "Fasta headers",
            "Peptides wt_young_A",
        ]
        rows = [
            [
                f"gene_{i}",
                f"sp|P{i}|X_CAEEL protein OS=Caenorhabditis elegans OX=6239",
                "1",
            ]
            for i in range(20)
        ]
        per_file, table_species = ROWS.result_table_species(
            [header, *rows],
            {"a.raw": "a.raw"},
            {"a": "a.raw"},
            ["Homo sapiens", "Caenorhabditis elegans"],
            {"wt_young_a": ["a.raw"]},
        )
        self.assertEqual(table_species, "Caenorhabditis elegans")
        self.assertEqual(per_file["a.raw"][0], "Caenorhabditis elegans")

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "design.tsv"
            path.write_text(
                "raw file\torganism part\tsex\ttissue\n"
                "QE1_MS.451_S1\tplasma\tfemale\tplasma\n"
                "QE1_MS.451_S2\tkidney cortex\tfemale\tkidney cortex\n"
            )
            known = {"qe1_ms-451_s1.raw": "QE1_MS-451_S1.raw", "qe1_ms-451_s2.raw": "QE1_MS-451_S2.raw"}
            out, conflicts = ROWS.extract("PXD000001", [path], known)
        self.assertEqual(conflicts, [])
        got = {(r["data_file"], r["field"]): r["value"] for r in out}
        self.assertEqual(got[("QE1_MS-451_S1.raw", "organism_part")], "plasma")
        self.assertEqual(got[("QE1_MS-451_S2.raw", "organism_part")], "kidney cortex")
        # One sex for every file is the project value: not exported.
        self.assertNotIn(("QE1_MS-451_S1.raw", "sex"), got)

    def test_wide_result_table_maps_unique_abbreviated_run_tokens(self):
        header = ["Gene names", "[1] CONT1.PG.Quantity", "[2] CP1.PG.Quantity"]
        rows = [["GAPDH", "1", "1"] for _ in range(60)]
        known = {
            "sample_cont1.raw": "sample_CONT1.raw",
            "sample_cont2.raw": "sample_CONT2.raw",
            "sample_cp1.raw": "sample_CP1.raw",
        }
        per_file, _ = ROWS.result_table_species(
            [header, *rows], known, ROWS.stem_index(known), ["Homo sapiens", "Mus musculus"]
        )
        self.assertEqual(set(per_file), {"sample_CONT1.raw", "sample_CP1.raw"})

    def test_wide_result_table_rejects_ambiguous_abbreviated_token(self):
        header = ["Gene names", "[1] CONT1.PG.Quantity"]
        rows = [["GAPDH", "1"] for _ in range(60)]
        known = {"a_cont1.raw": "a_CONT1.raw", "b_cont1.raw": "b_CONT1.raw"}
        per_file, _ = ROWS.result_table_species(
            [header, *rows], known, ROWS.stem_index(known), ["Homo sapiens", "Mus musculus"]
        )
        self.assertEqual(per_file, {})

    def test_wide_result_table_uses_unique_experiment_label_evidence(self):
        header = ["Gene names", "[1] CONTROL_A.PG.Quantity"]
        rows = [["GAPDH", "1"] for _ in range(60)]
        known = {"run_a.raw": "run_A.raw"}
        per_file, _ = ROWS.result_table_species(
            [header, *rows], known, ROWS.stem_index(known), ["Homo sapiens", "Mus musculus"],
            {"control_a": ["run_A.raw"]},
        )
        self.assertEqual(per_file["run_A.raw"][0], "Homo sapiens")

    def test_explicit_two_taxon_protocol_completes_unmapped_files(self):
        values = {
            ("worm_1.raw", "organism"): {
                "Caenorhabditis elegans": {"source_file": "results.txt"}
            },
            ("worm_2.raw", "organism"): {
                "Caenorhabditis elegans": {"source_file": "results.txt"}
            },
        }
        known = {
            "worm_1.raw": "worm_1.raw",
            "worm_2.raw": "worm_2.raw",
            "human_1.raw": "human_1.raw",
        }
        ROWS.complete_explicit_two_taxon_organisms(
            values,
            known,
            ["Homo sapiens", "Caenorhabditis elegans"],
            "Searches used either Caenorhabditis elegans or Homo sapiens reference proteomes.",
        )
        self.assertEqual(
            next(iter(values[("human_1.raw", "organism")])), "Homo sapiens"
        )
        self.assertIn(
            "explicit two-organism",
            next(iter(values[("human_1.raw", "organism")].values()))["source_row"],
        )
    def test_two_taxon_project_prose_without_either_or_stays_unresolved(self):
        values = {
            ("worm_1.raw", "organism"): {
                "Caenorhabditis elegans": {"source_file": "results.txt"}
            },
            ("worm_2.raw", "organism"): {
                "Caenorhabditis elegans": {"source_file": "results.txt"}
            },
        }
        known = {
            "worm_1.raw": "worm_1.raw",
            "worm_2.raw": "worm_2.raw",
            "human_1.raw": "human_1.raw",
        }
        ROWS.complete_explicit_two_taxon_organisms(
            values,
            known,
            ["Homo sapiens", "Caenorhabditis elegans"],
            "The project contains Homo sapiens and Caenorhabditis elegans experiments.",
        )
        self.assertNotIn(("human_1.raw", "organism"), values)

    def test_structured_project_tables_preserve_compound_fields(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "design.tsv"
            path.write_text(
                "Raw file name\tCondition\tBiological Replicate\tTechnical Replicate\t\t"
                "Raw file name\tCondition\tBiological Replicate\tTechnical Replicate\n"
                "TP_1\tPoly I:C_NSCs\t2\t1\t\tPP_1\tSaline_Diff\t3\t2\n"
                "TP_1R\tPoly I:C_NSCs\t2\t2\t\tPP_1R\tSaline_Diff\t3\t2\n"
            )
            known = {
                "tp_1.raw": "TP_1.raw",
                "tp_1r.raw": "TP_1R.raw",
                "pp_1.raw": "PP_1.raw",
                "pp_1r.raw": "PP_1R.raw",
            }
            out, conflicts = ROWS.extract("PXD056291", [path], known)
        self.assertEqual(conflicts, [])
        got = {(r["data_file"], r["field"]): r["value"] for r in out}
        self.assertEqual(got[("TP_1.raw", "treatment")], "Poly I:C")
        self.assertEqual(got[("TP_1.raw", "cell_type")], "NSCs")
        self.assertEqual(got[("TP_1.raw", "biological_replicate")], "2")
        self.assertEqual(got[("TP_1R.raw", "technical_replicate")], "2")
        self.assertEqual(got[("PP_1.raw", "cell_type")], "Diff")

    def test_structured_experiment_and_sample_tables_are_scoped(self):
        with tempfile.TemporaryDirectory() as tmp:
            experiment = Path(tmp) / "experimentalDesignTemplate.txt"
            experiment.write_text(
                "Name\tFraction\tExperiment\n"
                "Ctrl_08.raw\t\tCtrl_08_2\n"
                "CRC_09.raw\t\tCRC_09_3\n"
                "Ctrl_10.raw\t\tCtrl_10_1\n"
            )
            sample = Path(tmp) / "sample.tsv"
            sample.write_text(
                "sample_id\tsample\treplicate\n"
                "bulk_wt.raw\twild type\t1\n"
                "bulk_mvpa.raw\tMVPA-TurboID\t2\n"
            )
            known = {
                "ctrl_08.raw": "Ctrl_08.raw",
                "crc_09.raw": "CRC_09.raw",
                "ctrl_10.raw": "Ctrl_10.raw",
                "bulk_wt.raw": "bulk_wt.raw",
                "bulk_mvpa.raw": "bulk_mvpa.raw",
            }
            out_038, conflicts_038 = ROWS.extract("PXD038674", [experiment], known)
            out_071, conflicts_071 = ROWS.extract("PXD071329", [sample], known)
        self.assertEqual(conflicts_038, [])
        got_038 = {(r["data_file"], r["field"]): r["value"] for r in out_038}
        self.assertEqual(got_038[("Ctrl_08.raw", "disease")], "normal")
        self.assertEqual(got_038[("Ctrl_08.raw", "individual")], "08")
        self.assertEqual(got_038[("CRC_09.raw", "technical_replicate")], "3")
        self.assertEqual(conflicts_071, [])
        got_071 = {(r["data_file"], r["field"]): r["value"] for r in out_071}
        self.assertEqual(got_071[("bulk_mvpa.raw", "genotype")], "MVPA-TurboID")

    def test_run_labels_blocks_results_and_duplicates(self):
        labels_tool = load("run_labels")
        with tempfile.TemporaryDirectory() as tmp:
            # Two tables side by side (PXD056291), a search summary with the
            # same experiment labels and statistics, and a result table.
            sheet = Path(tmp) / "design.tsv"
            sheet.write_text(
                "raw file\tCondition\tBiological Replicate\t\traw file\tCondition\n"
                "TP_1\tSaline_NSCs\t1\t\tPP_1\tSaline_NSCs\n"
                "TP_2\tPoly I:C_NSCs\t2\t\tPP_2\tPoly I:C_NSCs\n"
                "TP_3\tSaline_NSCs\t3\t\tPP_3\tSaline_NSCs\n"
            )
            summary = Path(tmp) / "summary.txt"
            summary.write_text(
                "Raw file\tExperiment\tMS\tPeaks [%]\n"
                "TP_1\tSaline_NSCs\t4720\t11\nTP_2\tPoly I:C_NSCs\t4865\t12\nTP_3\tSaline_NSCs\t4891\t13\n"
            )
            evidence = Path(tmp) / "evidence.txt"
            evidence.write_text(
                "Raw file\tSequence\tExperiment\n"
                + "".join(f"TP_{i}\tPEPTIDE{j}\tE{i}\n" for i in (1, 2, 3) for j in range(4))
            )
            known = {f"{p}_{i}.raw": f"{p}_{i}.raw" for p in ("tp", "pp") for i in (1, 2, 3)}
            known = {k: v.upper().replace(".RAW", ".raw") for k, v in known.items()}
            rows = labels_tool.run_labels("PXD000001", [sheet, summary, evidence], known)
        got = {(r["data_file"], r["column"]): r["value"] for r in rows}
        self.assertEqual(got[("PP_2.raw", "Condition")], "Poly I:C_NSCs")
        self.assertEqual(got[("TP_3.raw", "Biological Replicate")], "3")
        # The summary repeats the design labels (dropped as a duplicate) and
        # its number columns are statistics; the result table's Sequence
        # column varies within a run.
        columns = {r["column"] for r in rows}
        self.assertNotIn("MS", columns)
        self.assertNotIn("Peaks [%]", columns)
        self.assertNotIn("Sequence", columns)
        self.assertEqual({r["source_file"] for r in rows if r["value"] == "Saline_NSCs"}, {"design.tsv"})
        self.assertEqual(got[("TP_2.raw", "Experiment")], "E2")

    def test_run_labels_wrapped_and_companion_runs(self):
        labels_tool = load("run_labels")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "meta.tsv"
            path.write_text("sample_id\tsample\nrun_1\tWT\nrun_2\tKO\nrun_3\tWT\nsc_1.wiff\tWT\n")
            known = {f"run_{i}.d.zip": f"run_{i}.d.zip" for i in (1, 2, 3)}
            known.update({f"run_{i}.d": f"run_{i}.d" for i in (1, 2, 3)})  # archive members
            known["sc_1.wiff.scan"] = "sc_1.wiff.scan"
            rows = labels_tool.run_labels("PXD000001", [path], known)
        got = {r["data_file"]: r["value"] for r in rows}
        self.assertEqual(got, {"run_1.d.zip": "WT", "run_2.d.zip": "KO", "run_3.d.zip": "WT", "sc_1.wiff.scan": "WT"})

    def test_run_labels_resolve_unique_short_sample_ids(self):
        labels_tool = load("run_labels")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "sample.tsv"
            path.write_text(
                "ID\ttreatment\treplicate\n"
                "sample01\tcontrol\t1\n"
                "sample02\ttreated\t2\n"
                "sample03\tcontrol\t3\n"
            )
            known = {
                "run_sample01.raw": "run_sample01.raw",
                "run_sample02.raw": "run_sample02.raw",
                "run_sample03.raw": "run_sample03.raw",
            }
            rows = labels_tool.run_labels("PXD000001", [path], known)
        got = {(r["data_file"], r["column"]): r["value"] for r in rows}
        self.assertEqual(got[("run_sample01.raw", "treatment")], "control")
        self.assertEqual(got[("run_sample02.raw", "replicate")], "2")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "ambiguous.tsv"
            path.write_text("ID\ttreatment\nsample01\tcontrol\n")
            known = {
                "left_sample01.raw": "left_sample01.raw",
                "right_sample01.raw": "right_sample01.raw",
            }
            self.assertEqual(labels_tool.run_labels("PXD000001", [path], known), [])

    def test_xlsx_merged_organism_cells_fill_rows(self):
        data = xlsx_bytes(
            [["File Name", "Organism"], ["a.raw", "Ecoli"], ["b.raw", ""], ["c.raw", "Bsubtilis"]],
            ["B2:B3"],
        )
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "map.xlsx"
            path.write_bytes(data)
            known = {"a.raw": "a.raw", "b.raw": "b.raw", "c.raw": "c.raw"}
            out, conflicts = ROWS.extract("PXD000001", [path], known)
        self.assertEqual(conflicts, [])
        self.assertEqual(
            [(r["data_file"], r["value"], r["source_sheet"]) for r in out],
            [("a.raw", "Ecoli", "Fig 1"), ("b.raw", "Ecoli", "Fig 1"), ("c.raw", "Bsubtilis", "Fig 1")],
        )

    def test_conflicting_values_are_dropped_and_unknown_files_ignored(self):
        with tempfile.TemporaryDirectory() as tmp:
            one = Path(tmp) / "one.tsv"
            two = Path(tmp) / "two.csv"
            one.write_text("raw file\torganism\na.raw\tEcoli\nzzz.raw\tEcoli\nb.raw\tHuman\n")
            two.write_text("file name,species\nA.RAW,Bsubtilis\nb.raw,Human\n")
            out, conflicts = ROWS.extract("PXD000001", [one, two], {"a.raw": "a.raw", "b.raw": "b.raw"})
        self.assertEqual([(r["data_file"], r["value"]) for r in out], [("b.raw", "Human")])
        self.assertEqual(len(conflicts), 1)
        self.assertIn("a.raw", conflicts[0])

    def test_series_rows_keep_range_and_archive_for_generator(self):
        with tempfile.TemporaryDirectory() as tmp:
            table = Path(tmp) / "overview.tsv"
            table.write_text(
                "File raw\tRaw file name\tRaw file name replicates >3\tLabel\tScan mode\tInstrument\tTarget\n"
                "sc_raw.zip\trun_01_S1_1.d\t05_S5_5.d\tdimethyl_0_4_8\tdia-PASEF (Table S8)\ttimsTOF SCP\tsingle cell\n"
                "other.zip\tsolo.raw\t-\tdimethyl_0\tDDA\tOrbitrap\t-\n"
            )
            known = {"sc_raw.zip": "sc_raw.zip", "other.zip": "other.zip"}
            out, conflicts = ROWS.extract("PXD000001", [table], known)
        self.assertEqual(conflicts, [])
        series = [r for r in out if r["range_end"]]
        self.assertEqual(
            sorted((r["field"], r["value"]) for r in series),
            [
                ("instrument", "timsTOF SCP"),
                ("label_channels", "dimethyl_0_4_8"),
                ("proteomics_data_acquisition_method", "dia-PASEF (Table S8)"),
                ("target_sample", "single cell"),
            ],
        )
        self.assertTrue(all(r["archive_file"] == "sc_raw.zip" and r["range_end"] == "05_S5_5.d" for r in series))
        # A single archive-held file is kept for generator-side matching; "-" is blank.
        solo = [r for r in out if r["data_file"] == "solo.raw"]
        self.assertEqual(sorted(r["field"] for r in solo), ["instrument", "label_channels", "proteomics_data_acquisition_method"])

    def test_file_column_by_values_stem_match_and_cellosaurus_join(self):
        with tempfile.TemporaryDirectory() as tmp:
            runs = Path(tmp) / "runs.tsv"
            lines = Path(tmp) / "lines.tsv"
            # No file name header: the column is found by its values, which
            # lack the extension and the case of the inventory names.
            runs.write_text(
                "Automatic_MS_filename\tCell_line\tOffline fraction\n"
                "run_a_1\tHeLa\t1\nrun_a_2\tHeLa\t2\nrun_b_1\tBC-1\t1\n"
            )
            lines.write_text("model\tCell_line\tIdentifier\nX1\tHeLa\tCVCL_0030\nX2\tBC-1\tCVCL_1079\n")
            known = {f"run_{n}.raw": f"RUN_{n}.raw" for n in ("a_1", "a_2", "b_1")}
            out, conflicts = ROWS.extract("PXD000001", [runs, lines], known)
        self.assertEqual(conflicts, [])
        got = {(r["data_file"], r["field"]): r["value"] for r in out}
        self.assertEqual(got[("RUN_a_2.raw", "cell_line")], "HeLa")
        self.assertEqual(got[("RUN_a_2.raw", "fraction_identifier")], "2")
        self.assertEqual(got[("RUN_b_1.raw", "cellosaurus_accession")], "CVCL_1079")

    def test_sibling_search_names_give_balanced_technical_replicates(self):
        known = {
            "Fusion_111.raw": "Fusion_111.raw",
            "Fusion_112.raw": "Fusion_112.raw",
            "Fusion_115.raw": "Fusion_115.raw",
            "Fusion_116.raw": "Fusion_116.raw",
            "search_111.msf": "search_111.msf",
            "search_112.msf": "search_112.msf",
            "search_115.msf": "search_115.msf",
            "search_116.msf": "search_116.msf",
        }
        # The sibling names contain the raw stem and a bounded inj token.
        known.update({
            "2950-inj1_Ecoli_Fusion_111.msf": "2950-inj1_Ecoli_Fusion_111.msf",
            "2950-inj2_Ecoli_Fusion_112.msf": "2950-inj2_Ecoli_Fusion_112.msf",
            "2950-inj1_Ecoli_Fusion_115.msf": "2950-inj1_Ecoli_Fusion_115.msf",
            "2950-inj2_Ecoli_Fusion_116.msf": "2950-inj2_Ecoli_Fusion_116.msf",
        })
        out = ROWS.sibling_technical_replicates(known)
        self.assertEqual(
            out,
            {
                "Fusion_111.raw": "1", "Fusion_112.raw": "2",
                "Fusion_115.raw": "1", "Fusion_116.raw": "2",
            },
        )
        unsafe = dict(known)
        unsafe["2950-inj1_Ecoli_Fusion_111.msf"] = "2950-inj2ul_Ecoli_Fusion_111.msf"
        self.assertEqual(ROWS.sibling_technical_replicates(unsafe), {})

    def test_sibling_search_names_reject_conflicts_and_ambiguity(self):
        known = {
            "Fusion_111.raw": "Fusion_111.raw",
            "Fusion_112.raw": "Fusion_112.raw",
            "inj1_Fusion_111.msf": "inj1_Fusion_111.msf",
            "inj2_Fusion_112.msf": "inj2_Fusion_112.msf",
            "inj2_Fusion_111_Fusion_112.msf": "inj2_Fusion_111_Fusion_112.msf",
        }
        self.assertEqual(ROWS.sibling_technical_replicates(known), {})
        known.pop("inj2_Fusion_111_Fusion_112.msf")
        known.pop("inj1_Fusion_111.msf")
        known["inj1_inj2_Fusion_111.msf"] = "inj1_inj2_Fusion_111.msf"
        self.assertEqual(ROWS.sibling_technical_replicates(known), {})

    def test_stem_index_keeps_modified_stems_and_safe_aliases(self):
        modified = {"run_01.c.mzXML": "run_01.c.mzXML"}
        stems = ROWS.stem_index(modified)
        self.assertEqual(stems["run_01.c"], "run_01.c.mzXML")
        self.assertEqual(stems["run_01"], "run_01.c.mzXML")
        exact = dict(modified)
        exact["run_01.mzXML"] = "run_01.mzXML"
        stems = ROWS.stem_index(exact)
        self.assertEqual(stems["run_01"], "run_01.mzXML")

    def test_condition_fraction_suffixes_are_ordinal_and_centroid_stems_resolve(self):
        with tempfile.TemporaryDirectory() as tmp:
            table = Path(tmp) / "annotation.tsv"
            table.write_text(
                "MS_ID\tID\tCondition\tMethod\n"
                "run_01\tA\tphase-separated_Bik1_rep_1_fraction_A\tSEC\n"
                "run_02\tB\tphase-separated_Bik1_rep_1_fraction_B\tSEC\n"
                "run_03\tC\tphase-separated_Bik1_rep_1_fraction_C\tSEC\n"
                "run_04\tDE\tphase-separated_Bik1_rep_1_fraction_DE\tSEC\n"
                "run_05\tA\tphase-separated_Bik1_rep_2_fraction_A\tSEC\n"
                "run_06\tB\tphase-separated_Bik1_rep_2_fraction_B\tSEC\n"
                "run_07\tC\tphase-separated_Bik1_rep_2_fraction_C\tSEC\n"
                "run_08\tDE\tphase-separated_Bik1_rep_2_fraction_DE\tSEC\n"
            )
            known = {f"run_{i:02d}.c.mzXML": f"run_{i:02d}.c.mzXML" for i in range(1, 9)}
            out, conflicts = ROWS.extract("PXD000001", [table], known)
        self.assertEqual(conflicts, [])
        self.assertEqual(
            {r["data_file"]: r["value"] for r in out if r["field"] == "fraction_identifier"},
            {f"run_{i:02d}.c.mzXML": str((i - 1) % 4 + 1) for i in range(1, 9)},
        )

    def test_embedded_fraction_survives_constant_explicit_fraction_column(self):
        with tempfile.TemporaryDirectory() as tmp:
            table = Path(tmp) / "annotation.csv"
            table.write_text(
                "File,Condition,Fraction\n"
                "run_01.c,group_1_fraction_A,1\n"
                "run_02.c,group_1_fraction_B,1\n"
                "run_03.c,group_2_fraction_A,1\n"
                "run_04.c,group_2_fraction_B,1\n"
            )
            known = {f"run_{i:02d}.c.mzXML": f"run_{i:02d}.c.mzXML" for i in range(1, 5)}
            out, conflicts = ROWS.extract("PXD000001", [table], known)
        self.assertEqual(conflicts, [])
        self.assertEqual(
            {r["data_file"]: r["value"] for r in out if r["field"] == "fraction_identifier"},
            {f"run_{i:02d}.c.mzXML": str((i - 1) % 2 + 1) for i in range(1, 5)},
        )

    def test_cleavage_aliases_and_thermolysin_are_ontology_terms(self):
        self.assertEqual(
            SEARCH.enzyme_value(["Non-specific"], ""),
            "NT=unspecific cleavage;AC=MS:1001956",
        )
        self.assertEqual(
            SEARCH.enzyme_value(["Thermolysin"], ""),
            "NT=Thermolysin;AC=MS:1003979",
        )

    def test_chymotrypsin_does_not_match_trypsin_fallback(self):
        self.assertEqual(
            SEARCH.enzyme_value(["Chymotrypsin"], ""),
            "NT=Chymotrypsin;AC=MS:1001306",
        )

    def test_diann_trypsin_rule_gives_cleavage_agent_for_acquisitions(self):
        with tempfile.TemporaryDirectory() as tmp:
            params = Path(tmp) / "params.tsv"
            params.write_text("Step\tCommand\nStep 1\tdiann --f x --cut K*,R* --missed-cleavages 1\n")
            known = {"a.wiff": "a.wiff", "all.zip": "all.zip"}
            out, _ = ROWS.extract("PXD000001", [params], known)
        self.assertEqual(
            [(r["data_file"], r["field"], r["value"]) for r in out],
            [("a.wiff", "search_cleavage_agent", "NT=Trypsin;AC=MS:1001251")],
        )

    def test_search_result_tables_are_not_run_tables(self):
        with tempfile.TemporaryDirectory() as tmp:
            peptides = Path(tmp) / "peptides.csv"
            lines = ["Source File,Fraction,Peptide"]
            lines += [f"a.raw,31,PEP{i}" for i in range(50)] + [f"b.raw,32,PEP{i}" for i in range(50)]
            peptides.write_text("\n".join(lines) + "\n")
            runs = Path(tmp) / "runs.csv"
            runs.write_text("File name,Fraction\na.raw,1\nb.raw,2\n")
            summary = Path(tmp) / "summary.txt"
            summary.write_text("Raw file\tFraction\tMS/MS\tMS/MS Identified\na\t2\t9\t5\nb\t2\t9\t5\n")
            known = {"a.raw": "a.raw", "b.raw": "b.raw"}
            self.assertEqual(ROWS.extract("PXD000001", [peptides], known)[0], [])
            self.assertEqual(ROWS.extract("PXD000001", [summary], known)[0], [])
            groups = Path(tmp) / "experimentalDesignTemplate.txt"
            groups.write_text("Name\tFraction\tExperiment\na\t1\tctrl\nb\t3\ttreated\n")
            self.assertEqual(ROWS.extract("PXD000001", [groups], known)[0], [])
            out, _ = ROWS.extract("PXD000001", [runs], known)
        self.assertEqual([(r["data_file"], r["value"]) for r in out], [("a.raw", "1"), ("b.raw", "2")])

    def test_sdrf_style_table_gives_technical_replicate(self):
        with tempfile.TemporaryDirectory() as tmp:
            sdrf = Path(tmp) / "design.tsv"
            sdrf.write_text(
                "source name\tcomment[technical replicate]\tcomment[fraction identifier]\tcomment[data file]\n"
                "s1\t1\t1\ta.raw\ns1\t2\t2\tb.raw\ns2\t1\t1\tc.raw\n"
            )
            out, _ = ROWS.extract(
                "PXD000001", [sdrf], {"a.raw": "a.raw", "b.raw": "b.raw", "c.raw": "c.raw"}
            )
        # Different fractions are retained for one source, while one value is
        # omitted when it is not a search setting.
        self.assertEqual(
            [(r["data_file"], r["field"], r["value"]) for r in out],
            [
                ("a.raw", "fraction_identifier", "1"),
                ("a.raw", "technical_replicate", "1"),
                ("b.raw", "fraction_identifier", "2"),
                ("b.raw", "technical_replicate", "2"),
                ("c.raw", "fraction_identifier", "1"),
                ("c.raw", "technical_replicate", "1"),
            ],
        )

    def test_listed_cell_lines_use_the_match_for_each_suffix(self):
        project = {
            "projectDescription": (
                "H3255, PC9 and H1975 cell lines were controls, whereas "
                "H3255, 11-18 and PC9 cell lines were treated."
            )
        }
        dictionary = {DEPOSITOR.name_key(n) for n in ("H3255", "PC9", "H1975")}
        self.assertEqual(DEPOSITOR.listed_cell_lines(project, dictionary), ["11-18"])

    def test_listed_cell_line_files_match_extension_only_and_boundaries(self):
        project = {"projectDescription": "Sites in H3255, 11-18,PC9, and H1975 cell lines were quantified."}
        known = {
            "11-18.raw": "11-18.raw",
            "11-18_run1.raw": "11-18_run1.raw",
            "11-180.raw": "11-180.raw",
        }
        with tempfile.TemporaryDirectory() as tmp, patch.object(
            DEPOSITOR, "cellosaurus_accession", return_value=("CVCL_1234", "ok")
        ):
            count, status = DEPOSITOR.write_listed_cell_lines("PXD000001", project, known, Path(tmp))
            rows = list(
                csv.DictReader(
                    (Path(tmp) / "PXD000001.listed_cell_line.row_metadata.tsv").read_text().splitlines(),
                    delimiter="\t",
                )
            )
        self.assertEqual((count, status), (2, "ok"))
        self.assertEqual(sorted({row["data_file"] for row in rows}), ["11-18.raw", "11-18_run1.raw"])

    def test_no_match_does_not_discard_valid_cell_line_rows(self):
        project = {"projectDescription": "H3255, 11-18 and mystery cell lines were quantified."}
        known = {"11-18.raw": "11-18.raw", "mystery.raw": "mystery.raw"}
        with tempfile.TemporaryDirectory() as tmp, patch.object(
            DEPOSITOR,
            "cellosaurus_accession",
            side_effect=[("CVCL_1234", "ok"), (None, "no_match")],
        ):
            count, status = DEPOSITOR.write_listed_cell_lines("PXD000001", project, known, Path(tmp))
            rows = list(
                csv.DictReader(
                    (Path(tmp) / "PXD000001.listed_cell_line.row_metadata.tsv").read_text().splitlines(),
                    delimiter="\t",
                )
            )
        self.assertEqual((count, status), (1, "ok"))
        self.assertEqual({row["data_file"] for row in rows}, {"11-18.raw"})

    def test_failed_cellosaurus_refresh_preserves_existing_metadata(self):
        project = {"projectDescription": "Sites in H3255, 11-18,PC9, and H1975 cell lines were quantified."}
        known = {"11-18.raw": "11-18.raw"}
        with tempfile.TemporaryDirectory() as tmp, patch.object(
            DEPOSITOR, "cellosaurus_accession", return_value=(None, "error:Timeout")
        ):
            out = Path(tmp) / "PXD000001.listed_cell_line.row_metadata.tsv"
            out.write_text("old metadata\n")
            result = DEPOSITOR.write_listed_cell_lines("PXD000001", project, known, Path(tmp))
            self.assertEqual(result, (None, "lookup_failed:11-18:error:Timeout"))
            self.assertEqual(out.read_text(), "old metadata\n")

    def test_reuse_does_not_repeat_cellosaurus_lookup(self):
        project = {"projectDescription": "H3255, 11-18 and mystery cell lines were quantified."}
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "root"
            snapshot = Path(tmp) / "snapshot"
            (snapshot / "projects").mkdir(parents=True)
            (snapshot / "files").mkdir()
            (snapshot / "projects" / "PXD000001.json").write_text(json.dumps(project))
            (snapshot / "files" / "PXD000001.json").write_text(json.dumps([{"fileName": "11-18.raw"}]))
            acc_dir = root / "PXD000001"
            sources = acc_dir / "sources"
            sources.mkdir(parents=True)
            (sources / "manifest.tsv").write_text("url\tfile\tbytes\tstatus\n")
            listed = acc_dir / "PXD000001.listed_cell_line.row_metadata.tsv"
            row = {field: "" for field in ROWS.FIELDS}
            row.update({"data_file": "11-18.raw", "field": "cell_line", "value": "11-18"})
            with listed.open("w", newline="", encoding="utf-8") as handle:
                writer = csv.DictWriter(handle, fieldnames=ROWS.FIELDS, delimiter="\t", lineterminator="\n")
                writer.writeheader()
                writer.writerow(row)
            args = SimpleNamespace(reuse=True, max_table_mb=1)
            with patch.object(DEPOSITOR, "write_referenced_protocol", return_value="none"), patch.object(
                DEPOSITOR, "write_listed_cell_lines", side_effect=AssertionError("lookup repeated")
            ), patch.object(DEPOSITOR, "extract_accession", return_value={}) as extract:
                result = DEPOSITOR.fetch_accession("PXD000001", snapshot, root, args)
        self.assertEqual(result["listed_cell_line_files"], 1)
        self.assertEqual(result["listed_cell_line_status"], "reused")
        extract.assert_called_once()

    def test_listed_cell_lines_outside_the_dictionary(self):
        project = {"projectDescription": "Sites in H3255, 11-18,PC9, and H1975 cell lines were quantified."}
        dictionary = {DEPOSITOR.name_key(n) for n in ("NCI-H3255", "H3255", "PC-9", "PC9", "NCI-H1975", "H1975")}
        self.assertEqual(DEPOSITOR.listed_cell_lines(project, dictionary), ["11-18"])
        # A list without a dictionary cell line gives nothing.
        other = {"projectDescription": "Tissues from liver, kidney and heart cells."}
        self.assertEqual(DEPOSITOR.listed_cell_lines(other, dictionary), [])

    def test_separator_alias_rejects_ambiguous_omitted_candidate(self):
        known = {
            "QE1_MS.451.raw": "QE1_MS.451.raw",
            "QE1_MS-451.raw": "QE1_MS-451.raw",
        }
        stems = ROWS.stem_index(known)
        self.assertIsNone(ROWS.resolve("QE1_MS_451", known, stems))

    def test_range_values_are_normalized_and_project_filters_include_ranges(self):
        with tempfile.TemporaryDirectory() as tmp:
            table = Path(tmp) / "overview.tsv"
            table.write_text(
                "File raw\tRaw file name\tRaw file name replicates >3\tEnzyme\tSex\n"
                "a.zip\ta.raw\tb.raw\tTrypsin\tmale\n"
                "c.zip\tc.raw\td.raw\tLys-C\tfemale\n"
            )
            known = {name: name for name in ("a.zip", "c.zip")}
            out, conflicts = ROWS.extract("PXD000001", [table], known)
        self.assertEqual(conflicts, [])
        self.assertEqual(
            {(row["data_file"], row["field"], row["value"]) for row in out},
            {
                ("a.raw", "cleavage_agent", "NT=Trypsin;AC=MS:1001251"),
                ("a.raw", "sex", "male"),
                ("c.raw", "cleavage_agent", "NT=Lys-C;AC=MS:1001309"),
                ("c.raw", "sex", "female"),
            },
        )

MQPAR = """<?xml version="1.0"?>
<MaxQuantParams>
  <filePaths><string>D:\\runs\\a.raw</string><string>D:\\runs\\b.raw</string></filePaths>
  <paramGroupIndices><int>0</int><int>1</int></paramGroupIndices>
  <fixedModifications><string>Carbamidomethyl (C)</string><string>TMT10plex (K)</string></fixedModifications>
  <parameterGroups>
    <parameterGroup>
      <variableModifications><string>Oxidation (M)</string><string>Acetyl (Protein N-term)</string></variableModifications>
      <labelMods><string>Arg10;Lys8</string></labelMods>
    </parameterGroup>
    <parameterGroup>
      <variableModifications><string>Phospho (STY)</string><string>Unknown thing (X)</string></variableModifications>
    </parameterGroup>
  </parameterGroups>
</MaxQuantParams>
"""

class PublicationContentTest(unittest.TestCase):

    @unittest.skipIf(STAGE03 is None, "requests is not installed")
    def test_publication_pdf_failure_falls_back_to_xml(self):
        row = {"pdf_status": "downloaded", "pdf_path": "paper.pdf", "publication_status": "publication_found"}
        pdf = {"publication_content_text_path": "", "publication_content_chars": "", "publication_content_error": "no backend", "publication_content_trace": "[]"}
        with tempfile.TemporaryDirectory() as tmp, patch.object(STAGE03, "pdf_content_result", return_value=pdf), patch.object(STAGE03, "resolve_pmcid", return_value=("PMC1", [])), patch.object(STAGE03, "download_fulltext_xml", return_value=(b"xml", "xml", "")), patch.object(STAGE03, "jats_xml_to_text", return_value=("method " * 200, {})), patch.object(STAGE03, "download_pmc_html") as html:
            result = STAGE03.resolve_content(row, content_dir=Path(tmp), user_agent="test", timeout=1, contact_email="", force=True)
        self.assertEqual(result["publication_content_kind"], "fulltext_xml")
        html.assert_not_called()

    @unittest.skipIf(STAGE03 is None, "requests is not installed")
    def test_publication_pdf_failure_is_returned_when_full_text_fails(self):
        row = {"pdf_status": "downloaded", "pdf_path": "paper.pdf", "publication_status": "publication_found"}
        pdf = {"publication_content_text_path": "", "publication_content_chars": "", "publication_content_error": "no backend", "publication_content_trace": "[]"}
        with tempfile.TemporaryDirectory() as tmp, patch.object(STAGE03, "pdf_content_result", return_value=pdf), patch.object(STAGE03, "resolve_pmcid", return_value=("PMC1", [])), patch.object(STAGE03, "download_fulltext_xml", return_value=(None, "xml", "xml failed")), patch.object(STAGE03, "download_pmc_html", return_value=(None, "html", "html failed")):
            result = STAGE03.resolve_content(row, content_dir=Path(tmp), user_agent="test", timeout=1, contact_email="", force=True)
        self.assertEqual(result["publication_content_status"], "unavailable")
        self.assertIn("no backend", result["publication_content_error"])


class SearchParametersTest(unittest.TestCase):
    def test_archive_report_maps_explicit_fasta_to_cli_range(self):
        organisms = [("Homo sapiens", "human", "9606"), ("Mus musculus", "mouse", "10090")]
        text = "Mouse_UP000000589_Uniprot2020.fasta\nCLi79-98"
        self.assertEqual(SEARCH.archive_report_organism(text, organisms), "Mus musculus")
        self.assertEqual(SEARCH.archive_report_cli_ids(text), set(range(79, 99)))

    def test_archive_report_mixed_fasta_fails_closed(self):
        organisms = [("Homo sapiens", "human", "9606"), ("Mus musculus", "mouse", "10090")]
        text = "human_UP000005640.fasta mouse_UP000000589.fasta CLi44-78"
        self.assertIsNone(SEARCH.archive_report_organism(text, organisms))

    def test_fasta_organism_taxid_and_common_name(self):
        organisms = SEARCH.declared_organisms
        self.assertEqual(
            SEARCH.fasta_organism("Maus_UP000000589_10090.fasta", [("Mus musculus", "mouse", "10090")]),
            "Mus musculus",
        )
        self.assertEqual(
            SEARCH.fasta_organism("Human_fasta_reviewed.fasta", [("Homo sapiens", "human", "9606")]),
            "Homo sapiens",
        )

    def test_ambiguous_fasta_match_fails_closed(self):
        self.assertIsNone(SEARCH.fasta_organism("human_mouse.fasta", [("Homo sapiens", "human", "9606"), ("Mus musculus", "mouse", "10090")]))

    def test_no_enzyme_aliases_are_unspecific(self):
        for name in ("no-enzyme", "nonspecific", "non-specific", "unspecific", "no enzyme", "No_enzyme"):
            self.assertEqual(SEARCH.enzyme_value([name], ""), SEARCH.UNSPECIFIC)

    def test_organism_rows_conflict_across_search_archives(self):
        summary = "Raw file\tFixed modifications\tVariable modifications\na\t\t\n"
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = root / "files.json"
            files.write_text('[{"fileName":"a.raw"}]')
            (root / "projects").mkdir()
            (root / "projects" / "PXD000001.json").write_text(json.dumps({"organisms": [
                {"name": "Homo sapiens (human)", "accession": "NEWT:9606"},
                {"name": "Mus musculus (mouse)", "accession": "NEWT:10090"},
            ]}))
            src = root / "PXD000001" / "sources"
            src.mkdir(parents=True)
            mqpar = lambda fasta: f"<MaxQuantParams><filePaths><string>C:\\\\a.raw</string></filePaths><fastaFilePath>{fasta}</fastaFilePath><parameterGroups><parameterGroup><fixedModifications><string>Oxidation (M)</string></fixedModifications></parameterGroup></parameterGroups></MaxQuantParams>"
            (src / "a_mqpar.xml").write_text(mqpar("Human_fasta.fasta"))
            (src / "b_mqpar.xml").write_text(mqpar("Mouse_fasta.fasta"))
            (src / "search_manifest.tsv").write_text("url\tmember\tfile\tstatus\nu1\t\ta_mqpar.xml\tok\nu2\t\tb_mqpar.xml\tok\n")
            SEARCH.extract_accession("PXD000001", files, root / "PXD000001")
            rows = list(csv.DictReader((root / "PXD000001" / "PXD000001.search_params.row_metadata.tsv").read_text().splitlines(), delimiter="\t"))
        self.assertFalse([r for r in rows if r["field"] == "organism"])

    def test_parameters_pair_with_their_own_summary_in_one_archive(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = root / "files.json"
            files.write_text(json.dumps([{"fileName": n} for n in ("H_01.raw", "A_01.raw", "A_02.raw")]))
            (root / "projects").mkdir()
            (root / "projects" / "PXD000001.json").write_text(json.dumps({"organisms": [
                {"name": "Homo sapiens (human)", "accession": "NEWT:9606"},
                {"name": "Arabidopsis thaliana (mouse-ear cress)", "accession": "NEWT:3702"},
            ]}))
            src = root / "PXD000001" / "sources"
            src.mkdir(parents=True)
            params = lambda fasta: f"Parameter\tValue\nFasta file\tF:\\Proteomes\\{fasta}\n"
            summary = lambda stems: "Raw file\tExperiment\n" + "".join(f"{s}\tE\n" for s in stems)
            (src / "s_0_H_parameters.txt").write_text(params("UP000005640_9606-Homo sapiens.fasta"))
            (src / "s_1_H_summary.txt").write_text(summary(["H_01"]))
            (src / "s_2_A_parameters.txt").write_text(params("UP000006548_3702-Arabidopsis thaliana.fasta"))
            (src / "s_3_A_summary.txt").write_text(summary(["A_01", "A_02"]))
            (src / "search_manifest.tsv").write_text(
                "url\tmember\tfile\tstatus\n"
                "u\tResults/H_parameters.txt\ts_0_H_parameters.txt\tok\n"
                "u\tResults/H_summary.txt\ts_1_H_summary.txt\tok\n"
                "u\tResults/A_parameters.txt\ts_2_A_parameters.txt\tok\n"
                "u\tResults/A_summary.txt\ts_3_A_summary.txt\tok\n"
            )
            SEARCH.extract_accession("PXD000001", files, root / "PXD000001")
            rows = list(csv.DictReader((root / "PXD000001" / "PXD000001.search_params.row_metadata.tsv").read_text().splitlines(), delimiter="\t"))
        organism = {r["data_file"]: r["value"] for r in rows if r["field"] == "organism"}
        self.assertEqual(organism, {"H_01.raw": "Homo sapiens", "A_01.raw": "Arabidopsis thaliana", "A_02.raw": "Arabidopsis thaliana"})

    def test_unsearched_run_takes_uniform_file_family_organism(self):
        human = [f"{i}_1" for i in range(1, 11)]
        mouse = [f"T{i:02d}_1" for i in range(1, 11)]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = root / "files.json"
            names = human + mouse + ["9_2_highB", "X1_1"]
            files.write_text(json.dumps([{"fileName": f"{n}.raw"} for n in names]))
            (root / "projects").mkdir()
            (root / "projects" / "PXD000001.json").write_text(json.dumps({"organisms": [
                {"name": "Homo sapiens (human)", "accession": "NEWT:9606"},
                {"name": "Mus musculus (mouse)", "accession": "NEWT:10090"},
            ]}))
            src = root / "PXD000001" / "sources"
            src.mkdir(parents=True)
            mqpar = lambda fasta, stems: (
                "<MaxQuantParams><filePaths>" + "".join(f"<string>C:\\{s}.raw</string>" for s in stems)
                + f"</filePaths><fastaFilePath>{fasta}</fastaFilePath><parameterGroups><parameterGroup><fixedModifications><string>Oxidation (M)</string></fixedModifications></parameterGroup></parameterGroups></MaxQuantParams>"
            )
            (src / "a_mqpar.xml").write_text(mqpar("Human_fasta.fasta", human))
            (src / "b_mqpar.xml").write_text(mqpar("Mouse_fasta.fasta", mouse))
            (src / "search_manifest.tsv").write_text("url\tmember\tfile\tstatus\nu1\t\ta_mqpar.xml\tok\nu2\t\tb_mqpar.xml\tok\n")
            SEARCH.extract_accession("PXD000001", files, root / "PXD000001")
            rows = list(csv.DictReader((root / "PXD000001" / "PXD000001.search_params.row_metadata.tsv").read_text().splitlines(), delimiter="\t"))
        organism = {r["data_file"]: r["value"] for r in rows if r["field"] == "organism"}
        self.assertEqual(organism["9_2_highB.raw"], "Homo sapiens")
        self.assertEqual(organism["T05_1.raw"], "Mus musculus")
        self.assertNotIn("X1_1.raw", organism)  # family `X#` has no searched file

    def test_maxquant_names_become_sdrf_terms(self):
        unimod = SEARCH.unimod_table()
        self.assertEqual(
            SEARCH.sdrf_term("Acetyl (Protein N-term)", False, unimod),
            "NT=Acetyl;AC=UNIMOD:1;PP=Protein N-term;MT=Variable",
        )
        self.assertEqual(SEARCH.sdrf_term("Phospho (STY)", False, unimod), "NT=Phospho;AC=UNIMOD:21;TA=S,T,Y;MT=Variable")
        self.assertEqual(SEARCH.sdrf_term("Deamidation (NQ)", False, unimod), "NT=Deamidated;AC=UNIMOD:7;TA=N,Q;MT=Variable")
        self.assertEqual(
            SEARCH.sdrf_term("Gln->pyro-Glu", False, unimod),
            "NT=Gln->pyro-Glu;AC=UNIMOD:28;TA=Q;PP=Any N-term;MT=Variable",
        )
        self.assertIsNone(SEARCH.sdrf_term("Unknown thing (X)", False, unimod))

    def test_summary_with_empty_paired_fixed_modifications_uses_variable_terms(self):
        summary = "Raw file\tVariable modifications\na\tOxidation (M)\n"
        self.assertEqual(SEARCH.parse_summary(summary, SEARCH.unimod_table(), ""), {"a": "NT=Oxidation;AC=UNIMOD:35;TA=M;MT=Variable"})

    def test_summary_without_fixed_column_uses_paired_parameters_value(self):
        summary = "Raw file\tVariable modifications\na\tOxidation (M)\n"
        self.assertEqual(
            SEARCH.parse_summary(summary, SEARCH.unimod_table(), "Carbamidomethyl (C)"),
            {"a": "NT=Carbamidomethyl;AC=UNIMOD:4;TA=C;MT=Fixed | NT=Oxidation;AC=UNIMOD:35;TA=M;MT=Variable"},
        )

    def test_mqpar_groups_and_summary_rows(self):
        unimod = SEARCH.unimod_table()
        groups = SEARCH.parse_mqpar(MQPAR, unimod)
        self.assertEqual(
            groups["a"],
            "NT=Carbamidomethyl;AC=UNIMOD:4;TA=C;MT=Fixed | NT=Acetyl;AC=UNIMOD:1;PP=Protein N-term;MT=Variable"
            " | NT=Oxidation;AC=UNIMOD:35;TA=M;MT=Variable",
        )
        # Labels (TMT10plex, SILAC labelMods) are not modifications here.
        self.assertNotIn("TMT", groups["a"])
        # One set gives one string, in any input order.
        names = ["Oxidation (M)", "Acetyl (Protein N-term)"]
        self.assertEqual(
            SEARCH.modification_set(["Carbamidomethyl (C)"], names, unimod),
            SEARCH.modification_set(["Carbamidomethyl (C)"], names[::-1], unimod),
        )
        # One name without a Unimod term: no value for the group (fail closed).
        self.assertIsNone(groups["b"])
        summary = (
            "Raw file\tFixed modifications\tVariable modifications\tMS/MS\n"
            "a\tCarbamidomethyl (C)\tOxidation (M)\t9\nTotal\t\t\t9\n"
        )
        self.assertEqual(
            SEARCH.parse_summary(summary, unimod),
            {"a": "NT=Carbamidomethyl;AC=UNIMOD:4;TA=C;MT=Fixed | NT=Oxidation;AC=UNIMOD:35;TA=M;MT=Variable"},
        )
        # Older summary.txt without a fixed modification column is not used.
        self.assertEqual(SEARCH.parse_summary("Raw file\tVariable modifications\na\tOxidation (M)\n", unimod), {})
        # An empty fixed modification column does not show "no fixed modification".
        empty = "Raw file\tFixed modifications\tVariable modifications\na\t\tOxidation (M)\n"
        self.assertEqual(SEARCH.parse_summary(empty, unimod), {"a": None})

    def test_mqpar_fractions_need_an_experiment_and_the_number_in_the_name(self):
        mqpar = """<MaxQuantParams>
  <filePaths><string>D:\\a_R03_R1.raw</string><string>D:\\b_U01.raw</string>
    <string>D:\\c_F02.raw</string><string>D:\\d_SCX4.raw</string><string>D:\\e_5.raw</string></filePaths>
  <experiments><string>liver</string><string>liver</string><string></string>
    <string>liver</string><string>liver</string></experiments>
  <fractions><short>3</short><short>101</short><short>2</short><short>4</short><short>32767</short></fractions>
</MaxQuantParams>"""
        # c: no experiment.
        self.assertEqual(
            SEARCH.parse_mqpar_fractions(mqpar),
            {"a_r03_r1": "3", "b_u01": "101", "d_scx4": "4", "e_5": "32767"},
        )
        self.assertEqual(SEARCH.parse_mqpar_fractions(MQPAR), {})
        # b: 101 is not in the name. e: 32767 is "no fraction".
        self.assertEqual(
            [SEARCH.named_fraction(f, v) for f, v in SEARCH.parse_mqpar_fractions(mqpar).items()],
            [True, False, True, False],
        )
        # Leading zeros of a long token do not make the match slow.
        self.assertEqual(SEARCH.name_numbers("x_" + "0" * 20000 + "a"), set())
        self.assertEqual(SEARCH.name_numbers("x_000_F007"), {"0", "7"})

    def test_summary_and_experimental_design_fractions(self):
        summary = (
            "Raw file\tExperiment\tFraction\n"
            "run_01\tctrl\t1\nrun_02\ttreated\t02\nrun_03\t\t03\nTotal\t\t\n"
        )
        self.assertEqual(SEARCH.parse_summary_fractions(summary), {"run_01": "1", "run_02": "2"})
        fused = "Raw file\tExperiment\tFraction\nPTSS3801SN13963\tPFA_EXP3_1\t1\nPTSS3801SN13964\tPFA_EXP3_2\t2\n"
        self.assertEqual(
            SEARCH.parse_summary_experiment_fraction_values(fused),
            {"ptss3801sn13963": "1", "ptss3801sn13964": "2"},
        )
        self.assertEqual(
            SEARCH.parse_summary_fraction_values(summary),
            {"run_01": "1", "run_02": "2", "run_03": "3"},
        )
        design = "Name\tFraction\tExperiment\nrun_01\t01\tctrl\nrun_02\t02\ttreated\n"
        self.assertEqual(
            SEARCH.parse_experimental_design_fractions(design),
            {"run_01": "1", "run_02": "2"},
        )
        self.assertEqual(
            SEARCH.parse_mqpar_fraction_values(
                "<MaxQuantParams><filePaths><string>D:\\run_01.raw</string></filePaths>"
                "<fractions><short>1</short></fractions></MaxQuantParams>"
            ),
            {"run_01": "1"},
        )
        self.assertTrue(SEARCH.typo_stem_match("run_sdb3_04", "run_sdb3_043"))
        self.assertFalse(SEARCH.typo_stem_match("run_sdb3_04", "run_sdb3_05"))
        self.assertFalse(SEARCH.typo_stem_match("run_sdb3_04", "other_sdb3_043"))

        mqpar = """<MaxQuantParams>
  <filePaths><string>D:\\s_R03.raw</string><string>D:\\t_R05.raw</string></filePaths>
  <experiments><string>liver</string><string>liver</string></experiments>
  <fractions><short>{}</short><short>5</short></fractions>
</MaxQuantParams>"""
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = root / "files.json"
            files.write_text('[{"fileName": "s_R03.raw"}, {"fileName": "t_R05.raw"}]')
            sources = root / "PXD000001" / "sources"
            sources.mkdir(parents=True)
            (sources / "search_a_mqpar.xml").write_text(mqpar.format(3))
            # The second file gives 4 for s_R03: 4 is not in the name, but the
            # disagreement alone removes the value.
            (sources / "search_b_mqpar.xml").write_text(mqpar.format(4))
            (sources / "search_manifest.tsv").write_text(
                "url\tmember\tfile\tstatus\nu\t\tsearch_a_mqpar.xml\tok\nu\t\tsearch_b_mqpar.xml\tok\n"
            )
            SEARCH.extract_accession("PXD000001", files, root / "PXD000001")
            out = root / "PXD000001" / "PXD000001.search_params.row_metadata.tsv"
            rows = list(csv.DictReader(out.read_text().splitlines(), delimiter="\t"))
        self.assertEqual([(r["data_file"], r["value"]) for r in rows], [("t_R05.raw", "5")])

    def test_parameter_files_inside_a_zip_are_read_by_range(self):
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as zf:
            zf.writestr("combined/txt/summary.txt", "x" * 500)
            zf.writestr("combined/txt/peptides.txt", "y" * 50)
            zf.writestr("mqpar.xml", MQPAR)
            zf.writestr("experimentalDesignTemplate.txt", "Name\tFraction\tExperiment\na\t1\tctrl\n")
        payload = buf.getvalue()
        url = ArchiveMemberListingTest.serve(self, payload)
        members = SEARCH.zip_members(url, len(payload), 1 << 20)
        self.assertEqual(
            [m[0] for m in members],
            ["combined/txt/summary.txt", "mqpar.xml", "experimentalDesignTemplate.txt"],
        )
        name, method, csize, offset = next(m for m in members if m[0] == "mqpar.xml")
        self.assertEqual(SEARCH.read_member(url, method, csize, offset, 1 << 20).decode(), MQPAR)
        # The limit applies to the decompressed data, not only to the declared size.
        with self.assertRaises(ValueError):
            SEARCH.read_member(url, method, csize, offset, 100)

    def test_members_with_one_local_name_are_kept_apart(self):
        payload = zip_bytes({"a/mqpar.xml": MQPAR.encode(), "a_mqpar.xml": b"<other/>"})
        url = ArchiveMemberListingTest.serve(self, payload)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "files").mkdir()
            item = {"fileName": "txt.zip", "fileSizeBytes": len(payload), "publicFileLocations": [{"value": url}]}
            (root / "files" / "PXD000001.json").write_text(json.dumps([item, {"fileName": "a.raw"}]))
            args = argparse.Namespace(max_member_mb=5, max_zips=30, reuse=False)
            result = SEARCH.fetch_accession("PXD000001", root, root / "out", args)
            sources = root / "out" / "PXD000001" / "sources"
            manifest = list(csv.DictReader((sources / "search_manifest.tsv").read_text().splitlines(), delimiter="\t"))
            self.assertEqual(len({r["file"] for r in manifest if r["status"] == "ok"}), 2)
            self.assertIn("<other/>", [p.read_text() for p in SEARCH.manifest_sources(sources)])
        self.assertEqual(result["row_values"], 1)

    def test_hyphenated_lys_c_is_recognized(self):
        self.assertEqual(SEARCH.enzyme_value(["Lys-C"], ""), "NT=Lys-C;AC=MS:1001309")
        self.assertEqual(SEARCH.enzyme_value(["Thermolysin"], ""), "NT=Thermolysin;AC=MS:1003979")
        self.assertEqual(SEARCH.enzyme_value(["Non-specific"], ""), SEARCH.UNSPECIFIC)

    def test_publication_mixed_digest_keeps_both_enzymes(self):
        values = SEARCH.publication_enzyme_values(
            "digested overnight with endoproteinase Lys-C and the following day "
            "with 1 ug of modified trypsin"
        )
        self.assertEqual(values, {"NT=Lys-C;AC=MS:1001309", "NT=Trypsin;AC=MS:1001251"})

    def test_trypsinized_cell_detachment_is_not_digestion(self):
        self.assertEqual(
            SEARCH.publication_enzyme_values("Trypsin-EDTA was used for cell detachment; cells were trypsinized"),
            set(),
        )

    def test_unknown_mixed_protease_does_not_emit_partial_pepsin(self):
        self.assertEqual(SEARCH.publication_enzyme_values("pepsin/FPXIII mixed protease column"), set())

    def test_pepxml_conflicting_summaries_remain_unresolved(self):
        text = (
            '<msms_run_summary base_name="a.raw"><sample_enzyme name="Trypsin" /></msms_run_summary>'
            '<msms_run_summary base_name="a.raw"><sample_enzyme name="Lys-C" /></msms_run_summary>'
        )
        self.assertEqual(SEARCH.parse_pepxml(text), {"a": None})

        trypsin = "NT=Trypsin;AC=MS:1001251"
        # Trypsin/P is a search setting: the sample enzyme is trypsin.
        self.assertEqual(SEARCH.enzyme_value(["Trypsin/P"], "0"), trypsin)
        self.assertEqual(SEARCH.enzyme_value(["LysC", "Trypsin/P"], "Semispecific"), trypsin)
        self.assertEqual(SEARCH.enzyme_value(["GluC"], ""), "NT=glutamyl endopeptidase;AC=MS:1001917")
        self.assertEqual(SEARCH.enzyme_value(["Trypsin/P"], "2"), SEARCH.UNSPECIFIC)
        # Two enzymes without trypsin, an unknown name, an unknown mode: no value.
        self.assertIsNone(SEARCH.enzyme_value(["LysC", "AspN"], "0"))
        self.assertIsNone(SEARCH.enzyme_value(["Trypsin", "MyProtease"], "0"))
        self.assertIsNone(SEARCH.enzyme_value(["Trypsin"], "4"))
        mqpar = MQPAR.replace(
            "<labelMods>", "<enzymes><string>Trypsin/P</string></enzymes><labelMods>"
        ).replace(
            "<variableModifications><string>Phospho",
            "<enzymeMode>2</enzymeMode><variableModifications><string>Phospho",
        )
        self.assertEqual(SEARCH.parse_mqpar_enzymes(mqpar), {"a": trypsin, "b": SEARCH.UNSPECIFIC})
        # No enzyme in a group: no value.
        self.assertEqual(SEARCH.parse_mqpar_enzymes(MQPAR), {"a": None, "b": None})
        summary = "Raw file\tEnzyme\tEnzyme mode\na\tTrypsin/P;LysC\tSpecific\nb\t\tSpecific\nTotal\t\t\n"
        self.assertEqual(SEARCH.parse_summary_enzymes(summary), {"a": trypsin, "b": None})
        self.assertEqual(SEARCH.parse_summary_enzymes("Raw file\tMS/MS\na\t9\n"), {})
        # summary.txt without a Fraction column: MaxQuant ran without fractions.
        design = "Raw file\tExperiment\tEnzyme\na\tliver_1\tTrypsin\nb\t\tTrypsin\nliver_1\t\t\nTotal\t\t\n"
        self.assertEqual(SEARCH.parse_summary_unfractionated(design), {"a"})
        self.assertEqual(SEARCH.parse_summary_unfractionated("Raw file\tExperiment\tFraction\na\tx\t1\n"), set())
        self.assertEqual(SEARCH.parse_summary_unfractionated("Raw file\tEnzyme\na\tTrypsin\n"), set())

    def test_referenced_project_is_the_one_other_accession(self):
        one = {"sampleProcessingProtocol": "Processed as in the project with the ID PXD051640."}
        self.assertEqual(DEPOSITOR.referenced_accession("PXD063623", one), "PXD051640")
        one["dataProcessingProtocol"] = "Search as described in the project PXD025097."
        self.assertEqual(DEPOSITOR.referenced_accession("PXD063623", one), "PXD051640")
        two = {"sampleProcessingProtocol": "Reanalysis of PXD000001 and PXD000002 (this project: PXD063623)."}
        self.assertIsNone(DEPOSITOR.referenced_accession("PXD063623", two))
        with tempfile.TemporaryDirectory() as tmp:
            snapshot = Path(tmp) / "snapshot"
            (snapshot / "projects").mkdir(parents=True)
            (snapshot / "projects" / "PXD051640.json").write_text(
                json.dumps({"sampleProcessingProtocol": "Trypsin digestion.", "dataProcessingProtocol": "DDA."})
            )
            acc_dir = Path(tmp) / "PXD063623"
            self.assertEqual(DEPOSITOR.write_referenced_protocol("PXD063623", one, snapshot, acc_dir), "PXD051640:ok")
            text = (acc_dir / "PXD063623.referenced_protocol.txt").read_text()
        self.assertIn("Sample processing protocol: Trypsin digestion.", text)

    def test_search_modifications_from_mzidentml(self):
        unimod = SEARCH.unimod_table()
        mods = """<ModificationParams>
<SearchModification fixedMod="false" massDelta="15.994915" residues="M">
<cvParam cvRef="UNIMOD" accession="UNIMOD:35" name="Oxidation"/></SearchModification>
<SearchModification fixedMod="false" massDelta="42.010567" residues="."><SpecificityRules>
<cvParam cvRef="PSI-MS" accession="MS:1001189" name="modification specificity peptide N-term"/></SpecificityRules>
<cvParam cvRef="UNIMOD" accession="UNIMOD:1" name="Acetyl"/></SearchModification>
<SearchModification fixedMod="true" massDelta="57.021465" residues="C">
<cvParam cvRef="UNIMOD" accession="UNIMOD:4" name="Carbamidomethyl"/></SearchModification>
</ModificationParams>"""
        protocol = f"<SpectrumIdentificationProtocol id='p'>{mods}</SpectrumIdentificationProtocol>"
        text = f"<MzIdentML><AnalysisProtocolCollection>{protocol}{protocol}</AnalysisProtocolCollection>"
        expected = (
            "NT=Carbamidomethyl;AC=UNIMOD:4;TA=C;MT=Fixed | NT=Acetyl;AC=UNIMOD:1;PP=Any N-term;MT=Variable"
            " | NT=Oxidation;AC=UNIMOD:35;TA=M;MT=Variable"
        )
        self.assertEqual(SEARCH.parse_mzid_modifications(text, unimod), expected)
        # Attribute order varies between writers (accession before cvRef).
        swapped = text.replace('cvRef="UNIMOD" accession="UNIMOD:4" name="Carbamidomethyl"',
                               'accession="UNIMOD:4" cvRef="UNIMOD" name="Carbamidomethyl"')
        self.assertEqual(SEARCH.parse_mzid_modifications(swapped, unimod), expected)
        # Space-separated residues give one target each.
        phospho = text.replace('residues="M">\n<cvParam cvRef="UNIMOD" accession="UNIMOD:35" name="Oxidation"/>',
                               'residues="S T Y">\n<cvParam cvRef="UNIMOD" accession="UNIMOD:21" name="Phospho"/>')
        self.assertIn("NT=Phospho;AC=UNIMOD:21;TA=S,T,Y;MT=Variable", SEARCH.parse_mzid_modifications(phospho, unimod))
        # Protocols with different sets: no value.
        other = protocol.replace('fixedMod="true"', 'fixedMod="false"')
        differ = f"<MzIdentML><AnalysisProtocolCollection>{protocol}{other}</AnalysisProtocolCollection>"
        self.assertIsNone(SEARCH.parse_mzid_modifications(differ, unimod))
        # A modification without a UNIMOD term: no value.
        unknown = text.replace('cvRef="UNIMOD" accession="UNIMOD:4" name="Carbamidomethyl"',
                               'cvRef="PSI-MS" accession="MS:1001460" name="unknown modification"')
        self.assertIsNone(SEARCH.parse_mzid_modifications(unknown, unimod))
        # Observed peptide modifications after the protocol section are not search settings.
        head = "<MzIdentML><SequenceCollection><Peptide><Modification><cvParam cvRef='UNIMOD' accession='UNIMOD:4' name='Carbamidomethyl'/>"
        self.assertIsNone(SEARCH.parse_mzid_modifications(head, unimod))
        # Label modifications are left out.
        tmt = text.replace('accession="UNIMOD:4" name="Carbamidomethyl"', 'accession="UNIMOD:737" name="TMT6plex"')
        self.assertNotIn("TMT", SEARCH.parse_mzid_modifications(tmt, unimod))

    def test_cleavage_agent_from_mzidentml(self):
        head = """<MzIdentML><AnalysisProtocolCollection><SpectrumIdentificationProtocol>
<Enzymes><Enzyme id="e1" semiSpecific="false"><EnzymeName>
<cvParam cvRef="PSI-MS" accession="MS:1001313" name="Trypsin/P"/></EnzymeName></Enzyme></Enzymes>
</SpectrumIdentificationProtocol></AnalysisProtocolCollection>
<DataCollection><Inputs><SpectraData id="s1" location="C:\\data\\run_01.mgf"/>
<SpectraData id="s2" location="file:/x/run_02.raw"/></Inputs>"""
        self.assertEqual(SEARCH.parse_mzid(head), ("NT=Trypsin;AC=MS:1001251", ["run_01", "run_02"]))
        no_enzyme = head.replace('accession="MS:1001313" name="Trypsin/P"', 'accession="MS:1001091" name="NoEnzyme"')
        self.assertEqual(SEARCH.parse_mzid(no_enzyme)[0], SEARCH.UNSPECIFIC)
        # An enzyme without a PSI-MS term or a known name: no value, but the spectra stay.
        unknown = head.replace('<cvParam cvRef="PSI-MS" accession="MS:1001313" name="Trypsin/P"/>', '<userParam name="MyProtease"/>')
        self.assertEqual(SEARCH.parse_mzid(unknown), (None, ["run_01", "run_02"]))
        # Mascot: the name as a user parameter only.
        mascot = head.replace('<cvParam cvRef="PSI-MS" accession="MS:1001313" name="Trypsin/P"/>', '<userParam name="Enzyme" value="Trypsin"/>')
        self.assertEqual(SEARCH.parse_mzid(mascot), ("NT=Trypsin;AC=MS:1001251", ["run_01", "run_02"]))
        bare = head.replace('<cvParam cvRef="PSI-MS" accession="MS:1001313" name="Trypsin/P"/>', '<userParam name="LysC"/>')
        self.assertEqual(SEARCH.parse_mzid(bare)[0], "NT=Lys-C;AC=MS:1001309")
        # COMET: the name only as an attribute of Enzyme, no EnzymeName.
        comet = head.replace('<Enzyme id="e1" semiSpecific="false"><EnzymeName>\n<cvParam cvRef="PSI-MS" accession="MS:1001313" name="Trypsin/P"/></EnzymeName></Enzyme>',
                             '<Enzyme id="ENZ_2" missedCleavages="3" name="Trypsin"><SiteRegexp>(?&lt;=[KR])(?![P])</SiteRegexp></Enzyme>')
        self.assertEqual(SEARCH.parse_mzid(comet)[0], "NT=Trypsin;AC=MS:1001251")
        # Namespace prefixes on the protocol tags.
        prefixed = head.replace("<", "<mzid:").replace("<mzid:/", "</mzid:")
        self.assertEqual(SEARCH.parse_mzid(prefixed)[0], "NT=Trypsin;AC=MS:1001251")
        # Read by range up to the end of Inputs, also from a gz file.
        payload = gzip.compress((head + "<AnalysisData>" + "x" * 5000).encode())
        url = ArchiveMemberListingTest.serve(self, payload)
        self.assertIn(b"</Inputs>", SEARCH.read_mzid_head(url, len(payload), True, 1 << 20))
        # A chunk that inflates to more than 1 MB is read to its end.
        padded = gzip.compress(("<!--" + "x" * (3 << 20) + "-->" + head).encode())
        url = ArchiveMemberListingTest.serve(self, padded)
        self.assertIn(b"</Inputs>", SEARCH.read_mzid_head(url, len(padded), True, 1 << 20))
        # A real PXD037117 result places Inputs well into a large gzip stream.
        # Stop at that boundary instead of inflating the complete mzIdentML
        # past the bounded head limit.
        deep = gzip.compress(("<!--" + "x" * (18 << 20) + "-->" + head + "y" * (20 << 20)).encode())
        url = ArchiveMemberListingTest.serve(self, deep)
        self.assertIn(b"</Inputs>", SEARCH.read_mzid_head(url, len(deep), True, 8 << 20))
        # Deposited metadata can overstate a file size. Retry the final range
        # after refreshing the actual remote size instead of losing the source.
        body = b"x" * ((2 << 20) + (1 << 19))
        calls = []

        def stale_size_fetch(_url, start, length):
            calls.append((start, length))
            if start + length > len(body):
                raise RuntimeError("range read failed HTTP Error 416")
            return body[start:start + length]

        with patch.object(SEARCH.archives, "fetch", side_effect=stale_size_fetch), patch.object(
            SEARCH.archives, "remote_size", return_value=len(body)
        ):
            self.assertEqual(SEARCH.read_mzid_head("stale", len(body) + (1 << 20), False, 4 << 20), body)
        self.assertEqual(calls[-1], (2 << 20, 1 << 19))
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = root / "files.json"
            files.write_text('[{"fileName": "run_01.raw"}, {"fileName": "run_02.raw"}, {"fileName": "run_03.raw"}]')
            sources = root / "PXD000001" / "sources"
            sources.mkdir(parents=True)
            (sources / "search_a.mzid").write_text(head)
            (sources / "search_manifest.tsv").write_text("url\tmember\tfile\tstatus\nu\t\tsearch_a.mzid\tok\n")
            result = SEARCH.extract_accession("PXD000001", files, root / "PXD000001")
            out = root / "PXD000001" / "PXD000001.search_params.row_metadata.tsv"
            rows = list(csv.DictReader(out.read_text().splitlines(), delimiter="\t"))
        # run_03 is not an input of the search. The search gives one enzyme
        # for the project: run_03 gets it too.
        self.assertEqual(
            [(r["data_file"], r["field"], r["value"], r["source_file"]) for r in rows],
            [
                ("run_01.raw", "search_cleavage_agent", "NT=Trypsin;AC=MS:1001251", "search_a.mzid"),
                ("run_02.raw", "search_cleavage_agent", "NT=Trypsin;AC=MS:1001251", "search_a.mzid"),
                ("run_03.raw", "search_cleavage_agent", "NT=Trypsin;AC=MS:1001251", "all search files of the project"),
            ],
        )
        self.assertEqual(result["cleavage_values"], 3)

    def test_explicit_publication_cleavage_fills_unmapped_project_runs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = root / "files.json"
            files.write_text('[{"fileName": "run_01.raw"}, {"fileName": "run_02.raw"}]')
            acc = root / "PXD000001"
            sources = acc / "sources"
            sources.mkdir(parents=True)
            (acc / "PXD000001.supplement.evidence.txt").write_text(
                "Supplementary methods: samples were digested with trypsin before LC-MS/MS."
            )
            (sources / "search_manifest.tsv").write_text(
                "url\tmember\tfile\tstatus\n"
            )
            result = SEARCH.extract_accession("PXD000001", files, acc)
            rows = list(csv.DictReader(
                (acc / "PXD000001.search_params.row_metadata.tsv").read_text().splitlines(),
                delimiter="\t",
            ))
        self.assertEqual(result["cleavage_values"], 2)
        self.assertEqual(
            [(row["data_file"], row["value"]) for row in rows],
            [
                ("run_01.raw", "NT=Trypsin;AC=MS:1001251"),
                ("run_02.raw", "NT=Trypsin;AC=MS:1001251"),
            ],
        )

    def test_mixed_publication_cleavage_evidence_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = root / "files.json"
            files.write_text('[{"fileName": "run_01.raw"}]')
            acc = root / "PXD000001"
            sources = acc / "sources"
            sources.mkdir(parents=True)
            (acc / "PXD000001.publication.evidence.txt").write_text(
                "Samples were digested with trypsin. A second workflow used Lys-C digestion."
            )
            (sources / "search_manifest.tsv").write_text(
                "url\tmember\tfile\tstatus\n"
            )
            result = SEARCH.extract_accession("PXD000001", files, acc)
        self.assertEqual(result["cleavage_values"], 0)

    def test_mzidentml_dominant_organism_uses_result_file_and_raw_name(self):
        organisms = [
            ("Saccharomyces cerevisiae", "baker's yeast", "4932"),
            ("Homo sapiens", "human", "9606"),
        ]
        db = "".join(
            f'<DBSequence accession="P{i}_YEAST" />' for i in range(20)
        ) + '<DBSequence accession="P999_HUMAN" />'
        text = (
            "<MzIdentML><Inputs><SpectraData location=\"001_Pilot_3ul__F068277_.mgf\" />"
            f"</Inputs><SequenceCollection>{db}</SequenceCollection></MzIdentML>"
        )
        self.assertEqual(SEARCH.mzid_organism(text, organisms), "Saccharomyces cerevisiae")
        balanced = "".join(
            f'<DBSequence accession="P{i}_YEAST" />' for i in range(10)
        ) + "".join(
            f'<DBSequence accession="P{i}_HUMAN" />' for i in range(10)
        )
        self.assertIsNone(SEARCH.mzid_organism(
            text.replace(db, balanced), organisms
        ))
        self.assertEqual(
            SEARCH.mzid_source_stems(
                "search_001_Pilot_3ul__F068277_.mzid", [], {"001_pilot_3ul": ["001_Pilot_3ul.raw"]}
            ),
            ["001_pilot_3ul"],
        )

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = root / "files.json"
            files.write_text('[{"fileName": "001_Pilot_3ul.raw"}]')
            projects = root / "projects"
            projects.mkdir()
            (projects / "PXD000001.json").write_text(json.dumps({"organisms": [
                {"name": "Saccharomyces cerevisiae (baker's yeast)", "accession": "NEWT:4932"},
                {"name": "Homo sapiens (human)", "accession": "NEWT:9606"},
            ]}))
            src = root / "PXD000001" / "sources"
            src.mkdir(parents=True)
            (src / "search_001_Pilot_3ul__F068277_.mzid").write_text(text)
            (src / "search_manifest.tsv").write_text(
                "url\tmember\tfile\tstatus\nu\t\tsearch_001_Pilot_3ul__F068277_.mzid\tok\n"
            )
            SEARCH.extract_accession("PXD000001", files, root / "PXD000001")
            out = root / "PXD000001" / "PXD000001.search_params.row_metadata.tsv"
            rows = list(csv.DictReader(out.read_text().splitlines(), delimiter="\t"))
        self.assertEqual(
            [(r["data_file"], r["field"], r["value"]) for r in rows],
            [("001_Pilot_3ul.raw", "organism", "Saccharomyces cerevisiae")],
        )

    def test_search_parameter_filters_include_parameter_text_and_pepxml_budget(self):
        self.assertIsNotNone(SEARCH.PARAM_FILE.search("txt/parameters.txt"))
        self.assertEqual(SEARCH.PEPXML_HEAD_MB, 4)

    def test_cleavage_agent_from_pdstudy(self):
        workflow = (
            '<WorkflowNode><Enzyme Version="1" Name="Trypsin" CleavageSites="KR" '
            'CleavageSpecificity="SpecificAtBothEnds" /></WorkflowNode>'
        )
        study = (
            '<?xml version="1.0"?><Study><Workflow Xml="' + html.escape(workflow) + '" />'
            '<File Path="C:\\Raw Files\\run n=1\\071221_Fraction_1.raw" /></Study>'
        )
        self.assertIsNotNone(SEARCH.PARAM_FILE.search("Shak_15Plex_TMT.pdStudy"))
        self.assertEqual(SEARCH.parse_pdstudy(study), {"071221_fraction_1": "NT=Trypsin;AC=MS:1001251"})
        two = study.replace("</Study>", '<Workflow Xml="' + html.escape(workflow.replace("Trypsin", "LysC")) + '" /></Study>')
        self.assertEqual(SEARCH.parse_pdstudy(two), {"071221_fraction_1": None})
        unknown = study.replace("SpecificAtBothEnds", "Strange")
        self.assertEqual(SEARCH.parse_pdstudy(unknown), {"071221_fraction_1": None})

    def test_cleavage_agent_from_pepxml(self):
        pepxml = """<msms_pipeline_analysis>
<msms_run_summary base_name="/data/102617_ADH_BDP_mango_2hr_1.raw">
<sample_enzyme name="Trypsin" />
</msms_run_summary>
</msms_pipeline_analysis>"""
        self.assertEqual(
            SEARCH.parse_pepxml(pepxml),
            {"102617_adh_bdp_mango_2hr_1": "NT=Trypsin;AC=MS:1001251"},
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = root / "files.json"
            files.write_text('[{"fileName": "102617_ADH_BDP_mango_2hr_1.raw"}]')
            sources = root / "PXD000001" / "sources"
            sources.mkdir(parents=True)
            (sources / "search_result.pep.xml").write_text(pepxml)
            (sources / "search_manifest.tsv").write_text(
                "url\tmember\tfile\tstatus\nu\t\tsearch_result.pep.xml\tok\n"
            )
            result = SEARCH.extract_accession("PXD000001", files, root / "PXD000001")
            out = root / "PXD000001" / "PXD000001.search_params.row_metadata.tsv"
            rows = list(csv.DictReader(out.read_text().splitlines(), delimiter="\t"))
        self.assertEqual(result["cleavage_values"], 1)
        self.assertEqual(
            [(r["data_file"], r["field"], r["value"], r["source_file"]) for r in rows],
            [("102617_ADH_BDP_mango_2hr_1.raw", "search_cleavage_agent", "NT=Trypsin;AC=MS:1001251", "search_result.pep.xml")],
        )

    def test_project_enzyme_fills_only_files_that_no_search_names(self):
        mzid = """<MzIdentML><AnalysisProtocolCollection><Enzymes><Enzyme id="e"><EnzymeName>
<cvParam accession="MS:1001251" name="Trypsin"/></EnzymeName></Enzyme></Enzymes>
</AnalysisProtocolCollection><Inputs><SpectraData location="{}.mgf"/></Inputs>"""
        mqpar = """<MaxQuantParams><filePaths><string>D:\\c.raw</string></filePaths>
<paramGroupIndices><int>0</int></paramGroupIndices>
<parameterGroups><parameterGroup></parameterGroup></parameterGroups></MaxQuantParams>"""
        sources = {
            "search_a.mzid": mzid.format("a"),
            # b: the enzyme has no PSI-MS term and no known name.
            "search_b.mzid": mzid.format("b").replace('<cvParam accession="MS:1001251" name="Trypsin"/>', '<userParam name="MyProtease"/>'),
            # c: mqpar.xml has no enzyme, the mzIdentML file has trypsin.
            "search_c.mzid": mzid.format("c"),
            "search_mqpar.xml": mqpar,
        }
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = root / "files.json"
            files.write_text(json.dumps([{"fileName": f"{x}.raw"} for x in "abcd"]))
            src = root / "PXD000001" / "sources"
            src.mkdir(parents=True)
            for name, text in sources.items():
                (src / name).write_text(text)
            (src / "search_manifest.tsv").write_text(
                "url\tmember\tfile\tstatus\n" + "".join(f"u\t\t{n}\tok\n" for n in sources)
            )
            SEARCH.extract_accession("PXD000001", files, root / "PXD000001")
            out = root / "PXD000001" / "PXD000001.search_params.row_metadata.tsv"
            rows = list(csv.DictReader(out.read_text().splitlines(), delimiter="\t"))
        # b is named by a search file without a readable enzyme: no value.
        # d is named by no search file: the project enzyme.
        self.assertEqual(
            [(r["data_file"], r["source_file"]) for r in rows if r["field"] == "search_cleavage_agent"],
            [("a.raw", "search_a.mzid"), ("c.raw", "search_c.mzid"), ("d.raw", "all search files of the project")],
        )

    def test_rows_only_for_inventory_files_with_one_set(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = root / "files.json"
            files.write_text('[{"fileName": "a.raw"}, {"fileName": "b.raw"}, {"fileName": "c.raw"}]')
            sources = root / "PXD000001" / "sources"
            sources.mkdir(parents=True)
            (sources / "search_mqpar.xml").write_text(MQPAR)
            # A file of an earlier download is not in the manifest: not read.
            (sources / "search_old_mqpar.xml").write_text(MQPAR.replace("Oxidation (M)", "Phospho (STY)"))
            (sources / "search_manifest.tsv").write_text("url\tmember\tfile\tstatus\nu\t\tsearch_mqpar.xml\tok\n")
            SEARCH.extract_accession("PXD000001", files, root / "PXD000001")
            out = root / "PXD000001" / "PXD000001.search_params.row_metadata.tsv"
            rows = list(csv.DictReader(out.read_text().splitlines(), delimiter="\t"))
        self.assertEqual([(r["data_file"], r["field"]) for r in rows], [("a.raw", "search_modifications")])
        self.assertEqual(rows[0]["source_file"], "search_mqpar.xml")


if __name__ == "__main__":
    unittest.main()


HUMAN_GENES = [f"GENE{i}" for i in range(60)]
MOUSE_GENES = [f"Gene{i}" for i in range(60)]


class SpectronautExperimentTest(unittest.TestCase):
    @staticmethod
    def head(fasta: list[str]) -> bytes:
        def prefixed(s: str) -> bytes:
            raw = s.encode("utf-16le")
            return len(raw).to_bytes(4, "little") + raw
        runs = b"L\x00\x00\x00" + b"".join(prefixed(s) for s in ["workspace", "PFA_SC_01_s1-f1_1_1.d", "PFA_SC_02_s1-f2_1_2.d"])
        log = gzip.compress("Initializing Pipeline...".encode("utf-16le"))
        db = gzip.compress(b"\x00\x01".join(s.encode("utf-16le") for s in fasta))
        return runs + b"\x00" * 16 + log + db

    def test_runs_and_declared_database_organism(self):
        head = self.head(["contaminants.fasta", "uniprot_sprot_2024-01-01_HUMAN.fasta", "Homo sapiens", "Accession"])
        rows, status = DEPOSITOR.sne_species_rows(head, ["Homo sapiens", "Mus musculus"])
        self.assertEqual(status, "ok")
        self.assertEqual([r["data file"] for r in rows], ["PFA_SC_01_s1-f1_1_1.d", "PFA_SC_02_s1-f2_1_2.d"])
        self.assertEqual({r["organism"] for r in rows}, {"Homo sapiens"})
        self.assertEqual(rows[0]["search database"], "uniprot_sprot_2024-01-01_HUMAN.fasta")

    def test_two_declared_organisms_or_unnamed_database_give_no_rows(self):
        both = self.head(["human.fasta", "Homo sapiens", "mouse.fasta", "Mus musculus"])
        self.assertEqual(DEPOSITOR.sne_species_rows(both, ["Homo sapiens", "Mus musculus"])[0], [])
        unnamed = self.head(["custom_db.fasta", "Accession", "Database"])
        self.assertEqual(DEPOSITOR.sne_species_rows(unnamed, ["Homo sapiens"])[0], [])
        undeclared = self.head(["human.fasta", "Homo sapiens"])
        self.assertEqual(DEPOSITOR.sne_species_rows(undeclared, ["Mus musculus"])[0], [])


class SearchResultSpeciesTest(unittest.TestCase):
    def test_gene_symbol_species_needs_human_and_one_rodent(self):
        both = ["Homo sapiens", "Mus musculus"]
        self.assertEqual(ROWS.gene_symbol_species(HUMAN_GENES, both), "Homo sapiens")
        self.assertEqual(ROWS.gene_symbol_species(MOUSE_GENES, both), "Mus musculus")
        # Mixed symbols, too few symbols, or another declared set: no value.
        self.assertIsNone(ROWS.gene_symbol_species(HUMAN_GENES[:30] + MOUSE_GENES[:30], both))
        self.assertIsNone(ROWS.gene_symbol_species(HUMAN_GENES[:40], both))
        self.assertIsNone(ROWS.gene_symbol_species(HUMAN_GENES, ["Homo sapiens"]))
        self.assertIsNone(ROWS.gene_symbol_species(HUMAN_GENES, ["Homo sapiens", "Mus musculus", "Rattus norvegicus"]))

    def test_spectronaut_wide_table_runs_and_archive_members(self):
        known = {n.lower(): n for n in ("H_1.d", "M_1.d", "C_1.d", "C_2.d", "Figure1.zip")}
        stems = ROWS.stem_index(known)
        header = ["PG.ProteinGroups", "PG.Genes", "[1] H_1.d.PG.Quantity", "[2] M_1.d.PG.Quantity"]
        rows = [header] + [[f"P{i}", HUMAN_GENES[i], "10", "NaN"] for i in range(60)] + [
            [f"Q{i}", MOUSE_GENES[i], "NaN", "5"] for i in range(60)
        ]
        per_run, table = ROWS.result_table_species(rows, known, stems, ["Homo sapiens", "Mus musculus"])
        self.assertEqual({f: v[0] for f, v in per_run.items()}, {"H_1.d": "Homo sapiens", "M_1.d": "Mus musculus"})
        self.assertIsNone(table)  # the runs disagree
        # Run labels that are not file names: the archive named like the table.
        labels = [["PG.Genes", "[1] CTRL_1.PG.MS1Quantity", "[2] Blank.PG.MS1Quantity"]] + [
            [g, "3", "0"] for g in HUMAN_GENES
        ]
        with tempfile.TemporaryDirectory() as tmp:
            table_path = Path(tmp) / "pridehead_Figure1_search_engine_results.tsv"
            table_path.write_text("\n".join("\t".join(r) for r in labels) + "\n")
            out, _ = ROWS.extract("PXD000001", [table_path], known, ["Homo sapiens", "Mus musculus"], None,
                                  {"Figure1.zip": ["C_1.d", "C_2.d"]})
        self.assertEqual(
            {r["data_file"]: r["value"] for r in out if r["field"] == "organism"},
            {},
        )

    def test_declared_technical_replicate_count(self):
        count = ROWS.declared_technical_replicate_count
        self.assertEqual(count("The experiment was performed as biological triplicate with two technical replicates each."), 2)
        self.assertEqual(count("Each sample was analyzed in three technical triplicates by nanoLC/MS/MS."), 3)
        self.assertEqual(count("Samples were measured in technical duplicates."), 2)
        self.assertIsNone(count("Three biological replicates were measured."))
        self.assertIsNone(count("two technical replicates ... three technical replicates"))

    def test_identical_rows_give_technical_replicates_with_declared_count(self):
        known = {f"run_{i}.raw": f"run_{i}.raw" for i in range(1, 9)}
        table = "Sample\tBiological replicate\tFraction\tMS identifier\n" + "".join(
            f"S\t{1 + (i - 1) // 4}\t{'AB'[((i - 1) // 2) % 2]}\trun_{i}\n" for i in range(1, 9)
        )
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "pride_overview.tsv"
            path.write_text(table)
            out, _ = ROWS.extract("PXD000001", [path], known, None, 2)
            none, _ = ROWS.extract("PXD000001", [path], known, None, 3)
        values = {r["data_file"]: r["value"] for r in out if r["field"] == "technical_replicate"}
        self.assertEqual(values, {f"run_{i}.raw": str(2 - i % 2) for i in range(1, 9)})
        self.assertFalse([r for r in none if r["field"] == "technical_replicate"])

    def test_protein_groups_species_outranks_fasta_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = root / "files.json"
            files.write_text(json.dumps([{"fileName": n} for n in ("a_1.raw", "a_2.raw")]))
            (root / "projects").mkdir()
            (root / "projects" / "PXD000001.json").write_text(json.dumps({"organisms": [
                {"name": "Homo sapiens (human)", "accession": "NEWT:9606"},
                {"name": "Mus musculus (mouse)", "accession": "NEWT:10090"},
            ]}))
            src = root / "PXD000001" / "sources"
            src.mkdir(parents=True)
            (src / "s_0_parameters.txt").write_text("Parameter\tValue\nFasta file\tD:\\HUMANc_Perm1Mouse_new.fasta\n")
            (src / "s_1_summary.txt").write_text("Raw file\tExperiment\na_1\tE1\na_2\tE2\n")
            groups = ["Gene names\tIntensity E1\tIntensity E2\tReverse\tPotential contaminant"]
            groups += [f"{g}\t5\t7\t\t" for g in HUMAN_GENES]
            groups += [f"{g}\t5\t7\t\t+" for g in MOUSE_GENES]  # contaminants are left out
            (src / "s_2_proteinGroups.txt").write_text("\n".join(groups) + "\n")
            (src / "search_manifest.tsv").write_text(
                "url\tmember\tfile\tstatus\n"
                "u\ttxt/parameters.txt\ts_0_parameters.txt\tok\n"
                "u\ttxt/summary.txt\ts_1_summary.txt\tok\n"
                "u\ttxt/proteinGroups.txt\ts_2_proteinGroups.txt\tok\n"
            )
            SEARCH.extract_accession("PXD000001", files, root / "PXD000001")
            rows = list(csv.DictReader((root / "PXD000001" / "PXD000001.search_params.row_metadata.tsv").read_text().splitlines(), delimiter="\t"))
        organism = {r["data_file"]: r["value"] for r in rows if r["field"] == "organism"}
        self.assertEqual(organism, {"a_1.raw": "Homo sapiens", "a_2.raw": "Homo sapiens"})


class DepositorRowMetadataReviewTest(unittest.TestCase):
    def test_side_by_side_blocks_scope_optional_replicates_to_each_block(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "design.tsv"
            path.write_text(
                "Raw file name\tCondition\t\tRaw file name\tCondition\tTechnical Replicate\n"
                "a\tCtrl\t\tb\tTreated\t2\n"
            )
            out, conflicts = ROWS.extract("PXD056291", [path], {"a.raw": "a.raw", "b.raw": "b.raw"})
        self.assertEqual(conflicts, [])
        got = {(r["data_file"], r["field"]): r["value"] for r in out}
        self.assertNotIn(("a.raw", "technical_replicate"), got)
        self.assertEqual(got[("b.raw", "technical_replicate")], "2")

    def test_compound_condition_keeps_explicit_fraction_and_replicate(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "design.tsv"
            path.write_text(
                "File name\tCondition\tFraction\tTechnical Replicate\n"
                "a.raw\tAi_BRep2_6h\t3\t2\n"
                "b.raw\tAi_BRep3_6h\t4\t1\n"
            )
            out, conflicts = ROWS.extract(
                "PXD067559", [path], {"a.raw": "a.raw", "b.raw": "b.raw"}
            )
        self.assertEqual(conflicts, [])
        got = {(r["data_file"], r["field"]): r["value"] for r in out}
        self.assertEqual(got[("a.raw", "biological_replicate")], "2")
        self.assertEqual(got[("a.raw", "fraction_identifier")], "3")
        self.assertEqual(got[("a.raw", "technical_replicate")], "2")
