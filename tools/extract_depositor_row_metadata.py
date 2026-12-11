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
(acquisition), instrument, target (the target-channel material), cell line,
fraction and technical replicate. SDRF-style headers name the field inside
the brackets (``characteristics[organism]``, ``comment[technical replicate]``).
Values are copied verbatim; canonicalisation happens in the
generator. Search result tables (more than 40 rows per data file on average,
for example one row per peptide, or two or more identification or score
columns, for example MaxQuant ``summary.txt``) are not used. A fraction column
is used only when one sample (the experiment or sample column, else the whole
table) has at least two fraction values.
A data file with conflicting non-empty values for one field across sheets is
dropped for that field (fail closed) and reported on stderr.

The file name column is the column with a file name header, or else the
column whose values name inventory data files in at least half of the rows
(at least three). A value matches a data file by its full name or by its name
without the acquisition extension, in any case.

Two values come from other parts of the same tables:

* ``cellosaurus_accession``: a table with a column of Cellosaurus accessions
  (``CVCL_0030``) maps the other values of each row (for example the cell line
  name) to the accession. A cell line value that maps to one accession gives
  the accession for its data files.
* ``search_cleavage_agent``: a DIA-NN command line with ``--cut K*,R*`` (the
  trypsin rule) gives trypsin for every acquisition file in the inventory.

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
    "cell_line": re.compile(r"(?i)^\s*cell[ _-]?lines?(?:[ _-]?name)?\s*$"),
    "fraction_identifier": re.compile(
        r"(?i)^\s*(?:offline[ _-]?)?fraction(?:[ _-]?(?:number|no\.?|id|identifier))?\s*$"
    ),
    "technical_replicate": re.compile(r"(?i)^\s*tech(?:nical)?[ _-]?rep(?:licate)?\s*$"),
}
# SDRF-style headers (`characteristics[organism]`, `comment[data file]`) name
# the field inside the brackets.
SDRF_HEADER = re.compile(r"(?i)^\s*(?:characteristics|comment|factor ?value)\s*\[(.*)\]\s*$")
CELLOSAURUS = re.compile(r"^CVCL_[A-Z0-9]{4}$")
DIANN_TRYPSIN_CUT = re.compile(r"--cut\s+['\"]?K\*,R\*(?:,!\*P)?['\"]?(?:\s|$)")
TRYPSIN = "NT=Trypsin;AC=MS:1001251"
ACQUISITION = re.compile(r"(?i)(?:\.(?:c|centroid|profile))?\.(raw|wiff2?|mzml|mzxml|d|d\.zip)$")
FILE_COLUMN_SCAN_ROWS = 2000
# More rows per data file than this marks a search result table (a TMTpro
# design table has at most 18 channel rows per file).
MAX_ROWS_PER_FILE = 40
# Identification and score columns of search engine output.
RESULT_HEADER = re.compile(
    r"(?i)\bms/?ms\b|\bidentified\b|\bpsms?\b|\bq-?value\b|\bscore\b|^peptides?\b|\bintensity\b"
)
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
# Sample column of a run table (MaxQuant experimentalDesign "Experiment").
GROUP_HEADER = re.compile(r"(?i)^\s*(experiment|sample(?: ?name)?|source name)\s*$")
CONDITION_HEADER = re.compile(r"(?i)^\s*condition(?:[_ -]?id)?\s*$")
EMBEDDED_FRACTION = re.compile(r"(?i)(?:^|[_ -])fraction[_ -]?([a-z]{1,2}|\d{1,2})$")
TECHNICAL_REPLICATE_TOKEN = re.compile(
    r"(?i)(?<![a-z0-9])(?:inj|injection|tr|tech[_ -]?rep(?:licate)?|technical[_ -]?rep(?:licate)?)"
    r"[_ -]?0*(\d{1,2})(?![a-z0-9])"
)
# Some depositor tables hold long free text (protocols) in one cell.
csv.field_size_limit(1 << 24)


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
    rows = csv.reader(io.StringIO(text, newline=""), delimiter=delimiter)
    return [("", [[" ".join(c.split()) for c in row] for row in rows])]


