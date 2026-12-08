#!/usr/bin/env python3
"""Evaluate `pride-scp sdrf-detect-templates` output against curated SDRF files.

Ground truth: the `comment[sdrf template]` declarations (NT=<name>) in the
curated SDRF files under --datasets (for example a clone of
bigbio/sdrf-annotated-datasets/datasets). Accessions without declarations are
skipped.

Splits use the accession number: `even` for rule tuning, `odd` for held-out
reporting.

Output: per-template precision/recall/F1, per-layer exact match, full-set
exact match, and the most frequent confusions.

Example:
  tools/evaluate_template_detection.py --predictions pred.jsonl \
      --datasets sdrf-annotated-datasets/datasets --split odd
"""
import argparse
import csv
import json
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

LAYERS = Path(__file__).resolve().parents[1] / "crates/pride-scp-sdrf/templates/sdrf_templates.json"


def ground_truth(root):
    out = defaultdict(set)
    for f in sorted(root.glob("**/*.sdrf.tsv")):
        with f.open(errors="ignore", newline="") as handle:
            rows = list(csv.reader(handle, delimiter="\t"))
        if not rows:
            continue
        header = [x.strip().lower() for x in rows[0]]
        template_cols = [i for i, x in enumerate(header) if x == "comment[sdrf template]"]
        if not template_cols:
            continue
        # The directory name is the accession; fall back to the file name.
        match = re.search(r"PXD\d+", f.parent.name) or re.search(r"PXD\d+", f.name)
        if not match:
            continue
        for row in rows[1:]:
            for i in template_cols:
                if i < len(row):
                    out[match.group(0).upper()].update(
                        v.strip().lower() for v in re.findall(r"NT=([^;\t]+)", row[i], re.I)
                    )
    return out


def template_layers():
    data = json.loads(LAYERS.read_text())
    templates = data.get("templates", data)
    if isinstance(templates, dict):
        return {name: t.get("layer") or "none" for name, t in templates.items()}
    return {t["name"]: t.get("layer") or "none" for t in templates}


def in_split(accession, split):
    n = int(re.search(r"(\d+)$", accession).group(1))
    return split == "all" or (split == "odd") == bool(n % 2)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--predictions", required=True, help="JSONL from sdrf-detect-templates")
    ap.add_argument("--datasets", required=True, help="directory with curated *.sdrf.tsv files")
    ap.add_argument("--split", choices=["even", "odd", "all"], default="odd")
    ap.add_argument("--errors", type=int, default=0, help="print N mismatched accessions")
    args = ap.parse_args()

    pred = {}
    for line in open(args.predictions):
        record = json.loads(line)
        pred[record["accession"].upper()] = {t.lower() for t in record["templates"]}
    truth = ground_truth(Path(args.datasets))
    rows = [(a, p, truth[a]) for a, p in sorted(pred.items()) if truth.get(a) and in_split(a, args.split)]
    if not rows:
        sys.exit("no accession has both a prediction and template declarations")
    layer_of = template_layers()

    print(f"split={args.split} accessions={len(rows)} "
          f"full_set_exact={sum(p == t for _, p, t in rows) / len(rows):.4f}")
    by_layer = defaultdict(lambda: [0, 0])
    for _, p, t in rows:
        for layer in sorted({layer_of.get(x, "?") for x in p | t}):
            pl = {x for x in p if layer_of.get(x, "?") == layer}
            tl = {x for x in t if layer_of.get(x, "?") == layer}
            by_layer[layer][0] += 1
            by_layer[layer][1] += pl == tl
    print("layer,accessions,exact")
    for layer, (n, ok) in sorted(by_layer.items()):
        print(f"{layer},{n},{ok / n:.4f}")
    print("template,precision,recall,f1,support,predicted")
    for name in sorted(set().union(*(p | t for _, p, t in rows))):
        tp = sum(name in p and name in t for _, p, t in rows)
        fp = sum(name in p and name not in t for _, p, t in rows)
        fn = sum(name not in p and name in t for _, p, t in rows)
        precision = tp / (tp + fp) if tp + fp else 0.0
        recall = tp / (tp + fn) if tp + fn else 0.0
        f1 = 2 * precision * recall / (precision + recall) if precision + recall else 0.0
        print(f"{name},{precision:.3f},{recall:.3f},{f1:.3f},{tp + fn},{tp + fp}")
    print("top_confusions (extra, missing)")
    confusions = Counter((tuple(sorted(p - t)), tuple(sorted(t - p))) for _, p, t in rows if p != t)
    for item, count in confusions.most_common(12):
        print(count, item)
    shown = 0
    for a, p, t in rows:
        if p != t and shown < args.errors:
            print("ERR", a, "extra", sorted(p - t), "missing", sorted(t - p))
            shown += 1


if __name__ == "__main__":
    main()
