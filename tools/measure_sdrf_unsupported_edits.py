#!/usr/bin/env python3
"""Measure edits not covered by the visible identity/scaffold contract.

This is deliberately conservative. It does not compare against a hidden reference.
A candidate cell is unsupported when it changes a visible baseline value to a
concrete value that is neither a deterministic generator field nor an exact value
from the serialized metadata scaffold.
"""

from __future__ import annotations

import argparse
import csv
import json
from collections import defaultdict
from pathlib import Path
from typing import Any


RESERVED = {"", "not available", "not applicable", "pooled"}
GENERATED_COLUMNS = {
    "assay name",
    "technology type",
    "comment[sdrf version]",
    "comment[sdrf template]",
    "comment[sdrf annotation tool]",
}
SCAFFOLD_COLUMNS = {
    "organism": {"characteristics[organism]"},
    "organism_part": {
        "characteristics[organism part]",
        "factor value[organism part]",
    },
    "disease": {"characteristics[disease]"},
    "treatment": {"characteristics[treatment]"},
    "cell_type": {"characteristics[cell type]"},
    "strain_or_breed": {"characteristics[strain or breed]"},
    "growth_condition": {"characteristics[growth condition]"},
    "fractionation_method": {"comment[fractionation method]"},
    "proteomics_data_acquisition_method": {
        "comment[proteomics data acquisition method]"
    },
    "label": {"comment[label]"},
    "instrument": {"comment[instrument]"},
    "cleavage_agent_details": {"comment[cleavage agent details]"},
}


def read_table(path: Path) -> tuple[list[str], list[list[str]]]:
    with path.open(newline="", encoding="utf-8") as handle:
        rows = list(csv.reader(handle, delimiter="\t"))
    if not rows:
        raise ValueError(f"empty SDRF: {path}")
    return rows[0], rows[1:]


def keyed(rows: list[list[str]], headers: list[str], join_key: str) -> dict[str, list[list[str]]]:
    index = headers.index(join_key)
    result: dict[str, list[list[str]]] = defaultdict(list)
    for row in rows:
        key = row[index].strip() if index < len(row) else ""
        if not key:
            raise ValueError(f"blank join key in {join_key}")
        result[key].append(row)
    return result


def scaffold_values(path: Path) -> dict[str, set[str]]:
    data: dict[str, Any] = json.loads(path.read_text(encoding="utf-8"))
    scaffold = data.get("metadata_scaffold", {})
    values = scaffold.get("values", {})
    return {field: {str(value).strip()} for field, value in values.items()}


def allowed_scaffold_values(column: str, scaffold: dict[str, set[str]]) -> set[str]:
    allowed: set[str] = set()
    for field, columns in SCAFFOLD_COLUMNS.items():
        if column in columns:
            allowed.update(scaffold.get(field, set()))
    return allowed


def measure(
    baseline_path: Path,
    candidate_path: Path,
    evidence_path: Path,
    join_key: str = "comment[data file]",
) -> dict[str, Any]:
    baseline_headers, baseline_rows = read_table(baseline_path)
    candidate_headers, candidate_rows = read_table(candidate_path)
    if join_key not in baseline_headers or join_key not in candidate_headers:
        raise ValueError(f"missing join key: {join_key}")

    baseline = keyed(baseline_rows, baseline_headers, join_key)
    candidate = keyed(candidate_rows, candidate_headers, join_key)
    scaffold = scaffold_values(evidence_path)
    mismatches: list[dict[str, Any]] = []

    baseline_slots: dict[str, list[int]] = defaultdict(list)
    candidate_slots: dict[str, list[int]] = defaultdict(list)
    for index, name in enumerate(baseline_headers):
        baseline_slots[name].append(index)
    for index, name in enumerate(candidate_headers):
        candidate_slots[name].append(index)

    for key in sorted(set(baseline) & set(candidate)):
        for occurrence, (base_row, cand_row) in enumerate(
            zip(baseline[key], candidate[key]), 1
        ):
            for column in baseline_headers:
                if column not in candidate_slots:
                    continue
                for base_index, cand_index in zip(
                    baseline_slots[column], candidate_slots[column]
                ):
                    before = base_row[base_index].strip() if base_index < len(base_row) else ""
                    after = cand_row[cand_index].strip() if cand_index < len(cand_row) else ""
                    if before == after or after.lower() in RESERVED:
                        continue
                    if column in GENERATED_COLUMNS:
                        continue
                    if after in allowed_scaffold_values(column, scaffold):
                        continue
                    mismatches.append(
                        {
                            "join_value": key,
                            "occurrence": occurrence,
                            "column": column,
                            "baseline_value": before,
                            "candidate_value": after,
                        }
                    )

    return {
        "baseline_rows": len(baseline_rows),
        "candidate_rows": len(candidate_rows),
        "matched_rows": sum(
            min(len(baseline.get(key, [])), len(candidate.get(key, [])))
            for key in set(baseline) | set(candidate)
        ),
        "unsupported_edits": len(mismatches),
        "unsupported": mismatches,
        "contract": {
            "generated_columns": sorted(GENERATED_COLUMNS),
            "scaffold_source": str(evidence_path),
            "hidden_reference_used": False,
        },
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("evidence", type=Path)
    parser.add_argument("--join-key", default="comment[data file]")
    args = parser.parse_args()
    print(json.dumps(measure(args.baseline, args.candidate, args.evidence, args.join_key), indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