def tables_for(path: Path) -> list[tuple[str, list[list[str]]]]:
    data = path.read_bytes()
    suffix = path.suffix.lower()
    if suffix == ".xlsx":
        try:
            return xlsx_tables(data)
        except (zipfile.BadZipFile, ET.ParseError, KeyError, StopIteration) as err:
            # A damaged or mislabeled workbook gives no rows; the other
            # tables of the accession are still read.
            print(f"unreadable workbook {path.name}: {type(err).__name__}", file=sys.stderr)
            return []
    if suffix == ".tsv" or suffix == ".txt":
        return delimited_table(data, "\t")
    if suffix == ".csv":
        return delimited_table(data, ",")
    return []


def stem_index(known: dict[str, str]) -> dict[str, str]:
    """Inventory names without the acquisition extension (unique stems only)."""
    extension = re.compile(r"(?i)\.(raw|wiff2?|mzml|mzxml|d|d\.zip)$")
    modifier = re.compile(r"(?i)\.(?:c|centroid|profile)$")
    counts: dict[str, list[str]] = {}
    aliases: dict[str, list[str]] = {}
    for lower, name in known.items():
        stem = extension.sub("", lower)
        if stem != lower:
            counts.setdefault(stem, []).append(name)
            bare = modifier.sub("", stem)
            if bare != stem:
                aliases.setdefault(bare, []).append(name)
    index = {stem: names[0] for stem, names in counts.items() if len(names) == 1}
    for bare, names in aliases.items():
        if bare not in counts and len(names) == 1:
            index[bare] = names[0]
    return index


def resolve(name: str, known: dict[str, str], stems: dict[str, str]) -> str | None:
    lower = name.strip().rsplit("/", 1)[-1].rsplit("\\", 1)[-1].lower()
    return known.get(lower) or stems.get(ACQUISITION.sub("", lower))


def sibling_technical_replicates(known: dict[str, str]) -> dict[str, str]:
    """Read a strict replicate series from non-acquisition sibling names.

    A value is accepted only when every acquisition file has one uniquely
    matching sibling, every sibling names one acquisition, and the values are
    a balanced contiguous series. This keeps words such as ``inj2ul`` and
    unrelated result files out of the metadata.
    """
    acquisitions = [name for name in known.values() if ACQUISITION.search(name)]
    siblings = [name for name in known.values() if not ACQUISITION.search(name)]
    if len(acquisitions) < 2 or not siblings:
        return {}
    acquisition_markers: list[tuple[str, re.Pattern[str]]] = []
    for data_file in acquisitions:
        stem = ACQUISITION.sub("", data_file.lower())
        if len(Path(stem).name) < 6:
            continue
        acquisition_markers.append(
            (
                data_file,
                re.compile(rf"(?<![a-z0-9]){re.escape(Path(stem).name)}(?![a-z0-9])"),
            )
        )
    matches: dict[str, list[tuple[str, str]]] = {}
    for sibling in siblings:
        found: list[tuple[str, str]] = []
        sibling_lower = sibling.lower()
        for data_file, marker in acquisition_markers:
            if not marker.search(sibling_lower):
                continue
            residual = marker.sub(" ", sibling_lower)
            tokens = {
                token.group(1).lstrip("0") or "0"
                for token in TECHNICAL_REPLICATE_TOKEN.finditer(residual)
            }
            if len(tokens) == 1:
                found.append((data_file, next(iter(tokens))))
        if len(found) > 1:
            return {}
        if len(found) == 1:
            matches[sibling] = found
    by_file: dict[str, set[str]] = {}
    for found in matches.values():
        data_file, value = found[0]
        by_file.setdefault(data_file, set()).add(value)
    if set(by_file) != set(acquisitions) or any(len(values) != 1 for values in by_file.values()):
        return {}
    values = {next(iter(found)) for found in by_file.values()}
    numbers = sorted(int(value) for value in values)
    if len(numbers) < 2 or numbers != list(range(1, len(numbers) + 1)):
        return {}
    counts = {value: sum(next(iter(found)) == value for found in by_file.values()) for value in values}
    if len(set(counts.values())) != 1:
        return {}
    return {data_file: next(iter(found)) for data_file, found in by_file.items()}


