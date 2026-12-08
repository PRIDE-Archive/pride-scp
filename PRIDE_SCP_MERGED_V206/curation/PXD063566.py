#!/usr/bin/env python3
"""Correct the HeLa method-development controls in PXD063566."""
import csv, re, sys

def main(src, dst):
    with open(src, encoding="utf-8-sig", newline="") as fh:
        reader = csv.DictReader(fh, delimiter="\t")
        fields = reader.fieldnames
        rows = list(reader)
    for row in rows:
        # Source: PRIDE file URI diaPASEF_method_development_200pgHeLa.7z and its HeLa filenames.
        name = row.get("comment[data file]", "") or row.get("comment[file uri]", "")
        if not re.search(r"(?:HeLa200pg|diaPASEF_method_development_200pgHeLa)", name, re.I):
            continue
        row["characteristics[organism]"] = "Homo sapiens"
        row["characteristics[organism part]"] = "not applicable"
        row["characteristics[cell type]"] = "HeLa cell"
        row["characteristics[sample type]"] = "bulk control"
        row["characteristics[single cell isolation protocol]"] = "not applicable"
        row["characteristics[cell identifier]"] = "not applicable"
        row["characteristics[individual]"] = "HeLa cell line"
        row["characteristics[cells per well]"] = "not applicable"
    with open(dst, "w", encoding="utf-8", newline="") as fh:
        writer = csv.DictWriter(fh, fieldnames=fields, delimiter="\t", lineterminator="\n")
        writer.writeheader(); writer.writerows(rows)

if __name__ == "__main__":
    if len(sys.argv) != 3: raise SystemExit("usage: python3 PXD063566.py IN.tsv OUT.tsv")
    main(*sys.argv[1:])
