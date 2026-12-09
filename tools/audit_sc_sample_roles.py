#!/usr/bin/env python3
"""Check single-cell SDRF files for sample-role contradictions.

The checks follow bigbio/sdrf-annotated-datasets issue 6793. Errors are
contradictions between two columns of one row. Warnings come from run names
or from the whole table. A run name alone does not prove an error, so a
person must review each warning. Use --strict to block on warnings too.

Errors:
  multicell_single_cell   sample type "single cell" with cells per well > 1
  organism_identity       organism and cell line/cell type name two species
Warnings:
  named_non_cell_run      sample type "single cell", but the run name names a
                          spectral library fraction, bulk material, a digest
                          mass ("10ug", "5ng", "250pgWet") or a species digest
                          mix ("0ngH_200ngY")
  uniform_identity        one organism part, cell type or cell line for all
                          rows, but the rows have two or more organisms, or
                          the run names name two or more species
  unsplit_condition       run names split into a pair of condition tokens
                          (PLUS/MIN, normoxia/hypoxia, WT/KO, ...) and no
                          characteristic or factor value follows the split

Usage: audit_sc_sample_roles.py [--strict] [--json] FILE.sdrf.tsv [...]
Exit status 1 when a file has an error (or a warning with --strict).
"""

import argparse
import csv
import json
import re
import sys
from pathlib import Path

RUN_EXTENSIONS = re.compile(r"\.(?:d\.zip|raw|wiff2?|mzml|mzxml|d|zip|7z)$", re.I)
SINGLE_TOKEN = re.compile(r"^(?:sc|single|singlecell|1cells?|onecell)$", re.I)
MASS_TOKEN = re.compile(r"^(\d+(?:\.\d+)?)(pg|ng|ug|µg)[a-z]*$", re.I)
MIX_TOKEN = re.compile(r"^\d+(?:\.\d+)?(?:pg|ng|ug|µg)([a-z])$", re.I)
LIBRARY = re.compile(r"(?:^|[_\-.])(?:lib[a-z0-9]*|library|database)[_\-.]*(?:f|fr|frac|fraction)\d", re.I)
BULK = re.compile(r"(?:^|[_\-.])bulk(?:[_\-.]|$)", re.I)
IDENTITY_TAXA = {
    "homo sapiens": re.compile(r"\bhuman\b|homo sapiens|\bhela\b|\bhek ?293|\bk562\b", re.I),
    "mus musculus": re.compile(r"\bmouse\b|\bmurine\b|mus musculus|\braw ?264", re.I),
    "xenopus laevis": re.compile(r"xenopus", re.I),
    "saccharomyces cerevisiae": re.compile(r"\byeast\b|saccharomyces", re.I),
}
RUN_TAXA = {
    "homo sapiens": re.compile(r"hela|hek293|human|k562", re.I),
    "mus musculus": re.compile(r"raw264|raw_264|mouse|ht22", re.I),
    "xenopus laevis": re.compile(r"xenopus", re.I),
}
CONDITION_PAIRS = [
    ("plus", "min"),
    ("normoxia", "hypoxia"),
    ("wt", "ko"),
    ("treated", "untreated"),
    ("pbs", "lps"),
    ("control", "disease"),
]
# Per-row identifiers separate any split; they do not encode a condition.
IDENTIFIER_COLUMNS = {
    "characteristics[cell identifier]",
    "characteristics[biological replicate]",
}
MISSING = {"", "not available", "not applicable"}


def read_table(path):
    with Path(path).open(newline="", encoding="utf-8") as handle:
        rows = list(csv.reader(handle, delimiter="\t"))
    if not rows:
        raise ValueError(f"empty SDRF: {path}")
    headers = [h.strip().lower() for h in rows[0]]
    return headers, [row + [""] * (len(headers) - len(row)) for row in rows[1:]]


def first(headers, name):
    return headers.index(name) if name in headers else None


def run_tokens(name):
    return [t for t in re.split(r"[_\-\s]+", RUN_EXTENSIONS.sub("", name)) if t]


def named_role(name):
    """Non-cell role that a run name names, or None."""
    if LIBRARY.search(name):
        return "spectral library fraction"
    if BULK.search(name):
        return "bulk material"
    tokens = run_tokens(name)
    if len({m.group(1).upper() for m in map(MIX_TOKEN.match, tokens) if m}) >= 2:
        return "species digest mix"
    single = any(SINGLE_TOKEN.match(t) for t in tokens)
    for token in tokens:
        m = MASS_TOKEN.match(token)
        if not m:
            continue
        scale = {"pg": 1, "ng": 1e3}.get(m.group(2).lower(), 1e6)
        picograms = float(m.group(1)) * scale
        if picograms >= 1e3 or (picograms > 0 and not single):
            return "digest mass"
    return None


