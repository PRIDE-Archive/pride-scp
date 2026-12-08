#!/usr/bin/env python3
"""Curate PXD025634 cell identity and spectral-library runs. Run after the late pass.

Usage: python3 PXD025634.py IN.tsv OUT.tsv

Sources:
  S1 Li et al. 2021, Anal Chem 93:14059, DOI 10.1021/acs.analchem.0c05209,
     Supporting Information list: "construction of the spectra libraries of
     the proteome and phosphoproteome using DDA"; data from 50 HeLa cells,
     a single HeLa cell, and 50 and single HT22 cells.
  S2 Cellosaurus CVCL_0321 (HT22): mouse, brain hippocampus, cell type neuron.
  S3 Cellosaurus CVCL_0030 (HeLa): human, uterine cervix,
     HPV-related endocervical adenocarcinoma.
  S4 PRIDE PXD025634 raw file names (Database_, HELA/HT22, _1_/_50_).
"""
import csv, re, sys


def main(src, dst):
    with open(src, encoding="utf-8-sig", newline="") as f:
        reader = csv.DictReader(f, delimiter="\t")
        fields = list(reader.fieldnames)
        rows = list(reader)
    for r in rows:
        fn = r.get("comment[data file]", "")
        if re.search(r"HT22", fn, re.I):
            # S2
            r["characteristics[organism]"] = "Mus musculus"
            r["characteristics[organism part]"] = "hippocampus"
            r["characteristics[cell type]"] = "neuron"
        elif re.search(r"hela", fn, re.I):
            # S3
            r["characteristics[organism]"] = "Homo sapiens"
            r["characteristics[organism part]"] = "uterine cervix"
            r["characteristics[cell type]"] = "not available"
            r["characteristics[disease]"] = "endocervical adenocarcinoma"
        if fn.startswith("Database_"):
            # S1: DDA spectral-library fractions of bulk cell digest. The late
            # pass already set pooled, fractions and one source per series.
            r["characteristics[sample type]"] = "pooled"
            r["characteristics[cells per well]"] = "not applicable"
            r["characteristics[cell identifier]"] = "not applicable"
            r["characteristics[single cell isolation protocol]"] = "not applicable"
            r["comment[proteomics data acquisition method]"] = "NT=data-dependent acquisition;AC=PRIDE:0000627"
            continue
        m = re.match(r"(?:Hela|HT22)_(\d+)_", fn, re.I)
        if m and m.group(1) == "50":
            # S1 and S4: 50-cell samples are pooled cells, not one cell.
            r["characteristics[sample type]"] = "pooled"
            r["characteristics[cells per well]"] = "50"
            r["characteristics[cell identifier]"] = "not applicable"
        elif m and m.group(1) == "1":
            r["characteristics[sample type]"] = "single cell"
            r["characteristics[cells per well]"] = "1"
    with open(dst, "w", encoding="utf-8", newline="") as f:
        w = csv.DictWriter(f, fieldnames=fields, delimiter="\t", lineterminator="\n")
        w.writeheader()
        w.writerows(rows)


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
