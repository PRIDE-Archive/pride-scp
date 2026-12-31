#!/usr/bin/env python3
"""Fetch depositor and publication sources that name values for each run.

For each accession, this tool downloads into ``<annotations-dir>/<PXD>/``:

* Small tables that the depositor uploaded to PRIDE (``.xlsx``, ``.csv``,
  ``.tsv``, ``.txt``), for example a file-to-sample annotation workbook.
* Table files from the Europe PMC supplementary files of each publication
  (only for articles in PubMed Central).
* The Europe PMC abstract of each publication, as
  ``<PXD>.abstract.evidence.txt``. The SDRF agent reads ``*.evidence.txt``
  files as source text.
* The sample and data processing protocols of the one other PRIDE project
  that the protocols of the project name ("processed as in the project with
  the ID PXD051640"), as ``<PXD>.referenced_protocol.txt``. Template mode
  reads the enzyme from it when the own protocols name no enzyme.
* The cell line and Cellosaurus accession of the data files whose name
  starts with a cell line from a list in the project text that the vendored
  dictionary does not have (Cellosaurus API), as
  ``<PXD>.listed_cell_line.row_metadata.tsv``.

Then it runs ``extract_depositor_row_metadata.py`` on the tables and writes
``<PXD>.depositor.row_metadata.tsv``. The data file inventory is the PRIDE
file list plus the archive members in ``*.archive_members.tsv`` (written by
``list_archive_members.py``), so tables that name files inside archives also
match.

Every download is recorded in ``sources/manifest.tsv`` (url, local file,
bytes, status). Files over the size limits are not downloaded: file-to-sample
tables are small, and large tables are usually result tables. With
``--reuse``, an accession that already has a manifest is not downloaded again;
only the extraction runs.

Example:
  tools/fetch_depositor_sources.py --snapshot data/snapshot \\
      --accessions-file accessions.txt --annotations-dir work/annotations
"""

from __future__ import annotations

import argparse
import csv
import io
import json
import re
import subprocess
import sys
import time
import urllib.parse
import urllib.request
import zipfile
import zlib
import xml.etree.ElementTree as ET
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import extract_depositor_row_metadata as rows_tool  # noqa: E402
import run_labels as run_labels_tool  # noqa: E402

TABLE_SUFFIXES = {".xlsx", ".csv", ".tsv", ".txt"}
DOCUMENT_SUFFIXES = {".pdf"}
EUROPE_PMC = "https://www.ebi.ac.uk/europepmc/webservices/rest"
CELLOSAURUS_API = "https://api.cellosaurus.org/search/cell-line"
CELLOSAURUS_AC = re.compile(r"CVCL_[A-Z0-9]{4}")
CELL_LINES = Path(__file__).resolve().parents[1] / "crates/pride-scp-sdrf/templates/cell_lines.json"
_ITEM = r"[A-Za-z0-9][\w\-./]*"
# A list of three or more names before "cell lines" or "cells".
CELL_LINE_LIST = re.compile(
    rf"((?:{_ITEM}\s*,\s*)+{_ITEM}\s*,?\s*(?:and|&)\s+{_ITEM})\s+(?:human\s+)?(?:\w+\s+)?(?:cell lines|cells|lines)\b"
)
CELL_LINE_SUFFIX = re.compile(r"(?i)\b(?:cell lines|cells|lines)\b")
USER_AGENT = "pride-scp-fetch-depositor-sources"

# A small, explicit source cache for publications whose publisher full text is
# not available through Europe PMC. These are method statements verified from
# the DOI-linked publication, not a convention-based enzyme default.
CURATED_PUBLICATION_EVIDENCE = {
    "PXD007190": (
        "10.1016/j.jprot.2018.07.014",
        "Protein samples were digested with trypsin before SWATH-MS analysis.",
    ),
    "PXD035400": (
        "10.1073/pnas.2208457119; supplementary methods PMCID PMC9436332",
        "Tryptic digestion methods state that trypsin was added to each sample and the samples were digested overnight.",
    ),
}


def http_url(url: str) -> str:
    # Use the public HTTPS PRIDE mirror for bounded source retrieval.
    return re.sub(
        r"^(?:ftp|https?)://ftp\.pride\.ebi\.ac\.uk/",
        "https://ftp.pride.ebi.ac.uk/",
        url,
    )


