#!/usr/bin/env python3
"""Compare a generated SDRF with a hidden deposited SDRF reference."""

import argparse
import csv
import json
from pathlib import Path


def read_table(path):
    with Path(path).open(newline="", encoding="utf-8") as handle:
        rows = list(csv.reader(handle, delimiter="\t"))
    if not rows:
        raise ValueError(f"empty SDRF: {path}")
    headers = rows[0]
    return headers, rows[1:]


def compare(reference_path, candidate_path, join_key="comment[data file]"):
    reference_headers, reference_rows = read_table(reference_path)
    candidate_headers, candidate_rows = read_table(candidate_path)
    if join_key not in reference_headers or join_key not in candidate_headers:
        raise ValueError(f"missing join key: {join_key}")

    ref_key = reference_headers.index(join_key)
    cand_key = candidate_headers.index(join_key)

    def keyed(rows, index, label):
        result = {}
        for row_number, row in enumerate(rows, 2):
            if index >= len(row):
                raise ValueError(f"short {label} row {row_number}")
            key = row[index].strip()
            if not key:
                raise ValueError(f"blank {label} join key at row {row_number}")
            if key in result:
                raise ValueError(f"duplicate {label} join key: {key}")
            result[key] = (row_number, row)
        return result

    reference = keyed(reference_rows, ref_key, "reference")
    candidate = keyed(candidate_rows, cand_key, "candidate")
    reference_slots = {}
    candidate_slots = {}
    for index, name in enumerate(reference_headers):
        reference_slots.setdefault(name, []).append(index)
    for index, name in enumerate(candidate_headers):
        candidate_slots.setdefault(name, []).append(index)
    shared_columns = []
    seen_names = set()
    for name in reference_headers:
        if name in candidate_slots and name not in seen_names:
            seen_names.add(name)
            for occurrence, (reference_index, candidate_index) in enumerate(
                zip(reference_slots[name], candidate_slots[name]), 1
            ):
                display_name = name if occurrence == 1 else f"{name}#{occurrence}"
                shared_columns.append((display_name, reference_index, candidate_index))
    mismatches = []
    for key in sorted(reference.keys() & candidate.keys()):
        ref_row_number, ref_row = reference[key]
        cand_row_number, cand_row = candidate[key]
        for column, reference_index, candidate_index in shared_columns:
            ref_value = ref_row[reference_index].strip() if reference_index < len(ref_row) else ""
            cand_value = cand_row[candidate_index].strip() if candidate_index < len(cand_row) else ""
            if ref_value != cand_value:
                mismatches.append({
                    "join_value": key,
                    "column": column,
                    "reference_row": ref_row_number,
                    "candidate_row": cand_row_number,
                    "reference_value": ref_value,
                    "candidate_value": cand_value,
                })

    return {
        "reference_rows": len(reference_rows),
        "candidate_rows": len(candidate_rows),
        "matched_rows": len(reference.keys() & candidate.keys()),
        "reference_only_rows": sorted(reference.keys() - candidate.keys()),
        "candidate_only_rows": sorted(candidate.keys() - reference.keys()),
        "reference_only_columns": [name for name in reference_headers if name not in candidate_slots],
        "candidate_only_columns": [name for name in candidate_headers if name not in reference_slots],
        "shared_columns": len(shared_columns),
        "mismatch_count": len(mismatches),
        "mismatches": mismatches,
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("reference", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--join-key", default="comment[data file]")
    args = parser.parse_args()
    print(json.dumps(compare(args.reference, args.candidate, args.join_key), indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
