#!/usr/bin/env python3
"""Curate PXD010489 patient and COX design. Run after `pride-scp sdrf-late-pass`.

Usage: python3 PXD010489.py IN.tsv OUT.tsv

Sources:
  S1 Murgia et al. 2019, Cell Rep 29:3825, DOI 10.1016/j.celrep.2019.11.055,
     PMID 31851916, abstract: LCM of individual COX+ and COX- fibers from
     biopsies of mitochondrial myopathy patients.
  S2 Elstner et al. 2021, Int J Mol Sci 22:11080, DOI 10.3390/ijms222011080,
     PMC8537949: the earlier proteomic study (PXD010489) compared COX+ and
     COX- fibers from CPEO patients.
  S3 PRIDE PXD010489 raw file names (P1/P2/P3, PLUS/MIN, LibTM_F/LibMyob_F).
"""
import csv, re, sys

CHAR = "characteristics[phenotype]"
FACTOR = "factor value[phenotype]"


def main(src, dst):
    with open(src, encoding="utf-8-sig", newline="") as f:
        reader = csv.DictReader(f, delimiter="\t")
        fields = list(reader.fieldnames)
        rows = list(reader)
    if CHAR not in fields:
        fields.insert(fields.index("characteristics[cells per well]") + 1, CHAR)
    if FACTOR not in fields:
        fields.append(FACTOR)
    for r in rows:
        fn = r.get("comment[data file]", "")
        if re.search(r"Lib(?:TM|Myob)_F", fn):
            # S3: library fractions are pooled material, not one fiber.
            # The late pass already set pooled and fractions; no patient or
            # COX status is stated for them.
            r[CHAR] = "not applicable"
            r[FACTOR] = "not applicable"
            r["characteristics[individual]"] = "not available"
            continue
        m = re.search(r"_P([123])_", fn)
        if m:
            # S3 file names; S2 states the patients have CPEO.
            r["characteristics[individual]"] = "patient P" + m.group(1)
            r["characteristics[disease]"] = "chronic progressive external ophthalmoplegia"
        # S1 and S3: PLUS/plus is a COX-positive fiber, MIN/min is COX-negative.
        if re.search(r"plus", fn, re.I):
            status = "COX-positive muscle fiber"
        elif re.search(r"min", fn, re.I):
            status = "COX-negative muscle fiber"
        else:
            status = "not available"
        r[CHAR] = status
        r[FACTOR] = status
    with open(dst, "w", encoding="utf-8", newline="") as f:
        w = csv.DictWriter(f, fieldnames=fields, delimiter="\t", lineterminator="\n")
        w.writeheader()
        w.writerows(rows)


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