def download(
    url: str, max_bytes: int, timeout: float = 45, retries: int = 2, deadline: float = 180
) -> tuple[bytes | None, str]:
    """Body of ``url``, or None and a status when it fails, is too large or
    takes more than ``deadline`` seconds over all attempts."""
    status = ""
    stop = time.monotonic() + deadline
    for attempt in range(retries):
        if time.monotonic() > stop:
            return None, f"deadline:{status}"
        try:
            req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                declared = int(resp.headers.get("Content-Length") or 0)
                if declared > max_bytes:
                    return None, f"too_large:{declared}"
                chunks, total = [], 0
                while True:
                    chunk = resp.read(1 << 20)
                    if not chunk:
                        break
                    total += len(chunk)
                    if total > max_bytes:
                        return None, f"too_large:>{max_bytes}"
                    chunks.append(chunk)
                    if time.monotonic() > stop:
                        return None, "deadline"
                return b"".join(chunks), "ok"
        except Exception as err:  # network errors are recorded, not fatal
            status = f"error:{type(err).__name__}:{err}"
            time.sleep(2 * (attempt + 1))
    return None, status


def safe_name(name: str) -> str:
    return re.sub(r"[^A-Za-z0-9._-]+", "_", name)[:150]


def pride_tables(files: list[dict], max_bytes: int) -> list[tuple[str, str]]:
    """(file name, url) of small depositor tables in the PRIDE file list."""
    out = []
    for f in files:
        name = str(f.get("fileName", ""))
        if Path(name).suffix.lower() not in TABLE_SUFFIXES:
            continue
        # SDRF files have their own path (sdrf-resolve) and are reference
        # data in blind benchmarks.
        if "sdrf" in name.lower():
            continue
        if int(f.get("fileSizeBytes") or 0) > max_bytes:
            continue
        urls = [loc.get("value", "") for loc in f.get("publicFileLocations", [])]
        url = next((u for u in urls if u.startswith("ftp://")), "") or next(iter(urls), "")
        if url:
            out.append((name, http_url(url)))
    return out


def pride_documents(files: list[dict], max_bytes: int) -> list[tuple[str, str]]:
    """Small deposited DOCX/PDF documents, excluding SDRF and search files."""
    out = []
    for f in files:
        name = str(f.get("fileName", ""))
        if Path(name).suffix.lower() not in {".docx", ".pdf"} or "sdrf" in name.lower():
            continue
        category = str((f.get("fileCategory") or {}).get("value", "")).upper()
        if category in {"RAW", "SEARCH"} or int(f.get("fileSizeBytes") or 0) > max_bytes:
            continue
        urls = [loc.get("value", "") for loc in f.get("publicFileLocations", [])]
        url = next((u for u in urls if u.startswith("ftp://")), "") or next(iter(urls), "")
        if url:
            out.append((name, http_url(url)))
    return out


def docx_text(body: bytes) -> str | None:
    """Extract paragraphs and table cells from word/document.xml without dependencies."""
    try:
        root = ET.fromstring(zipfile.ZipFile(io.BytesIO(body)).read("word/document.xml"))
    except (KeyError, OSError, ET.ParseError, zipfile.BadZipFile):
        return None
    lines = []
    for paragraph in root.findall(".//{*}p"):
        value = "".join(node.text or "" for node in paragraph.findall(".//{*}t")).strip()
        if value:
            lines.append(value)
    return "\n".join(lines) or None


# Search result tables over the size limit (Spectronaut and DIA-NN protein
# matrices of hundreds of runs) are read only for the gene symbols of their
# first rows (see `extract_depositor_row_metadata.result_table_species`).
RESULT_TABLE_NAME = re.compile(r"(?i)search_engine_results|pg_matrix|protein_?groups|report|proteins?\b")


def large_result_tables(files: list[dict], max_bytes: int) -> list[tuple[str, str]]:
    """(file name, url) of PRIDE result tables larger than ``max_bytes``."""
    out = []
    for f in files:
        name = str(f.get("fileName", ""))
        if Path(name).suffix.lower() not in (".tsv", ".txt", ".csv") or "sdrf" in name.lower():
            continue
        category = str((f.get("fileCategory") or {}).get("value", "")).upper()
        if int(f.get("fileSizeBytes") or 0) <= max_bytes:
            continue
        if category != "SEARCH" and not RESULT_TABLE_NAME.search(name):
            continue
        urls = [loc.get("value", "") for loc in f.get("publicFileLocations", [])]
        url = next((u for u in urls if u.startswith("ftp://")), "") or next(iter(urls), "")
        if url:
            out.append((name, http_url(url)))
    return out


