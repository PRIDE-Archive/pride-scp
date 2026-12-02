#!/usr/bin/env python3
"""Fail-closed resolver for explicit structured RAW/sample/channel mapping evidence.

The resolver is deliberately non-generative.  It scans trusted structured evidence
(JSON/JSONL/TSV/CSV/XLSX) for records that explicitly contain a repository RAW/data-file
identity plus one or more SDRF fields.  Candidate rows are updated only when the mapping
is unique at the strongest exact identity available (RAW+label/source/assay before RAW
alone).  Existing concrete SDRF values are never overwritten with a different value.

A one-row-per-RAW candidate may be expanded into multiple rows only when one structured
evidence source explicitly contains multiple unique reporter/channel records for that RAW
and each record carries a concrete label plus at least one concrete biological/sample
identity field.  Row order and filename semantics are never used as evidence.
"""
from __future__ import annotations

import argparse
import csv
import hashlib
import json
import re
import shutil
import zipfile
from collections import defaultdict
from pathlib import Path
from typing import Any, Iterable
from xml.etree import ElementTree as ET

SCHEMA_VERSION = "pride-scp-structured-row-mapping-resolver-v2"
PLACEHOLDERS = {"", "not available", "not applicable", "unknown", "na", "n/a", "none"}


def norm_text(value: str) -> str:
    return re.sub(r"\s+", " ", str(value or "").strip()).casefold()


def norm_key(value: str) -> str:
    return re.sub(r"[^a-z0-9]+", "", norm_text(value))


def canonical_organism_name(value: str) -> str:
    """Return a conservative scientific-name key for organism display labels.

    SDRF sources may serialize the same organism as ``Homo sapiens`` or as the
    ontology display form ``Homo sapiens (human)``. Treat these as equivalent
    only when the normalized scientific binomial is exactly identical.
    """
    text = norm_text(value)
    match = re.fullmatch(
        r"([a-z][a-z0-9._-]*\s+[a-z][a-z0-9._-]*)(?:\s+\([^)]+\))?",
        text,
    )
    return match.group(1) if match else ""


def field_values_equivalent(field: str, left: str, right: str) -> bool:
    if norm_text(left) == norm_text(right):
        return True
    if field != "characteristics[organism]":
        return False
    left_name = canonical_organism_name(left)
    right_name = canonical_organism_name(right)
    return bool(left_name and right_name and left_name == right_name)


