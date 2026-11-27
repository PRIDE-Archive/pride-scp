#!/usr/bin/env python3
"""Download and extract publication evidence for SDRF annotation.

The output manifest is accepted by the SDRF CLI's ``--publication-manifest``
option. Every extracted text file keeps a sidecar provenance record with the
source URL, retrieval time, SHA-256, and archive member. No biological row
mapping is inferred here.
"""

from __future__ import annotations

import argparse
import csv
import hashlib
import html
import io
import json
import re
import sys
import zipfile
from datetime import datetime, timezone
from pathlib import Path
from typing import Any
from urllib.parse import urlparse
from xml.etree import ElementTree as ET

import requests


SCRIPT_DIR = Path(__file__).resolve().parent
STAGES_DIR = SCRIPT_DIR.parent / "python" / "stages"
sys.path.insert(0, str(STAGES_DIR))
from pride_scp_pipeline_common import (  # noqa: E402
    build_session,
    extract_pdf_text,
    pmc_idconv_lookup,
    text_value,
)


DEFAULT_MAX_BYTES = 50 * 1024 * 1024
DEFAULT_MAX_MEMBER_BYTES = 20 * 1024 * 1024
URL_FIELDS = (
    "publication_pdf_candidate_url",
    "publication_url",
    "supplementary_url",
    "supplementary_urls",
    "supplementary_file_url",
    "publication_supplement_url",
    "publication_supplementary_url",
)


def local_name(tag: str) -> str:
    return tag.rsplit("}", 1)[-1]


def safe_name(value: str, fallback: str = "source") -> str:
    value = re.sub(r"[^A-Za-z0-9._-]+", "_", value).strip("._")
    return value[:160] or fallback


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def urls_from_value(value: str) -> list[str]:
    return re.findall(r"https?://[^\s,;]+", value or "")


def source_filename(source_url: str, source_kind: str) -> str:
    name = safe_name(source_url.rsplit("/", 1)[-1] or source_kind)
    if "." not in Path(name).name:
        if source_kind == "europe_pmc_fulltext_xml":
            return f"{name}.xml"
        if source_kind == "publication_url":
            return f"{name}.html"
    return name


def source_urls(row: dict[str, str], pmcid: str) -> list[tuple[str, str]]:
    out: list[tuple[str, str]] = []
    seen: set[str] = set()
    for field in URL_FIELDS:
        for url in urls_from_value(text_value(row.get(field))):
            if url not in seen:
                seen.add(url)
                out.append((url, field))
    if pmcid:
        pmcid = pmcid if pmcid.upper().startswith("PMC") else f"PMC{pmcid}"
        fulltext = (
            "https://www.ebi.ac.uk/europepmc/webservices/rest/"
            f"{pmcid}/fullTextXML"
        )
        if fulltext not in seen:
            seen.add(fulltext)
            out.append((fulltext, "europe_pmc_fulltext_xml"))
        supplement = (
            "https://www.ebi.ac.uk/europepmc/webservices/rest/"
            f"{pmcid}/supplementaryFiles"
        )
        if supplement not in seen:
            out.append((supplement, "europe_pmc_supplementary_files"))
    return out


def read_tsv(path: Path) -> list[dict[str, str]]:
    with path.open(newline="", encoding="utf-8") as handle:
        return list(csv.DictReader(handle, delimiter="\t"))