def download_head(url: str, max_bytes: int, timeout: float = 45) -> tuple[bytes | None, str]:
    """The first ``max_bytes`` of ``url`` cut after the last full line."""
    try:
        req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT, "Range": f"bytes=0-{max_bytes - 1}"})
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            body = resp.read(max_bytes)
    except Exception as err:  # network errors are recorded, not fatal
        return None, f"error:{type(err).__name__}:{err}"
    end = body.rfind(b"\n")
    return (body[: end + 1], f"head:{end + 1}") if end > 0 else (None, "head:no_line")


def download_range(url: str, max_bytes: int, timeout: float = 45, retries: int = 2) -> tuple[bytes | None, str]:
    """The first ``max_bytes`` of ``url`` (binary)."""
    status = ""
    for attempt in range(retries):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT, "Range": f"bytes=0-{max_bytes - 1}"})
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                return resp.read(max_bytes), "ok"
        except Exception as err:  # network errors are recorded, not fatal
            status = f"error:{type(err).__name__}:{err}"
            time.sleep(5 * (attempt + 1))
    return None, status


# Spectronaut experiment files (`.sne`) start with the run list (length
# prefixed UTF-16 strings) and then gzip members; one of the first members
# names each search FASTA with its organism. The head is read with a range
# request; the rest (quantities, tens of GB) is not downloaded.
SNE_HEAD_BYTES = 8 << 20
SNE_FASTA = re.compile(r"(?i)\.(?:fasta|fas|fa|bgsfasta)$")
BINOMIAL = re.compile(r"^[A-Z][a-z]+ [a-z]+$")
CONTAMINANT_FASTA = re.compile(r"(?i)contaminant|\bcrap\b|\bcRAP\b")


def spectronaut_experiments(files: list[dict]) -> list[tuple[str, str]]:
    """(file name, url) of the Spectronaut experiment files of a project."""
    out = []
    for f in files:
        name = str(f.get("fileName", ""))
        if not name.lower().endswith(".sne"):
            continue
        urls = [loc.get("value", "") for loc in f.get("publicFileLocations", [])]
        url = next((u for u in urls if u.startswith("ftp://")), "") or next(iter(urls), "")
        if url:
            out.append((name, http_url(url)))
    return out


def utf16_strings(data: bytes, prefixed: bool) -> list[str]:
    """Printable UTF-16LE strings of ``data``: int32 length prefixed ones
    (bytes) for the run list, or any run of printable characters."""
    if not prefixed:
        return [m.decode("utf-16le") for m in re.findall(rb"(?:[ -~]\x00){4,}", data)]
    out, p = [], 0
    while p + 4 <= len(data):
        n = int.from_bytes(data[p:p + 4], "little")
        if not (2 <= n <= 1024 and n % 2 == 0):
            p += 1
            continue
        chunk = data[p + 4:p + 4 + n]
        if len(chunk) == n and re.fullmatch(rb"(?:[ -~]\x00)+", chunk):
            out.append(chunk.decode("utf-16le"))
            p += 4 + n
        else:
            p += 1
    return out


def sne_runs_and_databases(head: bytes) -> tuple[list[str], list[tuple[str, str]]]:
    """(run names, [(FASTA file, organism)]) from the head of a Spectronaut
    experiment file. The organism is the first Latin binomial within the
    five strings after the FASTA name."""
    first_gzip = head.find(b"\x1f\x8b\x08")
    if first_gzip < 0:
        return [], []
    runs = [s for s in utf16_strings(head[:first_gzip], True) if rows_tool.ACQUISITION.search(s)]
    databases: list[tuple[str, str]] = []
    for match in re.finditer(rb"\x1f\x8b\x08", head):
        try:
            body = zlib.decompressobj(31).decompress(head[match.start():], 4 << 20)
        except zlib.error:
            continue
        strings = utf16_strings(body, False)
        for i, s in enumerate(strings):
            if SNE_FASTA.search(s):
                organism = next((t for t in strings[i + 1:i + 6] if BINOMIAL.match(t)), "")
                if (s, organism) not in databases:
                    databases.append((s, organism))
    return runs, databases


