#!/usr/bin/env python3
"""Recover exact author RAW/reporter/well observations without guessing biology.

Consumes a pinned RETICLE Git tree and downloaded blobs. All source bytes are
verified against the Git blob IDs before use. Outputs partial structured evidence
and a provisional SDRF, not a claim that missing experimental design is resolved.
Unmapped RAWs and non-cell reporter channels are preserved unchanged or unknown.
Optional pinned primary-manuscript evidence permits generated canonical indices
for exact author-defined single-cell biological units, not author replicate labels.
"""
from __future__ import annotations

import ast
import argparse
import copy
import csv
import hashlib
import io
import json
import re
from pathlib import Path
from urllib.request import urlopen

CLOSEOUT_NOTEBOOK = "code/diluted_sample.ipynb"
CLOSEOUT_TABLE = "../data/diluted_sample/100x/RETICLE_closeout_PSMs.txt"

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


MANUSCRIPT_DOI = "10.1016/j.mcpro.2022.100219"
MANUSCRIPT_TEXT_SHA256 = "c67b478690d6bcb0aed3cd85bd9bfc119e7a50b26f7e35ce599450b124920ded"
MANUSCRIPT_PDF_SHA256 = "f9e6cdf84ec8fefd9dd49c3c120c6b5e6ecfa724a4ec6eeceab5889d30a8723a"
BIOLOGICAL_REPLICATE = "characteristics[biological replicate]"
POPULATIONS = {"CD34-", "CD34+CD38-", "CD34+CD38+"}
REFERENCE_DOI = "10.1038/s41467-021-23667-y"
REFERENCE_TEXT_SHA256 = "50080e3642024e50439e7d445836b0b6dd47ac48633cce08dd2de953e2ab83ce"
REFERENCE_PDF_SHA256 = "748ef0f37643e191f49edfd57619328050a3c080be49def0efbf47dbe93473a7"
CLEAVAGE_AGENT = "comment[cleavage agent details]"
TRYPSIN = "NT=Trypsin;AC=MS:1001251"


def manuscript_proof(path: Path) -> dict:
    """Accept only the reviewed extraction of the primary manuscript, not assertions."""
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != MANUSCRIPT_TEXT_SHA256:
        raise ValueError("primary manuscript text SHA256 mismatch")
    text = " ".join(data.decode("utf-8").split())
    section = text.split("Experimental Design and Statistical Rationale", 1)
    if (MANUSCRIPT_DOI not in text or "PXD029320" not in text or len(section) != 2
            or "single cells were measured for each method representing biological" not in section[1]
            or "replicates and thus including biological variance" not in section[1]):
        raise ValueError("primary manuscript biological-unit proof missing")
    return {"doi": MANUSCRIPT_DOI, "text_sha256": MANUSCRIPT_TEXT_SHA256,
            "pdf_sha256": MANUSCRIPT_PDF_SHA256,
            "section": "Experimental Design and Statistical Rationale",
            "proof": "over 110 single cells per method representing biological replicates"}


