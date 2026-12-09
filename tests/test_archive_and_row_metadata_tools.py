import http.server
import importlib.util
import io
import tempfile
import threading
import unittest
import zipfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]


def load(name: str):
    spec = importlib.util.spec_from_file_location(name, ROOT / "tools" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    assert spec and spec.loader
    spec.loader.exec_module(module)
    return module


ARCHIVE = load("list_archive_members")
ROWS = load("extract_depositor_row_metadata")
RAW_HEADER = load("raw_header_instruments")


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
        text = RAW_HEADER.header_text(self.header("Q Exactive HF - Orbitrap MS"))
        self.assertEqual(
            RAW_HEADER.header_instrument(text, ["Q Exactive"], RAW_HEADER.MODEL_TERMS),
            "NT=Q Exactive HF;AC=MS:1002523",
        )

    def test_no_or_two_models_and_other_vendors_give_nothing(self):
        two = RAW_HEADER.header_text(self.header("Orbitrap Elite MS", "Q Exactive - Orbitrap MS"))
        self.assertIsNone(RAW_HEADER.header_instrument(two, [], RAW_HEADER.MODEL_TERMS))
        none = RAW_HEADER.header_text(self.header("Full MS"))
        self.assertIsNone(RAW_HEADER.header_instrument(none, [], RAW_HEADER.MODEL_TERMS))
        self.assertEqual(RAW_HEADER.header_text("Q Exactive MS".encode("utf-16le")), "")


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

    def test_pride_urls_are_rewritten_to_plain_http(self):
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


if __name__ == "__main__":
    unittest.main()
