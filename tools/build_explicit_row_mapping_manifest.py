#!/usr/bin/env python3
"""Emit reviewed, source-grounded explicit SDRF row mappings.

This tool consumes structured publication or PRIDE artifacts and only emits a row
when the source record itself contains the required RAW, sample/cell, replicate,
label, carrier, reference, and high-confidence mapping fields. It never infers
values from row order, filenames, or a project-level claim.
"""
from __future__ import annotations

import argparse
import csv
import json
import re
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
SCRIPTS = ROOT / "scripts"
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

from sdrf_structured_mapping_resolver import collect_records, norm_file  # noqa: E402

FIELDS = [
    "accession",
    "raw_file",
    "source_name",
    "cell_identifier",
    "organism_part",
    "disease",
    "treatment",
    "biological_replicate",
    "technical_replicate",
    "fraction_identifier",
    "sample_type",
    "cells_per_well",
    "label",
    "carrier_channel",
    "reference_channel",
    "design_source",
    "design_ref",
    "mapping_key",
    "mapping_confidence",
]

FIELD_KEYS = {
    "source_name": "source name",
    "cell_identifier": "characteristics[cell identifier]",
    "organism_part": "characteristics[organism part]",
    "disease": "characteristics[disease]",
    "treatment": "characteristics[treatment]",
    "biological_replicate": "characteristics[biological replicate]",
    "technical_replicate": "comment[technical replicate]",
    "fraction_identifier": "comment[fraction identifier]",
    "sample_type": "characteristics[sample type]",
    "cells_per_well": "characteristics[cells per well]",
    "label": "comment[label]",
    "carrier_channel": "comment[carrier channel]",
    "reference_channel": "comment[reference channel]",
}


def scalar(value: Any) -> str:
    return str(value or "").strip()


def raw_inventory(path: Path) -> set[str]:
    obj = json.loads(path.read_text(encoding="utf-8"))
    names: set[str] = set()

    def visit(value: Any) -> None:
        if isinstance(value, dict):
            for key, child in value.items():
                if key.casefold() in {"filename", "file_name", "fileName"}:
                    name = scalar(child)
                    if name:
                        names.add(norm_file(name))
                visit(child)
        elif isinstance(value, list):
            for child in value:
                visit(child)

    visit(obj)
    return names


def is_numeric(value: str) -> bool:
    return bool(re.fullmatch(r"\d+", value.strip()))


def build_rows(accession: str, raws: set[str], records: list[dict[str, str]]) -> list[dict[str, str]]:
    rows: list[dict[str, str]] = []
    seen: set[tuple[str, str, str]] = set()
    for index, record in enumerate(records, 1):
        raw = norm_file(record.get("raw_file", ""))
        if not raw or raw not in raws:
            continue
        if record.get("accession", accession).upper() not in {"", accession.upper()}:
            continue
        if scalar(record.get("_bundle_mapping_confidence")) != "high":
            continue
        values = {field: scalar(record.get(key)) for field, key in FIELD_KEYS.items()}
        required = (
            "source_name",
            "cell_identifier",
            "biological_replicate",
            "technical_replicate",
            "fraction_identifier",
            "sample_type",
            "cells_per_well",
            "label",
            "carrier_channel",
            "reference_channel",
        )
        if any(not values[field] for field in required):
            continue
        if values["sample_type"].casefold() not in {"single cell", "not available"}:
            continue
        if values["sample_type"].casefold() == "single cell":
            if not is_numeric(values["biological_replicate"]) or not is_numeric(values["cells_per_well"]):
                continue
            if values["cell_identifier"].casefold() in {"not available", "not applicable"}:
                continue
        else:
            if values["biological_replicate"].casefold() != "not applicable":
                continue
            if values["cells_per_well"].casefold() != "not applicable":
                continue
        if not is_numeric(values["technical_replicate"]) or not is_numeric(values["fraction_identifier"]):
            continue
        mapping_key = scalar(record.get("_bundle_mapping_key"))
        if mapping_key not in {"exact_raw_name", "exact_raw_name_channel", "date_sc_run_key"}:
            continue
        key = (raw, values["label"].casefold(), values["cell_identifier"].casefold())
        if key in seen:
            continue
        seen.add(key)
        source_path = scalar(record.get("source_path"))
        rows.append(
            {
                "accession": accession.upper(),
                "raw_file": raw,
                **values,
                "design_source": source_path,
                "design_ref": f"{source_path}:record:{index}",
                "mapping_key": mapping_key,
                "mapping_confidence": "high",
            }
        )
    rows.sort(key=lambda row: (row["raw_file"].casefold(), row["label"].casefold(), row["cell_identifier"].casefold()))
    return rows


def write_manifest(path: Path, rows: list[dict[str, str]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=FIELDS, delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def build(args: argparse.Namespace) -> dict[str, Any]:
    accession = args.accession.strip().upper()
    if not re.fullmatch(r"PXD\d{6,}", accession):
        raise SystemExit(f"invalid PRIDE accession: {accession}")
    raws = raw_inventory(args.raw_inventory)
    records = collect_records([path.resolve() for path in args.evidence_root], accession)
    rows = build_rows(accession, raws, records)
    write_manifest(args.output, rows)
    summary = {
        "accession": accession,
        "raw_inventory_count": len(raws),
        "structured_records": len(records),
        "manifest_rows": len(rows),
        "complete_raw_scope": len({row["raw_file"].casefold() for row in rows}) == len(raws),
        "output": str(args.output.resolve()),
    }
    print(json.dumps(summary, indent=2, sort_keys=True))
    return summary


def self_test() -> None:
    import tempfile

    with tempfile.TemporaryDirectory() as td:
        root = Path(td)
        source = root / "PXD900003_design.tsv"
        source.write_text(
            "accession\traw_file\tsource_name\tcell_identifier\tbiological_replicate\t"
            "technical_replicate\tfraction_identifier\tsample_type\tcells_per_well\tlabel\t"
            "carrier_channel\treference_channel\tmapping_key\tmapping_confidence\n"
            "PXD900003\tcell_a.RAW\tCell_1\tCell_1\t1\t1\t1\tsingle cell\t1\t"
            "TMT126\tTMT131\tnot applicable\texact_raw_name_channel\thigh\n",
            encoding="utf-8",
        )
        inventory = root / "files.json"
        inventory.write_text(json.dumps({"files": [{"fileName": "cell_a.RAW"}]}), encoding="utf-8")
        out = root / "manifest.tsv"
        summary = build(
            argparse.Namespace(
                accession="PXD900003",
                raw_inventory=inventory,
                evidence_root=[source],
                output=out,
            )
        )
        assert summary["manifest_rows"] == 1
        row = next(csv.DictReader(out.open(), delimiter="\t"))
        assert row["cell_identifier"] == "Cell_1"
        assert row["mapping_confidence"] == "high"
    print("build_explicit_row_mapping_manifest self-test: PASS")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--accession")
    parser.add_argument("--raw-inventory", type=Path)
    parser.add_argument("--evidence-root", type=Path, action="append", default=[])
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return 0
    if not args.accession or not args.raw_inventory or not args.evidence_root or not args.output:
        raise SystemExit("--accession, --raw-inventory, --evidence-root, and --output are required")
    build(args)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