def canonical_biological_units(observations: list[dict], proof: dict) -> None:
    """Number exact plate/well identities lexically without inferring conditions."""
    populations = {}
    for item in observations:
        identity = item.get("characteristics[cell identifier]")
        if not identity:
            continue
        population = item["author_sorted_population"]
        if population not in POPULATIONS:
            raise ValueError(f"unsupported explicit sorted population: {population}")
        if identity in populations and populations[identity] != population:
            raise ValueError(f"cell population conflict: {identity}")
        populations[identity] = population
    indices = {identity: str(index) for index, identity in enumerate(sorted(populations), 1)}
    for item in observations:
        identity = item.get("characteristics[cell identifier]")
        if identity in indices:
            item[BIOLOGICAL_REPLICATE] = indices[identity]
            item["biological_unit_source"] = dict(proof)
            item["biological_replicate_index_provenance"] = {
                "kind": "generated canonical index, not author numbering or plate/well suffix",
                "ordering": "1-based global lexicographic sort of distinct exact plate/well identities, no inferred condition groups",
                "population": populations[identity], "identity": identity,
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
    names.extend(name for name in (*STANDARD_MAPS, CLOSEOUT_NOTEBOOK) if name in paths)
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


def closeout_mapping(sources: Sources) -> list[dict]:
    """Parse only literal replacements in the code cell reading the exact table.

    No notebook code is evaluated, imported, compiled or executed.
    """
    if CLOSEOUT_NOTEBOOK not in sources.blobs:
        return []
    notebook = json.loads(sources.read(CLOSEOUT_NOTEBOOK))
    mappings = []
    for index, cell in enumerate(notebook["cells"]):
        if cell.get("cell_type") != "code":
            continue
        code = "".join(cell.get("source", []))
        if CLOSEOUT_TABLE not in code:
            continue
        tree = ast.parse(code)
        reads = [node for node in ast.walk(tree) if isinstance(node, ast.Assign)
                 and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name)
                 and node.targets[0].id == "psms_closeout"
                 and isinstance(node.value, ast.Call)
                 and isinstance(node.value.func, ast.Attribute)
                 and isinstance(node.value.func.value, ast.Name)
                 and node.value.func.value.id == "pd" and node.value.func.attr == "read_table"
                 and len(node.value.args) == 1
                 and isinstance(node.value.args[0], ast.Constant)
                 and node.value.args[0].value == CLOSEOUT_TABLE]
        if len(reads) != 1:
            raise ValueError("unsupported closeout table scope")
        for node in ast.walk(tree):
            if not isinstance(node, ast.Assign) or len(node.targets) != 1:
                continue
            target = node.targets[0]
            if ast.unparse(target) != "df['Spectrum File']":
                continue
            call = node.value
            if (not isinstance(call, ast.Call) or not isinstance(call.func, ast.Attribute)
                    or call.func.attr != "replace" or ast.unparse(call.func.value) != "df['Spectrum File']"
                    or len(call.args) != 1 or call.keywords or not isinstance(call.args[0], ast.Dict)):
                raise ValueError("unsupported closeout literal replacement")
            literal = call.args[0]
            keys = [ast.literal_eval(key) for key in literal.keys]
            values = [ast.literal_eval(value) for value in literal.values]
            if len(keys) != len(set(keys)) or sorted(values) != ["10", "4", "No Close-Out"]:
                raise ValueError("conflicting closeout mapping")
            for raw, value in zip(keys, values):
                if not isinstance(raw, str) or not raw.endswith(".raw") or "/" in raw or "\\" in raw:
                    raise ValueError("invalid closeout RAW")
                mappings.append({"raw_file": raw, "author_sample_role": "diluted standard",
                                 "characteristics[sample type]": "standard",
                                 "author_closeout": value,
                                 "mapping_ref": sources.reference(CLOSEOUT_NOTEBOOK, 1) + f";codecell={index};line={node.lineno}"})
    if not mappings:
        raise ValueError("no exact literal closeout mapping found")
    return mappings


def carrier_preparation_supported(protocol: dict) -> bool:
    text = " ".join(protocol.get("sampleProcessingProtocol", "").split()).casefold()
    return protocol.get("accession") == "PXD029320" and all(claim.casefold() in text for claim in (
        "the 500-cell carrier plate wells were labeled with 13 mM of TMTPro-126 reagent in each well",
        "the carrier plate was pooled and desalted",
        "14 single cells plus the equivalent of 200 carrier channel cells",
        "For the carrier plates, the amount of trypsin was increased to 10 ng",
    ))


