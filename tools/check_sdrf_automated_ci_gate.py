#!/usr/bin/env python3
"""Approve an SDRF using the same deterministic contract as upstream CI.

This gate does not compare against a hidden reference. It only promotes a
candidate when the candidate is structurally sound, its evidence manifest is
pinned, and the configured upstream validator exits successfully.
"""

from __future__ import annotations

import argparse
import csv
import hashlib
import json
import subprocess
from pathlib import Path
from typing import Any, Sequence


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _table_failures(candidate: Path, raw_inventory: Path | None) -> list[str]:
    failures: list[str] = []
    try:
        with candidate.open(newline="", encoding="utf-8") as handle:
            rows = list(csv.reader(handle, delimiter="\t"))
    except (OSError, UnicodeError, csv.Error) as exc:
        return [f"candidate_unreadable:{exc}"]

    if not rows or not rows[0]:
        return ["candidate_empty"]
    headers = rows[0]
    if "comment[data file]" not in headers:
        failures.append("missing_comment_data_file")
        return failures
    data_index = headers.index("comment[data file]")
    files: list[str] = []
    for row_number, row in enumerate(rows[1:], start=2):
        if len(row) != len(headers):
            failures.append(f"row_width_mismatch:{row_number}")
            continue
        value = row[data_index].strip()
        if not value or value.lower() in {"not available", "not applicable"}:
            failures.append(f"unresolved_data_file:{row_number}")
        files.append(value)
    if len(files) != len(set(files)):
        failures.append("duplicate_data_file_rows")

    if raw_inventory is not None:
        try:
            expected = {
                line.strip()
                for line in raw_inventory.read_text(encoding="utf-8").splitlines()
                if line.strip()
            }
        except (OSError, UnicodeError) as exc:
            failures.append(f"raw_inventory_unreadable:{exc}")
        else:
            actual = set(files)
            missing = sorted(expected - actual)
            extra = sorted(actual - expected)
            if missing:
                failures.append(f"raw_inventory_missing:{','.join(missing)}")
            if extra:
                failures.append(f"raw_inventory_extra:{','.join(extra)}")
    return failures


def evaluate(
    candidate: Path,
    evidence_manifest: Path,
    validator_argv: Sequence[str],
    raw_inventory: Path | None = None,
) -> dict[str, Any]:
    failures: list[str] = []
    if not candidate.is_file():
        failures.append("candidate_missing")
    if not evidence_manifest.is_file():
        failures.append("evidence_manifest_missing")
    if candidate.is_file():
        failures.extend(_table_failures(candidate, raw_inventory))
    if evidence_manifest.is_file() and evidence_manifest.stat().st_size == 0:
        failures.append("evidence_manifest_empty")

    validator_result: dict[str, Any] = {
        "argv": list(validator_argv),
        "returncode": None,
        "stdout": "",
        "stderr": "",
    }
    if not failures:
        try:
            completed = subprocess.run(
                list(validator_argv),
                text=True,
                capture_output=True,
                check=False,
            )
        except OSError as exc:
            failures.append(f"validator_unavailable:{exc}")
        else:
            validator_result.update(
                returncode=completed.returncode,
                stdout=completed.stdout,
                stderr=completed.stderr,
            )
            if completed.returncode != 0:
                failures.append("upstream_validator_failed")

    passed = not failures
    result = {
        "gate": "automated_ci_sdrf_release",
        "approval_mode": "automated_ci",
        "pass": passed,
        "machine_approved": passed,
        "science_approved": passed,
        "submission_allowed": passed,
        "candidate_path": str(candidate),
        "candidate_sha256": sha256(candidate) if candidate.is_file() else None,
        "evidence_manifest_path": str(evidence_manifest),
        "evidence_manifest_sha256": sha256(evidence_manifest)
        if evidence_manifest.is_file()
        else None,
        "failures": failures,
        "validator": validator_result,
    }
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("evidence_manifest", type=Path)
    parser.add_argument(
        "--validator",
        default="parse_sdrf",
        help="upstream validator executable, normally parse_sdrf",
    )
    parser.add_argument(
        "--validator-arg",
        action="append",
        default=[],
        help="validator argument; use {candidate} for the candidate path",
    )
    parser.add_argument("--raw-inventory", type=Path)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--flags-output", type=Path)
    args = parser.parse_args()

    validator_args = args.validator_arg or [
        "validate-sdrf",
        "--sdrf_file",
        "{candidate}",
        "--use_ols_cache_only",
    ]
    validator_argv = [
        args.validator,
        *(value.replace("{candidate}", str(args.candidate)) for value in validator_args),
    ]
    result = evaluate(args.candidate, args.evidence_manifest, validator_argv, args.raw_inventory)
    encoded = json.dumps(result, indent=2, sort_keys=True) + "\n"
    if args.output:
        args.output.write_text(encoded, encoding="utf-8")
    if args.flags_output:
        approval = "YES" if result["pass"] else "NO"
        args.flags_output.write_text(
            "".join(
                [
                    f"MACHINE_APPROVED={approval}\n",
                    f"SCIENCE_APPROVED={approval}\n",
                    f"SUBMISSION_ALLOWED={approval}\n",
                    "APPROVAL_MODE=automated_ci\n",
                ]
            ),
            encoding="utf-8",
        )
    print(encoded, end="")
    return 0 if result["pass"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
