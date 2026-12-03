#!/usr/bin/env python3
"""Recover exact author RAW/reporter/well observations without guessing replicates.

Consumes a pinned RETICLE Git tree and downloaded blobs. All source bytes are
verified against the Git blob IDs before use. Outputs partial structured evidence
and a provisional SDRF, not a claim that missing experimental design is resolved.
Unmapped RAWs and non-cell reporter channels are preserved unchanged or unknown.
"""
from __future__ import annotations

import argparse
import copy
import csv
import hashlib
import io
import json
import re
from pathlib import Path
from urllib.request import urlopen

STANDARD_MAPS = (
    "data/diluted_sample/100x/mapping.csv",
    "data/diluted_sample/200x/mapping.csv",
)

AUTHOR_COMMIT = "80bfd8e337725b6e22779d060a330c92ccd37e0c"
# Reporter identities in the pinned PRIDE ontology used by the validator.
REPORTER_TERMS = {
    "126": "0000516", "127N": "0000519", "127C": "0000518",
    "128N": "0000522", "128C": "0000521", "129N": "0000525",
    "129C": "0000524", "130N": "0000528", "130C": "0000527",
    "131N": "0000580", "131C": "0000581", "132N": "0000582",
    "132C": "0000583", "133N": "0000632", "133C": "0000633",
    "134N": "0000643",
}


def fetch_sources(root: Path, tree_path: Path) -> None:
    """Fetch only small mapping tables from one immutable author revision."""
    def download(url: str) -> bytes:
        with urlopen(url, timeout=30) as response:
            data = response.read(2_000_001)
        if len(data) > 2_000_000:
            raise ValueError(f"author mapping source exceeds size limit: {url}")
        return data

    tree_bytes = download(f"https://api.github.com/repos/bfurtwa/RETICLE/git/trees/{AUTHOR_COMMIT}?recursive=1")
    tree = json.loads(tree_bytes)
    if tree.get("truncated"):
        raise ValueError("author repository tree is incomplete")
    paths = {x["path"]: x["sha"] for x in tree["tree"] if x["type"] == "blob"}
    names = [name for name in paths if re.fullmatch(r"results/scMS/[^/]+/meta\.txt", name)]
    for name in list(names):
        names.append(f"data/{name.split('/')[2]}/file_sample_mapping.txt")
    if not names:
        raise ValueError("author tree contains no reporter maps")
    names.extend(name for name in STANDARD_MAPS if name in paths)
    for name in names:
        data = download(f"https://raw.githubusercontent.com/bfurtwa/RETICLE/{AUTHOR_COMMIT}/{name}")
        digest = hashlib.sha1(b"blob " + str(len(data)).encode() + b"\0" + data).hexdigest()
        if paths.get(name) != digest:
            raise ValueError(f"source blob mismatch: {name}")
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    tree_path.parent.mkdir(parents=True, exist_ok=True)
    tree_path.write_bytes(tree_bytes)


class Sources:
    def __init__(self, root: Path, tree: Path):
        self.root = root
        data = json.loads(tree.read_text())
        self.commit = data["sha"]
        self.blobs = {x["path"]: x["sha"] for x in data["tree"] if x["type"] == "blob"}

    def read(self, name: str) -> str:
        data = (self.root / name).read_bytes()
        digest = hashlib.sha1(b"blob " + str(len(data)).encode() + b"\0" + data).hexdigest()
        if self.blobs.get(name) != digest:
            raise ValueError(f"source blob mismatch: {name}")
        return data.decode("utf-8-sig")

    def table(self, name: str) -> list[dict[str, str]]:
        return list(csv.DictReader(io.StringIO(self.read(name)), delimiter="\t"))

    def reference(self, name: str, row: int) -> str:
        return f"https://github.com/bfurtwa/RETICLE/blob/{self.commit}/{name}#L{row}"