def sne_species_rows(head: bytes, organisms: list[str]) -> tuple[list[dict[str, str]], str]:
    """Per-run organism rows for the runs of a Spectronaut experiment: the
    one declared organism among the organisms of its search FASTA files.
    Other organisms (an entrapment E. coli database) are not declared sample
    organisms and do not count. FASTA files without an organism, or two
    declared organisms, give no rows."""
    runs, databases = sne_runs_and_databases(head)
    # Contaminant FASTA files mix organisms and name none.
    databases = [(f, o) for f, o in databases if not CONTAMINANT_FASTA.search(f)]
    if not runs or not databases:
        return [], f"runs:{len(runs)} databases:{len(databases)}"
    if any(not organism for _, organism in databases):
        return [], "database_without_organism"
    declared = {o.lower(): o for o in organisms}
    found = {declared[o.lower()] for _, o in databases if o.lower() in declared}
    if len(found) != 1:
        return [], f"declared_organisms:{len(found)}"
    species = found.pop()
    species_key = species.lower()
    fasta = ";".join(f for f, o in databases if o.lower() == species_key)
    return [{"data file": run, "organism": species, "search database": fasta} for run in runs], "ok"


def europe_pmc_records(references: list[dict]) -> list[dict]:
    """Europe PMC core records for the PubMed IDs or DOIs of the project."""
    records = []
    for ref in references:
        pmid, doi = str(ref.get("pubmedID") or "").strip(), str(ref.get("doi") or "").strip()
        if pmid and pmid != "0":
            query = f"EXT_ID:{pmid} AND SRC:MED"
        elif doi:
            query = f'DOI:"{doi}"'
        else:
            continue
        url = f"{EUROPE_PMC}/search?" + urllib.parse.urlencode(
            {"query": query, "resultType": "core", "format": "json"}
        )
        body, status = download(url, 20 << 20, timeout=60)
        if body is None:
            records.append({"query": query, "status": status})
            continue
        result = json.loads(body).get("resultList", {}).get("result", [])
        if result:
            records.append({"query": query, "status": "ok", **result[0]})
    return records


def pdf_text(body: bytes) -> bytes | None:
    """Extract bounded searchable text from a PDF: pdftotext, else pypdf when
    it is importable (compute nodes may have no poppler). None when neither
    gives text."""
    try:
        result = subprocess.run(
            ["pdftotext", "-layout", "-", "-"],
            input=body,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=120,
            check=False,
        )
        if result.returncode == 0 and result.stdout.strip():
            return result.stdout
    except (FileNotFoundError, OSError, subprocess.TimeoutExpired):
        pass
    try:
        import pypdf  # noqa: PLC0415 (optional dependency)

        reader = pypdf.PdfReader(io.BytesIO(body))
        text = "\n".join((page.extract_text() or "") for page in reader.pages)
    except Exception:  # missing module or unreadable PDF: no text
        return None
    return text.encode("utf-8") if text.strip() else None


def curated_publication_evidence(accession: str) -> str:
    record = CURATED_PUBLICATION_EVIDENCE.get(accession.upper())
    if record is None:
        return ""
    doi, statement = record
    return f"Curated publication method evidence (DOI {doi}): {statement}\n"


def supplement_tables(pmcid: str, max_zip: int, max_member: int) -> tuple[list[tuple[str, bytes]], str]:
    # Europe PMC builds the zip before the first byte and can send large
    # packages slowly (about 100 kB/s under load). One attempt with a 30 min
    # bound, so that one slow package cannot stall the run.
    body, status = download(
        f"{EUROPE_PMC}/{pmcid}/supplementaryFiles", max_zip, timeout=600, retries=1, deadline=1800
    )
    if body is None:
        return [], status
    try:
        archive = zipfile.ZipFile(io.BytesIO(body))
    except zipfile.BadZipFile:
        return [], "not_a_zip"
    out = []
    for info in archive.infolist():
        name = Path(info.filename).name
        suffix = Path(name).suffix.lower()
        if info.file_size > max_member or "sdrf" in name.lower():
            continue
        if suffix in TABLE_SUFFIXES:
            out.append((name, archive.read(info)))
        elif suffix in DOCUMENT_SUFFIXES:
            text = pdf_text(archive.read(info))
            if text is not None:
                out.append((f"{name}.txt", text))
    return out, "ok"


PRIDE_PROJECT_API = "https://www.ebi.ac.uk/pride/ws/archive/v3/projects"


