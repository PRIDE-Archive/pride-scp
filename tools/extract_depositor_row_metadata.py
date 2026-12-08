#!/usr/bin/env python3
"""Extract per-data-file metadata from depositor spreadsheets/tables.

Depositors often upload a small mapping workbook (``.xlsx``/``.tsv``/``.csv``)
next to their RAW files, e.g. ``FileName | organism | condition``. This tool
reads such tables with the standard library only, keeps rows whose filename
column matches a data file in the PRIDE inventory, and writes a long-format
TSV that the SDRF generator loads from ``<annotations-dir>/<PXD>/``:

    accession, data_file, field, value, source_file, source_sheet, source_row

Run-group tables (a "Raw file tags" column naming date/name tags plus a
"Sample type" description) give the organism for every inventory file that
carries one of the tags as a delimited name token, when the description names
exactly one organism; mixtures (HYE, "HeLa+Yeast") give "not applicable".

Only columns whose header names a supported SDRF field are exported:
organism/species, label (a channel set such as ``dimethyl_0_4_8``), scan mode
(acquisition), instrument and target (the target-channel material). Values
are copied verbatim; canonicalisation happens in the generator. A data file
with conflicting non-empty values for one field across sheets is dropped for
that field (fail closed) and reported on stderr.

Some depositors abbreviate replicate series as a first file name plus the tail
of the last one (for example ``run_01_S3-D1_1_4279.d`` with ``05_S3-D5_1_4283.d``
in a "replicates" column) and name the containing archive. Such rows are
written with ``range_end`` (the tail) and ``archive_file``; the generator
resolves them against the data files it actually knows.
"""

from __future__ import annotations

import argparse
import csv
import io
import json
import re
import sys
import zipfile
from pathlib import Path
from xml.etree import ElementTree as ET

FILE_HEADER = re.compile(r"(?i)^\s*(file ?name|raw ?file(?: ?name)?|data ?file|file)\s*$")
FIELD_HEADERS = {
    "organism": re.compile(r"(?i)^\s*(organism|species)\s*$"),
    "label_channels": re.compile(r"(?i)^\s*label\s*$"),
    "proteomics_data_acquisition_method": re.compile(r"(?i)^\s*(scan mode|acquisition( mode| method)?)\s*$"),
    "instrument": re.compile(r"(?i)^\s*instrument\s*$"),
    "target_sample": re.compile(r"(?i)^\s*target\s*$"),
}
# Run-group tables: one row per experiment, naming the RAW-file tags (dates or
# name fragments) that belong to it and describing the sample in free text.
TAG_HEADER = re.compile(r"(?i)^\s*(raw ?)?file ?(name ?)?tags?\s*$")
DESCRIPTION_HEADER = re.compile(r"(?i)^\s*sample( ?type| ?description)?\s*$")
MIXTURE = re.compile(r"(?i)\bhye\b|triple proteome|two[- ]proteome|double proteome|\w\s*\+\s*\w")
DESCRIPTION_TAXA = {
    "Mus musculus": re.compile(r"(?i)\b(mouse|murine|mus musculus)\b"),
    "Homo sapiens": re.compile(r"(?i)\b(human|homo sapiens|hela|hek ?293\w*)\b"),
    "Saccharomyces cerevisiae": re.compile(r"(?i)\b(yeast|saccharomyces)\b"),
    "Escherichia coli": re.compile(r"(?i)\b(e\. ?coli|escherichia)\b"),
}
RANGE_HEADER = re.compile(r"(?i)^\s*raw file name replicates\b.*$")
ARCHIVE_HEADER = re.compile(r"(?i)^\s*file raw\s*$")
FIELDS = [
    "accession", "data_file", "field", "value", "source_file", "source_sheet", "source_row",
    "range_end", "archive_file",
]
BLANK = {"", "-", "n/a", "na"}


def local(tag: str) -> str:
    return tag.rsplit("}", 1)[-1]


def col_index(ref: str) -> int:
    letters = re.match(r"[A-Z]+", ref).group(0)
    n = 0
    for ch in letters:
        n = n * 26 + ord(ch) - 64
    return n - 1