def condition_sides(names, a, b):
    """Side ("a", "b" or "") of each run for one pair of condition words.

    A token is a prefix, the condition word, then an optional number
    ("100secMIN1", "Normoxia"). The pair counts only when one prefix occurs
    with both words, so "21min" alone is not a condition.
    """
    pattern = re.compile(rf"^(.*?)({a}|{b})\d*$")
    marks = []
    for name in names:
        marks.append({(m.group(1), m.group(2)) for m in map(pattern.match, run_tokens(name)) if m})
    prefixes = {p for found in marks for p, w in found if w == a} & {p for found in marks for p, w in found if w == b}
    sides = []
    for found in marks:
        words = {w for p, w in found if p in prefixes}
        sides.append(words.pop() if len(words) == 1 else "")
    return sides


def audit(path):
    headers, rows = read_table(path)
    file_idx = first(headers, "comment[data file]")
    if file_idx is None:
        raise ValueError(f"no comment[data file] column: {path}")
    type_idx = first(headers, "characteristics[sample type]")
    cells_idx = first(headers, "characteristics[cells per well]")
    organism_idx = first(headers, "characteristics[organism]")
    identity_idx = [first(headers, c) for c in ("characteristics[cell type]", "characteristics[cell line]")]
    findings = []

    def add(level, code, line, message):
        findings.append({"level": level, "code": code, "row": line, "message": message})

    for line, row in enumerate(rows, 2):
        name = row[file_idx].strip()
        if type_idx is not None and row[type_idx].strip().lower() == "single cell":
            try:
                cells = float(row[cells_idx]) if cells_idx is not None else 1.0
            except ValueError:
                cells = 1.0
            if cells > 1:
                add("error", "multicell_single_cell", line, f"{name}: single cell with {row[cells_idx]} cells per well")
            role = named_role(name)
            if role:
                add("warning", "named_non_cell_run", line, f"{name}: single cell, run name names {role}")
        organism = row[organism_idx].strip().lower() if organism_idx is not None else ""
        identity = " ".join(row[i] for i in identity_idx if i is not None)
        named = {taxon for taxon, pattern in IDENTITY_TAXA.items() if pattern.search(identity)}
        if organism not in MISSING and named and organism not in named:
            add("error", "organism_identity", line, f"{name}: organism {organism}, cell identity names {sorted(named)}")

    names = [row[file_idx].lower() for row in rows]
    organisms = {row[organism_idx].strip().lower() for row in rows} - MISSING if organism_idx is not None else set()
    run_taxa = {t for t, pattern in RUN_TAXA.items() if any(pattern.search(n) for n in names)}
    species = sorted(organisms if len(organisms) >= 2 else run_taxa)
    if len(species) >= 2:
        for column in ("organism part", "cell type", "cell line"):
            idx = first(headers, f"characteristics[{column}]")
            values = {row[idx].strip() for row in rows} if idx is not None else set()
            if len(values) == 1 and not values & MISSING:
                add("warning", "uniform_identity", 0, f"one {column} ({values.pop()}) for all rows; rows name {species}")
    sample_columns = [
        i
        for i, h in enumerate(headers)
        if h.startswith(("characteristics[", "factor value[")) and h not in IDENTIFIER_COLUMNS
    ]
    for a, b in CONDITION_PAIRS:
        sides = condition_sides(names, a, b)
        if a not in sides or b not in sides:
            continue
        values = lambda i, s: {rows[k][i] for k in range(len(rows)) if sides[k] == s}
        if not any(values(i, a).isdisjoint(values(i, b)) for i in sample_columns):
            add("warning", "unsplit_condition", 0, f"run names split {a}/{b}; no sample column follows the split")
    return findings


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("files", nargs="+")
    parser.add_argument("--strict", action="store_true", help="exit 1 on warnings too")
    parser.add_argument("--json", action="store_true", help="print one JSON object per file")
    args = parser.parse_args(argv)
    failed = False
    for path in args.files:
        findings = audit(path)
        errors = [f for f in findings if f["level"] == "error"]
        failed |= bool(errors) or (args.strict and bool(findings))
        if args.json:
            print(json.dumps({"file": path, "findings": findings}))
            continue
        grouped = {}
        for f in findings:
            grouped.setdefault((f["level"], f["code"]), []).append(f)
        status = "FAIL" if errors else "WARN" if findings else "ok"
        print(f"{status}\t{path}")
        for (level, code), items in sorted(grouped.items()):
            print(f"\t{level}\t{code}\t{len(items)}\t{items[0]['message']}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