def embedded_fraction_values(
    rows: list[list[str]], header_row: int, file_col: int,
    known: dict[str, str], stems: dict[str, str]
) -> dict[str, tuple[str, int]]:
    """Return guarded ordinal fractions embedded at the end of Condition."""
    header = rows[header_row]
    condition_col = next((i for i, value in enumerate(header) if CONDITION_HEADER.match(value)), None)
    if condition_col is None:
        return {}
    records: list[tuple[str, str, str, int]] = []
    for offset, row in enumerate(rows[header_row + 1:], start=header_row + 2):
        if max(file_col, condition_col) >= len(row):
            continue
        data_file = resolve(row[file_col], known, stems)
        match = EMBEDDED_FRACTION.search(row[condition_col].strip())
        if not data_file or not match:
            continue
        prefix = row[condition_col][:match.start()].rstrip("_ -").lower()
        records.append((data_file, prefix, match.group(1).upper(), offset))
    groups: dict[str, set[str]] = {}
    for _, prefix, code, _ in records:
        groups.setdefault(prefix, set()).add(code)
    if len(groups) < 2 or any(len(codes) < 2 for codes in groups.values()):
        return {}
    code_sets = {tuple(sorted(codes)) for codes in groups.values()}
    if len(code_sets) != 1:
        return {}
    codes = next(iter(code_sets))
    if all(code.isdigit() for code in codes):
        mapping = {code: str(int(code)) for code in codes if int(code) > 0}
        if len(mapping) != len(codes):
            return {}
    else:
        mapping = {code: str(index) for index, code in enumerate(codes, start=1)}
    out: dict[str, tuple[str, int]] = {}
    for data_file, _, code, offset in records:
        if code not in mapping or data_file in out and out[data_file][0] != mapping[code]:
            return {}
        out[data_file] = (mapping[code], offset)
    return out


def file_column(rows: list[list[str]], known: dict[str, str], stems: dict[str, str]) -> tuple[int, int] | None:
    """(header row, column) of the column whose values name inventory files.

    The header row is the row above the first value that names a file, so
    that title rows above the header are skipped.
    """
    best, best_hits = None, 0
    width = max((len(r) for r in rows[:21 + FILE_COLUMN_SCAN_ROWS]), default=0)
    for col in range(width):
        first = next(
            (i for i, r in enumerate(rows[1:21], start=1) if col < len(r) and resolve(r[col], known, stems)),
            None,
        )
        if first is None:
            continue
        body = rows[first: first + FILE_COLUMN_SCAN_ROWS]
        values = [r[col] for r in body if col < len(r) and r[col].strip()]
        hits = sum(1 for v in values if resolve(v, known, stems))
        if hits >= 3 and hits * 2 >= len(values) and hits > best_hits:
            best, best_hits = (first - 1, col), hits
    return best


def cellosaurus_names(tables: list[list[list[str]]]) -> dict[str, str]:
    """Lowercase row value -> Cellosaurus accession, from rows that have one."""
    found: dict[str, set[str]] = {}
    for rows in tables:
        for row in rows:
            accessions = {c for c in row if CELLOSAURUS.match(c)}
            if len(accessions) != 1:
                continue
            accession = next(iter(accessions))
            for cell in row:
                if cell and not CELLOSAURUS.match(cell):
                    found.setdefault(cell.lower(), set()).add(accession)
    return {name: next(iter(acc)) for name, acc in found.items() if len(acc) == 1}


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


def result_table(
    header: list[str], rows: list[list[str]], file_col: int, known: dict[str, str], stems: dict[str, str]
) -> bool:
    """True for search result tables (one row per peptide or protein site, or
    a search engine run summary such as MaxQuant ``summary.txt``).

    A run table has one row per data file, or one per channel or sample of a
    data file. A result table names each data file in many rows or has
    identification count columns. Its fraction column is the setting of the
    search engine, not the fraction of the study.
    """
    if sum(1 for c in header if RESULT_HEADER.search(c)) >= 2:
        return True
    counts: dict[str, int] = {}
    for row in rows:
        if file_col < len(row):
            data_file = resolve(row[file_col].strip().rsplit("/", 1)[-1], known, stems)
            if data_file:
                counts[data_file] = counts.get(data_file, 0) + 1
    return bool(counts) and sum(counts.values()) > MAX_ROWS_PER_FILE * len(counts)


