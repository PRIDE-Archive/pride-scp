import importlib.util
import io
import tempfile
import unittest
import zipfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "tools" / "fetch_publication_evidence.py"
SPEC = importlib.util.spec_from_file_location("fetch_publication_evidence", SCRIPT)
MODULE = importlib.util.module_from_spec(SPEC)
assert SPEC and SPEC.loader
SPEC.loader.exec_module(MODULE)


class PublicationEvidenceExtractionTest(unittest.TestCase):
    def test_source_urls_adds_europe_pmc_supplement_once(self):
        row = {
            "publication_pdf_candidate_url": "https://example.org/paper.pdf",
            "supplementary_url": "https://example.org/table.xlsx",
        }
        sources = MODULE.source_urls(row, "PMC123")
        urls = [url for url, _ in sources]
        self.assertEqual(urls.count("https://example.org/paper.pdf"), 1)
        self.assertEqual(urls.count("https://example.org/table.xlsx"), 1)
        self.assertEqual(
            urls.count("https://www.ebi.ac.uk/europepmc/webservices/rest/PMC123/fullTextXML"),
            1,
        )
        self.assertEqual(
            urls.count("https://www.ebi.ac.uk/europepmc/webservices/rest/PMC123/supplementaryFiles"),
            1,
        )

    def test_extensionless_fulltext_gets_extractable_suffix(self):
        self.assertEqual(
            MODULE.source_filename("https://example.org/fullTextXML", "europe_pmc_fulltext_xml"),
            "fullTextXML.xml",
        )
        self.assertEqual(
            MODULE.source_filename("https://example.org/article", "publication_url"),
            "article.html",
        )

    def test_xlsx_text_extracts_shared_strings_and_rows(self):
        data = io.BytesIO()
        with zipfile.ZipFile(data, "w") as archive:
            archive.writestr(
                "xl/sharedStrings.xml",
                "<sst xmlns='x'><si><t>RAW file</t></si><si><t>sample.RAW</t></si></sst>",
            )
            archive.writestr(
                "xl/worksheets/sheet1.xml",
                "<worksheet xmlns='x'><sheetData><row><c t='s'><v>0</v></c></row>"
                "<row><c t='s'><v>1</v></c></row></sheetData></worksheet>",
            )
        text = MODULE.xlsx_text(data.getvalue())
        self.assertEqual(text, "RAW file\nsample.RAW\n")
        with tempfile.TemporaryDirectory() as directory:
            records = MODULE.extract_source(
                data.getvalue(),
                source_path=Path(directory) / "table.xlsx",
                max_member_bytes=1024 * 1024,
            )
            self.assertEqual(records[0]["backend"], "xlsx_xml")

    def test_zip_extraction_keeps_member_provenance(self):
        payload = io.BytesIO()
        with zipfile.ZipFile(payload, "w") as archive:
            archive.writestr("Supplementary_Table.csv", "RAW file,sample\nsample.RAW,A\n")
        with tempfile.TemporaryDirectory() as directory:
            records = MODULE.extract_source(
                payload.getvalue(),
                source_path=Path(directory) / "supplement.zip",
                max_member_bytes=1024 * 1024,
            )
            self.assertEqual(len(records), 1)
            self.assertEqual(records[0]["member"], "Supplementary_Table.csv")
            self.assertTrue(Path(records[0]["text_path"]).is_file())
            self.assertEqual(records[0]["status"], "extracted")

    def test_stage3_text_manifest_is_reused(self):
        with tempfile.TemporaryDirectory() as directory:
            text_path = Path(directory) / "paper.txt"
            text_path.write_text("Methods: sample mapping table", encoding="utf-8")
            manifest, evidence = MODULE.process_row(
                {
                    "accession": "PXD000001",
                    "publication_content_text_path": str(text_path),
                },
                session=MODULE.requests.Session(),
                output_dir=Path(directory) / "out",
                timeout=1.0,
                max_bytes=1024,
                max_member_bytes=1024,
            )
            self.assertEqual(len(manifest), 1)
            self.assertEqual(manifest[0]["publication_content_text_path"], str(text_path.resolve()))
            self.assertEqual(evidence[0]["status"], "reused")

    def test_source_urls_do_not_create_biological_mapping(self):
        self.assertNotIn("source_name", MODULE.URL_FIELDS)
        self.assertNotIn("biological_replicate", MODULE.URL_FIELDS)


if __name__ == "__main__":
    unittest.main()