def write_tsv(path: Path, rows: list[dict[str, str]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fields = [
        "accession",
        "publication_content_path",
        "publication_content_text_path",
        "publication_content_source",
        "publication_content_kind",
        "publication_content_sha256",
        "publication_content_member",
    ]
    with path.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=fields, delimiter="\t")
        writer.writeheader()
        writer.writerows(rows)


def download_bounded(
    session: requests.Session,
    url: str,
    *,
    timeout: float,
    max_bytes: int,
) -> bytes:
    parsed = urlparse(url)
    if parsed.scheme not in {"http", "https"} or not parsed.netloc:
        raise ValueError(f"unsupported source URL: {url}")
    response = session.get(
        url,
        timeout=timeout,
        stream=True,
        allow_redirects=True,
        headers={"Accept": "*/*"},
    )
    response.raise_for_status()
    length = response.headers.get("Content-Length")
    if length and int(length) > max_bytes:
        raise ValueError(f"source exceeds byte limit: {length} > {max_bytes}")
    chunks: list[bytes] = []
    total = 0
    for chunk in response.iter_content(chunk_size=1024 * 256):
        if not chunk:
            continue
        total += len(chunk)
        if total > max_bytes:
            raise ValueError(f"source exceeds byte limit while downloading: {max_bytes}")
        chunks.append(chunk)
    return b"".join(chunks)


def xml_text(data: bytes) -> str:
    root = ET.fromstring(data)
    parts: list[str] = []
    for elem in root.iter():
        if local_name(elem.tag) in {"title", "p", "paragraph", "td", "th", "caption", "text"}:
            value = " ".join("".join(elem.itertext()).split())
            if value and (not parts or parts[-1] != value):
                parts.append(value)
    if not parts:
        parts = [" ".join("".join(root.itertext()).split())]
    return "\n".join(x for x in parts if x).strip() + "\n"


def docx_text(data: bytes) -> str:
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        xml = archive.read("word/document.xml")
    root = ET.fromstring(xml)
    paragraphs: list[str] = []
    for paragraph in root.iter():
        if local_name(paragraph.tag) != "p":
            continue
        value = "".join(
            text or ""
            for node in paragraph.iter()
            if local_name(node.tag) == "t"
            for text in [node.text]
        ).strip()
        if value:
            paragraphs.append(value)
    return "\n".join(paragraphs).strip() + "\n"


def xlsx_text(data: bytes) -> str:
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        shared: list[str] = []
        if "xl/sharedStrings.xml" in archive.namelist():
            root = ET.fromstring(archive.read("xl/sharedStrings.xml"))
            for item in root.iter():
                if local_name(item.tag) == "si":
                    shared.append("".join(x.text or "" for x in item.iter() if local_name(x.tag) == "t"))
        sheets = sorted(
            name for name in archive.namelist()
            if name.startswith("xl/worksheets/sheet") and name.endswith(".xml")
        )
        lines: list[str] = []
        for sheet in sheets:
            root = ET.fromstring(archive.read(sheet))
            for row in root.iter():
                if local_name(row.tag) != "row":
                    continue
                values: list[str] = []
                for cell in row:
                    if local_name(cell.tag) != "c":
                        continue
                    value = next((x.text or "" for x in cell.iter() if local_name(x.tag) == "v"), "")
                    if cell.attrib.get("t") == "s" and value.isdigit() and int(value) < len(shared):
                        value = shared[int(value)]
                    values.append(" ".join(value.split()))
                if values and any(values):
                    lines.append("\t".join(values))
        return "\n".join(lines).strip() + "\n"


def text_from_bytes(data: bytes, suffix: str, path: Path | None = None) -> tuple[str, str]:
    lower = suffix.lower()
    if lower == ".pdf":
        if path is None:
            raise ValueError("PDF extraction requires a local path")
        text, backend, error = extract_pdf_text(path)
        if not text:
            raise ValueError(error or "PDF text extraction returned no text")
        return text, backend
    if lower == ".xlsx":
        return xlsx_text(data), "xlsx_xml"
    if lower == ".docx":
        return docx_text(data), "docx_xml"
    if lower in {".xml", ".jats"}:
        return xml_text(data), "xml_text"
    if lower in {".html", ".htm"}:
        value = re.sub(r"<[^>]+>", " ", data.decode("utf-8", errors="replace"))
        return html.unescape("\n".join(x.strip() for x in value.splitlines() if x.strip())) + "\n", "html_text"
    return data.decode("utf-8", errors="replace"), "utf8_text"


def write_text_artifact(
    data: bytes,
    *,
    suffix: str,
    output_path: Path,
) -> tuple[Path, str, int]:
    output_path.parent.mkdir(parents=True, exist_ok=True)
    source_path = output_path.with_suffix(suffix or ".bin")
    source_path.write_bytes(data)
    text, backend = text_from_bytes(data, suffix, source_path)
    text_path = output_path.with_suffix(".txt")
    text_path.write_text(text, encoding="utf-8")
    return text_path, backend, len(text)


def extract_source(
    data: bytes,
    *,
    source_path: Path,
    max_member_bytes: int,
) -> list[dict[str, Any]]:
    source_path.parent.mkdir(parents=True, exist_ok=True)
    source_path.write_bytes(data)
    records: list[dict[str, Any]] = []

    def add_text(payload: bytes, name: str, member: str = "") -> None:
        suffix = Path(name).suffix.lower()
        if not suffix and member:
            suffix = Path(member).suffix.lower()
        if suffix not in {".pdf", ".xlsx", ".docx", ".xml", ".jats", ".html", ".htm", ".txt", ".tsv", ".csv", ".json"}:
            return
        stem = safe_name(Path(name).stem or "artifact")
        target = source_path.parent / f"{safe_name(source_path.stem)}__{stem}"
        if member:
            target = source_path.parent / f"{safe_name(source_path.stem)}__{safe_name(member.replace('/', '__'))}"
        try:
            text_path, backend, chars = write_text_artifact(payload, suffix=suffix, output_path=target)
        except Exception as exc:
            records.append({"member": member, "status": "extraction_error", "error": f"{type(exc).__name__}: {exc}"})
            return
        records.append({"member": member, "status": "extracted", "text_path": str(text_path.resolve()), "backend": backend, "characters": chars})

    if source_path.suffix.lower() in {".xlsx", ".docx"}:
        add_text(data, source_path.name)
    elif zipfile.is_zipfile(io.BytesIO(data)):
        with zipfile.ZipFile(io.BytesIO(data)) as archive:
            for info in archive.infolist():
                if info.is_dir() or info.file_size > max_member_bytes:
                    continue
                name = info.filename
                payload = archive.read(info)
                if name.lower().endswith((".zip", ".xlsx", ".docx")) and name.lower().endswith(".zip"):
                    continue
                add_text(payload, name, name)
    else:
        add_text(data, source_path.name)
    return records


def resolve_pmcid(row: dict[str, str], session: requests.Session, timeout: float) -> str:
    pmcid = text_value(row.get("publication_pmcid"))
    if pmcid:
        return pmcid if pmcid.upper().startswith("PMC") else f"PMC{pmcid}"
    record = pmc_idconv_lookup(
        session,
        doi=text_value(row.get("publication_doi")),
        pmid=text_value(row.get("publication_pmid")),
        timeout=timeout,
        tool="pride_scp_publication_evidence",
    )
    pmcid = text_value(record.get("pmcid")) if record else ""
    if pmcid:
        return pmcid
    return accession_cited_pmcid(session, text_value(row.get("accession")), timeout)


def accession_cited_pmcid(session: requests.Session, accession: str, timeout: float) -> str:
    """Find the one open-access article whose full text cites this PXD.

    PRIDE records often lack a reference until long after publication. Europe
    PMC full-text search on the exact accession recovers the paper that
    deposited it. Fail closed: only a single open-access hit is accepted,
    because several citing papers may reuse the dataset.
    """
    if not re.fullmatch(r"PXD\d{6}", accession.upper()):
        return ""
    try:
        data = session.get(
            "https://www.ebi.ac.uk/europepmc/webservices/rest/search",
            params={
                "query": f'"{accession.upper()}" AND OPEN_ACCESS:Y',
                "format": "json",
                "resultType": "lite",
                "pageSize": 5,
            },
            headers={"Accept": "application/json"},
            timeout=timeout,
        ).json()
    except Exception:
        return ""
    hits = [
        text_value(item.get("pmcid"))
        for item in (data.get("resultList", {}).get("result", []) or [])
        if isinstance(item, dict) and text_value(item.get("pmcid"))
    ]
    return hits[0] if len(hits) == 1 else ""


def process_row(
    row: dict[str, str],
    *,
    session: requests.Session,
    output_dir: Path,
    timeout: float,
    max_bytes: int,
    max_member_bytes: int,
) -> tuple[list[dict[str, str]], list[dict[str, Any]]]:
    accession = text_value(row.get("accession")).upper()
    if not accession:
        return [], []
    pmcid = resolve_pmcid(row, session, timeout)
    sources = source_urls(row, pmcid)
    manifest_rows: list[dict[str, str]] = []
    evidence: list[dict[str, Any]] = []
    seen: set[str] = set()
    for field in ("publication_content_text_path",):
        existing = Path(text_value(row.get(field)))
        if not existing.is_file():
            continue
        digest = sha256_bytes(existing.read_bytes())
        seen.add(str(existing.resolve()))
        manifest_rows.append({
            "accession": accession,
            "publication_content_path": text_value(row.get("publication_content_path")) or str(existing.resolve()),
            "publication_content_text_path": str(existing.resolve()),
            "publication_content_source": text_value(row.get("publication_content_source")) or "existing_local_source",
            "publication_content_kind": "existing_local_source",
            "publication_content_sha256": digest,
            "publication_content_member": "",
        })
        evidence.append({
            "id": f"{accession}:publication:local:{digest[:16]}",
            "accession": accession,
            "source_kind": "existing_local_source",
            "source_url": text_value(row.get("publication_content_source")),
            "path": str(existing.resolve()),
            "sha256": digest,
            "status": "reused",
        })
    for source_url, source_kind in sources:
        if source_url in seen:
            continue
        seen.add(source_url)
        try:
            data = download_bounded(session, source_url, timeout=timeout, max_bytes=max_bytes)
            digest = sha256_bytes(data)
            filename = source_filename(source_url, source_kind)
            base = output_dir / accession / digest[:16]
            source_path = base / filename
            records = extract_source(
                data,
                source_path=source_path,
                max_member_bytes=max_member_bytes,
            )
            for record in records:
                if record.get("status") != "extracted":
                    continue
                manifest_rows.append({
                    "accession": accession,
                    "publication_content_path": str(source_path.resolve()),
                    "publication_content_text_path": record["text_path"],
                    "publication_content_source": source_url,
                    "publication_content_kind": source_kind,
                    "publication_content_sha256": digest,
                    "publication_content_member": record.get("member", ""),
                })
                evidence.append({
                    "id": f"{accession}:publication:{digest[:16]}:{safe_name(record.get('member') or 'root')}",
                    "accession": accession,
                    "source_kind": source_kind,
                    "source_url": source_url,
                    "sha256": digest,
                    "retrieved_at": datetime.now(timezone.utc).isoformat(),
                    **record,
                })
        except Exception as exc:
            evidence.append({
                "id": f"{accession}:publication:error:{safe_name(source_url)}",
                "accession": accession,
                "source_kind": source_kind,
                "source_url": source_url,
                "status": "download_error",
                "error": f"{type(exc).__name__}: {exc}",
            })
    return manifest_rows, evidence


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("input_tsv", help="Publication manifest from stage 1 or stage 3")
    parser.add_argument("--output-dir", default="publication_evidence")
    parser.add_argument("--output-manifest", default="publication_evidence_manifest.tsv")
    parser.add_argument("--output-json", default="publication_evidence.json")
    parser.add_argument("--timeout", type=float, default=60.0)
    parser.add_argument("--max-bytes", type=int, default=DEFAULT_MAX_BYTES)
    parser.add_argument("--max-member-bytes", type=int, default=DEFAULT_MAX_MEMBER_BYTES)
    parser.add_argument("--user-agent", default="PRIDE-SCP-publication-evidence/1.0")
    parser.add_argument("--accessions-file", default="")
    args = parser.parse_args()

    rows = read_tsv(Path(args.input_tsv))
    if args.accessions_file:
        allowed = {
            line.strip().upper()
            for line in Path(args.accessions_file).read_text(encoding="utf-8").splitlines()
            if line.strip()
        }
        rows = [row for row in rows if text_value(row.get("accession")).upper() in allowed]

    session = build_session(user_agent=args.user_agent, retries=1, backoff=0.2)
    output_dir = Path(args.output_dir)
    manifest_rows: list[dict[str, str]] = []
    evidence: list[dict[str, Any]] = []
    for row in rows:
        current_manifest, current_evidence = process_row(
            row,
            session=session,
            output_dir=output_dir,
            timeout=args.timeout,
            max_bytes=args.max_bytes,
            max_member_bytes=args.max_member_bytes,
        )
        manifest_rows.extend(current_manifest)
        evidence.extend(current_evidence)

    write_tsv(Path(args.output_manifest), manifest_rows)
    Path(args.output_json).write_text(json.dumps(evidence, indent=2, sort_keys=True), encoding="utf-8")
    print(json.dumps({"manifest_rows": len(manifest_rows), "evidence_records": len(evidence)}, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
