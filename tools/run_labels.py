#!/usr/bin/env python3
"""Run labels: the depositor's per-file labels from tables that name data files.

A curator who annotates a project first looks for a table that lists the data
files (an experimental design, a sample sheet, a supplementary "sample details"
sheet, a search report) and reads the labels next to each file name
("Ctrl_08_1", "Poly I:C_NSCs", "Ai_BRep1_0.25h"). This tool writes those
labels verbatim, one row per (data file, table column):

    accession  data_file  column  value  source_file  source_sheet  source_row

It does not interpret the labels. The SDRF agent's design legend step asks
the model what each label means (with the protocol and publication text) and
applies the answer under Rust gates.

Tables:
- A sheet is split into blocks at empty columns (two tables side by side).
  In each block, the file column is the column whose values name data files
  (``extract_depositor_row_metadata.file_column``).
- A table with several rows per data file (search result tables, Spectronaut
  reports) contributes only the columns that have one value per data file.
- A wide channel table (an experiment key column and reporter channel
  columns, PXD031982 ``exp_description.txt``) contributes ``channel <C>``
  labels for the data files whose name has the key as a whole token.
Only run files (``.raw``, ``.wiff``, ``.d``, mzML, mzXML; ``.wiff.scan`` when
PRIDE has no ``.wiff``) get labels.
"""
from __future__ import annotations

import csv
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import extract_depositor_row_metadata as rows_tool  # noqa: E402

FIELDS = ["accession", "data_file", "column", "value", "source_file", "source_sheet", "source_row"]
BLANK = {"", "-", "n/a", "na", "nan", "none", "null"}
# Columns that hold other file names or numbers of a search, not labels.
NOT_LABEL_HEADER = re.compile(
    r"(?i)(?:^|[ ._])(?:path|folder|directory|md5|checksum|size|bytes|date|time ?stamp|created|modified|"
    r"intensity|quantity|area|score|q-?value|p-?value|count|ms/?ms|scans?|peptides?|proteins?|"
    r"precursors?|mz|m/z|charge|rt|retention)(?:$|[ ._])"
)
MAX_VALUE_CHARS = 200
MAX_NUMERIC_LABELS = 12
NUMBER = re.compile(r"[-+]?\d+(?:[.,]\d+)?(?:[eE][-+]?\d+)?%?")
CHANNEL_HEADER = re.compile(r"(?i)^\s*(?:tmt|itraq)?\s*-?\s*(1[1-3]\d[nc]?)\s*$")


def blocks(rows: list[list[str]]) -> list[list[list[str]]]:
    """Column blocks of a sheet, split at columns that are empty in every row."""
    width = max((len(r) for r in rows), default=0)
    used = [any(c < len(r) and r[c].strip() for r in rows) for c in range(width)]
    spans, start = [], None
    for c in range(width + 1):
        if c < width and used[c]:
            start = c if start is None else start
        elif start is not None:
            spans.append((start, c))
            start = None
    if len(spans) <= 1:
        return [rows]
    return [[r[a:b] for r in rows] for a, b in spans]


LABEL_HEADER = re.compile(
    r"(?i)(?:^|[ ._])(?:condition|experiment|replicate|sample|group|label|treatment|fraction|tissue|genotype)(?:$|[ ._])"
)
TREATMENT_HEADER = re.compile(r"(?i)(?:antibiotic|drug|treatment|tetracyclin|medium)")


def acquisitions(known: dict[str, str]) -> set[str]:
    """Data files of the runs. ``run.wiff.scan`` counts when PRIDE has no ``run.wiff``."""
    out = {name for name in known.values() if rows_tool.ACQUISITION.search(name)}
    out |= {
        name for low, name in known.items()
        if low.endswith(".wiff.scan") and low[: -len(".scan")] not in known
    }
    return out


def repository_view(known: dict[str, str]) -> dict[str, str]:
    """Inventory without archive members that only unwrap a repository file
    (``run.d`` inside ``run.d.zip``), so that both do not share one stem."""
    return {low: name for low, name in known.items() if f"{low}.zip" not in known}


def short_token_only(value: str, known: dict[str, str], stems: dict[str, str]) -> bool:
    """True when a value resolves only through a short sample token."""
    return (
        rows_tool.resolve_explicit(value, known, stems) is None
        and rows_tool.resolve_short_token(value, stems) is not None
    )


def resolve(value: str, known: dict[str, str], stems: dict[str, str]) -> str | None:
    found = rows_tool.resolve(value, known, stems)
    if found:
        return found
    low = value.strip().rsplit("/", 1)[-1].lower()
    return known.get(f"{low}.scan") if low.endswith(".wiff") else None