def extract(accession: str, sources: list[Path], known: dict[str, str]) -> tuple[list[dict[str, str]], list[str]]:
    """Per-file values for inventory files plus range rows for abbreviated series.

    A range row names a first acquisition and the tail of the last one; the
    files themselves may live inside an archive, so they need not be in
    ``known``. The archive named in the row must be in ``known``.
    """
    values: dict[tuple[str, str], dict[str, dict[str, str]]] = {}
    ranges: list[dict[str, str]] = []
    stems = stem_index(known)
    loaded = [(source, sheet, rows) for source in sources for sheet, rows in tables_for(source)]
    cell_line_accessions = cellosaurus_names([rows for _, _, rows in loaded])
    for source, sheet, rows in loaded:
        cut = next(
            ((i, c) for i, r in enumerate(rows) for c in r if DIANN_TRYPSIN_CUT.search(c)), None
        )
        if cut is not None:
            prov = {"source_file": source.name, "source_sheet": sheet, "source_row": str(cut[0] + 1)}
            for data_file in known.values():
                if ACQUISITION.search(data_file):
                    values.setdefault((data_file, "search_cleavage_agent"), {}).setdefault(TRYPSIN, prov)
        header_row = next(
            (i for i, r in enumerate(rows[:20]) if any(FILE_HEADER.match(SDRF_HEADER.sub(r"\1", c)) for c in r)),
            None,
        )
        found = file_column(rows, known, stems)
        if found is not None and (header_row is None or found[0] == header_row):
            header_row = found[0]
        if header_row is None:
            base = {"source_file": source.name, "source_sheet": sheet}
            for key, by_value in tag_table_values(rows, known, base).items():
                for value, prov in by_value.items():
                    values.setdefault(key, {}).setdefault(value, prov)
            continue
        header = [SDRF_HEADER.sub(r"\1", c) for c in rows[header_row]]
        if found is not None and found[0] == header_row:
            file_col = found[1]
        else:
            file_col = next(i for i, c in enumerate(header) if FILE_HEADER.match(c))
        field_cols = {
            field: i for field, rx in FIELD_HEADERS.items() for i, c in enumerate(header) if rx.match(c)
        }
        range_col = next((i for i, c in enumerate(header) if RANGE_HEADER.match(c)), None)
        archive_col = next((i for i, c in enumerate(header) if ARCHIVE_HEADER.match(c)), None)
        embedded = embedded_fraction_values(rows, header_row, file_col, known, stems)
        if not field_cols and not embedded:
            continue
        if result_table(header, rows[header_row + 1:], file_col, known, stems):
            continue
        fraction_col = field_cols.get("fraction_identifier")
        if fraction_col is not None:
            # A fraction series has at least two fractions of one sample. One
            # value for all files, or one value per experiment, is a search
            # engine setting (MaxQuant fraction groups for match between
            # runs), not a fraction of the study.
            group_col = next((i for i, c in enumerate(header) if GROUP_HEADER.match(c)), None)
            groups: dict[str, set[str]] = {}
            for row in rows[header_row + 1:]:
                if fraction_col < len(row) and file_col < len(row) and resolve(
                    row[file_col].strip().rsplit("/", 1)[-1], known, stems
                ):
                    group = row[group_col].strip() if group_col is not None and group_col < len(row) else ""
                    groups.setdefault(group, set()).add(row[fraction_col].strip().lower())
            if not any(len(values - BLANK) >= 2 for values in groups.values()):
                del field_cols["fraction_identifier"]
                if not field_cols and not embedded:
                    continue
        for data_file, (value, source_row) in embedded.items():
            values.setdefault((data_file, "fraction_identifier"), {}).setdefault(
                value, {"source_file": source.name, "source_sheet": sheet, "source_row": str(source_row)}
            )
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
            data_file = resolve(name, known, stems) or (name if archive else None)
            if not data_file:
                continue
            for field, col in field_cols.items():
                value = cell(col)
                if value.lower() in BLANK:
                    continue
                values.setdefault((data_file, field), {}).setdefault(value, prov)
                accession_value = cell_line_accessions.get(value.lower()) if field == "cell_line" else None
                if accession_value:
                    values.setdefault((data_file, "cellosaurus_accession"), {}).setdefault(accession_value, prov)
    for data_file, value in sibling_technical_replicates(known).items():
        if (data_file, "technical_replicate") in values:
            continue
        values.setdefault((data_file, "technical_replicate"), {}).setdefault(
            value,
            {"source_file": "PRIDE sibling file name", "source_sheet": "", "source_row": ""},
        )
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
