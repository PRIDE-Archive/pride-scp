#!/usr/bin/env python3
"""Curate PXD081782 SDRF rows using archive/file-name rules.

Usage: python3 PXD081782.py IN.tsv OUT.tsv
"""
from __future__ import annotations
import csv
import re
import sys
from pathlib import Path

# Sources: E0057 and related PXD081782 evidence records; PRIDE raw-file names and
# file URIs; DOI 10.1038/s41467-026-78059-x, Fig. 4 and macrophage analysis.
# 250pgHela.zip holds 83 digest-standard runs (75 at 250 pg, 8 at 10 ng). Each
# member becomes one row; comment[file uri] stays the archive URI.
# HYE organism follows the repository convention for defined species mixtures
# ("synthetic metagenome", as in IPX0009767000).

ARCHIVE_250 = re.compile(r"(?:^|/)250pgHela\.zip$", re.I)
HYE = re.compile(r"(?:^|/)HYE\.zip$", re.I)
HELA = re.compile(r"(?:^|/)HelaSC\.zip$", re.I)
RAW = re.compile(r"(?:^|/)RAW\.zip$", re.I)
# RAWlib_* (10 or 20 ng) and timeP#_24hr_100Lib_* (10 ng) are bulk RAW 264.7
# digests for the
# experimental spectral library (DOI Methods: "experimental spectral libraries
# were created using 10 ng peptide standards or bulk-digested RAW 264.7 cells").
RAWLIB = re.compile(r"(?:RAWlib_|_24hr_100Lib_)[^/]*\.raw$", re.I)
# DOI Methods: RAW 264.7 cells were treated with PBS (control) or 100 ng/mL LPS
# for 24 h. File tokens: PBS<n>ng/24hr_PBS = PBS, LPS<n>ng/24hr_100 = LPS.
# GateP2_XS/GateP2_S: DOI Methods state that only LPS-treated RAW 264.7 cells
# were isolated with two size gates (9-11 um and 12-14 um); control cells used
# one gate (9-11 um). Counts agree: 841 LPS runs and 232 PBS runs here versus
# 783 LPS and 211 PBS cells kept after QC in the paper.
PBS = re.compile(r"RAWlib_PBS\d+ng_|_24hr_PBS_", re.I)
LPS = re.compile(r"RAWlib_LPS\d+ng_|_24hr_100(?:Lib)?_|_GateP\d+_(?:XS|S)_SC_", re.I)
BLANK = re.compile(r"(?:^|/)(?:[^/]*blank[^/]*|[^/]*preblank[^/]*)\.raw$", re.I)
QC_DIGEST = re.compile(r"_QCp\d+_|_\d+pg(?:Wet|Dry)_", re.I)

