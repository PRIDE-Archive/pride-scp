#!/usr/bin/env python3
"""Separate PXD046863 bulk and spectral-library runs from single fibers. Run after the late pass.

Usage: python3 PXD046863.py IN.tsv OUT.tsv

Sources:
  S1 Moreno-Justicia et al. 2025, Nat Commun, DOI 10.1038/s41467-025-56896-6,
     PMC11839989, Results: a bulk proteome analysis of muscle biopsies from
     the same TNNT1 nemaline myopathy patients against control individuals
     (n = 3 per group).
  S2 PRIDE PXD046863 archive names raw_bulk_muscle_disease.zip and
     raw_library.zip, and raw file names (control_N, troponin_N, DDA, Lib, Fr).
"""
import csv, re, sys


def main(src, dst):
    with open(src, encoding="utf-8-sig", newline="") as f:
        reader = csv.DictReader(f, delimiter="\t")
        fields = list(reader.fieldnames)
        rows = list(reader)
    for r in rows:
        fn = r.get("comment[data file]", "")
        uri = r.get("comment[file uri]", "")
        if uri.endswith("raw_bulk_muscle_disease.zip"):
            # S1, S2: bulk biopsy digests, three controls and three TNNT1 patients.
            r["characteristics[sample type]"] = "bulk control"
            for k in ("cells per well", "single cell isolation protocol", "cell identifier"):
                r[f"characteristics[{k}]"] = "not applicable"
            r["characteristics[individual]"] = "not available"
            if re.search(r"_control_\d", fn):
                r["characteristics[disease]"] = "normal"
            elif re.search(r"_troponin_\d", fn):
                r["characteristics[disease]"] = "nemaline myopathy"
        elif uri.endswith("raw_library.zip"):
            # S2: DDA library fractions. The late pass set pooled and fractions.
            r["characteristics[sample type]"] = "pooled"
            for k in ("cells per well", "single cell isolation protocol", "cell identifier"):
                r[f"characteristics[{k}]"] = "not applicable"
            r["characteristics[individual]"] = "not available"
            if re.search(r"DDA", fn):
                r["comment[proteomics data acquisition method]"] = "NT=data-dependent acquisition;AC=PRIDE:0000627"
    with open(dst, "w", encoding="utf-8", newline="") as f:
        w = csv.DictWriter(f, fieldnames=fields, delimiter="\t", lineterminator="\n")
        w.writeheader()
        w.writerows(rows)


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
