#!/usr/bin/env python3
"""Build the PXD029320 explicit RAW/TMT-channel row-mapping manifest.

Source: the authors' analysis repository linked from the publication
(github.com/bfurtwa/RETICLE, Furtwaengler et al., MCP 2022).

- results/scMS/<method>/meta.txt maps every single-cell RAW file + TMTpro
  channel to plate, well and FACS-sorted population (58 RAW files, 812 cells).
  Channel 126 is the 200-cell carrier and 127C is left empty in that design.
- code/diluted_sample.ipynb defines the diluted-standard channel layout
  (9 pooled channels: BLAST/LSC/PROG x3) used by data/diluted_sample/*/mapping.csv
  (36 RAW files). The 3 close-out RAW files are analysed in the same notebook
  with the same single-cell channel subset, so the same layout is applied.

Usage: build_pxd029320_channel_mapping.py OUTPUT.tsv
"""
import csv
import re
import sys
import urllib.request

BASE = "https://raw.githubusercontent.com/bfurtwa/RETICLE/HEAD"
REPO = "github.com/bfurtwa/RETICLE"
ACC = "PXD029320"
SCMS_METHODS = ["MS2_500", "MS2_750", "MS3_500", "MS3_750", "RETICLE_500", "RETICLE_750"]
DILUTED_LAYOUT = {
    "127N": "BLAST1", "128N": "LSC1", "129N": "PROG1",
    "130C": "LSC2", "131N": "BLAST2", "131C": "PROG2",
    "132C": "BLAST3", "133N": "PROG3", "133C": "LSC3",
}
CLOSEOUT_FILES = [
    "20210408_HB_BF_U3000_uPAC_50cm_precol_114min_TMTpro2_150nlmin_2CV_scMS_RETICLE_turbo23ms_500ms_100c_2_20210410025807.raw",
    "20210408_HB_BF_U3000_uPAC_50cm_precol_114min_TMTpro2_150nlmin_2CV_scMS_RETICLE_turbo23ms_500ms_100c_maxpep10.raw",
    "20210408_HB_BF_U3000_uPAC_50cm_precol_114min_TMTpro2_150nlmin_2CV_scMS_RETICLE_turbo23ms_500ms_100c_nocloseout.raw",
]
FIELDS = [
    "accession", "raw_file", "source_name", "cell_identifier", "organism_part", "disease",
    "treatment", "biological_replicate", "technical_replicate", "fraction_identifier",
    "sample_type", "cells_per_well", "label", "carrier_channel", "reference_channel",
    "design_source", "design_ref", "mapping_key", "mapping_confidence",
]


def fetch(path):
    with urllib.request.urlopen(f"{BASE}/{path}") as r:
        return r.read().decode("utf-8")


def tech_rep(raw):
    m = re.search(r"_(\d)\.raw$", raw)
    return m.group(1) if m else "1"


def row(**kw):
    base = dict(accession=ACC, organism_part="", disease="", treatment="",
                fraction_identifier="1", carrier_channel="TMT126",
                reference_channel="not applicable",
                mapping_key="exact_raw_name_channel", mapping_confidence="high")
    base.update(kw)
    return base


def main(out_path):
    rows = []
    for method in SCMS_METHODS:
        path = f"results/scMS/{method}/meta.txt"
        for r in csv.DictReader(fetch(path).splitlines(), delimiter="\t"):
            if not r["Sorted Population"]:
                continue  # 126 carrier / 127C empty: no cell in this channel
            cell = f"P{r['Plate']}_{r['Well']}"
            rows.append(row(
                raw_file=r["File Name"], source_name=cell, cell_identifier=cell,
                biological_replicate="1", technical_replicate="1",
                sample_type="single cell", cells_per_well="1",
                label=f"TMT{r['Channel']}",
                design_source=f"{REPO}/{path}",
                design_ref=f"{r['Channel']}|plate {r['Plate']} well {r['Well']}|{r['Sorted Population']}",
            ))
    diluted = []
    for scale in ("200x", "100x"):
        for r in csv.DictReader(fetch(f"data/diluted_sample/{scale}/mapping.csv").splitlines()):
            diluted.append((r["file"], f"data/diluted_sample/{scale}/mapping.csv"))
    diluted += [(f, "code/diluted_sample.ipynb closeout analysis (100-cell carrier diluted standard)") for f in CLOSEOUT_FILES]
    for raw, src in diluted:
        for channel, pool in DILUTED_LAYOUT.items():
            rows.append(row(
                raw_file=raw, source_name=f"diluted_standard_{pool}",
                cell_identifier="not applicable",
                biological_replicate="not applicable", technical_replicate=tech_rep(raw),
                sample_type="not available", cells_per_well="not applicable",
                label=f"TMT{channel}",
                design_source=f"{REPO}/{src}; channel layout {REPO}/code/diluted_sample.ipynb",
                design_ref=f"{channel}|{pool}",
            ))
    with open(out_path, "w", newline="") as fh:
        w = csv.DictWriter(fh, fieldnames=FIELDS, delimiter="\t", lineterminator="\n")
        w.writeheader()
        w.writerows(rows)
    print(f"wrote {len(rows)} rows for {len({r['raw_file'] for r in rows})} RAW files to {out_path}")


if __name__ == "__main__":
    main(sys.argv[1])
