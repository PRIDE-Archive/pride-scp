#!/usr/bin/env python3
"""Merge several sdrf-agent output directories, keeping the best SDRF per accession.

Usage: merge_best_sdrf_runs.py --output MERGED RUN_OUTPUT_DIR [RUN_OUTPUT_DIR ...]

Run directories are given oldest first. For each accession the run with the
fewest validation errors wins; ties go to the later run. A later invalid SDRF
therefore never replaces an earlier valid one. Writes MERGED/sdrf/,
MERGED/review/ and MERGED/merge_provenance.tsv.
"""

from __future__ import annotations

import argparse
import csv
import shutil
from pathlib import Path


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("runs", nargs="+", type=Path)
    args = parser.parse_args()

    best: dict[str, tuple[int, int, Path, dict[str, str]]] = {}
    for order, run in enumerate(args.runs):
        with (run / "scientific_agent_results.tsv").open(newline="") as fh:
            for row in csv.DictReader(fh, delimiter="\t"):
                acc = row["accession"]
                if not (run / "sdrf" / f"{acc}.sdrf.tsv").is_file():
                    continue
                try:
                    errors = int(row.get("validation_errors") or 10**9)
                except ValueError:
                    errors = 10**9
                if acc not in best or errors <= best[acc][0]:
                    best[acc] = (errors, order, run, row)

    for sub in ("sdrf", "review"):
        (args.output / sub).mkdir(parents=True, exist_ok=True)
    with (args.output / "merge_provenance.tsv").open("w", newline="") as fh:
        writer = csv.writer(fh, delimiter="\t", lineterminator="\n")
        writer.writerow(["accession", "validation_errors", "locally_valid", "terminal_status", "source_run"])
        for acc in sorted(best):
            errors, _, run, row = best[acc]
            shutil.copy2(run / "sdrf" / f"{acc}.sdrf.tsv", args.output / "sdrf")
            review = run / "review" / f"{acc}.sdrf.review.tsv"
            if review.is_file():
                shutil.copy2(review, args.output / "review")
            writer.writerow([acc, errors, row.get("locally_valid", ""), row.get("terminal_status", ""), str(run)])
    valid = sum(1 for e, *_ in best.values() if e == 0)
    total = sum(e for e, *_ in best.values() if e < 10**9)
    print(f"accessions={len(best)} valid={valid} total_errors={total}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
