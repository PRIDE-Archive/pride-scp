#!/usr/bin/env python3
"""Build a conservative publication-to-RAW crosswalk and evidence packet.

This tool never maps a RAW file from filename resemblance, row order, or a
study-level claim. A mapping is emitted only when one source line contains an
exact inventory RAW name and an explicit sample/patient identifier.
"""

from __future__ import annotations

import argparse
import csv
import hashlib
import json
import re
from pathlib import Path
from typing import Any


MAPPING_FIELDS = [
    "accession",
    "raw_file",
    "source_name",
    "cell_identifier",
    "organism_part",
    "disease",
    "treatment",
    "biological_replicate",
    "technical_replicate",
    "sample_type",
    "cells_per_well",
    "fraction_identifier",
    "label",
    "carrier_channel",
    "reference_channel",
    "mapping_key",
    "mapping_confidence",
    "design_source",
    "design_ref",
]


def read_tsv(path: Path) -> list[dict[str, str]]:
    with path.open(newline="", encoding="utf-8") as handle:
        return list(csv.DictReader(handle, delimiter="\t"))


def raw_names(value: Any) -> list[str]:
    if isinstance(value, list):
        items = value
    elif isinstance(value, dict):
        items = value.get("files") or value.get("content") or value.get("results") or []
    else:
        items = []
    names: list[str] = []
    for item in items:
        if not isinstance(item, dict):
            continue
        name = str(item.get("fileName") or item.get("file_name") or "").strip()
        if name.lower().endswith(".raw"):
            names.append(name)
    return sorted(set(names), key=str.casefold)


def source_paths(manifest: Path, accession: str) -> list[Path]:
    paths: set[Path] = set()
    base = manifest.parent
    for row in read_tsv(manifest):
        if row.get("accession", "").strip().upper() != accession.upper():
            continue
        for key in (
            "publication_content_text_path",
            "publication_content_path",
            "publication_supplementary_path",
        ):
            value = row.get(key, "").strip()
            if value:
                path = Path(value)
                if not path.is_absolute():
                    path = base / path
                if path.is_file() and path.suffix.lower() in {
                    ".csv",
                    ".json",
                    ".jsonl",
                    ".md",
                    ".tsv",
                    ".txt",
                    ".xml",
                    ".xls",
                    ".xlsx",
                }:
                    paths.add(path.resolve())
    return sorted(paths)


def quote_for(text: str, pattern: re.Pattern[str], value: str) -> tuple[int, str] | None:
    for number, line in enumerate(text.splitlines(), 1):
        if pattern.search(line):
            return number, line.strip()[:1200]
    return None


def claim(
    field: str,
    value: str,
    source: Path,
    line_number: int,
    quote: str,
    scope: str,
    status: str = "supported",
) -> dict[str, Any]:
    return {
        "field": field,
        "value": value,
        "scope": scope,
        "status": status,
        "source_path": str(source),
        "line": line_number,
        "quote": quote,
        "sha256": hashlib.sha256(source.read_bytes()).hexdigest(),
    }


def extract_claims(paths: list[Path]) -> list[dict[str, Any]]:
    rules = [
        ("disease", "triple-negative breast cancer", re.compile(r"triple[- ]negative breast cancer", re.I), "project"),
        ("organism_part", "breast", re.compile(r"\bbreast\b", re.I), "project"),
        ("enrichment_process", "phosphopeptide enrichment", re.compile(r"TiO2[- ]IMAC|phospho[- ]purif", re.I), "project"),
        ("phenotype", "relapse", re.compile(r"\brelapsed?\b|\bnon[- ]relapsed?\b", re.I), "group"),
        ("phenotype", "aggressive or indolent", re.compile(r"aggressive.*indolent|indolent.*aggressive", re.I), "group"),
        ("cell_line", "TNBC cell lines", re.compile(r"TNBC cell lines", re.I), "group"),
    ]
    claims: list[dict[str, Any]] = []
    seen: set[tuple[str, str, str]] = set()
    for path in paths:
        if path.suffix.lower() not in {
            ".csv",
            ".json",
            ".jsonl",
            ".md",
            ".tsv",
            ".txt",
            ".xml",
        }:
            continue
        text = path.read_text(encoding="utf-8", errors="replace")
        for field, value, pattern, scope in rules:
            found = quote_for(text, pattern, value)
            if found is None:
                continue
            line_number, quote = found
            key = (field, value, str(path))
            if key not in seen:
                seen.add(key)
                claims.append(claim(field, value, path, line_number, quote, scope))
    return claims