def standard_preparation_proof(manuscript: Path | None, reference: Path, protocol: dict | None) -> dict:
    """Follow preparation statements in two pinned primary sources, not search settings."""
    if manuscript is None or protocol is None:
        raise ValueError("standard preparation chain requires primary manuscript and project protocol")
    primary = manuscript_proof(manuscript)
    current = " ".join(manuscript.read_text().split())
    diluted = current.split("Sample Preparation of Diluted Standard", 1)[-1].split(
        "Sample Preparation of Single-Cell Samples", 1)[0]
    if "Sample Preparation of Diluted Standard" not in current or not all(claim in diluted for claim in (
        "Peptide concentration of the TMTpro labeled OCI-AML8227 sample",
        "that was used to measure the MS3 reference library as previously",
        "described (7) was determined via nanodrop",
        "A bulk-sorted OCI-AML8227 carrier was added",
    )) or not all(claim in current for claim in (
        "7. Schoof, E. M.", "Nat. Commun. 12, 3341",
        "titative single-cell proteomics as a tool to characterize cellular hierarchies.",
    )):
        raise ValueError("primary manuscript standard preparation chain proof missing")
    data = reference.read_bytes()
    if hashlib.sha256(data).hexdigest() != REFERENCE_TEXT_SHA256:
        raise ValueError("reference manuscript text SHA256 mismatch")
    text = " ".join(data.decode("utf-8").split())
    single = text.split("Mass spectrometry sample preparation of single-cell samples.", 1)
    bulk = text.split("Mass spectrometry sample preparation of MS3 bulk data.", 1)
    if (REFERENCE_DOI not in text or len(single) != 2 or len(bulk) != 2
            or not all(claim in single[-1].split("Mass spectrometry sample preparation of MS3 bulk data.", 1)[0]
                       for claim in ("For the booster plates, the amount of trypsin",
                                     "was increased to 10 ng in order to digest"))
            or not all(claim in bulk[-1].split("Mass spectrometry data collection", 1)[0]
                       for claim in ("MS3 bulk data was treated the same as a booster plate, with the exception that it",
                                     "was labeled so that an equal number of wells"))):
        raise ValueError("reference manuscript standard preparation chain proof missing")
    # Reuse the single-cell protocol gate and require explicit carrier preparation.
    candidate_rows([], [], [], protocol)
    if not carrier_preparation_supported(protocol):
        raise ValueError("standard preparation chain requires project protocol supporting carrier trypsin")
    return {"primary": primary, "primary_section": "Sample Preparation of Diluted Standard",
            "reference_number": 7,
            "reference": {"doi": REFERENCE_DOI, "text_sha256": REFERENCE_TEXT_SHA256,
                          "pdf_sha256": REFERENCE_PDF_SHA256,
                          "sections": ["Mass spectrometry sample preparation of MS3 bulk data",
                                       "Mass spectrometry sample preparation of single-cell samples"]},
            "project_accession": "PXD029320",
            "project_protocol_sha256": hashlib.sha256(protocol["sampleProcessingProtocol"].encode()).hexdigest(),
            "scope": "exact author-mapped diluted standards only",
            "proof": "cited MS3 bulk preparation equals booster except labelling; booster uses 10 ng trypsin; project protocol supports added carrier digestion"}


