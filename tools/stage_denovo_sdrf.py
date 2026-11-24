#!/usr/bin/env python3
"""Stage a de novo SDRF candidate without copying reference metadata into it."""

import argparse
import csv
import hashlib
import json
from pathlib import Path

DEFAULT_PROTECTED = ("source name", "comment[data file]", "comment[file uri]")


def sha256(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def stage(reference_path, output_dir, protected=DEFAULT_PROTECTED):
    reference_path = Path(reference_path)
    output_dir = Path(output_dir)
    if output_dir.exists():
        raise FileExistsError(f"refuse to overwrite {output_dir}")
    with reference_path.open(newline="", encoding="utf-8") as handle:
        table = list(csv.reader(handle, delimiter="\t"))
    if not table:
        raise ValueError("reference SDRF is empty")
    headers = table[0]
    protected = tuple(name for name in protected if name in headers)
    if "comment[data file]" not in protected:
        raise ValueError("reference SDRF must contain comment[data file]")
    indexes = set(protected)
    candidate = [headers]
    for row in table[1:]:
        if len(row) != len(headers):
            raise ValueError("reference SDRF has a short row")
        candidate.append([
            value if header in indexes else "not available"
            for header, value in zip(headers, row)
        ])
    output_dir.mkdir(parents=True)
    candidate_path = output_dir / "candidate.sdrf.tsv"
    original_path = output_dir / "candidate.original.sdrf.tsv"
    for path in (candidate_path, original_path):
        with path.open("w", newline="", encoding="utf-8") as handle:
            csv.writer(handle, delimiter="\t", lineterminator="\n").writerows(candidate)
    lock = {
        "reference_sha256": sha256(reference_path),
        "candidate_sha256": sha256(candidate_path),
        "row_count": len(candidate) - 1,
        "protected_columns": list(protected),
        "reference_is_not_copied": True,
        "science_approved": False,
        "submission_allowed": False,
    }
    (output_dir / "DENOVO_STAGE_LOCK.json").write_text(json.dumps(lock, indent=2) + "\n", encoding="utf-8")
    return lock


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("reference", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    print(json.dumps(stage(args.reference, args.output), indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
