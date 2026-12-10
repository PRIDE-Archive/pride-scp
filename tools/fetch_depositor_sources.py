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
import sys
import time
import urllib.parse
import urllib.request
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import extract_depositor_row_metadata as rows_tool  # noqa: E402

TABLE_SUFFIXES = {".xlsx", ".csv", ".tsv", ".txt"}
EUROPE_PMC = "https://www.ebi.ac.uk/europepmc/webservices/rest"
USER_AGENT = "pride-scp-fetch-depositor-sources"


def http_url(url: str) -> str:
    # The PRIDE FTP host serves the archive over plain HTTP; HTTPS is refused.
    return re.sub(r"^(?:ftp|https)://ftp\.pride\.ebi\.ac\.uk/", "http://ftp.pride.ebi.ac.uk/", url)


def download(
    url: str, max_bytes: int, timeout: float = 120, retries: int = 3, deadline: float = 900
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
        if Path(name).suffix.lower() in TABLE_SUFFIXES and info.file_size <= max_member and "sdrf" not in name.lower():
            out.append((name, archive.read(info)))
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
        return {**extract_accession(accession, files_path, acc_dir, args.max_table_mb << 20), "referenced": reference_status}
    src_dir.mkdir(parents=True, exist_ok=True)
    manifest = []

    for name, url in pride_tables(files, args.max_table_mb << 20):
        body, status = download(url, args.max_table_mb << 20)
        local = src_dir / f"pride_{safe_name(name)}"
        if body is not None:
            local.write_bytes(body)
        manifest.append({"url": url, "file": local.name if body is not None else "", "bytes": len(body or b""), "status": status})

    abstracts = []
    for rec in europe_pmc_records(project.get("references") or []):
        query = rec.get("query", "")
        if rec.get("status") != "ok":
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
        manifest.append({"url": f"{EUROPE_PMC}/{pmcid}/supplementaryFiles", "file": "", "bytes": 0, "status": f"{status}:{len(members)} tables"})
        for name, data in members:
            local = src_dir / f"supp_{pmcid}_{safe_name(name)}"
            local.write_bytes(data)
            manifest.append({"url": f"{pmcid}:{name}", "file": local.name, "bytes": len(data), "status": "ok"})
    if abstracts:
        (acc_dir / f"{accession}.abstract.evidence.txt").write_text("\n".join(abstracts), encoding="utf-8")

    with (src_dir / "manifest.tsv").open("w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=["url", "file", "bytes", "status"], delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(manifest)
    return {
        **extract_accession(accession, files_path, acc_dir, args.max_table_mb << 20),
        "abstracts": len(abstracts),
        "referenced": reference_status,
    }


def extract_accession(accession: str, files_path: Path, acc_dir: Path, max_bytes: int) -> dict:
    """Run the row metadata extraction on the downloaded tables."""
    src_dir = acc_dir / "sources"
    tables = sorted(
        p for p in src_dir.iterdir()
        if p.suffix.lower() in TABLE_SUFFIXES and p.name != "manifest.tsv" and p.stat().st_size <= max_bytes
    )
    known = rows_tool.inventory(files_path)
    for member in archive_member_names(acc_dir):
        known.setdefault(member.lower(), member)
    rows, conflicts = rows_tool.extract(accession, tables, known) if tables else ([], [])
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
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--snapshot", required=True, type=Path)
    parser.add_argument("--accessions-file", required=True, type=Path)
    parser.add_argument("--annotations-dir", required=True, type=Path)
    parser.add_argument("--max-table-mb", type=int, default=10, help="largest table file to keep")
    parser.add_argument("--max-supplement-mb", type=int, default=300, help="largest supplement zip to download")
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
