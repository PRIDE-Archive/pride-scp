#!/usr/bin/env python3
"""Summarize SDRF comparison mismatches into a field-level review packet."""
from __future__ import annotations

import argparse
import hashlib
import json
from collections import Counter, defaultdict
from pathlib import Path
from typing import Any


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def build_review(
    comparison: dict[str, Any],
    *,
    accession: str = "",
    candidate: Path | None = None,
    reference: Path | None = None,
) -> dict[str, Any]:
    grouped: dict[str, dict[str, Any]] = defaultdict(
        lambda: {
            "mismatch_count": 0,
            "join_values": set(),
            "reference_values": Counter(),
            "candidate_values": Counter(),
            "examples": [],
        }
    )
    for mismatch in comparison.get("mismatches", []):
        column = str(mismatch.get("column", ""))
        field = grouped[column]
        field["mismatch_count"] += 1
        field["join_values"].add(str(mismatch.get("join_value", "")))
        field["reference_values"][str(mismatch.get("reference_value", ""))] += 1
        field["candidate_values"][str(mismatch.get("candidate_value", ""))] += 1
        if len(field["examples"]) < 5:
            field["examples"].append(
                {
                    "join_value": mismatch.get("join_value", ""),
                    "reference_value": mismatch.get("reference_value", ""),
                    "candidate_value": mismatch.get("candidate_value", ""),
                }
            )

    fields = []
    for column, field in sorted(
        grouped.items(), key=lambda item: (-item[1]["mismatch_count"], item[0])
    ):
        fields.append(
            {
                "column": column,
                "mismatch_count": field["mismatch_count"],
                "affected_rows": len(field["join_values"]),
                "reference_values": dict(field["reference_values"].most_common(10)),
                "candidate_values": dict(field["candidate_values"].most_common(10)),
                "examples": field["examples"],
                "review_status": "needs_review",
            }
        )

    result: dict[str, Any] = {
        "schema_version": "sdrf-field-review-v1",
        "accession": accession,
        "comparison": {
            "reference_rows": comparison.get("reference_rows"),
            "candidate_rows": comparison.get("candidate_rows"),
            "matched_rows": comparison.get("matched_rows"),
            "mismatch_count": comparison.get("mismatch_count", 0),
            "candidate_only_rows": comparison.get("candidate_only_rows", []),
            "reference_only_rows": comparison.get("reference_only_rows", []),
            "candidate_only_columns": comparison.get("candidate_only_columns", []),
            "reference_only_columns": comparison.get("reference_only_columns", []),
        },
        "fields": fields,
        "review_required": bool(fields)
        or bool(comparison.get("candidate_only_rows"))
        or bool(comparison.get("reference_only_rows")),
        "science_approved": False,
        "submission_allowed": False,
    }
    if candidate is not None:
        result["candidate"] = {"path": str(candidate), "sha256": sha256(candidate)}
    if reference is not None:
        result["reference"] = {"path": str(reference), "sha256": sha256(reference)}
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("comparison", type=Path)
    parser.add_argument("--accession", default="")
    parser.add_argument("--candidate", type=Path)
    parser.add_argument("--reference", type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    result = build_review(
        json.loads(args.comparison.read_text(encoding="utf-8")),
        accession=args.accession,
        candidate=args.candidate,
        reference=args.reference,
    )
    text = json.dumps(result, indent=2, sort_keys=True) + "\n"
    if args.output:
        args.output.write_text(text, encoding="utf-8")
    else:
        print(text, end="")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