def recover(sources: Sources, inventory: set[str]) -> tuple[list[dict], dict]:
    observations = []
    seen = set()
    cells = set()
    raw_groups = {}
    for name in sorted(sources.blobs):
        if not re.fullmatch(r"results/scMS/[^/]+/meta\.txt", name):
            continue
        group = name.split("/")[2]
        mapping_name = f"data/{group}/file_sample_mapping.txt"
        mappings = sources.table(mapping_name)
        mapping = {}
        for row in mappings:
            raw = row["File Name"]
            if raw in mapping:
                raise ValueError(f"duplicate author RAW mapping: {raw}")
            mapping[raw] = row
        meta_rows = sources.table(name)
        if {r["File Name"] for r in meta_rows} != set(mapping):
            raise ValueError(f"metadata and file-sample mapping scopes disagree: {group}")
        for number, row in enumerate(meta_rows, 2):
            raw, channel = row["File Name"], row["Channel"]
            if raw not in inventory:
                raise ValueError(f"author RAW absent from candidate inventory: {raw}")
            if not re.fullmatch(r"(?:126|1(?:2[7-9]|3[0-3])[NC]|134N)", channel):
                raise ValueError(f"unsupported reporter channel: {channel}")
            if (raw, channel) in seen:
                raise ValueError(f"duplicate RAW/channel: {raw}/{channel}")
            seen.add((raw, channel))
            m = mapping[raw]
            if (row["Plate"], row["Sample"]) != (m["Plate"], m["Sample"]):
                raise ValueError(f"plate/sample join mismatch: {raw}")
            if raw in raw_groups and raw_groups[raw] != group:
                raise ValueError(f"RAW assigned to multiple analysis groups: {raw}")
            raw_groups[raw] = group
            item = {
                "raw_file": raw,
                "comment[label]": f"NT=TMT{channel};AC=PRIDE:{REPORTER_TERMS[channel]}",
                "author_channel": channel,
                "author_chemistry": "TMTpro",
                "author_plate": row["Plate"],
                "author_sample": row["Sample"],
                "author_sorted_population": row["Sorted Population"],
                "design_ref": sources.reference(name, number),
                "mapping_ref": sources.reference(mapping_name, mappings.index(m) + 2),
            }
            well = row["Well"]
            if well:
                if channel in {"126", "127C"}:
                    raise ValueError(f"non-cell reporter assigned a well: {raw}/{channel}")
                if not re.fullmatch(r"[A-P](?:[1-9]|1[0-9]|2[0-4])", well):
                    raise ValueError(f"invalid explicit well: {well}")
                if well != row["Row"] + row["Column"] or not row["Plate"].isdigit():
                    raise ValueError(f"inconsistent well coordinates: {raw}/{channel}")
                identity = f"plate{row['Plate']}_{well}"
                item.update({"source name": identity, "characteristics[cell identifier]": identity})
                cells.add(identity)
            elif row["Row"] or row["Column"] or row["Sorted Population"]:
                raise ValueError(f"incomplete well identity: {raw}/{channel}")
            observations.append(item)
    standard_raws = set()
    for name in STANDARD_MAPS:
        if name not in sources.blobs:
            continue
        table = csv.DictReader(io.StringIO(sources.read(name)))
        if table.fieldnames != ["file", "method", "it", "quant it", "cells"]:
            raise ValueError(f"unsupported standard mapping columns: {name}")
        for number, row in enumerate(table, 2):
            raw = row["file"]
            if not raw or not raw.endswith(".raw") or "/" in raw or "\\" in raw:
                raise ValueError(f"invalid diluted standard RAW: {raw}")
            if raw not in inventory:
                raise ValueError(f"author RAW absent from candidate inventory: {raw}")
            if raw in raw_groups or raw in standard_raws:
                raise ValueError(f"overlapping author standard RAW scope: {raw}")
            if (row["cells"] != name.split("/")[2][:-1]
                    or row["method"] not in {"MS2", "MS3", "reticle"}
                    or row["quant it"] not in {"500", "750"}
                    or row["it"] != {"MS2": row["quant it"], "MS3": "rapid", "reticle": "turbo23ms"}.get(row["method"])):
                raise ValueError(f"conflicting standard mapping context: {raw}")
            standard_raws.add(raw)
            observations.append({
                "raw_file": raw,
                "characteristics[sample type]": "standard",
                "author_sample_role": "diluted standard",
                "author_method": row["method"],
                # Preparation context is not a cells-per-well measurement.
                "author_cells": row["cells"],
                "mapping_ref": sources.reference(name, number),
            })
    if not observations:
        raise ValueError("no author reporter metadata found")
    return observations, {
        "author_commit": sources.commit,
        "mapped_raws": len(raw_groups),
        "reporter_observations": sum("author_channel" in x for x in observations),
        "standard_raws": len(standard_raws),
        "well_mapped_observations": sum("source name" in x for x in observations),
        "distinct_plate_well_identities": len(cells),
        "unmapped_raws": sorted(inventory - set(raw_groups) - standard_raws),
        "unresolved_fields": ["biological replicate", "technical replicate", "fraction identifier"],
        "submission_ready": False,
    }