def xlsx_tables(data: bytes) -> list[tuple[str, list[list[str]]]]:
    """Return (sheet name, rows) with merged ranges filled from their anchor."""
    with zipfile.ZipFile(io.BytesIO(data)) as zf:
        shared: list[str] = []
        if "xl/sharedStrings.xml" in zf.namelist():
            for si in ET.fromstring(zf.read("xl/sharedStrings.xml")):
                if local(si.tag) == "si":
                    shared.append("".join(t.text or "" for t in si.iter() if local(t.tag) == "t"))
        wb = ET.fromstring(zf.read("xl/workbook.xml"))
        rels = ET.fromstring(zf.read("xl/_rels/workbook.xml.rels"))
        targets = {r.attrib["Id"]: r.attrib["Target"] for r in rels}
        out = []
        for sheet in wb.iter():
            if local(sheet.tag) != "sheet":
                continue
            rid = next(v for k, v in sheet.attrib.items() if local(k) == "id")
            target = targets[rid].lstrip("/")
            path = target if target.startswith("xl/") else f"xl/{target}"
            root = ET.fromstring(zf.read(path))
            cells: dict[tuple[int, int], str] = {}
            for c in root.iter():
                if local(c.tag) != "c" or "r" not in c.attrib:
                    continue
                ref = c.attrib["r"]
                row = int(re.search(r"\d+", ref).group(0)) - 1
                kind = c.attrib.get("t", "")
                if kind == "inlineStr":
                    value = "".join(t.text or "" for t in c.iter() if local(t.tag) == "t")
                else:
                    value = next((v.text or "" for v in c if local(v.tag) == "v"), "")
                    if kind == "s" and value.isdigit() and int(value) < len(shared):
                        value = shared[int(value)]
                value = " ".join(value.split())
                if value:
                    cells[(row, col_index(ref))] = value
            for m in root.iter():
                if local(m.tag) != "mergeCell":
                    continue
                a, _, b = m.attrib["ref"].partition(":")
                if not b:
                    continue
                r0, c0 = int(re.search(r"\d+", a).group(0)) - 1, col_index(a)
                r1, c1 = int(re.search(r"\d+", b).group(0)) - 1, col_index(b)
                anchor = cells.get((r0, c0))
                if anchor is None:
                    continue
                for r in range(r0, r1 + 1):
                    for cc in range(c0, c1 + 1):
                        cells.setdefault((r, cc), anchor)
            if not cells:
                continue
            nrows = max(r for r, _ in cells) + 1
            ncols = max(c for _, c in cells) + 1
            rows = [[cells.get((r, c), "") for c in range(ncols)] for r in range(nrows)]
            out.append((sheet.attrib.get("name", path), rows))
        return out


def delimited_table(data: bytes, delimiter: str) -> list[tuple[str, list[list[str]]]]:
    text = data.decode("utf-8-sig", errors="replace")
    return [("", [[" ".join(c.split()) for c in row] for row in csv.reader(io.StringIO(text), delimiter=delimiter)])]


def tables_for(path: Path) -> list[tuple[str, list[list[str]]]]:
    data = path.read_bytes()
    suffix = path.suffix.lower()
    if suffix == ".xlsx":
        return xlsx_tables(data)
    if suffix == ".tsv" or suffix == ".txt":
        return delimited_table(data, "\t")
    if suffix == ".csv":
        return delimited_table(data, ",")
    return []


def inventory(files_json: Path) -> dict[str, str]:
    data = json.loads(files_json.read_text())
    items = data if isinstance(data, list) else data.get("files") or data.get("_embedded", {}).get("files", [])
    return {str(i.get("fileName", "")).strip().lower(): str(i.get("fileName", "")).strip() for i in items if i.get("fileName")}


def description_organism(description: str) -> str | None:
    """Organism stated by a run-group description; mixtures are not one taxon."""
    if MIXTURE.search(description):
        return "not applicable"
    taxa = [taxon for taxon, rx in DESCRIPTION_TAXA.items() if rx.search(description)]
    return taxa[0] if len(taxa) == 1 else None


def tag_tokens(cell: str) -> list[str]:
    """File tags from a cell such as '20221126 (40 cells & sc), 20221129 (sc)'."""
    cell = re.sub(r"\([^)]*\)", " ", cell)
    tokens = re.split(r"[,;/&]|\band\b|\s+", cell)
    return [t.strip() for t in tokens if len(t.strip()) >= 4 and re.search(r"\d", t)]