def referenced_accession(accession: str, project: dict) -> str | None:
    """The one other PRIDE accession that the sample processing protocol
    names ("BAT samples were processed as in the project with the ID
    PXD051640"). The data processing protocol often names a different project
    for the search only, so it is not used. Two or more accessions usually name
    reanalysed data: no value."""
    text = project.get("sampleProcessingProtocol") or ""
    found = set(re.findall(r"\b(PXD\d{6})\b", text.upper())) - {accession.upper()}
    return found.pop() if len(found) == 1 else None


def write_referenced_protocol(accession: str, project: dict, snapshot: Path, acc_dir: Path) -> str:
    """Write the protocols of the referenced project as
    ``<PXD>.referenced_protocol.txt``. The record comes from the snapshot, or
    else from the PRIDE API. Returns a status."""
    ref = referenced_accession(accession, project)
    if ref is None:
        return "none"
    local = snapshot / "projects" / f"{ref}.json"
    if local.is_file():
        record = json.loads(local.read_text())
    else:
        body, status = download(f"{PRIDE_PROJECT_API}/{ref}", 5 << 20, timeout=60)
        if body is None:
            return f"{ref}:{status}"
        record = json.loads(body)
    acc_dir.mkdir(parents=True, exist_ok=True)
    (acc_dir / f"{accession}.referenced_protocol.txt").write_text(
        f"Protocols of {ref}, referenced by the protocol of {accession}.\n"
        f"Sample processing protocol: {record.get('sampleProcessingProtocol') or ''}\n"
        f"Data processing protocol: {record.get('dataProcessingProtocol') or ''}\n",
        encoding="utf-8",
    )
    return f"{ref}:ok"


def archive_member_names(acc_dir: Path) -> list[str]:
    names = []
    for path in sorted(acc_dir.glob("*.archive_members.tsv")):
        with path.open(newline="", encoding="utf-8") as handle:
            for row in csv.DictReader(handle, delimiter="\t"):
                if row.get("member_data_file"):
                    names.append(row["member_data_file"].strip())
    return names


def data_inventory(files_path: Path, acc_dir: Path) -> dict[str, str]:
    """PRIDE file list plus archive members: lowercase name -> name."""
    known = rows_tool.inventory(files_path)
    for member in archive_member_names(acc_dir):
        known.setdefault(member.lower(), member)
    return known


def name_key(name: str) -> str:
    return re.sub(r"[^a-z0-9]", "", name.lower())


def dictionary_names() -> set[str]:
    """Names and synonyms of the vendored cell line dictionary (name keys)."""
    entries = json.loads(CELL_LINES.read_text())["cell_lines"]
    return {name_key(n) for e in entries for n in [e["name"], *e.get("match", [])]}


def listed_cell_lines(project: dict, dictionary: set[str]) -> list[str]:
    """Names in a list of cell lines in the project text ("H3255, 11-18, PC9
    and H1975 cell lines") that are not in the vendored dictionary. The list
    must also name a dictionary cell line."""
    text = " ".join(str(project.get(k) or "") for k in ("title", "projectDescription", "sampleProcessingProtocol"))
    found: list[str] = []
    for suffix in CELL_LINE_SUFFIX.finditer(text):
        # Search only the current sentence tail. This avoids retrying the
        # comma-list expression at every possible start in a long text.
        start = max(text.rfind(mark, 0, suffix.start()) for mark in (".", ";", "\n")) + 1
        segment = text[max(start, suffix.start() - 4096) : suffix.end()]
        matches = [candidate for candidate in CELL_LINE_LIST.finditer(segment) if candidate.end() == len(segment)]
        match = matches[-1] if matches else None
        if not match:
            continue
        items = [x.strip() for x in re.split(r",|\band\b|&", match.group(1)) if x.strip()]
        if any(name_key(x) in dictionary for x in items):
            found += [x for x in items if name_key(x) not in dictionary and x not in found]
    return found


def cellosaurus_accession(name: str) -> tuple[str | None, str]:
    """Accession and lookup status for the Cellosaurus entry named ``name``."""
    query = urllib.parse.quote(f'id:"{name}"')
    body, status = download(f"{CELLOSAURUS_API}?q={query}&fields=id,ac&format=tsv&rows=20", 1 << 20, timeout=60)
    if body is None:
        return None, status
    for line in body.decode("utf-8", "replace").splitlines():
        cols = line.split("\t")
        if len(cols) >= 2 and cols[0] == name and CELLOSAURUS_AC.fullmatch(cols[1]):
            return cols[1], "ok"
    return None, "no_match"