def acquisition_file_column(
    rows: list[list[str]], known: dict[str, str], stems: dict[str, str], runs: set[str]
) -> tuple[int, int] | None:
    """(header row, column) of the column that names the most run files (at
    least three, and at least half of its values). Explicit filename matches
    outrank short sample-token matches."""
    best, best_hits = None, (0, 0)
    width = max((len(r) for r in rows[:2000]), default=0)
    for col in range(width):
        first = next(
            (i for i, r in enumerate(rows[1:21], start=1) if col < len(r) and resolve(r[col], known, stems) in runs),
            None,
        )
        if first is None:
            continue
        values = [r[col] for r in rows[first:first + 2000] if col < len(r) and r[col].strip()]
        explicit, hits = rows_tool.column_file_hits(
            values,
            lambda v: resolve(v, known, stems) in runs,
            lambda v: resolve(v, known, stems) in runs and not short_token_only(v, known, stems),
        )
        if hits >= 3 and hits * 2 >= len(values) and (explicit, hits) > best_hits:
            best, best_hits = (first - 1, col), (explicit, hits)
    return best


def table_labels(rows: list[list[str]], known: dict[str, str], stems: dict[str, str], runs: set[str]):
    """(data file, column, value, row number) for one table block."""
    found = acquisition_file_column(rows, known, stems, runs)
    if found is None:
        return []
    header_row, file_col = found
    header = [rows_tool.SDRF_HEADER.sub(r"\1", c).strip() for c in rows[header_row]]
    per_file: dict[str, dict[int, set[str]]] = {}
    first_row: dict[str, int] = {}
    file_cols = {file_col}
    for c in range(len(header)):
        if c == file_col:
            continue
        values = [r[c] for r in rows[header_row + 1:] if c < len(r) and r[c].strip()]
        if values and sum(1 for v in values if resolve(v, known, stems)) * 2 >= len(values):
            file_cols.add(c)
    for offset, row in enumerate(rows[header_row + 1:], start=header_row + 2):
        if file_col >= len(row):
            continue
        data_file = resolve(row[file_col], known, stems)
        if data_file not in runs:
            continue
        first_row.setdefault(data_file, offset)
        cells = per_file.setdefault(data_file, {})
        for c, name in enumerate(header):
            if c in file_cols or not name or NOT_LABEL_HEADER.search(name):
                continue
            value = row[c].strip() if c < len(row) else ""
            cells.setdefault(c, set()).add(value)
    # A table with several rows per run is a search result table: only its
    # sample label columns (MaxQuant Experiment, Spectronaut R.Condition)
    # are labels of the run.
    rows_per_run = sum(1 for r in rows[header_row + 1:] if file_col < len(r) and resolve(r[file_col], known, stems) in runs)
    result_like = rows_per_run > 2 * max(len(per_file), 1)
    out = []
    for data_file, cells in per_file.items():
        for c, values in sorted(cells.items()):
            if result_like and not LABEL_HEADER.search(header[c]):
                continue
            # Several rows of one file with different values: a result
            # table column (peptide, protein), not a label of the run.
            if len(values) != 1:
                continue
            value = next(iter(values))
            blank = value.lower() in BLANK and not (
                value == "-" and TREATMENT_HEADER.search(header[c])
            )
            if blank or len(value) > MAX_VALUE_CHARS:
                continue
            out.append((data_file, header[c], value, first_row[data_file]))
    # A column that varies within a file for most files is not a run label.
    varying = {}
    for data_file, cells in per_file.items():
        for c, values in cells.items():
            varying.setdefault(header[c], []).append(len(values) != 1)
    bad = {name for name, flags in varying.items() if sum(flags) * 2 > len(flags)}
    distinct: dict[str, set[str]] = {}
    for _, name, value, _ in out:
        distinct.setdefault(name, set()).add(value)
    for name, values in distinct.items():
        # One value for every run does not tell runs apart. Many different
        # numbers are measurements (MaxQuant summary.txt), not labels.
        # Numbers mean something only under a label header (replicate,
        # fraction, sample); other number columns are search statistics.
        numeric = all(NUMBER.fullmatch(v) for v in values if v != "-")
        if len(values) < 2 or (numeric and (len(values) > MAX_NUMERIC_LABELS or not LABEL_HEADER.search(name))):
            bad.add(name)
    return [t for t in out if t[1] not in bad]


