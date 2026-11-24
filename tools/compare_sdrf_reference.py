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
            result.setdefault(key, []).append((row_number, row))
        return result

    def row_label(key, occurrence, total):
        return key if total == 1 else f"{key}#{occurrence}"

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
    reference_only_rows = []
    candidate_only_rows = []
    matched_rows = 0
    for key in sorted(reference.keys() | candidate.keys()):
        reference_items = reference.get(key, [])
        candidate_items = candidate.get(key, [])
        common = min(len(reference_items), len(candidate_items))
        matched_rows += common
        for occurrence, ((ref_row_number, ref_row), (cand_row_number, cand_row)) in enumerate(
            zip(reference_items, candidate_items), 1
        ):
            display_key = row_label(key, occurrence, max(len(reference_items), len(candidate_items)))
            for column, reference_index, candidate_index in shared_columns:
                ref_value = ref_row[reference_index].strip() if reference_index < len(ref_row) else ""
                cand_value = cand_row[candidate_index].strip() if candidate_index < len(cand_row) else ""
                if ref_value != cand_value:
                    mismatches.append({
                        "join_value": display_key,
                        "column": column,
                        "reference_row": ref_row_number,
                        "candidate_row": cand_row_number,
                        "reference_value": ref_value,
                        "candidate_value": cand_value,
                    })
        reference_only_rows.extend(
            row_label(key, occurrence, len(reference_items))
            for occurrence in range(common + 1, len(reference_items) + 1)
        )
        candidate_only_rows.extend(
            row_label(key, occurrence, len(candidate_items))
            for occurrence in range(common + 1, len(candidate_items) + 1)
        )

    return {
        "reference_rows": len(reference_rows),
        "candidate_rows": len(candidate_rows),
        "matched_rows": matched_rows,
        "reference_only_rows": reference_only_rows,
        "candidate_only_rows": candidate_only_rows,
        "reference_duplicate_join_keys": sorted(key for key, rows in reference.items() if len(rows) > 1),
        "candidate_duplicate_join_keys": sorted(key for key, rows in candidate.items() if len(rows) > 1),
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