def extract_mappings(accession: str, raws: list[str], paths: list[Path]) -> list[dict[str, str]]:
    patterns = {raw: re.compile(re.escape(raw), re.I) for raw in raws}
    rows: list[dict[str, str]] = []
    seen: set[str] = set()
    source_pattern = re.compile(r"\b(?:Sample[ _-]?\d+|B\d{8})\b", re.I)
    for path in paths:
        if path.suffix.lower() not in {
            ".csv",
            ".json",
            ".jsonl",
            ".md",
            ".tsv",
            ".txt",
            ".xml",
        }:
            continue
        text = path.read_text(encoding="utf-8", errors="replace")
        for line_number, line in enumerate(text.splitlines(), 1):
            matches = [raw for raw, pattern in patterns.items() if pattern.search(line)]
            identifiers = source_pattern.findall(line)
            if len(matches) != 1 or len(identifiers) != 1:
                continue
            raw = matches[0]
            if raw in seen:
                continue
            identifier = re.sub(r"[^A-Za-z0-9_.-]+", "_", identifiers[0])
            rows.append(
                {
                    "accession": accession,
                    "raw_file": raw,
                    "source_name": identifier,
                    "cell_identifier": "not applicable",
                    "organism_part": "not available",
                    "disease": "not available",
                    "treatment": "not available",
                    "biological_replicate": "not applicable",
                    "technical_replicate": "1",
                    "sample_type": "not available",
                    "cells_per_well": "not applicable",
                    "fraction_identifier": "1",
                    "label": "not applicable",
                    "carrier_channel": "not applicable",
                    "reference_channel": "not applicable",
                    "mapping_key": "exact_raw_name",
                    "mapping_confidence": "high",
                    "design_source": str(path),
                    "design_ref": f"line:{line_number}",
                }
            )
            seen.add(raw)
    return rows


def write_tsv(path: Path, rows: list[dict[str, str]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=MAPPING_FIELDS, delimiter="\t")
        writer.writeheader()
        writer.writerows(rows)


def build(args: argparse.Namespace) -> dict[str, Any]:
    accession = args.accession.upper()
    manifest = Path(args.publication_manifest).resolve()
    inventory = json.loads(Path(args.raw_inventory).read_text(encoding="utf-8"))
    raws = raw_names(inventory)
    paths = source_paths(manifest, accession)
    claims = extract_claims(paths)
    mappings = extract_mappings(accession, raws, paths)
    fields: dict[str, str] = {}
    field_claims: dict[str, list[dict[str, Any]]] = {}
    for item in claims:
        field_claims.setdefault(item["field"], []).append(item)
    for field, items in field_claims.items():
        values = {item["value"] for item in items if item["scope"] == "project"}
        if len(values) == 1:
            fields[field] = next(iter(values))
    output = Path(args.output_dir).resolve()
    output.mkdir(parents=True, exist_ok=True)
    write_tsv(output / f"{accession}.publication_crosswalk.tsv", mappings)
    packet = {
        "accession": accession,
        "packet_type": "publication_crosswalk",
        "raw_inventory_count": len(raws),
        "mapped_raw_count": len(mappings),
        "unmapped_raw_count": max(0, len(raws) - len(mappings)),
        "mapping_policy": "exact RAW and explicit sample identifier on one source line",
        "claims": claims,
        "sdrf_fields": fields,
        "claim_provenance": field_claims,
        "mappings": mappings,
        "unresolved": [raw for raw in raws if raw not in {row["raw_file"] for row in mappings}],
        "source_paths": [str(path) for path in paths],
    }
    packet_path = output / f"{accession}.publication_crosswalk.json"
    packet_path.write_text(json.dumps(packet, indent=2, sort_keys=True), encoding="utf-8")
    return {
        "accession": accession,
        "source_files": len(paths),
        "raw_files": len(raws),
        "mappings": len(mappings),
        "claims": len(claims),
        "crosswalk_tsv": str((output / f"{accession}.publication_crosswalk.tsv").resolve()),
        "evidence_json": str(packet_path.resolve()),
    }


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--accession", required=True)
    parser.add_argument("--publication-manifest", required=True)
    parser.add_argument("--raw-inventory", required=True)
    parser.add_argument("--output-dir", required=True)
    args = parser.parse_args()
    print(json.dumps(build(args), indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