def tag_table_values(
    rows: list[list[str]], known: dict[str, str], prov_base: dict[str, str]
) -> dict[tuple[str, str], dict[str, dict[str, str]]]:
    values: dict[tuple[str, str], dict[str, dict[str, str]]] = {}
    header_row = next(
        (i for i, r in enumerate(rows[:20])
         if any(TAG_HEADER.match(c) for c in r) and any(DESCRIPTION_HEADER.match(c) for c in r)),
        None,
    )
    if header_row is None:
        return values
    header = rows[header_row]
    tag_col = next(i for i, c in enumerate(header) if TAG_HEADER.match(c))
    desc_col = next(i for i, c in enumerate(header) if DESCRIPTION_HEADER.match(c))
    for offset, row in enumerate(rows[header_row + 1:], start=header_row + 2):
        if max(tag_col, desc_col) >= len(row):
            continue
        organism = description_organism(row[desc_col])
        if not organism:
            continue
        for token in tag_tokens(row[tag_col]):
            bounded = re.compile(rf"(?i)(?:^|[_\-.\s]){re.escape(token)}(?:[_\-.\s]|$)")
            for data_file in known.values():
                if bounded.search(data_file):
                    prov = {**prov_base, "source_row": str(offset)}
                    values.setdefault((data_file, "organism"), {}).setdefault(organism, prov)
    return values


def extract(accession: str, sources: list[Path], known: dict[str, str]) -> tuple[list[dict[str, str]], list[str]]:
    """Per-file values for inventory files plus range rows for abbreviated series.

    A range row names a first acquisition and the tail of the last one; the
    files themselves may live inside an archive, so they need not be in
    ``known``. The archive named in the row must be in ``known``.
    """
    values: dict[tuple[str, str], dict[str, dict[str, str]]] = {}
    ranges: list[dict[str, str]] = []
    for source in sources:
        for sheet, rows in tables_for(source):
            header_row = next((i for i, r in enumerate(rows[:20]) if any(FILE_HEADER.match(c) for c in r)), None)
            if header_row is None:
                base = {"source_file": source.name, "source_sheet": sheet}
                for key, by_value in tag_table_values(rows, known, base).items():
                    for value, prov in by_value.items():
                        values.setdefault(key, {}).setdefault(value, prov)
                continue
            header = rows[header_row]
            file_col = next(i for i, c in enumerate(header) if FILE_HEADER.match(c))
            field_cols = {
                field: i for field, rx in FIELD_HEADERS.items() for i, c in enumerate(header) if rx.match(c)
            }
            range_col = next((i for i, c in enumerate(header) if RANGE_HEADER.match(c)), None)
            archive_col = next((i for i, c in enumerate(header) if ARCHIVE_HEADER.match(c)), None)
            if not field_cols:
                continue
            for offset, row in enumerate(rows[header_row + 1:], start=header_row + 2):
                if file_col >= len(row):
                    continue
                name = row[file_col].strip().rsplit("/", 1)[-1]
                cell = lambda col: row[col].strip() if col is not None and col < len(row) else ""
                prov = {"source_file": source.name, "source_sheet": sheet, "source_row": str(offset)}
                tail = cell(range_col)
                archive = known.get(cell(archive_col).lower(), "")
                if tail.lower() not in BLANK and archive and name:
                    for field, col in field_cols.items():
                        value = cell(col)
                        if value.lower() in BLANK:
                            continue
                        ranges.append({
                            "accession": accession, "data_file": name, "field": field, "value": value,
                            **prov, "range_end": tail, "archive_file": archive,
                        })
                    continue
                data_file = known.get(name.lower()) or (name if archive else None)
                if not data_file:
                    continue
                for field, col in field_cols.items():
                    value = cell(col)
                    if value.lower() in BLANK:
                        continue
                    values.setdefault((data_file, field), {}).setdefault(value, prov)
    out, conflicts = [], []
    for (data_file, field), by_value in sorted(values.items()):
        if len(by_value) != 1:
            conflicts.append(f"{accession} {data_file} {field}: {sorted(by_value)}")
            continue
        value, prov = next(iter(by_value.items()))
        out.append({"accession": accession, "data_file": data_file, "field": field, "value": value, **prov,
                    "range_end": "", "archive_file": ""})
    return out + ranges, conflicts


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--accession", required=True)
    parser.add_argument("--files-json", required=True, type=Path, help="PRIDE snapshot files/<PXD>.json")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("sources", nargs="+", type=Path, help="depositor .xlsx/.tsv/.csv tables")
    args = parser.parse_args()
    rows, conflicts = extract(args.accession.upper(), args.sources, inventory(args.files_json))
    for line in conflicts:
        print(f"conflict (dropped): {line}", file=sys.stderr)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=FIELDS, delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    print(json.dumps({"rows": len(rows), "conflicts": len(conflicts)}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