def file_matches_cell_line(data_file: str, name: str) -> bool:
    basename = data_file.rsplit("/", 1)[-1]
    stem = re.sub(r"(?i)\.(?:raw|wiff2?|mzml|mzxml|d\.zip|d|baf|tdf|tsf)$", "", basename)
    return re.match(rf"{re.escape(name)}(?=$|[_\-. ])", stem, re.IGNORECASE) is not None


def write_listed_cell_lines(
    accession: str, project: dict, known: dict[str, str], acc_dir: Path
) -> tuple[int | None, str]:
    """Cell line and Cellosaurus accession of the data files whose name starts
    with a listed cell line (``listed_cell_lines``) that is a Cellosaurus
    primary name. Writes ``<PXD>.listed_cell_line.row_metadata.tsv`` and
    returns ``(number_of_data_files, status)``. A ``lookup_failed`` status
    preserves an existing output file.

    On the manually curated SDRFs of sdrf-annotated-datasets, the curated cell
    line is this name for 53/53 data files (6 projects, even accessions) and
    8/8 (9 projects, odd accessions).
    """
    rows = []
    lookup_failures: list[str] = []
    for name in listed_cell_lines(project, dictionary_names()):
        files = [f for f in sorted(known.values()) if file_matches_cell_line(f, name)]
        if not files:
            continue
        ac, status = cellosaurus_accession(name)
        if status == "no_match":
            continue
        if status != "ok":
            lookup_failures.append(f"{name}:{status}")
            continue
        assert ac is not None
        prov = {"source_file": f"Cellosaurus {ac}", "source_sheet": "cell line list in the project text", "source_row": "",
                "range_end": "", "archive_file": ""}
        for data_file in files:
            rows.append({"accession": accession, "data_file": data_file, "field": "cell_line", "value": name, **prov})
            rows.append({"accession": accession, "data_file": data_file, "field": "cellosaurus_accession", "value": ac, **prov})
    out = acc_dir / f"{accession}.listed_cell_line.row_metadata.tsv"
    if lookup_failures:
        status = "lookup_failed:" + "|".join(lookup_failures)
        return None, status.replace("\n", " ")
    if rows:
        acc_dir.mkdir(parents=True, exist_ok=True)
        with out.open("w", newline="", encoding="utf-8") as handle:
            writer = csv.DictWriter(handle, fieldnames=rows_tool.FIELDS, delimiter="\t", lineterminator="\n")
            writer.writeheader()
            writer.writerows(rows)
    elif out.exists():
        out.unlink()
    return len(rows) // 2, "ok" if rows else "no_match"


def reused_listed_cell_lines(accession: str, acc_dir: Path) -> tuple[int, str]:
    out = acc_dir / f"{accession}.listed_cell_line.row_metadata.tsv"
    if not out.is_file():
        return 0, "reused"
    with out.open(newline="", encoding="utf-8") as handle:
        files = {row["data_file"] for row in csv.DictReader(handle, delimiter="\t") if row.get("field") == "cell_line"}
    return len(files), "reused"


