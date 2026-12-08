#!/usr/bin/env python3
"""Restore unknown cell counts for unassigned PXD054440 wells. Run after the late pass.

Usage: python3 PXD054440.py IN.tsv OUT.tsv

Source: the existing upstream file
datasets/PXD054440/PXD054440-dia-acquisition.sdrf.tsv gives cells per well
"not available" for the six DVP-unassigned-* wells. No other source gives a
count for these wells, so they are not single cells by evidence.
"""
import csv, sys


def main(src, dst):
    with open(src, encoding="utf-8-sig", newline="") as f:
        reader = csv.DictReader(f, delimiter="\t")
        fields = list(reader.fieldnames)
        rows = list(reader)
    for r in rows:
        if r["source name"].startswith("DVP-unassigned-"):
            r["characteristics[cells per well]"] = "not available"
            r["characteristics[sample type]"] = "not available"
    with open(dst, "w", encoding="utf-8", newline="") as f:
        w = csv.DictWriter(f, fieldnames=fields, delimiter="\t", lineterminator="\n")
        w.writeheader()
        w.writerows(rows)


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
