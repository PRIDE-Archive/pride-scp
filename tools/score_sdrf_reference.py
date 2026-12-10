#!/usr/bin/env python3
"""Score a generated SDRF against one or more reference SDRFs for the same project.

Rows are joined on the data file name (plus the label when a file has several
rows, for example TMT channels). Values are normalized before comparison:
case, white space, the order of key=value pairs (NT=, AC=, ...), ftp/https in
file URIs and number formatting. Columns that only hold free identifiers
(source name, assay name, individual, biological replicate) are scored by
grouping agreement, not by text: two rows that share a value in the reference
must share a value in the candidate, and the reverse.

Output: JSON with per-column scores and a summary. Reference columns that the
candidate does not have score 0.
"""
import argparse
import csv
import json
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

IGNORED = {
    "comment[sdrf template]",
    "comment[sdrf annotation tool]",
    "comment[sdrf version]",
    "comment[sdrf annotation date]",
}
PARTITION = {
    "source name",
    "assay name",
    "characteristics[individual]",
    "characteristics[biological replicate]",
}
JOIN = "comment[data file]"
LABEL = "comment[label]"
RESERVED = {
    "not available": "not available",
    "na": "not available",
    "n/a": "not available",
    "unknown": "not available",
    "not applicable": "not applicable",
    "": "",
}
CORE = [
    "characteristics[organism]",
    "characteristics[organism part]",
    "characteristics[disease]",
    "characteristics[cell type]",
    "characteristics[cell line]",
    "comment[label]",
    "comment[instrument]",
    "comment[cleavage agent details]",
    "comment[modification parameters]",
    "comment[proteomics data acquisition method]",
    "comment[fraction identifier]",
    "comment[technical replicate]",
]

# One meaning with several names and accessions in curated SDRFs. Values of
# one class are equal.
SYNONYMS = {
    "comment[dissociation method]": {
        "hcd": {
            "hcd", "beam-type collision-induced dissociation",
            "higher energy beam-type collision-induced dissociation",
            "higher energy collisional dissociation", "higher energy collision-induced dissociation",
            "ms:1000422", "pride:0000590", "ms:1002481",
        },
        "cid": {"cid", "collision-induced dissociation", "ms:1000133"},
        "etd": {"etd", "electron transfer dissociation", "ms:1000598"},
        "ethcd": {"ethcd", "electron transfer/higher-energy collision dissociation", "ms:1002631"},
    },
}


def synonym_class(column, value):
    """Class of a value (by name or accession) in SYNONYMS, else None."""
    classes = SYNONYMS.get(column)
    if not classes:
        return None
    parts = [p.partition("=")[2] if "=" in p else p for p in value.split(";")]
    keys = {re.sub(r"\s+", " ", p.strip().lower()) for p in parts if p.strip()}
    found = {name for name, words in classes.items() if keys & words}
    return next(iter(found)) if len(found) == 1 else None


def canonical_label(value):
    """iTRAQ 4-plex channel labels in one form: `ITRAQ114` and
    `iTRAQ4plex-114` give `itraq-114`. Other plex sizes stay different."""
    return re.sub(r"(?i)\bitraq(?:\s*4\s*plex)?[\s_-]*(\d{3})\b", r"itraq-\1", value.strip())


def read_table(path):
    with open(path, newline="", encoding="utf-8") as handle:
        rows = list(csv.reader(handle, delimiter="\t"))
    if not rows:
        return [], []
    headers = [h.strip().lower() for h in rows[0]]
    body = [r + [""] * (len(headers) - len(r)) for r in rows[1:] if any(c.strip() for c in r)]
    return headers, body


def row_dict(headers, row):
    """Map column name -> list of values (columns may repeat)."""
    out = defaultdict(list)
    for name, value in zip(headers, row):
        out[name].append(value)
    return out


def norm_scalar(value):
    v = re.sub(r"\s+", " ", value.strip()).lower()
    if v in RESERVED:
        return RESERVED[v]
    if re.fullmatch(r"-?\d+(\.\d+)?", v):
        number = float(v)
        return str(int(number)) if number.is_integer() else str(number)
    return v


def norm_value(column, value):
    v = value.strip()
    if column == "comment[file uri]":
        return re.sub(r"^(ftp|https?)://", "", v).lower()
    if column == LABEL:
        v = canonical_label(v)
    if "=" in v and re.search(r"(^|;)\s*[A-Z]{2}\s*=", v):
        pairs = {}
        for part in v.split(";"):
            if "=" in part:
                key, _, val = part.partition("=")
                pairs[key.strip().upper()] = norm_scalar(val)
        # Target residues as a set: `TA=N,Q` and `TA=NQ` are the same.
        if "TA" in pairs:
            pairs["TA"] = "".join(sorted(set(re.sub(r"[^a-z]", "", pairs["TA"]))))
        # The name is the meaning. Accessions are compared only when both sides have one.
        return ("kv", pairs.get("NT", ""), pairs.get("AC", ""), tuple(sorted(
            (k, val) for k, val in pairs.items() if k not in ("NT", "AC"))))
    return ("s", norm_scalar(v))


def values_equal(column, ref, cand):
    a_class, b_class = synonym_class(column, ref), synonym_class(column, cand)
    if a_class and b_class:
        return a_class == b_class
    a, b = norm_value(column, ref), norm_value(column, cand)
    if isinstance(a, str) or isinstance(b, str):
        return a == b
    if a[0] == "kv" and b[0] == "kv":
        if a[1] and b[1] and a[1] != b[1]:
            return False
        if a[2] and b[2] and a[2] != b[2]:
            return False
        return bool(a[1] or a[2]) and (a[1] == b[1] or a[2] == b[2]) and a[3] == b[3]
    if a[0] == "kv":
        return a[1] == b[1]
    if b[0] == "kv":
        return b[1] == a[1]
    return a == b