# Member names of 250pgHela.zip, read from the ZIP central directory of the
# PRIDE file by HTTP range requests (https://ftp.pride.ebi.ac.uk/pride/data/archive/2026/08/PXD081782/250pgHela.zip).
MEMBERS_250 = [
    "LL2106_Jan14_Hela_10ng_blo1_rep10_ch2_RB4_DIA10ng.7z",
    "LL2106_Jan14_Hela_10ng_blo1_rep1_ch1_RB4_DIA10ng.7z",
    "LL2106_Jan14_Hela_10ng_blo1_rep2_ch2_RB4_DIA10ng.7z",
    "LL2106_Jan14_Hela_10ng_blo1_rep3_ch1_RB4_DIA10ng.7z",
    "LL2106_Jan14_Hela_10ng_blo1_rep4_ch2_RB4_DIA10ng.7z",
    "LL2106_Jan14_Hela_10ng_blo1_rep5_ch1_RB4_DIA10ng.7z",
    "LL2106_Jan14_Hela_10ng_blo1_rep6_ch2_RB4_DIA10ng.7z",
    "LL2106_Jan14_Hela_10ng_blo1_rep7_ch1_RB4_DIA10ng.7z",
    "LL2106_QCp3_Hela_250pgDry_rep10_ch2_BB8_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep11_ch1_BB15_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep12_ch2_BE18_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep13_ch1_BE10_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep14_ch2_BC8_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep15_ch1_BE3_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep16_ch2_BM16_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep17_ch1_BD6_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep18_ch2_BF11_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep19_ch1_BK5_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep1_ch1_BK6_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep20_ch2_BC18_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep21_ch1_BC9_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep22_ch2_BN6_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep23_ch1_BG5_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep24_ch2_BO16_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep25_ch1_BC15_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep26_ch2_BG15_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep27_ch1_BJ15_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep28_ch2_BM18_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep29_ch1_BD2_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep2_ch2_BB14_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep30_ch2_BD4_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep31_ch1_BN15_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep32_ch2_BN21_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep33_ch1_BG17_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep34_ch2_BM17_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep35_ch1_BL19_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep36_ch2_BL12_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep37_ch1_BN10_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep38_ch2_BF9_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep39_ch1_BI12_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep3_ch1_BM20_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep40_ch2_BK4_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep41_ch1_BI4_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep42_ch2_BO5_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep43_ch1_BD19_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep44_ch2_BN8_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep45_ch1_BK7_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep46_ch2_BM2_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep47_ch1_BE11_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep48_ch2_BN3_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep49_ch1_BK8_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep4_ch2_BH12_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep50_ch2_BL23_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep51_ch1_BB3_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep52_ch2_BK11_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep53_ch1_BM6_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep54_ch2_BN4_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep55_ch1_BO13_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep56_ch2_BJ16_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep57_ch1_BG16_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep58_ch2_BN13_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep59_ch1_BC23_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep5_ch1_BE23_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep60_ch2_BH18_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep61_ch1_BJ21_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep62_ch2_BH3_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep6_ch2_BD8_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep7_ch1_BN23_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep8_ch2_BH5_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgDry_rep9_ch1_BK9_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgWet_rep214_ch2_R1_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgWet_rep215_ch1_R1_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgWet_rep216_ch2_R1_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgWet_rep217_ch1_R1_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgWet_rep218_ch2_R1_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgWet_rep219_ch1_R1_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgWet_rep220_ch2_R1_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgWet_rep221_ch1_R1_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgWet_rep222_ch2_R1_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgWet_rep223_ch1_R1_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgWet_rep224_ch2_R1_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgWet_rep225_ch1_R1_DIA250pg.7z",
    "LL2106_QCp3_Hela_250pgWet_rep226_ch2_R1_DIA250pg.7z",
]


def setv(row, key, value):
    if key in row:
        row[key] = value


