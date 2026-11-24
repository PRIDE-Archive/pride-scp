#!/usr/bin/env python3
"""Check the conservative multi-accession SDRF release gate.

This is an evaluation gate only. It never approves science or submission.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
from typing import Any


DEFAULT_MANIFEST = Path("resources/sdrf_agent_blind_reference_benchmark_v1.json")


def _number(run: dict[str, Any], *names: str) -> int | None:
    for name in names:
        value = run.get(name)
        if isinstance(value, bool):
            continue
        if isinstance(value, int):
            return value
    return None


def _comparison(run: dict[str, Any]) -> dict[str, Any]:
    value = run.get("blind_comparison")
    return value if isinstance(value, dict) else run


def evaluate(manifest: dict[str, Any], min_accessions: int = 2) -> dict[str, Any]:
    cases = manifest.get("cases", [])
    candidates = [
        case
        for case in cases
        if isinstance(case, dict)
        and str(case.get("task", "")).startswith("generate_from_")
        and isinstance(case.get("run"), dict)
    ]
    accessions = sorted({str(case.get("accession", "")) for case in candidates if case.get("accession")})
    failures: list[dict[str, Any]] = []

    if len(accessions) < min_accessions:
        failures.append(
            {
                "code": "too_few_accessions",
                "message": f"{len(accessions)} generated accessions found, need at least {min_accessions}",
            }
        )

    if not candidates:
        failures.append({"code": "no_generation_cases", "message": "no generated SDRF cases found"})

    for case in candidates:
        accession = str(case.get("accession", "unknown"))
        case_id = str(case.get("id", accession))
        run = case["run"]
        comparison = _comparison(run)
        case_failures: list[str] = []

        reference = case.get("reference", {})
        if reference.get("visibility") != "harness_only":
            case_failures.append("reference_not_hidden")
        if "reference.sdrf.tsv" not in case.get("hidden_from_agent", []):
            case_failures.append("reference_not_declared_hidden")
        if run.get("locally_valid") is not True:
            case_failures.append("local_validation_failed")

        validation_errors = _number(run, "validation_errors", "validation_error_count")
        if validation_errors != 0:
            case_failures.append("hard_validation_errors_present")

        unsupported = run.get("unsupported_edits", comparison.get("unsupported_edits"))
        if unsupported not in (0, [], "0"):
            case_failures.append("unsupported_edits_not_zero_or_not_measured")

        for field, label in (
            ("candidate_only_rows", "candidate_only_rows"),
            ("duplicate_join_keys", "duplicate_join_keys"),
        ):
            value = _number(run, field)
            if value is None:
                value = _number(comparison, field)
            if value != 0:
                case_failures.append(f"{label}_not_zero_or_not_measured")

        blocking = run.get("blocking_findings", [])
        if blocking:
            case_failures.append("blocking_findings_present")

        reference_rows = _number(run, "reference_rows")
        matched_rows = _number(run, "matched_rows")
        if reference_rows is not None and matched_rows != reference_rows:
            case_failures.append("row_linkage_incomplete")

        if case_failures:
            failures.append(
                {
                    "code": "case_failed",
                    "case": case_id,
                    "accession": accession,
                    "reasons": case_failures,
                }
            )

    return {
        "gate": "multi_accession_sdrf_generation",
        "pass": not failures,
        "min_accessions": min_accessions,
        "accessions": accessions,
        "case_count": len(candidates),
        "failures": failures,
        "science_approved": False,
        "submission_allowed": False,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", nargs="?", type=Path, default=DEFAULT_MANIFEST)
    parser.add_argument("--min-accessions", type=int, default=2)
    args = parser.parse_args()
    result = evaluate(json.loads(args.manifest.read_text()), args.min_accessions)
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0 if result["pass"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