def channel_labels(rows: list[list[str]], runs: set[str]):
    """(data file, 'channel <C>', value, row number) from a wide channel table."""
    for header_row, header in enumerate(rows[:20]):
        channels = {i: CHANNEL_HEADER.match(c).group(1).upper() for i, c in enumerate(header) if CHANNEL_HEADER.match(c)}
        if len(channels) >= 4 and len(set(channels.values())) == len(channels) and 0 not in channels:
            break
    else:
        return []
    tokens_of = {
        name: {t for t in re.split(r"[_\-.\s]+", name.lower()) if t}
        for name in runs
    }
    owner: dict[str, tuple[int, list[str]]] = {}
    for offset, row in enumerate(rows[header_row + 1:], start=header_row + 2):
        key = row[0].strip().lower() if row else ""
        if not re.fullmatch(r"(?=[a-z0-9]*[a-z])(?=[a-z0-9]*\d)[a-z0-9]+", key):
            continue
        for name in (n for n, tokens in tokens_of.items() if key in tokens):
            if name in owner:
                return []
            owner[name] = (offset, row)
    out = []
    other = [i for i in range(1, len(rows[header_row])) if i not in channels and rows[header_row][i].strip()]
    for name, (offset, row) in owner.items():
        for i in other:
            if i < len(row) and row[i].strip().lower() not in BLANK:
                out.append((name, rows[header_row][i].strip(), row[i].strip(), offset))
        for i, channel in channels.items():
            if i < len(row) and row[i].strip().lower() not in BLANK:
                out.append((name, f"channel {channel}", row[i].strip(), offset))
    return out


def run_labels(accession: str, sources: list[Path], known: dict[str, str]) -> list[dict[str, str]]:
    known = repository_view(known)
    stems = rows_tool.stem_index(known)
    runs = acquisitions(known)
    seen: dict[tuple[str, str], dict[str, str]] = {}
    conflicted: set[tuple[str, str]] = set()
    for source in sources:
        try:
            sheets = rows_tool.tables_for(source)
        except Exception:  # noqa: BLE001 - unreadable depositor file
            continue
        for sheet, rows in sheets:
            found = []
            for block in blocks(rows):
                found += table_labels(block, known, stems, runs)
            found += channel_labels(rows, runs)
            for data_file, column, value, row in found:
                key = (data_file, f"{source.name}|{sheet}|{column}")
                record = {"accession": accession, "data_file": data_file, "column": column, "value": value,
                          "source_file": source.name, "source_sheet": sheet, "source_row": str(row)}
                if key in seen and seen[key]["value"] != value:
                    conflicted.add(key)
                seen.setdefault(key, record)
    kept = [r for k, r in sorted(seen.items()) if k not in conflicted]
    # The same labels in several tables (MaxQuant experimentalDesign,
    # summary.txt, evidence.txt): keep one column. A column whose labels all
    # agree with a column that labels at least as many runs is left out.
    columns: dict[str, dict[str, str]] = {}
    for r in kept:
        columns.setdefault(f"{r['source_file']}|{r['source_sheet']}|{r['column']}", {})[r["data_file"]] = r["value"]
    order = sorted(columns, key=lambda c: (-len(columns[c]), c))
    dropped = set()
    for i, c in enumerate(order):
        for d in order[:i]:
            if d not in dropped and column_meaning(d) == column_meaning(c) and all(
                columns[d].get(f) == v for f, v in columns[c].items()
            ):
                dropped.add(c)
                break
    return [r for r in kept if f"{r['source_file']}|{r['source_sheet']}|{r['column']}" not in dropped]


def column_meaning(column: str) -> str:
    """Normalize only clear header aliases, never arbitrary equal maps."""
    meaning = column.rsplit("|", 1)[-1].strip().lower()
    meaning = re.sub(r"[^a-z0-9]+", "_", meaning).strip("_")
    return {
        "condition": "condition",
        "treatment": "condition",
        "group": "condition",
        "experiment": "condition",
        "sample": "sample",
        "sample_name": "sample",
        "biological_replicate": "biological_replicate",
        "bioreplicate": "biological_replicate",
    }.get(meaning, meaning)


def write(path: Path, rows: list[dict[str, str]]) -> None:
    if not rows:
        if path.exists():
            path.unlink()
        return
    with path.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=FIELDS, delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def main() -> int:
    import argparse

    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--accession", required=True)
    parser.add_argument("--files-json", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("sources", nargs="+", type=Path)
    args = parser.parse_args()
    rows = run_labels(args.accession.upper(), args.sources, rows_tool.inventory(args.files_json))
    args.output.parent.mkdir(parents=True, exist_ok=True)
    write(args.output, rows)
    print(f"{len(rows)} labels")
    return 0


if __name__ == "__main__":
    sys.exit(main())