def multiset_equal(column, refs, cands):
    """Compare repeated columns (for example modification parameters) as sets."""
    refs = [r for r in refs if norm_scalar(r) not in ("", "not available", "not applicable")] or refs[:1]
    cands = [c for c in cands if norm_scalar(c) not in ("", "not available", "not applicable")] or cands[:1]
    if len(refs) != len(cands):
        return False
    remaining = list(cands)
    for r in refs:
        hit = next((c for c in remaining if values_equal(column, r, c)), None)
        if hit is None:
            return False
        remaining.remove(hit)
    return True


def join_key(rd):
    name = Path((rd.get(JOIN) or [""])[0].strip()).name
    label = norm_value(LABEL, (rd.get(LABEL) or [""])[0])
    return name, label


def pair(ref_rows, cand_rows):
    """Pair reference and candidate rows. Returns list of (ref, cand) and leftovers."""
    by_file = defaultdict(list)
    for rd in cand_rows:
        by_file[join_key(rd)[0]].append(rd)
    pairs, ref_only = [], []
    for rd in ref_rows:
        name, label = join_key(rd)
        bucket = by_file.get(name, [])
        match = next((c for c in bucket if join_key(c)[1] == label), None)
        if match is None and bucket and len({join_key(c)[1] for c in bucket}) == 1:
            match = bucket[0]
        if match is None:
            ref_only.append(rd)
            continue
        bucket.remove(match)
        pairs.append((rd, match))
    cand_only = [c for bucket in by_file.values() for c in bucket]
    return pairs, ref_only, cand_only


def comb2(n):
    return n * (n - 1) // 2


def partition_scores(ref_labels, cand_labels):
    joint = Counter(zip(ref_labels, cand_labels))
    same_both = sum(comb2(n) for n in joint.values())
    same_ref = sum(comb2(n) for n in Counter(ref_labels).values())
    same_cand = sum(comb2(n) for n in Counter(cand_labels).values())
    precision = same_both / same_cand if same_cand else (1.0 if same_ref == 0 else 0.0)
    recall = same_both / same_ref if same_ref else (1.0 if same_cand == 0 else 0.0)
    f1 = 2 * precision * recall / (precision + recall) if precision + recall else 0.0
    return precision, recall, f1


def score(reference_paths, candidate_path):
    ref_rows, ref_columns = [], []
    for path in reference_paths:
        headers, body = read_table(path)
        ref_columns.extend(h for h in headers if h not in ref_columns)
        ref_rows.extend(row_dict(headers, r) for r in body)
    cand_headers, cand_body = read_table(candidate_path)
    cand_rows = [row_dict(cand_headers, r) for r in cand_body]
    pairs, ref_only, cand_only = pair(ref_rows, cand_rows)

    columns = {}
    for column in ref_columns:
        if column in IGNORED or column == JOIN:
            continue
        scored = [(r, c) for r, c in pairs if column in r]
        if not scored:
            continue
        if column not in cand_headers:
            columns[column] = {"score": 0.0, "kind": "missing", "rows": len(scored)}
            continue
        if column in PARTITION:
            p, rc, f1 = partition_scores(
                [norm_scalar(r[column][0]) for r, _ in scored],
                [norm_scalar(c[column][0]) for _, c in scored],
            )
            columns[column] = {"score": round(f1, 4), "kind": "grouping",
                               "precision": round(p, 4), "recall": round(rc, 4), "rows": len(scored)}
            continue
        hits, examples = 0, Counter()
        for r, c in scored:
            refs, cands = r[column], c.get(column, [""])
            ok = multiset_equal(column, refs, cands) if len(refs) > 1 or len(cands) > 1 \
                else values_equal(column, refs[0], cands[0])
            if ok:
                hits += 1
            else:
                examples[(" | ".join(refs)[:120], " | ".join(cands)[:120])] += 1
        columns[column] = {
            "score": round(hits / len(scored), 4), "kind": "value", "rows": len(scored),
            "top_mismatches": [{"reference": k[0], "candidate": k[1], "rows": n}
                               for k, n in examples.most_common(3)],
        }

    scores = [v["score"] for v in columns.values()]
    core = [columns[c]["score"] for c in CORE if c in columns]
    total_ref = len(ref_rows)
    return {
        "reference_files": [str(p) for p in reference_paths],
        "candidate": str(candidate_path),
        "reference_rows": total_ref,
        "candidate_rows": len(cand_rows),
        "matched_rows": len(pairs),
        "row_recall": round(len(pairs) / total_ref, 4) if total_ref else 0.0,
        "row_precision": round(len(pairs) / len(cand_rows), 4) if cand_rows else 0.0,
        "column_score_mean": round(sum(scores) / len(scores), 4) if scores else 0.0,
        "core_score_mean": round(sum(core) / len(core), 4) if core else 0.0,
        "reference_columns_scored": len(columns),
        "reference_columns_missing": sorted(c for c, v in columns.items() if v["kind"] == "missing"),
        "candidate_only_columns": sorted(set(cand_headers) - set(ref_columns) - IGNORED),
        "columns": columns,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--reference", nargs="+", required=True, help="reference SDRF file(s)")
    parser.add_argument("--candidate", required=True, help="generated SDRF file")
    parser.add_argument("--output", help="write JSON here (default: stdout)")
    args = parser.parse_args()
    result = score([Path(p) for p in args.reference], Path(args.candidate))
    text = json.dumps(result, indent=2)
    if args.output:
        Path(args.output).write_text(text + "\n", encoding="utf-8")
    else:
        sys.stdout.write(text + "\n")


if __name__ == "__main__":
    main()
