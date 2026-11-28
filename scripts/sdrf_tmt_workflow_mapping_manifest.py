#!/usr/bin/env python3
"""Build a source-grounded multi-channel TMT row-mapping manifest.

The input files are deposited workflow artifacts, not inferred filename conventions:

* ``ID-q.tsv`` maps each quantification RAW name to a workflow batch.
* ``level_creator.tsv`` maps each workflow batch's reporter channel to a sample.

Only analytical reporter channels are emitted. Empty and carrier channels are retained
as explicit design evidence but are not emitted as single-cell rows. The Rust annotator
consumes the resulting manifest with ``--explicit-row-mapping-manifest``.
"""
from __future__ import annotations

import argparse
import csv
import re
from pathlib import Path

FIELDS = [
    "accession",
    "raw_file",
    "source_name",
    "cell_identifier",
    "organism_part",
    "disease",
    "treatment",
    "biological_replicate",
    "technical_replicate",
    "fraction_identifier",
    "sample_type",
    "cells_per_well",
    "label",
    "carrier_channel",
    "reference_channel",
    "design_source",
    "design_ref",
    "mapping_key",
    "mapping_confidence",
]

ANALYTICAL_CHANNELS = ("126", "127N", "127C", "128N", "128C", "129N", "129C", "130C")
REQUIRED_CHANNELS = set(ANALYTICAL_CHANNELS) | {"130N", "131"}
SAMPLE_RE = re.compile(r"^(CTRL|MYC)_(\d+)(?:_SBT)?$")


def read_raw_batches(path: Path) -> dict[str, str]:
    with path.open(newline="") as handle:
        rows = csv.DictReader(handle, delimiter="\t")
        required = {"Spectrum File", "Batch"}
        if not required.issubset(rows.fieldnames or ()):
            raise ValueError(f"{path} must contain columns: {', '.join(sorted(required))}")
        result: dict[str, str] = {}
        for row in rows:
            raw = (row.get("Spectrum File") or "").strip()
            batch = (row.get("Batch") or "").strip()
            if not raw or not batch:
                continue
            previous = result.setdefault(raw, batch)
            if previous != batch:
                raise ValueError(f"RAW {raw} maps to multiple workflow batches: {previous}, {batch}")
    if not result:
        raise ValueError(f"no RAW-to-batch mappings found in {path}")
    return result


def read_channel_rows(path: Path) -> dict[str, dict[str, str]]:
    with path.open(newline="") as handle:
        rows = csv.DictReader(handle, delimiter="\t")
        required = {"batch", "ratio_numerator", "output"}
        if not required.issubset(rows.fieldnames or ()):
            raise ValueError(f"{path} must contain columns: {', '.join(sorted(required))}")
        result: dict[str, dict[str, str]] = {}
        for row in rows:
            batch = (row.get("batch") or "").strip()
            ratio = (row.get("ratio_numerator") or "").strip()
            output = (row.get("output") or "").strip()
            if not batch or not ratio.startswith("Abundance: ") or not output:
                continue
            channel = ratio.removeprefix("Abundance: ").strip()
            if channel in REQUIRED_CHANNELS:
                if channel in result.setdefault(batch, {}):
                    raise ValueError(f"batch {batch} repeats reporter channel {channel}")
                result[batch][channel] = output
    if not result:
        raise ValueError(f"no reporter-channel mappings found in {path}")
    return result


def normalized_sample(value: str) -> tuple[str, str]:
    match = SAMPLE_RE.fullmatch(value.strip())
    if not match:
        raise ValueError(f"unsupported analytical sample identifier: {value!r}")
    return match.group(0).removesuffix("_SBT"), match.group(2)


def build_manifest(
    accession: str, raw_batches: dict[str, str], channels: dict[str, dict[str, str]], design_source: str
) -> list[dict[str, str]]:
    manifest: list[dict[str, str]] = []
    seen_samples: set[str] = set()
    for raw_file, batch in sorted(raw_batches.items()):
        batch_channels = channels.get(batch)
        if batch_channels is None:
            raise ValueError(f"RAW {raw_file} refers to batch {batch}, absent from channel mapping")
        missing = REQUIRED_CHANNELS - set(batch_channels)
        if missing:
            raise ValueError(f"batch {batch} is missing channels: {', '.join(sorted(missing))}")
        if batch_channels["130N"].upper() != "EMPTY_" + batch.rsplit("_", 1)[-1]:
            raise ValueError(f"batch {batch} has unexpected empty-channel assignment: {batch_channels['130N']}")
        if not batch_channels["131"].upper().startswith("CARRIER_"):
            raise ValueError(f"batch {batch} has no explicit carrier assignment")
        for channel in ANALYTICAL_CHANNELS:
            source_name, biological = normalized_sample(batch_channels[channel])
            if source_name in seen_samples:
                raise ValueError(f"sample {source_name} is assigned more than once")
            seen_samples.add(source_name)
            manifest.append(
                {
                    "accession": accession,
                    "raw_file": raw_file,
                    "source_name": source_name,
                    "cell_identifier": source_name,
                    "organism_part": "",
                    "disease": "",
                    "treatment": "",
                    "biological_replicate": biological,
                    "technical_replicate": "1",
                    "fraction_identifier": "1",
                    "sample_type": "single cell",
                    "cells_per_well": "1",
                    "label": f"TMT{channel}",
                    "carrier_channel": "TMT131",
                    "reference_channel": "not applicable",
                    "design_source": design_source,
                    "design_ref": f"{batch}:Abundance: {channel}",
                    "mapping_key": "exact_raw_name_channel",
                    "mapping_confidence": "high",
                }
            )
    if len(manifest) != len(raw_batches) * len(ANALYTICAL_CHANNELS):
        raise ValueError("manifest row count does not match RAW count times analytical channels")
    return manifest


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--accession", required=True)
    parser.add_argument("--id-q", type=Path, required=True)
    parser.add_argument("--level-creator", type=Path, required=True)
    parser.add_argument("--design-source", required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()

    accession = args.accession.strip().upper()
    if not re.fullmatch(r"PXD\d{6}", accession):
        raise SystemExit(f"invalid PRIDE accession: {accession}")
    manifest = build_manifest(
        accession,
        read_raw_batches(args.id_q),
        read_channel_rows(args.level_creator),
        args.design_source,
    )
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open("w", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=FIELDS, delimiter="\t")
        writer.writeheader()
        writer.writerows(manifest)
    print(f"wrote {len(manifest)} multi-channel mappings to {args.output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