def classify(row):
    """Apply only deterministic filename/archive-pattern rules."""
    name = row.get("comment[data file]", "")
    uri = row.get("comment[file uri]", "")
    path = f"{uri}/{name}"
    is_empty = BLANK.search(path)
    is_250 = ARCHIVE_250.search(uri) or ARCHIVE_250.search(name)
    is_hye = HYE.search(uri)
    is_hela = HELA.search(uri)
    is_raw = RAW.search(uri)
    is_rawlib = RAWLIB.search(name)

    # Source: PRIDE field comment[data file]/comment[file uri], E0057, DOI
    # Fig. 4 and Results sections: blank injections are not cells.
    if is_empty:
        setv(row, "characteristics[sample type]", "empty")
        setv(row, "characteristics[organism]", "not applicable")
        setv(row, "characteristics[organism part]", "not applicable")
        setv(row, "characteristics[cell type]", "not applicable")
        setv(row, "characteristics[treatment]", "not applicable")
        setv(row, "characteristics[cell identifier]", "not applicable")
        setv(row, "characteristics[cells per well]", "not applicable")
        setv(row, "characteristics[single cell isolation protocol]", "not applicable")
        setv(row, "characteristics[individual]", "not applicable")
        return "empty"

    # Source: E0057/PRIDE file URI and DOI, technical standards and mixed-species
    # benchmark controls are bulk controls, not single cells.
    if is_250 or (is_hela and QC_DIGEST.search(name)):
        # DOI Fig. 4: periodically injected 250 pg HeLa digest standards are QC
        # samples (n = 138 technical replicates), not cells. Members of
        # 250pgHela.zip named QCp#/Hela_<n>pg<Wet|Dry> are the same QC material.
        # The 10 ng members are HeLa digest for the experimental library
        # (DOI Methods: "10 ng/uL for experimental spectral library creation").
        setv(row, "characteristics[sample type]", "quality control sample" if QC_DIGEST.search(name) else "bulk control")
        setv(row, "characteristics[organism]", "Homo sapiens")
        setv(row, "characteristics[organism part]", "not applicable")
        setv(row, "characteristics[cell type]", "not applicable")
        setv(row, "characteristics[treatment]", "not applicable")
        setv(row, "characteristics[cell identifier]", "not applicable")
        setv(row, "characteristics[cells per well]", "not applicable")
        setv(row, "characteristics[single cell isolation protocol]", "not applicable")
        setv(row, "characteristics[individual]", "not applicable")
        return "bulk control"

    if is_hye:
        setv(row, "characteristics[sample type]", "bulk control")
        setv(row, "characteristics[organism]", "synthetic metagenome")
        setv(row, "characteristics[organism part]", "not applicable")
        setv(row, "characteristics[cell type]", "not applicable")
        setv(row, "characteristics[cell identifier]", "not applicable")
        setv(row, "characteristics[cells per well]", "not applicable")
        setv(row, "characteristics[single cell isolation protocol]", "not applicable")
        setv(row, "characteristics[individual]", "not applicable")
        setv(row, "characteristics[treatment]", "not applicable")
        return "bulk control"

    if is_rawlib:
        # Source: PRIDE data-file pattern RAWlib_*_10ng and DOI Results:
        # spectral-library material is pooled bulk material.
        setv(row, "characteristics[sample type]", "pooled")
        setv(row, "characteristics[organism]", "Mus musculus")
        setv(row, "characteristics[organism part]", "not applicable")
        setv(row, "characteristics[cell type]", "not applicable")
        setv(row, "characteristics[cell identifier]", "not applicable")
        setv(row, "characteristics[cells per well]", "not applicable")
        setv(row, "characteristics[single cell isolation protocol]", "not applicable")
        setv(row, "characteristics[individual]", "not applicable")
        setv(row, "characteristics[treatment]", "lipopolysaccharide" if LPS.search(name) else "PBS" if PBS.search(name) else "not available")
        return "pooled"

    if is_hela:
        setv(row, "characteristics[sample type]", "single cell")
        setv(row, "characteristics[organism]", "Homo sapiens")
        setv(row, "characteristics[organism part]", "not applicable")
        setv(row, "characteristics[cell type]", "HeLa cell")
        setv(row, "characteristics[cell identifier]", re.sub(r"\.raw$", "", name, flags=re.I))
        setv(row, "characteristics[cells per well]", "1")
        setv(row, "characteristics[single cell isolation protocol]", "Tecan Uno single-cell dispenser")
        setv(row, "characteristics[individual]", "not applicable")
        setv(row, "characteristics[treatment]", "not applicable")
        return "single cell HeLa"

    if is_raw:
        setv(row, "characteristics[sample type]", "single cell")
        setv(row, "characteristics[organism]", "Mus musculus")
        setv(row, "characteristics[organism part]", "not applicable")
        setv(row, "characteristics[cell type]", "macrophage")
        setv(row, "characteristics[cell identifier]", re.sub(r"\.raw$", "", name, flags=re.I))
        setv(row, "characteristics[cells per well]", "1")
        setv(row, "characteristics[single cell isolation protocol]", "Tecan Uno single-cell dispenser")
        setv(row, "characteristics[individual]", "not applicable")
        setv(row, "characteristics[treatment]", "lipopolysaccharide" if LPS.search(name) else "PBS" if PBS.search(name) else "not available")
        return "single cell RAW264.7"

    return "unchanged"


def main(argv):
    if len(argv) != 3:
        raise SystemExit("usage: python3 PXD081782.py IN.tsv OUT.tsv")
    inp, out = map(Path, argv[1:])
    with inp.open(newline="") as fh:
        reader = csv.DictReader(fh, delimiter="\t")
        if reader.fieldnames is None:
            raise SystemExit("input has no header")
        fields = reader.fieldnames
        rows = list(reader)
    counts = {}
    out_rows = []
    for row in rows:
        cls = classify(row)
        if ARCHIVE_250.search(row.get("comment[data file]", "")):
            for member in MEMBERS_250:
                new = dict(row)
                stem = re.sub(r"\.7z$", "", member)
                new["source name"] = stem
                new["assay name"] = stem
                new["comment[data file]"] = member
                classify(new)
                out_rows.append(new)
            counts[cls] = counts.get(cls, 0) + len(MEMBERS_250)
            continue
        out_rows.append(row)
        counts[cls] = counts.get(cls, 0) + 1
    rows = out_rows
    # LPS versus PBS is the RAW 264.7 study variable (DOI, macrophage results).
    if "factor value[treatment]" not in fields:
        fields = list(fields) + ["factor value[treatment]"]
    for row in rows:
        row["factor value[treatment]"] = row.get("characteristics[treatment]", "not available")
    with out.open("w", newline="") as fh:
        writer = csv.DictWriter(fh, fieldnames=fields, delimiter="\t", lineterminator="\n", extrasaction="raise")
        writer.writeheader()
        writer.writerows(rows)
    print("rows", len(rows))
    for key in sorted(counts):
        print(key, counts[key])


if __name__ == "__main__":
    main(sys.argv)