def recover(sources: Sources, inventory: set[str], manuscript_text: Path | None = None,
            reference_manuscript_text: Path | None = None, protocol: dict | None = None) -> tuple[list[dict], dict]:
    proof = manuscript_proof(manuscript_text) if manuscript_text is not None else None
    standard_proof = (standard_preparation_proof(manuscript_text, reference_manuscript_text, protocol)
                      if reference_manuscript_text is not None else None)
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
    for item in closeout_mapping(sources):
        raw = item["raw_file"]
        if raw not in inventory:
            raise ValueError(f"author RAW absent from candidate inventory: {raw}")
        if raw in raw_groups or raw in standard_raws:
            raise ValueError(f"overlapping author standard RAW scope: {raw}")
        standard_raws.add(raw)
        observations.append(item)
    if not observations:
        raise ValueError("no author reporter metadata found")
    if standard_proof is not None:
        for item in observations:
            if item.get("author_sample_role") == "diluted standard":
                item[CLEAVAGE_AGENT] = TRYPSIN
                item["standard_preparation_source"] = copy.deepcopy(standard_proof)
    if proof is not None:
        canonical_biological_units(observations, proof)
    return observations, {
        "biological_unit_proof": proof,
        "standard_preparation_proof": standard_proof,
        "canonical_biological_unit_observations": sum(BIOLOGICAL_REPLICATE in x for x in observations),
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
    supported.add(BIOLOGICAL_REPLICATE)
    carrier_supported = False
    carrier_trypsin_supported = False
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
        carrier_supported = all(claim.casefold() in text.casefold() for claim in (
            "the 500-cell carrier plate wells were labeled with 13 mM of TMTPro-126 reagent in each well",
            "the carrier plate was pooled and desalted",
            "14 single cells plus the equivalent of 200 carrier channel cells",
        ))
        carrier_trypsin_supported = carrier_preparation_supported(protocol)
        supported.add("characteristics[biological replicate]")
        supported.update({"characteristics[sample type]", "characteristics[cells per well]", "characteristics[single cell isolation protocol]", "comment[cleavage agent details]"})
    if any("standard_preparation_source" in item for item in observations) and not carrier_trypsin_supported:
        raise ValueError("standard preparation chain requires project protocol supporting carrier trypsin")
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
                if "standard_preparation_source" in item:
                    if item.get(CLEAVAGE_AGENT) != TRYPSIN:
                        raise ValueError("standard preparation chain cleavage claim missing")
                    if row.get(CLEAVAGE_AGENT, "") not in {"", "not available", "not applicable", TRYPSIN}:
                        raise ValueError(f"concrete conflict: {raw}/{CLEAVAGE_AGENT}")
                    if CLEAVAGE_AGENT in headers:
                        row[CLEAVAGE_AGENT] = TRYPSIN
                result.append(row)
                continue
            is_carrier = carrier_supported and item.get("author_channel") == "126" and "characteristics[cell identifier]" not in item
            if is_carrier:
                if base.get("characteristics[sample type]", "") not in {"", "not available", "carrier"}:
                    raise ValueError(f"candidate has a conflicting mapped sample role: {raw}")
                item.update({"characteristics[sample type]": "carrier",
                             "characteristics[cell identifier]": "carrier",
                             "characteristics[biological replicate]": "pooled"})
                if carrier_trypsin_supported:
                    item["comment[cleavage agent details]"] = "NT=Trypsin;AC=MS:1001251"
            if protocol is not None and "characteristics[cell identifier]" in item and not is_carrier:
                item.update({
                    "characteristics[sample type]": "single cell",
                    "characteristics[cells per well]": "1",
                    "characteristics[single cell isolation protocol]": "FACS",
                    "comment[cleavage agent details]": "NT=Trypsin;AC=MS:1001251",
                })
            if not is_carrier and base.get("characteristics[sample type]", "") not in {"", "not available", "single cell"}:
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
                if not is_carrier:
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
    p.add_argument("--manuscript-text", type=Path, help="Optional SHA256-pinned primary manuscript extraction for exact cell biological units")
    p.add_argument("--reference-manuscript-text", type=Path, help="Optional SHA256-pinned cited preparation extraction for exact standards, requires manuscript and project protocol")
    args = p.parse_args()
    if args.fetch:
        fetch_sources(args.source_root, args.source_tree)
    with args.candidate.open(newline="") as handle:
        reader = csv.DictReader(handle, delimiter="\t")
        headers, rows = list(reader.fieldnames or []), list(reader)
    protocol = json.loads(args.project_json.read_text()) if args.project_json else None
    observations, summary = recover(Sources(args.source_root, args.source_tree), {r["comment[data file]"] for r in rows}, args.manuscript_text, args.reference_manuscript_text, protocol)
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