def candidate_rows(headers: list[str], rows: list[dict], observations: list[dict], protocol: dict | None = None) -> list[dict]:
    supported = {"source name", "characteristics[cell identifier]", "comment[label]", "characteristics[sample type]"}
    if protocol is not None:
        text = " ".join(protocol.get("sampleProcessingProtocol", "").split())
        claims = [
            "sorted at single-cell resolution",
            "Cell sorting was done on a FACSAria III instrument",
            "protein lysates from the single cells were digested with 2 ng of Trypsin",
            "peptides were labeled with TMTPro reagents",
        ]
        if protocol.get("accession") != "PXD029320" or not all(claim.casefold() in text.casefold() for claim in claims):
            raise ValueError("project does not support the required single-cell preparation claims")
        supported.update({"characteristics[sample type]", "characteristics[cells per well]", "characteristics[single cell isolation protocol]", "comment[cleavage agent details]"})
    by_raw = {}
    for item in observations:
        by_raw.setdefault(item["raw_file"], []).append(item)
    counts = {}
    for row in rows:
        raw = row["comment[data file]"]
        counts[raw] = counts.get(raw, 0) + 1
    for raw in by_raw:
        if counts.get(raw) != 1:
            raise ValueError(f"expected exactly one provisional row per mapped RAW: {raw}")
    result = []
    for base in rows:
        raw = base["comment[data file]"]
        if raw not in by_raw:
            result.append(copy.deepcopy(base))
            continue
        for observation in by_raw[raw]:
            item = dict(observation)
            if item.get("author_sample_role") == "diluted standard":
                role = base.get("characteristics[sample type]", "")
                if role not in {"", "not available", "standard"}:
                    raise ValueError(f"candidate has a conflicting mapped sample role: {raw}")
                if base.get("characteristics[cell identifier]", "") not in {"", "not available", "not applicable"}:
                    raise ValueError(f"standard has a concrete cell identity: {raw}")
                row = copy.deepcopy(base)
                row["characteristics[sample type]"] = "standard"
                result.append(row)
                continue
            if protocol is not None and "characteristics[cell identifier]" in item:
                item.update({
                    "characteristics[sample type]": "single cell",
                    "characteristics[cells per well]": "1",
                    "characteristics[single cell isolation protocol]": "FACS",
                    "comment[cleavage agent details]": "NT=Trypsin;AC=MS:1001251",
                })
            if base.get("characteristics[sample type]", "") not in {"", "not available", "single cell"}:
                raise ValueError(f"candidate has a conflicting mapped sample role: {raw}")
            row = copy.deepcopy(base)
            if "characteristics[cell identifier]" in item and row.get("characteristics[biological replicate]") == "not applicable":
                # A cell identity does not establish replicate numbering.
                row["characteristics[biological replicate]"] = "not available"
            for field in headers:
                if field in item:
                    if field not in supported:
                        raise ValueError(f"unsupported projection field: {field}")
                    old = row.get(field, "")
                    generic_label = field == "comment[label]" and old.casefold() in {"tmt", "tmtpro", "nt=tmt;ac=pride:0000314"}
                    if field != "source name" and old not in {"", "not available", "not applicable", item[field]} and not generic_label:
                        raise ValueError(f"concrete conflict: {raw}/{field}")
                    row[field] = item[field]
            if "source name" not in item:
                row["source name"] = f"{base['source name']}_reporter_{item['author_channel']}"
                # An explicit reporter identity is not evidence of a single cell.
                row["characteristics[cell identifier]"] = "not available"
                row["characteristics[sample type]"] = "not available"
            result.append(row)
    return result


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--fetch", action="store_true", help="Retrieve pinned author maps before extraction (no RAW data downloads)")
    p.add_argument("--source-root", required=True, type=Path)
    p.add_argument("--source-tree", required=True, type=Path)
    p.add_argument("--candidate", required=True, type=Path)
    p.add_argument("--output-dir", required=True, type=Path)
    p.add_argument("--project-json", type=Path, help="Optional deposited PXD029320 protocol for exact well-scoped preparation fields")
    args = p.parse_args()
    if args.fetch:
        fetch_sources(args.source_root, args.source_tree)
    with args.candidate.open(newline="") as handle:
        reader = csv.DictReader(handle, delimiter="\t")
        headers, rows = list(reader.fieldnames or []), list(reader)
    observations, summary = recover(Sources(args.source_root, args.source_tree), {r["comment[data file]"] for r in rows})
    protocol = json.loads(args.project_json.read_text()) if args.project_json else None
    output = candidate_rows(headers, rows, observations, protocol)
    if args.project_json:
        summary["project_sha256"] = hashlib.sha256(args.project_json.read_bytes()).hexdigest()
        summary["well_scoped_protocol_fields"] = ["sample type", "cells per well", "single cell isolation protocol", "cleavage agent details"]
    args.output_dir.mkdir(parents=True, exist_ok=True)
    with (args.output_dir / args.candidate.name).open("w", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=headers, delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(output)
    (args.output_dir / "author_row_observations.json").write_text(json.dumps(observations, indent=2) + "\n")
    summary.update({"input_rows": len(rows), "output_rows": len(output)})
    (args.output_dir / "recovery_summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
