#!/usr/bin/env python3
"""Share of unresolved values per SDRF column for runs without references.

For every agent SDRF of a run, counts per column the data files whose value
is `not available` (or empty), and the accessions with any such file. With
no curated reference this is the closest proxy for missing evidence.

Usage: score_unresolved.py RUN_DIR
  RUN_DIR: holds out/*/sdrf/<PXD>.sdrf.tsv
"""

from __future__ import annotations

import csv
import sys
from collections import defaultdict
from pathlib import Path

csv.field_size_limit(sys.maxsize)
UNRESOLVED = {"", "not available"}


def main() -> int:
    run = Path(sys.argv[1])
    files_total: dict[str, int] = defaultdict(int)
    files_na: dict[str, int] = defaultdict(int)
    accs_na: dict[str, list[str]] = defaultdict(list)
    accs_with: dict[str, int] = defaultdict(int)
    sdrfs = sorted(run.glob("out/*/sdrf/*.sdrf.tsv"))
    for path in sdrfs:
        acc = path.name.split(".")[0]
        with path.open(newline="", encoding="utf-8", errors="replace") as handle:
            rows = list(csv.reader(handle, delimiter="\t"))
        header = [h.strip().lower() for h in rows[0]]
        if "comment[data file]" not in header:
            continue
        di = header.index("comment[data file]")
        per_file: dict[str, dict[str, bool]] = defaultdict(dict)
        for row in rows[1:]:
            for h, v in zip(header, row):
                key = row[di].strip().lower() if di < len(row) else ""
                per_file[key][h] = per_file[key].get(h, False) or v.strip().lower() in UNRESOLVED
        for col in set(header):
            accs_with[col] += 1
            na = sum(1 for f in per_file.values() if f.get(col))
            files_total[col] += len(per_file)
            files_na[col] += na
            if na:
                accs_na[col].append(acc)
    print(f"sdrfs {len(sdrfs)}")
    print("column\tfiles_unresolved_share\tfiles\taccessions_with_column\taccessions_with_unresolved")
    for col in sorted(files_total, key=lambda c: -files_na[c] / max(1, files_total[c])):
        share = files_na[col] / max(1, files_total[col])
        print(f"{col}\t{share:.3f}\t{files_total[col]}\t{accs_with[col]}\t{len(accs_na[col])} {','.join(accs_na[col][:5])}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
