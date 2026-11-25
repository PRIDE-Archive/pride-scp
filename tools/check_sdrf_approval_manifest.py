#!/usr/bin/env python3
"""Check an explicit human approval manifest before SDRF release."""
from __future__ import annotations

import argparse
import csv
import hashlib
import json
import re
from pathlib import Path
from typing import Any

_SHA256 = re.compile(r"^[0-9a-f]{64}$")
_REQUIRED = {
    "accession",
    "candidate_path",
    "candidate_sha256",
    "review_status",
    "science_approved",
    "submission_allowed",
    "reviewer",
    "reviewed_at",
    "evidence_reviewed",
    "evidence_manifest_path",
    "evidence_manifest_sha256",
    "validation_errors",
    "unsupported_edits",
    "candidate_only_rows",
    "duplicate_join_keys",
}


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _int(row: dict[str, str], key: str) -> int | None:
    try:
        return int(row.get(key, ""))
    except ValueError:
        return None


def check_row(row: dict[str, str]) -> list[str]:
    failures: list[str] = []
    for key in sorted(_REQUIRED - row.keys()):
        failures.append(f"missing_{key}")
    if failures:
        return failures

    candidate = Path(row["candidate_path"])
    if not candidate.is_file():
        failures.append("candidate_missing")
    elif sha256(candidate) != row["candidate_sha256"].lower():
        failures.append("candidate_sha256_mismatch")

    evidence_manifest = Path(row["evidence_manifest_path"])
    if not evidence_manifest.is_file():
        failures.append("evidence_manifest_missing")
    elif sha256(evidence_manifest) != row["evidence_manifest_sha256"].lower():
        failures.append("evidence_manifest_sha256_mismatch")

    if not _SHA256.fullmatch(row["candidate_sha256"].lower()):
        failures.append("invalid_candidate_sha256")
    if not _SHA256.fullmatch(row["evidence_manifest_sha256"].lower()):
        failures.append("invalid_evidence_manifest_sha256")
    if not row["accession"].strip():
        failures.append("missing_accession")
    if not row["evidence_manifest_path"].strip():
        failures.append("missing_evidence_manifest_path")
    if row["review_status"].strip().lower() != "approved":
        failures.append("review_status_not_approved")
    if row["science_approved"].strip().upper() != "YES":
        failures.append("science_approved_not_yes")
    if row["submission_allowed"].strip().upper() != "YES":
        failures.append("submission_allowed_not_yes")
    if not row["reviewer"].strip():
        failures.append("missing_reviewer")
    if not row["reviewed_at"].strip():
        failures.append("missing_reviewed_at")
    if row["evidence_reviewed"].strip().upper() != "YES":
        failures.append("evidence_not_reviewed")
    for key in ("validation_errors", "unsupported_edits", "candidate_only_rows", "duplicate_join_keys"):
        value = _int(row, key)
        if value is None:
            failures.append(f"invalid_{key}")
        elif value != 0:
            failures.append(f"{key}_not_zero")
    return failures


def evaluate(path: Path, *, min_accessions: int = 1) -> dict[str, Any]:
    with path.open(newline="", encoding="utf-8") as handle:
        rows = list(csv.DictReader(handle, delimiter="\t"))
    failures: list[dict[str, Any]] = []
    if not rows:
        failures.append({"code": "empty_manifest"})
    accessions = []
    for row in rows:
        accession = row.get("accession", "")
        accessions.append(accession)
        reasons = check_row(row)
        if reasons:
            failures.append({"code": "row_failed", "accession": accession, "reasons": reasons})
    if len(set(accessions)) != len(accessions):
        failures.append({"code": "duplicate_accessions"})
    if len(set(accessions)) < min_accessions:
        failures.append({"code": "too_few_accessions", "count": len(set(accessions))})
    passed = not failures
    return {
        "gate": "explicit_science_approval_manifest",
        "pass": passed,
        "accessions": sorted(set(accessions)),
        "row_count": len(rows),
        "failures": failures,
        "science_approved": passed,
        "submission_allowed": passed,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--min-accessions", type=int, default=1)
    args = parser.parse_args()
    result = evaluate(args.manifest, min_accessions=args.min_accessions)
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0 if result["pass"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