def fetch_accession(accession: str, snapshot: Path, root: Path, args: argparse.Namespace) -> dict:
    project = json.loads((snapshot / "projects" / f"{accession}.json").read_text())
    files_path = snapshot / "files" / f"{accession}.json"
    files = json.loads(files_path.read_text())
    acc_dir = root / accession
    src_dir = acc_dir / "sources"
    referenced = acc_dir / f"{accession}.referenced_protocol.txt"
    reference_status = "reused" if args.reuse and referenced.exists() else write_referenced_protocol(
        accession, project, snapshot, acc_dir
    )
    if args.reuse and (src_dir / "manifest.tsv").exists():
        listed, listed_status = reused_listed_cell_lines(accession, acc_dir)
        return {
            **extract_accession(accession, files_path, acc_dir, args.max_table_mb << 20),
            "referenced": reference_status,
            "listed_cell_line_files": listed,
            "listed_cell_line_status": listed_status,
        }
    listed, listed_status = write_listed_cell_lines(
        accession, project, data_inventory(files_path, acc_dir), acc_dir
    )
    src_dir.mkdir(parents=True, exist_ok=True)
    manifest = []

    for name, url in pride_tables(files, args.max_table_mb << 20):
        body, status = download(url, args.max_table_mb << 20)
        local = src_dir / f"pride_{safe_name(name)}"
        if body is not None:
            local.write_bytes(body)
        manifest.append({"url": url, "file": local.name if body is not None else "", "bytes": len(body or b""), "status": status})
    for name, url in large_result_tables(files, args.max_table_mb << 20):
        body, status = download_head(url, args.max_table_mb << 20)
        local = src_dir / f"pridehead_{safe_name(name)}"
        if body:
            local.write_bytes(body)
        manifest.append({"url": url, "file": local.name if body else "", "bytes": len(body or b""), "status": status})
    declared_organisms = [
        re.sub(r"\s*\([^()]*\)\s*$", "", str(o.get("name", ""))).strip() for o in project.get("organisms", [])
    ]
    deposited_documents = []
    max_document = getattr(args, "max_document_mb", 20) << 20
    for name, url in pride_documents(files, max_document):
        body, status = download(url, max_document)
        local = src_dir / f"document_{safe_name(name)}"
        text = None
        if body is not None:
            local.write_bytes(body)
            if name.lower().endswith(".docx"):
                text = docx_text(body)
            else:
                extracted = pdf_text(body)
                text = extracted.decode("utf-8", "replace") if extracted is not None else None
            if text:
                deposited_documents.append(f"Deposited document ({name}):\n{text}\n")
                status = "ok"
            else:
                status = f"{status}:text_unavailable"
        manifest.append({"url": url, "file": local.name if body is not None else "", "bytes": len(body or b""), "status": status})
    document_path = acc_dir / f"{accession}.deposited_document.evidence.txt"
    if deposited_documents:
        document_path.write_text("\n".join(deposited_documents), encoding="utf-8")
    elif document_path.exists():
        document_path.unlink()

    for name, url in spectronaut_experiments(files):
        body, status = download_range(url, SNE_HEAD_BYTES)
        local = src_dir / f"pridesne_{safe_name(name)}.tsv"
        rows: list[dict[str, str]] = []
        if body:
            rows, status = sne_species_rows(body, declared_organisms)
        if rows:
            with local.open("w", newline="", encoding="utf-8") as handle:
                writer = csv.DictWriter(handle, fieldnames=list(rows[0]), delimiter="\t", lineterminator="\n")
                writer.writeheader()
                writer.writerows(rows)
        elif body is not None and local.exists():
            # A completed refresh with no usable rows supersedes old evidence.
            local.unlink()
        manifest.append({"url": url, "file": local.name if rows else "", "bytes": len(body or b""), "status": f"sne_head:{status}"})

    abstracts = []
    publication_evidence = []
    curated = curated_publication_evidence(accession)
    if curated:
        publication_evidence.append(curated)
    supplement_evidence = []
    supplement_refresh_complete = True
    for rec in europe_pmc_records(project.get("references") or []):
        query = rec.get("query", "")
        if rec.get("status") != "ok":
            supplement_refresh_complete = False
            manifest.append({"url": query, "file": "", "bytes": 0, "status": rec.get("status", "")})
            continue
        abstract = re.sub(r"<[^>]+>", " ", rec.get("abstractText") or "")
        if abstract.strip():
            ident = ", ".join(f"{k.upper()} {rec[k]}" for k in ("pmid", "pmcid", "doi") if rec.get(k))
            abstracts.append(f"Publication abstract ({ident}): {rec.get('title', '')}\n{' '.join(abstract.split())}\n")
        pmcid = rec.get("pmcid") or ""
        if not pmcid:
            continue
        members, status = supplement_tables(pmcid, args.max_supplement_mb << 20, args.max_table_mb << 20)
        if status != "ok":
            supplement_refresh_complete = False
        manifest.append({"url": f"{EUROPE_PMC}/{pmcid}/supplementaryFiles", "file": "", "bytes": 0, "status": f"{status}:{len(members)} tables"})
        for name, data in members:
            local = src_dir / f"supp_{pmcid}_{safe_name(name)}"
            local.write_bytes(data)
            manifest.append({"url": f"{pmcid}:{name}", "file": local.name, "bytes": len(data), "status": "ok"})
            if name.lower().endswith(".pdf.txt"):
                supplement_evidence.append(
                    f"Supplementary document ({pmcid}, {name}):\n"
                    f"{data.decode('utf-8', 'replace')}\n"
                )
    if abstracts:
        (acc_dir / f"{accession}.abstract.evidence.txt").write_text("\n".join(abstracts), encoding="utf-8")
    publication_path = acc_dir / f"{accession}.publication.evidence.txt"
    if publication_evidence:
        publication_path.write_text("\n".join(publication_evidence), encoding="utf-8")
    elif publication_path.exists():
        publication_path.unlink()
    supplement_path = acc_dir / f"{accession}.supplement.evidence.txt"
    if supplement_refresh_complete and supplement_evidence:
        supplement_path.write_text("\n".join(supplement_evidence), encoding="utf-8")
    elif supplement_refresh_complete and supplement_path.exists():
        supplement_path.unlink()

    with (src_dir / "manifest.tsv").open("w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=["url", "file", "bytes", "status"], delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(manifest)
    return {
        **extract_accession(accession, files_path, acc_dir, args.max_table_mb << 20),
        "abstracts": len(abstracts),
        "referenced": reference_status,
        "listed_cell_line_files": listed,
        "listed_cell_line_status": listed_status,
    }


def extract_accession(accession: str, files_path: Path, acc_dir: Path, max_bytes: int) -> dict:
    """Run the row metadata extraction on the downloaded tables."""
    src_dir = acc_dir / "sources"
    # `search_*` files belong to fetch_search_parameters.py, which reads them
    # itself; the result does not depend on which tool ran first.
    tables = sorted(
        p for p in src_dir.iterdir()
        if p.suffix.lower() in TABLE_SUFFIXES and p.name != "manifest.tsv" and p.stat().st_size <= max_bytes
        and not p.name.startswith("search_")
    )
    known = data_inventory(files_path, acc_dir)
    project_path = files_path.parent.parent / "projects" / f"{accession}.json"
    organisms: list[str] = []
    declared = None
    protocol_text = ""
    if project_path.exists():
        project = json.loads(project_path.read_text(encoding="utf-8"))
        organisms = [
            re.sub(r"\s*\([^()]*\)\s*$", "", str(o.get("name", ""))).strip()
            for o in project.get("organisms", [])
        ]
        protocol_text = "\n".join(
            str(project.get(field) or "")
            for field in ("projectDescription", "sampleProcessingProtocol", "dataProcessingProtocol")
        )
        declared = rows_tool.declared_technical_replicate_count(
            protocol_text
        )
    archives: dict[str, list[str]] = {}
    for path in sorted(acc_dir.glob("*.archive_members.tsv")):
        with path.open(newline="", encoding="utf-8") as handle:
            for row in csv.DictReader(handle, delimiter="\t"):
                if row.get("archive_file") and row.get("member_data_file"):
                    archives.setdefault(row["archive_file"].strip(), []).append(row["member_data_file"].strip())
    rows, conflicts = rows_tool.extract(
        accession, tables, known, organisms, declared, archives, protocol_text
    )
    labels = run_labels_tool.run_labels(
        accession,
        [table for table in tables if not table.name.lower().startswith("pridehead_")],
        known,
    )
    run_labels_tool.write(acc_dir / f"{accession}.run_labels.tsv", labels)
    out = acc_dir / f"{accession}.depositor.row_metadata.tsv"
    if rows:
        with out.open("w", newline="", encoding="utf-8") as handle:
            writer = csv.DictWriter(handle, fieldnames=rows_tool.FIELDS, delimiter="\t", lineterminator="\n")
            writer.writeheader()
            writer.writerows(rows)
    elif out.exists():
        out.unlink()
    return {
        "accession": accession,
        "tables": len(tables),
        "row_values": len(rows),
        "conflicts": len(conflicts),
        "run_labels": len(labels),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--snapshot", required=True, type=Path)
    parser.add_argument("--accessions-file", required=True, type=Path)
    parser.add_argument("--annotations-dir", required=True, type=Path)
    parser.add_argument("--max-table-mb", type=int, default=10, help="largest table file to keep")
    parser.add_argument("--max-supplement-mb", type=int, default=300, help="largest supplement zip to download")
    parser.add_argument("--max-document-mb", type=int, default=20, help="largest deposited DOCX/PDF to download")
    parser.add_argument("--reuse", action="store_true", help="do not download again when sources/manifest.tsv exists")
    args = parser.parse_args()
    accessions = [a.strip().upper() for a in args.accessions_file.read_text().split() if a.strip()]
    for accession in accessions:
        try:
            print(json.dumps(fetch_accession(accession, args.snapshot, args.annotations_dir, args)), flush=True)
        except Exception as err:  # one accession must not stop the batch
            print(json.dumps({"accession": accession, "error": f"{type(err).__name__}: {err}"}), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
