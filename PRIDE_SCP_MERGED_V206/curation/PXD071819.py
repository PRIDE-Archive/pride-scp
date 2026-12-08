#!/usr/bin/env python3
"""Apply evidence-backed row-level metadata fixes for PXD071819."""
import csv, re, sys

DOI = "10.1021/acs.jproteome.5c01221, Materials and Methods sections Data set HYE, Data set SCP, and Conditional Cultivation"

def setv(row, key, value):
    if key in row:
        row[key] = value

def main(src, dst):
    with open(src, encoding="utf-8-sig", newline="") as fh:
        reader = csv.DictReader(fh, delimiter="\t")
        fields = reader.fieldnames
        rows = list(reader)
    for row in rows:
        name = row.get("comment[data file]", "") or row.get("comment[file uri]", "")
        uri = row.get("comment[file uri]", "")
        # Source: DOI 10.1021/acs.jproteome.5c01221, Materials and Methods, Data set HYE. HYE is the defined three-species benchmark mixture.
        if re.search(r"(?:^|/|_)ULT0103_Yixin_DDA_Benchmarking_", name) or re.search(r"/1_HYE_(?:DDA|DIA_sample[AB])_RAWdata\.zip$", uri):
            setv(row, "characteristics[organism]", "synthetic metagenome")
            setv(row, "characteristics[organism part]", "not applicable")
            setv(row, "characteristics[disease]", "not applicable")
            setv(row, "characteristics[treatment]", "not applicable")
            setv(row, "characteristics[cell type]", "not applicable")
            setv(row, "characteristics[sample type]", "bulk control")
            setv(row, "characteristics[single cell isolation protocol]", "not applicable")
            setv(row, "characteristics[cell identifier]", "not applicable")
            setv(row, "characteristics[individual]", "not applicable")
            setv(row, "characteristics[cells per well]", "not applicable")
            continue
        # Source: DOI 10.1021/acs.jproteome.5c01221, Materials and Methods, Data set SCP and Conditional Cultivation. File names encode cell type, condition, and 1/50-cell design.
        m = re.match(r"(Normoxia|Hypoxia)_(AST|GSC|MAC|MIC)_(1|50)cell_", name)
        if not m:
            continue
        condition, code, count = m.groups()
        cell_type = {"AST": "astrocyte", "GSC": "mesenchymal glioma stem cell", "MAC": "macrophage", "MIC": "microglia"}[code]
        individual = {"AST": "KOLF2.1S iPSC-derived astrocyte", "GSC": "E57 glioblastoma stem cell", "MAC": "KOLF2.1S iPSC-derived macrophage", "MIC": "KOLF2.1S iPSC-derived microglia"}[code]
        setv(row, "characteristics[organism]", "Homo sapiens")
        setv(row, "characteristics[organism part]", "not available")
        setv(row, "characteristics[treatment]", "normoxia" if condition == "Normoxia" else "hypoxia")
        setv(row, "characteristics[cell type]", cell_type)
        setv(row, "characteristics[individual]", individual)
        setv(row, "characteristics[cells per well]", count)
        if count == "1":
            setv(row, "characteristics[sample type]", "single cell")
            setv(row, "characteristics[cell identifier]", row.get("source name", "not available"))
        else:
            setv(row, "characteristics[sample type]", "pooled")
            setv(row, "characteristics[cell identifier]", "not applicable")
    # Hypoxia versus normoxia is the study variable of Data set Condition (same DOI).
    if "factor value[treatment]" not in fields:
        fields = list(fields) + ["factor value[treatment]"]
    for row in rows:
        row["factor value[treatment]"] = row.get("characteristics[treatment]", "not available")
    with open(dst, "w", encoding="utf-8", newline="") as fh:
        writer = csv.DictWriter(fh, fieldnames=fields, delimiter="\t", lineterminator="\n")
        writer.writeheader(); writer.writerows(rows)

if __name__ == "__main__":
    if len(sys.argv) != 3: raise SystemExit("usage: python3 PXD071819.py IN.tsv OUT.tsv")
    main(*sys.argv[1:])