def norm_file(value: str) -> str:
    value = str(value or "").strip().replace("\\", "/")
    value = value.rsplit("/", 1)[-1]
    return value.casefold()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for block in iter(lambda: fh.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


FIELD_ALIASES: dict[str, tuple[str, ...]] = {
    "source name": ("source name", "source_name", "sourcename", "sample name", "sample_name", "sample"),
    "assay name": ("assay name", "assay_name", "assayname"),
    "characteristics[cell identifier]": (
        "characteristics[cell identifier]", "cell identifier", "cell_identifier", "cell id", "cell_id",
    ),
    "characteristics[biological replicate]": (
        "characteristics[biological replicate]", "biological replicate", "biological_replicate", "bio replicate", "bio_replicate",
    ),
    "characteristics[cell line]": ("characteristics[cell line]", "cell line", "cell_line"),
    "characteristics[cellosaurus accession]": (
        "characteristics[cellosaurus accession]", "cellosaurus accession", "cellosaurus_accession",
        "characteristics[cell line accession]", "cell line accession", "cell_line_accession",
    ),
    "characteristics[organism]": ("characteristics[organism]", "organism", "species"),
    "characteristics[organism part]": ("characteristics[organism part]", "organism part", "organism_part", "tissue"),
    "characteristics[disease]": ("characteristics[disease]", "disease", "condition", "disease state", "disease_state"),
    "characteristics[treatment]": ("characteristics[treatment]", "treatment", "treatment group", "treatment_group"),
    "characteristics[sample type]": ("characteristics[sample type]", "sample type", "sample_type"),
    "characteristics[single cell isolation protocol]": (
        "characteristics[single cell isolation protocol]", "single cell isolation protocol",
        "single_cell_isolation_protocol", "isolation protocol", "isolation_protocol",
    ),
    "characteristics[cells per well]": (
        "characteristics[cells per well]", "cells per well", "cells_per_well",
    ),
    "characteristics[individual]": ("characteristics[individual]", "individual", "donor identifier", "donor_identifier", "subject identifier", "subject_identifier"),
    "comment[technical replicate]": (
        "comment[technical replicate]", "technical replicate", "technical_replicate", "tech replicate", "tech_replicate",
    ),
    "comment[proteomics data acquisition method]": (
        "comment[proteomics data acquisition method]", "proteomics data acquisition method",
        "proteomics_data_acquisition_method", "acquisition method", "acquisition_method",
        "acquisition mode", "acquisition_mode",
    ),
    "comment[instrument]": ("comment[instrument]", "instrument", "instrument model", "instrument_model"),
    "comment[fraction identifier]": (
        "comment[fraction identifier]", "fraction identifier", "fraction_identifier", "fraction",
    ),
    "comment[label]": (
        "comment[label]", "label", "channel", "channel name", "channel_name", "channelname",
        "reporter channel", "reporter_channel", "reporter channel name", "reporter_channel_name",
        "tmt channel", "tmt_channel", "quan channel", "quan_channel",
    ),
    "comment[carrier channel]": (
        "comment[carrier channel]", "carrier channel", "carrier_channel", "carrier", "carrier label",
    ),
    "comment[reference channel]": (
        "comment[reference channel]", "reference channel", "reference_channel", "reference", "reference label",
    ),
}

RAW_ALIASES = (
    "comment[data file]", "data file", "data_file", "raw file", "raw_file", "raw filename", "raw_filename",
    "repository file", "repository_file", "repository raw", "repository_raw", "file name", "file_name",
)

IDENTITY_FIELDS = ("comment[label]", "source name", "assay name")
BIOLOGICAL_FIELDS = (
    "source name",
    "characteristics[cell identifier]",
    "characteristics[biological replicate]",
    "characteristics[cell line]",
    "characteristics[organism]",
    "characteristics[organism part]",
    "characteristics[sample type]",
    "characteristics[individual]",
)
NARROWABLE_COMPOSITE_FIELDS = {
    "characteristics[cell line]",
    "characteristics[organism]",
    "characteristics[organism part]",
    "characteristics[sample type]",
    "characteristics[individual]",
}

ALIAS_TO_FIELD = {
    norm_key(alias): field
    for field, aliases in FIELD_ALIASES.items()
    for alias in aliases
}
RAW_KEYS = {norm_key(x) for x in RAW_ALIASES}
ACCESSION_KEYS = {norm_key(x) for x in ("accession", "project_accession", "project accession", "pxd")}

BUNDLE_MAPPING_BASENAME = "structured_bundle_row_mappings.tsv"
BUNDLE_METADATA_KEYS = {
    norm_key("source_population"): "_bundle_source_population",
    norm_key("mapping_confidence"): "_bundle_mapping_confidence",
    norm_key("mapping_key"): "_bundle_mapping_key",
}
NON_SINGLE_CELL_POPULATION_KEYS = {"bulk", "bulkcontrol"}
EXACT_REPORTER_SPECIALIZATION_FIELDS = (
    "comment[technical replicate]",
    "characteristics[biological replicate]",
    "comment[proteomics data acquisition method]",
    "comment[instrument]",
    "comment[fraction identifier]",
)

COMMUNITY_SDRF_SUFFIX = "_community_annotated.sdrf.tsv"
COMMUNITY_PROJECTION_CORE_FIELDS = (
    "source name",
    "characteristics[sample type]",
    "comment[label]",
    *EXACT_REPORTER_SPECIALIZATION_FIELDS,
)
COMMUNITY_PROJECTION_IDENTITY_FIELDS = (
    "assay name",
    "characteristics[single cell isolation protocol]",
    "characteristics[cell identifier]",
    "characteristics[cells per well]",
)
COMMUNITY_EXPLICIT_NOT_APPLICABLE_FIELDS = {
    "characteristics[single cell isolation protocol]",
    "characteristics[cell identifier]",
    "characteristics[cells per well]",
}


def is_concrete(value: str) -> bool:
    return norm_text(value) not in PLACEHOLDERS


def is_trusted_community_sdrf_source(path: Path | str) -> bool:
    source = Path(path)
    parts = {part.casefold() for part in source.parts}
    return (
        source.name.casefold().endswith(COMMUNITY_SDRF_SUFFIX)
        and "structured_artifacts" in parts
    )


def community_explicit_value(field: str, value: str) -> bool:
    """Return whether a trusted community row explicitly defines *field*.

    ``not applicable`` is a meaningful row semantic for selected structural
    fields and must be distinguishable from missing/unknown evidence.
    """
    key = norm_text(value)
    if not key or key in {"not available", "unknown", "na", "n/a", "none"}:
        return False
    if key == "not applicable":
        return field in COMMUNITY_EXPLICIT_NOT_APPLICABLE_FIELDS
    return True


def row_specific_value(field: str, value: str) -> bool:
    """Return whether a structured value can resolve one SDRF row.

    Project-level composite biological values such as ``HeLa; Jurkat`` are useful
    context but are not row-scoped mapping evidence and must never be applied as if
    they selected one member.
    """
    if not is_concrete(value):
        return False
    if field in NARROWABLE_COMPOSITE_FIELDS:
        parts = [x.strip() for x in re.split(r"[;|]", value) if x.strip()]
        if len(parts) > 1:
            return False
    return True


def scalar(value: Any) -> str:
    if isinstance(value, (str, int, float, bool)):
        return str(value).strip()
    return ""


def canonical_record(row: dict[str, Any], source: Path) -> dict[str, str] | None:
    raw = ""
    accession_value = ""
    fields: dict[str, str] = {}
    for key, value in row.items():
        sval = scalar(value)
        if not sval:
            continue
        nk = norm_key(str(key))
        if nk in RAW_KEYS and not raw:
            raw = sval
        if nk in ACCESSION_KEYS and not accession_value and re.fullmatch(r"PXD\d{6,}", sval, re.I):
            accession_value = sval.upper()
        field = ALIAS_TO_FIELD.get(nk)
        field_is_explicit = bool(
            field
            and (
                row_specific_value(field, sval)
                or (
                    field in {"comment[carrier channel]", "comment[reference channel]"}
                    and norm_text(sval) in {"not applicable", "not available"}
                )
                or (
                    is_trusted_community_sdrf_source(source)
                    and community_explicit_value(field, sval)
                )
            )
        )
        if field_is_explicit:
            prev = fields.get(field)
            if prev and norm_text(prev) != norm_text(sval):
                return None
            fields[field] = sval
        metadata_field = BUNDLE_METADATA_KEYS.get(nk)
        if metadata_field and sval:
            prev = fields.get(metadata_field)
            if prev and norm_text(prev) != norm_text(sval):
                return None
            fields[metadata_field] = sval
    if not raw or not fields:
        return None
    payload = {"raw_file": raw, "source_path": str(source)}
    if accession_value:
        payload["accession"] = accession_value
    payload.update(fields)
    return payload


def walk_json_records(obj: Any, source: Path, inherited: dict[str, Any] | None = None) -> Iterable[dict[str, str]]:
    inherited = dict(inherited or {})
    if isinstance(obj, dict):
        merged = dict(inherited)
        for k, v in obj.items():
            if isinstance(v, (str, int, float, bool)):
                merged[k] = v
        rec = canonical_record(merged, source)
        if rec:
            yield rec
        for value in obj.values():
            if isinstance(value, (dict, list)):
                yield from walk_json_records(value, source, merged)
    elif isinstance(obj, list):
        for item in obj:
            yield from walk_json_records(item, source, inherited)


def read_delimited(path: Path, delimiter: str) -> list[dict[str, str]]:
    try:
        with path.open(newline="", encoding="utf-8-sig", errors="replace") as fh:
            return [dict(x) for x in csv.DictReader(fh, delimiter=delimiter)]
    except Exception:
        return []


def row_with_evidence_text(row: dict[str, Any]) -> dict[str, Any] | None:
    text = str(row.get("evidence_text") or "").strip()
    if not text or "=" not in text:
        return None
    parsed: dict[str, Any] = {}
    for part in re.split(r"\s*\|\s*", text):
        if "=" not in part:
            continue
        key, value = part.split("=", 1)
        key = key.strip(); value = value.strip()
        if key and value:
            parsed[key] = value
    for source_key, target_key in (("accession", "accession"), ("repository_raw", "raw_file")):
        value = row.get(source_key)
        if value:
            parsed[target_key] = value
    return parsed or None


def xlsx_shared_strings(zf: zipfile.ZipFile) -> list[str]:
    name = "xl/sharedStrings.xml"
    if name not in zf.namelist():
        return []
    root = ET.fromstring(zf.read(name))
    ns = {"m": "http://schemas.openxmlformats.org/spreadsheetml/2006/main"}
    out = []
    for si in root.findall("m:si", ns):
        out.append("".join(t.text or "" for t in si.findall(".//m:t", ns)))
    return out


def xlsx_cell_value(cell: ET.Element, shared: list[str], ns: dict[str, str]) -> str:
    typ = cell.attrib.get("t", "")
    if typ == "inlineStr":
        return "".join(t.text or "" for t in cell.findall(".//m:t", ns))
    node = cell.find("m:v", ns)
    if node is None or node.text is None:
        return ""
    value = node.text
    if typ == "s":
        try:
            return shared[int(value)]
        except Exception:
            return ""
    return value


def read_xlsx(path: Path) -> list[dict[str, str]]:
    rows_out: list[dict[str, str]] = []
    try:
        with zipfile.ZipFile(path) as zf:
            shared = xlsx_shared_strings(zf)
            ns = {"m": "http://schemas.openxmlformats.org/spreadsheetml/2006/main"}
            sheets = sorted(x for x in zf.namelist() if re.fullmatch(r"xl/worksheets/sheet\d+\.xml", x))
            for sheet in sheets:
                root = ET.fromstring(zf.read(sheet))
                matrix: list[list[str]] = []
                for row in root.findall(".//m:sheetData/m:row", ns):
                    values: dict[int, str] = {}
                    for c in row.findall("m:c", ns):
                        ref = c.attrib.get("r", "")
                        m = re.match(r"([A-Z]+)", ref)
                        if not m:
                            continue
                        col = 0
                        for ch in m.group(1):
                            col = col * 26 + (ord(ch) - 64)
                        values[col - 1] = xlsx_cell_value(c, shared, ns)
                    if values:
                        max_col = max(values)
                        matrix.append([values.get(i, "") for i in range(max_col + 1)])
                if len(matrix) < 2:
                    continue
                headers = [x.strip() for x in matrix[0]]
                for row in matrix[1:]:
                    padded = row + [""] * max(0, len(headers) - len(row))
                    rows_out.append({headers[i]: padded[i] for i in range(len(headers)) if headers[i]})
    except Exception:
        return []
    return rows_out


def structured_records(path: Path) -> list[dict[str, str]]:
    suffix = path.suffix.lower()
    rows: list[dict[str, Any]] = []
    if suffix in {".tsv", ".txt"}:
        rows = read_delimited(path, "\t")
    elif suffix == ".csv":
        rows = read_delimited(path, ",")
    elif suffix == ".xlsx":
        rows = read_xlsx(path)
    elif suffix in {".json", ".jsonl"}:
        try:
            if suffix == ".jsonl":
                objs = [json.loads(line) for line in path.read_text(errors="replace").splitlines() if line.strip()]
            else:
                objs = [json.loads(path.read_text(errors="replace"))]
            out: list[dict[str, str]] = []
            for obj in objs:
                out.extend(walk_json_records(obj, path))
            return out
        except Exception:
            return []
    out = []
    for row in rows:
        rec = canonical_record(row, path)
        if rec:
            out.append(rec)
        recovered = row_with_evidence_text(row)
        if recovered:
            rec2 = canonical_record(recovered, path)
            if rec2:
                out.append(rec2)
    return out


def collect_records(roots: list[Path], target_accession: str = "") -> list[dict[str, str]]:
    allowed = {".json", ".jsonl", ".tsv", ".csv", ".xlsx"}
    out: list[dict[str, str]] = []
    seen_files: set[str] = set()
    for root in roots:
        if not root.exists():
            continue
        paths = [root] if root.is_file() else sorted(p for p in root.rglob("*") if p.is_file() and p.suffix.lower() in allowed)
        for path in paths:
            key = str(path)
            if key in seen_files:
                continue
            seen_files.add(key)
            path_pxds = {x.upper() for x in re.findall(r"PXD\d{6,}", str(path), re.I)}
            for rec in structured_records(path):
                rec_acc = (rec.get("accession") or "").upper()
                if target_accession:
                    target = target_accession.upper()
                    if rec_acc:
                        if rec_acc != target:
                            continue
                    elif path_pxds:
                        if target not in path_pxds:
                            continue
                    else:
                        # With a cohort evidence root, an unscoped record carrying neither
                        # an explicit accession nor an accession-scoped source path is not
                        # safe to bind to a project even when its RAW basename happens to match.
                        continue
                rec["source_sha256"] = sha256_file(path)
                out.append(rec)
    return out


def canonical_reporter_token(value: str) -> str:
    """Return a conservative reporter-channel key from plain or ontology labels."""
    text = str(value or "")
    match = re.search(
        r"\btmt(?:pro)?\s*[-_]?\s*((?:12[6-9]|13[0-5])(?:n|c)?)\b",
        text,
        re.I,
    )
    if match:
        return f"tmt{match.group(1).lower()}"
    match = re.search(r"\bitraq\s*[-_]?\s*(11[3-9]|12[0-1])\b", text, re.I)
    if match:
        return f"itraq{match.group(1)}"
    return ""


def identity_field_values_equivalent(field: str, left: str, right: str) -> bool:
    if field == "comment[label]":
        left_reporter = canonical_reporter_token(left)
        right_reporter = canonical_reporter_token(right)
        if left_reporter and right_reporter:
            return left_reporter == right_reporter
    return norm_text(left) == norm_text(right)


def identity_match_score(candidate: dict[str, str], rec: dict[str, str]) -> int | None:
    if norm_file(candidate.get("comment[data file]", "")) != norm_file(rec.get("raw_file", "")):
        return None
    score = 1
    for field in IDENTITY_FIELDS:
        rv = rec.get(field, "")
        if not is_concrete(rv):
            continue
        cv = candidate.get(field, "")
        if is_concrete(cv):
            if not identity_field_values_equivalent(field, cv, rv):
                return None
            score += 2
    return score


def unique_value(records: list[dict[str, str]], field: str) -> tuple[str, dict[str, str] | None]:
    values: dict[str, tuple[str, dict[str, str]]] = {}
    for rec in records:
        value = rec.get(field, "")
        if not is_concrete(value):
            continue
        values[norm_text(value)] = (value, rec)
    if len(values) != 1:
        return "", None
    return next(iter(values.values()))


def mapping_candidates(candidate: dict[str, str], records_by_raw: dict[str, list[dict[str, str]]]) -> list[dict[str, str]]:
    pool = records_by_raw.get(norm_file(candidate.get("comment[data file]", "")), [])
    scored: list[tuple[int, dict[str, str]]] = []
    for rec in pool:
        score = identity_match_score(candidate, rec)
        if score is not None:
            scored.append((score, rec))
    if not scored:
        return []
    best = max(score for score, _ in scored)
    return [rec for score, rec in scored if score == best]




def dedupe_records(records: list[dict[str, str]]) -> list[dict[str, str]]:
    seen: set[tuple[tuple[str, str], ...]] = set()
    out: list[dict[str, str]] = []
    for rec in records:
        sig = tuple(sorted(
            (k, norm_text(v))
            for k, v in rec.items()
            if k not in {"source_path", "source_sha256"} and is_concrete(v)
        ))
        if sig in seen:
            continue
        seen.add(sig)
        out.append(rec)
    return out

def generic_isobaric_label(value: str) -> bool:
    """Return whether *value* describes chemistry, not one reporter channel.

    A project-level value such as ``TMTpro`` or ``TMTpro18`` is useful chemistry
    context but is not a row identity.  Exact structured reporter evidence may
    therefore specialize it during multiplex expansion.  Specific channel labels
    such as ``TMT127N`` remain concrete and protected.
    """
    token = re.sub(r"[^a-z0-9]+", "", norm_text(value))
    if not token:
        return False
    if token in {"tmt", "tmtpro", "tandemmasstag", "itraq", "isobaric", "isobariclabel"}:
        return True
    return bool(re.fullmatch(r"tmt(?:pro)?(?:6|8|10|11|16|18)(?:plex)?", token))


def is_bundle_mapping_record(rec: dict[str, str]) -> bool:
    return Path(rec.get("source_path", "")).name == BUNDLE_MAPPING_BASENAME


def exact_reporter_corroboration_records(
    record: dict[str, str],
    pool: list[dict[str, str]],
) -> list[dict[str, str]]:
    """Find non-bundle records that independently match one RAW/reporter identity."""
    reporter = canonical_reporter_token(record.get("comment[label]", ""))
    if not reporter:
        return []
    out: list[dict[str, str]] = []
    for candidate in pool:
        if is_bundle_mapping_record(candidate):
            continue
        other = canonical_reporter_token(candidate.get("comment[label]", ""))
        if other and other == reporter:
            out.append(candidate)
    return out


def bundle_record_set_allows_single_cell_expansion(
    records: list[dict[str, str]],
    pool: list[dict[str, str]],
) -> bool:
    """Gate bundle expansion on exact provenance and, for BULK roots, independent row evidence."""
    if not records or not all(is_bundle_mapping_record(rec) for rec in records):
        return True

    # Bundle expansion is accepted only for exact, high-confidence schema joins.
    if any(norm_key(rec.get("_bundle_mapping_confidence", "")) != "high" for rec in records):
        return False
    if any(norm_key(rec.get("_bundle_mapping_key", "")) != "exactrawnamechannelwell" for rec in records):
        return False

    populations = [rec.get("_bundle_source_population", "") for rec in records]
    if not all(is_concrete(value) for value in populations):
        return False
    population_keys = {norm_key(value) for value in populations}

    # BULK is not treated as a single-cell claim by itself. It may materialize
    # reporter rows only when every exact bundle reporter is independently
    # corroborated by structured RAW+reporter evidence that explicitly says
    # the reporter row is single cell. This preserves the historical fail-closed
    # BULK veto when corroboration is absent or incomplete.
    if population_keys & NON_SINGLE_CELL_POPULATION_KEYS:
        if not population_keys <= NON_SINGLE_CELL_POPULATION_KEYS:
            return False
        for rec in records:
            corroboration = exact_reporter_corroboration_records(rec, pool)
            sample_type, _ = unique_value(corroboration, "characteristics[sample type]")
            if norm_key(sample_type) != "singlecell":
                return False
        return True

    # If the bundle itself carries sample type, any explicit non-single-cell value
    # vetoes expansion. Missing sample type is allowed because the exact bundle
    # schema may encode biology through source_population instead.
    sample_types = [
        rec.get("characteristics[sample type]", "")
        for rec in records
        if is_concrete(rec.get("characteristics[sample type]", ""))
    ]
    if any(norm_key(value) != "singlecell" for value in sample_types):
        return False
    return True


def multiplex_expansion_records(records: list[dict[str, str]]) -> list[dict[str, str]]:
    """Return only records that can define explicit reporter-level rows.

    Generic chemistry/context records such as ``TMT``/``TMTpro`` are useful for
    ordinary structured mapping, but they are not reporter identities.  When the
    dedicated structured-bundle adapter has emitted exact reporter mappings for a
    RAW, those records are authoritative for the expansion set and contextual
    community/report rows must not be mixed into it.
    """
    out: list[dict[str, str]] = []
    for rec in records:
        label = rec.get("comment[label]", "")
        if not is_concrete(label) or generic_isobaric_label(label):
            continue
        if not any(is_concrete(rec.get(field, "")) for field in BIOLOGICAL_FIELDS):
            continue
        out.append(rec)

    bundle = [rec for rec in out if is_bundle_mapping_record(rec)]
    if bundle:
        return bundle

    # Outside the dedicated author bundle, a reporter record may define a
    # biological single-cell row only when that record itself explicitly says
    # it is single cell.  This prevents carrier/reference/bulk-control context
    # rows from being reinterpreted as biological reporter identities merely
    # because the base candidate row was mislabeled single cell.
    return [
        rec
        for rec in out
        if norm_key(rec.get("characteristics[sample type]", "")) == "singlecell"
    ]


def is_community_sdrf_record(rec: dict[str, str]) -> bool:
    return is_trusted_community_sdrf_source(rec.get("source_path", ""))


def community_multiplex_expansion_records(
    records: list[dict[str, str]],
) -> list[dict[str, str]]:
    """Return trusted non-bundle community rows with explicit reporters."""
    out: list[dict[str, str]] = []
    for rec in records:
        if not is_community_sdrf_record(rec):
            continue
        label = rec.get("comment[label]", "")
        if not canonical_reporter_token(label) or generic_isobaric_label(label):
            continue
        out.append(rec)
    return out


def can_expand_community_row_semantics(
    base: dict[str, str],
    records: list[dict[str, str]],
    pool: list[dict[str, str]],
) -> bool:
    """Gate full-row projection from a trusted community SDRF.

    This path is intentionally distinct from single-cell reporter expansion. It
    is used only when a one-row generic candidate conflicts with a complete,
    internally unique, explicitly non-single-cell community multiplex mapping.
    """
    if len(records) < 2 or any(is_bundle_mapping_record(rec) for rec in pool):
        return False
    base_label = base.get("comment[label]", "")
    if is_concrete(base_label) and not generic_isobaric_label(base_label):
        return False
    if not all(is_community_sdrf_record(rec) for rec in records):
        return False

    sources = {rec.get("source_path", "") for rec in records}
    hashes = {rec.get("source_sha256", "") for rec in records}
    if len(sources) != 1 or len(hashes) != 1 or "" in sources or "" in hashes:
        return False

    reporters = [canonical_reporter_token(rec.get("comment[label]", "")) for rec in records]
    if not all(reporters) or len(set(reporters)) != len(reporters):
        return False

    source_names = [rec.get("source name", "") for rec in records]
    if not all(is_concrete(value) for value in source_names):
        return False
    if len({norm_text(value) for value in source_names}) != len(source_names):
        return False

    sample_types = [rec.get("characteristics[sample type]", "") for rec in records]
    if not all(is_concrete(value) for value in sample_types):
        return False
    sample_type_keys = {norm_key(value) for value in sample_types}
    if len(sample_type_keys) != 1 or "singlecell" in sample_type_keys:
        return False

    for rec in records:
        for field in COMMUNITY_PROJECTION_CORE_FIELDS:
            if not is_concrete(rec.get(field, "")):
                return False

    # Any concrete structural identity already present on the base row must be
    # explicitly resolved by every community row so wrong single-cell semantics
    # cannot leak through an otherwise-valid projection.
    for field in COMMUNITY_PROJECTION_IDENTITY_FIELDS:
        if not is_concrete(base.get(field, "")):
            continue
        if not all(community_explicit_value(field, rec.get(field, "")) for rec in records):
            return False
    return True


def apply_community_row_semantics(
    base: dict[str, str],
    rec: dict[str, str],
    headers: list[str],
) -> tuple[dict[str, str], list[dict[str, str]]]:
    """Replace generic candidate semantics with one trusted community row."""
    row = dict(base)
    edges: list[dict[str, str]] = []
    authoritative = set(COMMUNITY_PROJECTION_CORE_FIELDS) | set(
        COMMUNITY_PROJECTION_IDENTITY_FIELDS
    )
    # Exact community rows may also refine established biological fields when
    # those fields are already represented by the resolver schema.
    authoritative.update(BIOLOGICAL_FIELDS)

    for field in headers:
        if field == "comment[data file]" or field not in authoritative:
            continue
        value = rec.get(field, "")
        if not community_explicit_value(field, value):
            continue
        current = row.get(field, "")
        if norm_text(current) == norm_text(value):
            continue
        row[field] = value
        edges.append({
            "field": field,
            "old": current,
            "new": value,
            "source_path": rec.get("source_path", ""),
            "source_sha256": rec.get("source_sha256", ""),
            "community_full_row_projection": "true",
        })
    return row, edges


def can_expand(
    base: dict[str, str],
    records: list[dict[str, str]],
    pool: list[dict[str, str]],
) -> bool:
    if len(records) < 2:
        return False
    # Multiplex row expansion is a single-cell operation.  Explicit reporter
    # mappings from bulk/QC/reference regimes remain valid graph evidence but must
    # not be reinterpreted as one-cell-per-channel SDRF rows.
    if norm_key(base.get("characteristics[sample type]", "")) != "singlecell":
        return False
    if not bundle_record_set_allows_single_cell_expansion(records, pool):
        return False
    base_label = base.get("comment[label]", "")
    if is_concrete(base_label) and not generic_isobaric_label(base_label):
        return False
    labels = [rec.get("comment[label]", "") for rec in records]
    if not all(is_concrete(x) for x in labels):
        return False
    if len({norm_text(x) for x in labels}) != len(labels):
        return False
    return True




def apply_exact_reporter_specializations(
    row: dict[str, str],
    corroboration: list[dict[str, str]],
    headers: list[str],
) -> tuple[dict[str, str], list[dict[str, str]]]:
    """Apply unique exact RAW+reporter metadata over the generic pre-expansion row."""
    out = dict(row)
    edges: list[dict[str, str]] = []
    for field in EXACT_REPORTER_SPECIALIZATION_FIELDS:
        if field not in headers:
            continue
        value, source = unique_value(corroboration, field)
        if not value or source is None:
            continue
        current = out.get(field, "")
        if is_concrete(current) and field_values_equivalent(field, current, value):
            continue
        out[field] = value
        edges.append({
            "field": field,
            "old": current,
            "new": value,
            "source_path": source.get("source_path", ""),
            "source_sha256": source.get("source_sha256", ""),
            "exact_raw_reporter_specialization": "true",
        })
    return out, edges


def safe_composite_narrowing(field: str, current: str, value: str) -> bool:
    """Allow exact row evidence to select one member of an existing explicit set.

    This is not a generic overwrite rule.  It applies only to selected biological fields,
    only when the current value explicitly contains two or more semicolon/pipe-delimited
    alternatives, and only when the proposed value exactly equals one existing member.
    """
    if field not in NARROWABLE_COMPOSITE_FIELDS:
        return False
    if not is_concrete(current) or not is_concrete(value):
        return False
    parts = [x.strip() for x in re.split(r"[;|]", current) if x.strip()]
    if len(parts) < 2:
        return False
    target = norm_text(value)
    return sum(norm_text(x) == target for x in parts) == 1


def apply_record(
    base: dict[str, str],
    rec: dict[str, str],
    headers: list[str],
    *,
    allow_expansion_identity_replace: bool = False,
) -> tuple[dict[str, str], list[dict[str, str]], str]:
    row = dict(base)
    edges: list[dict[str, str]] = []
    for field in headers:
        if field == "comment[data file]":
            continue
        value = rec.get(field, "")
        if not row_specific_value(field, value):
            continue
        current = row.get(field, "")
        if is_concrete(current) and not field_values_equivalent(field, current, value):
            if allow_expansion_identity_replace and field in {"source name", "assay name"}:
                row[field] = value
                edges.append({
                    "field": field,
                    "old": current,
                    "new": value,
                    "source_path": rec.get("source_path", ""),
                    "source_sha256": rec.get("source_sha256", ""),
                    "explicit_multiplex_identity_split": "true",
                })
                continue
            if (
                allow_expansion_identity_replace
                and field == "comment[label]"
                and generic_isobaric_label(current)
                and is_concrete(value)
            ):
                row[field] = value
                edges.append({
                    "field": field,
                    "old": current,
                    "new": value,
                    "source_path": rec.get("source_path", ""),
                    "source_sha256": rec.get("source_sha256", ""),
                    "explicit_multiplex_label_specialization": "true",
                })
                continue
            if not safe_composite_narrowing(field, current, value):
                return base, [], f"concrete_conflict:{field}:{current}!={value}"
            row[field] = value
            edges.append({
                "field": field,
                "old": current,
                "new": value,
                "source_path": rec.get("source_path", ""),
                "source_sha256": rec.get("source_sha256", ""),
                "narrowed_composite": "true",
            })
        elif not is_concrete(current):
            row[field] = value
            edges.append({
                "field": field,
                "old": current,
                "new": value,
                "source_path": rec.get("source_path", ""),
                "source_sha256": rec.get("source_sha256", ""),
            })
    return row, edges, ""


def resolve(candidate: Path, output: Path, report: Path, roots: list[Path], accession: str = "") -> dict[str, Any]:
    with candidate.open(newline="", encoding="utf-8-sig", errors="replace") as fh:
        reader = csv.DictReader(fh, delimiter="\t")
        headers = list(reader.fieldnames or [])
        source_rows = [dict(row) for row in reader]
    if "comment[data file]" not in headers:
        raise ValueError("candidate has no comment[data file] column")

    records = collect_records(roots, accession)
    by_raw: dict[str, list[dict[str, str]]] = defaultdict(list)
    for rec in records:
        by_raw[norm_file(rec.get("raw_file", ""))].append(rec)

    # A resolver may add a recognized SDRF column only when structured evidence
    # contains at least one concrete row-scoped value for that field.  Empty/all-
    # placeholder shape-only columns are never added.  Rows without exact evidence
    # remain blank and are caught by the immediate validator gate.
    added_columns: list[str] = []
    for field in FIELD_ALIASES:
        if field in headers:
            continue
        if any(row_specific_value(field, rec.get(field, "")) for rec in records):
            headers.append(field)
            added_columns.append(field)

    candidate_by_raw: dict[str, list[dict[str, str]]] = defaultdict(list)
    for row in source_rows:
        candidate_by_raw[norm_file(row.get("comment[data file]", ""))].append(row)

    output_rows: list[dict[str, str]] = []
    applied: list[dict[str, Any]] = []
    conflicts: list[dict[str, Any]] = []
    expansions: list[dict[str, Any]] = []

    for raw_key, group in candidate_by_raw.items():
        explicit_records = dedupe_records(by_raw.get(raw_key, []))
        expansion_records = multiplex_expansion_records(explicit_records)
        # Safe explicit multiplex expansion only for one-row-per-RAW single-cell
        # candidates and explicit reporter-level evidence.  Generic chemistry/context
        # records remain available to the ordinary mapping path below.
        if len(group) == 1 and can_expand(group[0], expansion_records, explicit_records):
            expanded_rows = []
            expanded_edges: list[dict[str, Any]] = []
            ok = True
            ordered_records = sorted(
                expansion_records, key=lambda r: norm_text(r.get("comment[label]", ""))
            )
            for rec in ordered_records:
                new_row, edges, err = apply_record(
                    group[0], rec, headers, allow_expansion_identity_replace=True
                )
                if err:
                    ok = False
                    conflicts.append({"data_file": group[0].get("comment[data file]", ""), "status": "multiplex_expansion_conflict", "detail": err, "source_path": rec.get("source_path", "")})
                    break

                corroboration = exact_reporter_corroboration_records(rec, explicit_records)
                new_row, reporter_edges = apply_exact_reporter_specializations(
                    new_row, corroboration, headers
                )
                edges.extend(reporter_edges)

                expanded_rows.append(new_row)
                expanded_edges.extend(edges)
            if ok and len(expanded_rows) == len(expansion_records):
                # When the candidate already establishes single-cell semantics and
                # the structured bundle supplies a unique explicit source/well
                # identity, that exact identity is also a safe cell identifier.
                # Do not perform this projection for bulk/QC/unknown rows.
                sample_type_field = "characteristics[sample type]"
                cell_id_field = "characteristics[cell identifier]"
                if cell_id_field in headers:
                    for expanded, rec in zip(expanded_rows, ordered_records):
                        if norm_text(expanded.get(sample_type_field, "")) != "single cell":
                            continue
                        if is_concrete(expanded.get(cell_id_field, "")):
                            continue
                        source_identity = rec.get("source name", "")
                        if not is_concrete(source_identity):
                            continue
                        expanded[cell_id_field] = source_identity
                        expanded_edges.append({
                            "field": cell_id_field,
                            "old": "",
                            "new": source_identity,
                            "source_path": rec.get("source_path", ""),
                            "source_sha256": rec.get("source_sha256", ""),
                            "explicit_single_cell_source_identity_projection": "true",
                        })
                output_rows.extend(expanded_rows)
                expansions.append({"data_file": group[0].get("comment[data file]", ""), "rows_before": 1, "rows_after": len(expanded_rows), "labels": [x.get("comment[label]", "") for x in expanded_rows]})
                for edge in expanded_edges:
                    applied.append({"data_file": group[0].get("comment[data file]", ""), **edge, "mode": "explicit_multiplex_expansion"})
                continue

        community_records = community_multiplex_expansion_records(explicit_records)
        if (
            len(group) == 1
            and can_expand_community_row_semantics(
                group[0], community_records, explicit_records
            )
        ):
            ordered_records = sorted(
                community_records,
                key=lambda rec: canonical_reporter_token(rec.get("comment[label]", "")),
            )
            expanded_rows: list[dict[str, str]] = []
            expanded_edges: list[dict[str, Any]] = []
            for rec in ordered_records:
                new_row, edges = apply_community_row_semantics(group[0], rec, headers)
                expanded_rows.append(new_row)
                expanded_edges.extend(edges)

            output_rows.extend(expanded_rows)
            expansions.append({
                "data_file": group[0].get("comment[data file]", ""),
                "rows_before": 1,
                "rows_after": len(expanded_rows),
                "labels": [x.get("comment[label]", "") for x in expanded_rows],
                "projection_mode": "community_full_row_multiplex_projection",
            })
            for edge in expanded_edges:
                applied.append({
                    "data_file": group[0].get("comment[data file]", ""),
                    **edge,
                    "mode": "community_full_row_multiplex_projection",
                })
            continue

        for row in group:
            matches = mapping_candidates(row, by_raw)
            updated = dict(row)
            for field in headers:
                if field == "comment[data file]":
                    continue
                current = updated.get(field, "")
                value, source = unique_value(matches, field)
                if not value or source is None:
                    continue
                if is_concrete(current):
                    if field_values_equivalent(field, current, value):
                        continue
                    if not safe_composite_narrowing(field, current, value):
                        continue
                    mode = "exact_structured_composite_narrowing"
                else:
                    mode = "exact_structured_mapping"
                updated[field] = value
                applied.append({
                    "data_file": row.get("comment[data file]", ""),
                    "field": field,
                    "old": current,
                    "new": value,
                    "source_path": source.get("source_path", ""),
                    "source_sha256": source.get("source_sha256", ""),
                    "mode": mode,
                })
            output_rows.append(updated)

    # Preserve original row order across RAW groups as much as possible by rebuilding using
    # first appearance order rather than sorted keys.
    if len(candidate_by_raw) > 1:
        rebuilt: list[dict[str, str]] = []
        grouped_out: dict[str, list[dict[str, str]]] = defaultdict(list)
        for row in output_rows:
            grouped_out[norm_file(row.get("comment[data file]", ""))].append(row)
        seen: set[str] = set()
        for row in source_rows:
            key = norm_file(row.get("comment[data file]", ""))
            if key in seen:
                continue
            seen.add(key)
            rebuilt.extend(grouped_out.get(key, []))
        output_rows = rebuilt

    output.parent.mkdir(parents=True, exist_ok=True)
    substantive_change = bool(applied or expansions)
    if substantive_change:
        with output.open("w", newline="", encoding="utf-8") as fh:
            writer = csv.DictWriter(fh, fieldnames=headers, delimiter="\t", lineterminator="\n", extrasaction="ignore")
            writer.writeheader()
            writer.writerows(output_rows)
    else:
        # Do not turn formatting/newline/BOM differences into false scientific
        # progress.  With no accepted mapping edge and no explicit expansion the
        # resolver must preserve the candidate byte-for-byte.
        shutil.copy2(candidate, output)
        added_columns = []

    changed = substantive_change and sha256_file(candidate) != sha256_file(output)
    result = {
        "schema_version": SCHEMA_VERSION,
        "status": "changed" if changed else "unchanged",
        "changed": changed,
        "input": str(candidate),
        "output": str(output),
        "input_sha256": sha256_file(candidate),
        "output_sha256": sha256_file(output),
        "structured_records": len(records),
        "added_columns": added_columns,
        "applied_edges": applied,
        "applied_edge_count": len(applied),
        "multiplex_expansions": expansions,
        "multiplex_expansion_count": len(expansions),
        "conflicts": conflicts,
        "evidence_roots": [str(x) for x in roots],
        "safety": {
            "row_order_inference": False,
            "filename_semantic_inference": False,
            "concrete_value_overwrite": False,
            "explicit_multiplex_source_assay_split_only": True,
            "project_level_composite_not_row_mapping_evidence": True,
            "explicit_composite_member_narrowing_only": True,
            "structured_explicit_mapping_only": True,
        },
    }
    report.parent.mkdir(parents=True, exist_ok=True)
    report.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    return result


def self_test() -> None:
    import tempfile
    with tempfile.TemporaryDirectory() as td:
        root = Path(td)
        src = root / "candidate.tsv"
        evidence = root / "mapping.tsv"
        out = root / "out.tsv"
        rep = root / "report.json"
        src.write_text(
            "source name\tcharacteristics[cell identifier]\tcharacteristics[biological replicate]\tcomment[data file]\tcomment[label]\n"
            "S1\tnot available\tnot available\ta.raw\tlabel free sample\n",
            encoding="utf-8",
        )
        evidence.write_text(
            "raw_file\tcell_identifier\tbiological_replicate\n"
            "a.raw\tcell-001\t1\n",
            encoding="utf-8",
        )
        result = resolve(src, out, rep, [evidence])
        assert result["changed"] and result["applied_edge_count"] == 2
        assert "cell-001" in out.read_text()

        # Conflicting values remain unresolved.
        evidence.write_text(
            "raw_file\tcell_identifier\n"
            "a.raw\tcell-001\n"
            "a.raw\tcell-002\n",
            encoding="utf-8",
        )
        result = resolve(src, out, rep, [evidence])
        text = out.read_text()
        assert "cell-001" not in text and "cell-002" not in text

        # Exact structured evidence may narrow a project-level composite value only to
        # one member already explicitly present in that composite.
        src_comp = root / "candidate_composite.tsv"
        src_comp.write_text(
            "source name\tcharacteristics[cell line]\tcomment[data file]\tcomment[label]\n"
            "S1\tHeLa; K562\tc.raw\tlabel free sample\n", encoding="utf-8"
        )
        evidence.write_text(
            "raw_file\tcell_line\n"
            "c.raw\tK562\n", encoding="utf-8"
        )
        result = resolve(src_comp, out, rep, [evidence])
        assert result["changed"]
        assert "\tK562\t" in out.read_text()
        assert any(x["mode"] == "exact_structured_composite_narrowing" for x in result["applied_edges"])

        # Explicit multiplex records may expand one RAW only when reporter labels and
        # biological identities are both explicitly present.
        src2 = root / "candidate2.tsv"
        src2.write_text(
            "source name\tcharacteristics[sample type]\tcharacteristics[cell identifier]\tcomment[data file]\tcomment[label]\n"
            "not available\tsingle cell\tnot available\tm.raw\tnot available\n",
            encoding="utf-8",
        )
        evidence.write_text(
            "raw_file\treporter_channel\tcell_identifier\tsource_name\tsample_type\n"
            "m.raw\tTMT126\tcell-A\tcell-A\tsingle cell\n"
            "m.raw\tTMT127N\tcell-B\tcell-B\tsingle cell\n",
            encoding="utf-8",
        )
        result = resolve(src2, out, rep, [evidence])
        assert result["multiplex_expansion_count"] == 1
        with out.open(newline="") as fh:
            rows = list(csv.DictReader(fh, delimiter="\t"))
        assert len(rows) == 2 and {x["characteristics[cell identifier]"] for x in rows} == {"cell-A", "cell-B"}

        # Recognized missing columns may be added only when explicit structured
        # evidence supplies a concrete value.
        src4 = root / "missing_column.tsv"
        ev4 = root / "missing_column_evidence.tsv"
        out4 = root / "missing_column_out.tsv"
        rep4 = root / "missing_column_report.json"
        src4.write_text("source name\tcomment[data file]\nS1\ta.raw\n")
        ev4.write_text("raw_file\tcell identifier\na.raw\tcell-1\n")
        r4 = resolve(src4, out4, rep4, [ev4], "")
        assert r4["changed"] is True
        assert "characteristics[cell identifier]" in r4["added_columns"]
        assert "cell-1" in out4.read_text()

        # Explicit multiplex expansion may replace the pre-expansion technical
        # source identity with source-backed channel identities.
        src5 = root / "multiplex_source.tsv"
        ev5 = root / "multiplex_source_evidence.tsv"
        out5 = root / "multiplex_source_out.tsv"
        rep5 = root / "multiplex_source_report.json"
        src5.write_text("source name\tcharacteristics[sample type]\tcomment[data file]\nrun_0001\tsingle cell\tm.raw\n")
        ev5.write_text(
            "raw_file\tlabel\tsource name\tcell identifier\tsample type\n"
            "m.raw\tTMT126\tcell-A\tA\tsingle cell\n"
            "m.raw\tTMT127N\tcell-B\tB\tsingle cell\n"
        )
        r5 = resolve(src5, out5, rep5, [ev5], "")
        assert r5["multiplex_expansion_count"] == 1
        rows5 = list(csv.DictReader(out5.open(), delimiter="\t"))
        assert {x["source name"] for x in rows5} == {"cell-A", "cell-B"}

        # A project-level generic isobaric chemistry label is not one reporter
        # identity. Exact structured channel evidence may safely specialize it
        # during multiplex expansion, while specific concrete labels remain
        # protected from overwrite.
        src5b = root / "multiplex_generic_label.tsv"
        ev5b = root / "multiplex_generic_label_evidence.tsv"
        out5b = root / "multiplex_generic_label_out.tsv"
        rep5b = root / "multiplex_generic_label_report.json"
        src5b.write_text(
            "source name\tcharacteristics[sample type]\tcharacteristics[cell identifier]\tcomment[data file]\tcomment[label]\n"
            "run_0001\tsingle cell\tnot available\tm.raw\tTMTpro\n"
        )
        ev5b.write_text(
            "raw_file\treporter_channel\tsource_name\tsample_type\n"
            "m.raw\tTMT127N\tcell-A\tsingle cell\n"
            "m.raw\tTMT128N\tcell-B\tsingle cell\n"
        )
        r5b = resolve(src5b, out5b, rep5b, [ev5b], "")
        assert r5b["multiplex_expansion_count"] == 1
        rows5b = list(csv.DictReader(out5b.open(), delimiter="\t"))
        assert {x["comment[label]"] for x in rows5b} == {"TMT127N", "TMT128N"}
        assert {x["characteristics[cell identifier]"] for x in rows5b} == {"cell-A", "cell-B"}
        assert any(
            x.get("explicit_multiplex_label_specialization") == "true"
            for x in r5b["applied_edges"]
        )

        src5c = root / "multiplex_specific_label.tsv"
        out5c = root / "multiplex_specific_label_out.tsv"
        rep5c = root / "multiplex_specific_label_report.json"
        src5c.write_text(
            "source name\tcomment[data file]\tcomment[label]\n"
            "run_0001\tm.raw\tTMT127N\n"
        )
        r5c = resolve(src5c, out5c, rep5c, [ev5b], "")
        assert r5c["multiplex_expansion_count"] == 0
        assert out5c.read_bytes() == src5c.read_bytes()

        # Composite project-level identity must not be treated as row-scoped
        # structured mapping evidence.
        src6 = root / "composite.tsv"
        ev6 = root / "composite_evidence.tsv"
        out6 = root / "composite_out.tsv"
        rep6 = root / "composite_report.json"
        src6.write_text("source name\tcharacteristics[cell line]\tcomment[data file]\nS1\tnot applicable\tc.raw\n")
        ev6.write_text("raw_file\tcell line\nc.raw\tHeLa; Jurkat\n")
        r6 = resolve(src6, out6, rep6, [ev6], "")
        assert r6["applied_edge_count"] == 0
        assert "HeLa; Jurkat" not in out6.read_text()
        assert out6.read_bytes() == src6.read_bytes()

        # Generalized graph join rows from structured SQLite evidence preserve source column names
        # as field=value assertions.  The resolver may project them only through its normal alias and
        # uniqueness rules; high-level join status alone is never treated as a value.
        src8 = root / "join_bridge.tsv"
        ev8 = root / "join_evidence.tsv"
        out8 = root / "join_bridge_out.tsv"
        rep8 = root / "join_bridge_report.json"
        src8.write_text(
            "source name\tcomment[data file]\tcomment[label]\n"
            "not available\tm.raw\tnot available\n"
        )
        ev8.write_text(
            "accession\trepository_raw\tjoin_confidence\tevidence_text\n"
            "PXD900001\tm.raw\thigh\tRawFile=m.raw | SampleName=cell-A | ChannelName=TMT126\n"
        )
        r8 = resolve(src8, out8, rep8, [ev8], "PXD900001")
        assert r8["changed"] is True
        rows8 = list(csv.DictReader(out8.open(), delimiter="\t"))
        assert rows8[0]["source name"] == "cell-A"
        assert rows8[0]["comment[label]"] == "TMT126"

        noev = root / "noev.tsv"; noev_out = root / "noev_out.tsv"; noev_rep = root / "noev.json"
        noev.write_bytes(b"source name\tcomment[data file]\r\nS1\ta.raw\r\n")
        r7 = resolve(noev, noev_out, noev_rep, [], "")
        assert r7["changed"] is False
        assert noev_out.read_bytes() == noev.read_bytes()

    print("sdrf_structured_mapping_resolver self-test: PASS")


def parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--self-test", action="store_true")
    p.add_argument("--candidate", type=Path)
    p.add_argument("--output", type=Path)
    p.add_argument("--report", type=Path)
    p.add_argument("--evidence-root", type=Path, action="append", default=[])
    p.add_argument("--accession", default="")
    return p


def main() -> int:
    args = parser().parse_args()
    if args.self_test:
        self_test()
        return 0
    if args.candidate is None or args.output is None or args.report is None:
        raise SystemExit("--candidate, --output and --report are required")
    result = resolve(args.candidate, args.output, args.report, args.evidence_root, args.accession)
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
