#!/usr/bin/env python3
"""Per-column agreement of agent SDRFs with reference SDRFs.

Validators check format; this checks values. For every accession with both
an agent SDRF and a reference SDRF, rows are matched on
``comment[data file]`` (first row per file; channel rows of labelled data
share the file, so the comparison is per file, not per channel). For each
column present in both, a file agrees when the normalised value sets match.
Normalisation: lower case, whitespace collapsed, ``NT=`` name taken from
ontology key-value values, ``not available``/``not applicable`` kept as is.

Usage: score_column_agreement.py RUN_DIR REFERENCES_DIR [--per-accession]
  RUN_DIR: holds out/*/sdrf/<PXD>.sdrf.tsv (an agent run) or <PXD>.sdrf.tsv
  REFERENCES_DIR: holds <PXD>/<PXD>.sdrf.tsv
"""

from __future__ import annotations

import argparse
import csv
import re
import sys
from collections import defaultdict
from pathlib import Path

csv.field_size_limit(sys.maxsize)
SKIP = {"comment[data file]", "source name", "assay name", "comment[file uri]"}


def norm(value: str) -> str:
    value = value.strip()
    match = re.search(r"(?i)(?:^|;)\s*NT=([^;]*)", value)
    if match:
        value = match.group(1)
    return " ".join(value.lower().split())


def per_file(path: Path) -> tuple[list[str], dict[str, dict[str, set[str]]]]:
    with path.open(newline="", encoding="utf-8", errors="replace") as handle:
        rows = list(csv.reader(handle, delimiter="\t"))
    header = [h.strip().lower() for h in rows[0]]
    if "comment[data file]" not in header:
        return header, {}
    di = header.index("comment[data file]")
    out: dict[str, dict[str, set[str]]] = defaultdict(lambda: defaultdict(set))
    for row in rows[1:]:
        if di >= len(row):
            continue
        key = row[di].strip().lower()
        for h, v in zip(header, row):
            out[key][h].add(norm(v))
    return header, out


def agent_sdrfs(run: Path) -> dict[str, Path]:
    found = list(run.glob("out/*/sdrf/*.sdrf.tsv")) or list(run.glob("*.sdrf.tsv"))
    return {p.name.split(".")[0]: p for p in found}


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("run", type=Path)
    ap.add_argument("references", type=Path)
    ap.add_argument("--per-accession", action="store_true")
    args = ap.parse_args()
    totals: dict[str, list[int]] = defaultdict(lambda: [0, 0, 0])  # agree, compared, accessions
    worst: dict[str, list[tuple[float, str]]] = defaultdict(list)
    matched_files = ref_files = 0
    for acc, path in sorted(agent_sdrfs(args.run).items()):
        ref = args.references / acc / f"{acc}.sdrf.tsv"
        if not ref.exists():
            continue
        ah, agent = per_file(path)
        rh, reference = per_file(ref)
        common = set(agent) & set(reference)
        matched_files += len(common)
        ref_files += len(reference)
        for col in sorted((set(ah) & set(rh)) - SKIP):
            agree = sum(agent[f][col] == reference[f][col] for f in common)
            if not common:
                continue
            t = totals[col]
            t[0] += agree
            t[1] += len(common)
            t[2] += 1
            share = agree / len(common)
            if share < 1:
                worst[col].append((share, acc))
            if args.per_accession and share < 1:
                print(f"{acc}\t{col}\t{agree}/{len(common)}")
    print(f"files matched {matched_files}/{ref_files} reference files")
    print("column\tfile_agreement\tfiles\taccessions\taccessions_below_100%")
    for col, (agree, n, accs) in sorted(totals.items(), key=lambda kv: kv[1][0] / kv[1][1]):
        below = ",".join(a for _, a in sorted(worst[col])[:5])
        print(f"{col}\t{agree / n:.3f}\t{n}\t{accs}\t{len(worst[col])} {below}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
