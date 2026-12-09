#!/usr/bin/env python3
"""Read the searched modifications from MaxQuant files that depositors upload.

For each accession, this tool looks in the PRIDE file list for MaxQuant
parameter files: ``mqpar*.xml`` and ``summary.txt``. It
also looks inside ZIP archives of the project (for example ``txt.zip``) and
reads only the matching members, through HTTP range requests. The files are
stored in ``<annotations-dir>/<PXD>/sources/search_*`` and recorded in
``sources/search_manifest.tsv``.

Then it writes ``<PXD>.search_params.row_metadata.tsv`` (the columns of
``extract_depositor_row_metadata.py``) with the fields ``search_modifications``
and ``fraction_identifier`` for each data file. The modification value is the
list of SDRF modification terms, joined with `` | ``, for example
``NT=Carbamidomethyl;AC=UNIMOD:4;TA=C;MT=Fixed | NT=Oxidation;AC=UNIMOD:35;TA=M;MT=Variable``.

Sources, in order of use for one data file:

* ``mqpar.xml``: the parameter group of the raw file (``filePaths`` and
  ``paramGroupIndices``), fixed and variable modifications. Also the
  fraction number of the raw file (``fractions``), see
  ``parse_mqpar_fractions``.
* ``summary.txt``: the ``Fixed modifications`` and ``Variable modifications``
  columns of the raw file row. Older MaxQuant versions write no ``Fixed
  modifications`` column, and many versions leave it empty although the
  search had fixed modifications; these rows give no value.

When the parameter files name no data file of the project, and all files of
the project give the same set, that set applies to every data file. SILAC
labels (``labelMods``) and isobaric labels are not modifications here: the
SDRF gives them in ``comment[label]``. A name without a Unimod term gives no
value for the file (fail closed).

Example:
  tools/fetch_search_parameters.py --snapshot data/snapshot \\
      --accessions-file accessions.txt --annotations-dir work/annotations
"""

from __future__ import annotations

import argparse
import csv
import io
import json
import re
import struct
import sys
import xml.etree.ElementTree as ET
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import fetch_depositor_sources as depositor  # noqa: E402
import list_archive_members as archives  # noqa: E402
import extract_depositor_row_metadata as rows_tool  # noqa: E402

UNIMOD_JSON = Path(__file__).resolve().parents[1] / "crates/pride-scp-sdrf/templates/unimod.json"
PARAM_FILE = re.compile(r"(?i)(?:^|/)([^/]*mqpar[^/]*\.xml|summary\.txt)$")
DATA_EXT = re.compile(r"(?i)\.(raw|wiff2?|d|mzml|mzxml)$")
FIELD = "search_modifications"
FRACTION_FIELD = "fraction_identifier"
# MaxQuant names that differ from the Unimod name.
ALIASES = {"deamidation": "Deamidated", "glygly": "GG"}
# Isobaric and SILAC label names. The SDRF gives labels in comment[label].
LABEL_NAME = re.compile(r"(?i)^(tmt|itraq|label:|dimeth(?:lys|nter)\d|lys\d|arg\d)")
# Sites of modifications whose MaxQuant name has no site in parentheses.
DEFAULT_SITES = {
    "Gln->pyro-Glu": ("Q", "Any N-term"),
    "Glu->pyro-Glu": ("E", "Any N-term"),
    "Met-loss": ("M", "Protein N-term"),
    "Met-loss+Acetyl": ("M", "Protein N-term"),
}


def unimod_table() -> dict[str, tuple[str, str]]:
    """Lowercase name or exact synonym -> (accession, name)."""
    data = json.loads(UNIMOD_JSON.read_text(encoding="utf-8"))
    table: dict[str, tuple[str, str]] = {}
    for term in data["terms"]:
        table[term["name"].lower()] = (term["accession"], term["name"])
    for term in data["terms"]:
        for syn in term.get("synonyms", []):
            table.setdefault(syn.lower(), (term["accession"], term["name"]))
    return table


def sdrf_term(raw: str, fixed: bool, unimod: dict[str, tuple[str, str]]) -> str | None:
    """SDRF term for a MaxQuant modification name (``Oxidation (M)``,
    ``Acetyl (Protein N-term)``, ``Phospho (STY)``), or None."""
    m = re.fullmatch(r"\s*(.+?)\s*(?:\(([^()]*)\))?\s*", raw)
    if not m:
        return None
    base, site = m.group(1), (m.group(2) or "").strip()
    found = unimod.get(ALIASES.get(base.lower(), base).lower())
    if not found:
        return None
    accession, name = found
    targets, position = "", None
    if site:
        pos = re.fullmatch(r"(?i)(protein|any)?\s*([nc])-term(?:\s+([A-Z]))?", site)
        if pos:
            position = f"{(pos.group(1) or 'Any').title()} {pos.group(2).upper()}-term"
            targets = pos.group(3) or ""
        elif re.fullmatch(r"[A-Z]+", site):
            targets = ",".join(site)
        else:
            return None
    elif name in DEFAULT_SITES:
        targets, position = DEFAULT_SITES[name]
    term = f"NT={name};AC={accession}"
    if targets:
        term += f";TA={targets}"
    if position:
        term += f";PP={position}"
    return term + (";MT=Fixed" if fixed else ";MT=Variable")


def modification_set(fixed: list[str], variable: list[str], unimod) -> str | None:
    """Joined SDRF terms, or None when a name has no term. Fixed terms come
    first, each type in sorted order, so that one set gives one string.
    Label names are left out."""
    terms: set[tuple[bool, str]] = set()
    for names, is_fixed in ((fixed, True), (variable, False)):
        for raw in names:
            if LABEL_NAME.match(raw.strip()):
                continue
            term = sdrf_term(raw, is_fixed, unimod)
            if term is None:
                return None
            terms.add((not is_fixed, term))
    return " | ".join(term for _, term in sorted(terms)) if terms else None


def split_names(value: str) -> list[str]:
    return [v.strip() for v in value.split(";") if v.strip()]


def strings(el) -> list[str]:
    return [s.text.strip() for s in (el.findall("string") if el is not None else []) if s.text and s.text.strip()]


def mqpar_root(text: str):
    try:
        return ET.fromstring(text)
    except ET.ParseError:
        return None


def mqpar_files(root) -> list[str]:
    return [re.split(r"[\\/]", s)[-1] for s in strings(root.find("filePaths"))]


def parse_mqpar(text: str, unimod) -> dict[str, str | None]:
    """Raw file stem (lowercase) -> joined terms of its parameter group."""
    root = mqpar_root(text)
    if root is None:
        return {}
    files = mqpar_files(root)
    indices = [int(i.text) for i in root.findall("paramGroupIndices/int") if (i.text or "").strip().isdigit()]
    if len(indices) != len(files):
        indices = [0] * len(files)
    groups = root.findall("parameterGroups/parameterGroup") or [root]
    fixed_top = strings(root.find("fixedModifications"))
    sets = []
    for group in groups:
        fixed = strings(group.find("fixedModifications")) or fixed_top
        sets.append(modification_set(fixed, strings(group.find("variableModifications")), unimod))
    return {
        DATA_EXT.sub("", f).lower(): sets[i]
        for f, i in zip(files, indices)
        if i < len(sets)
    }


def name_numbers(stem: str) -> set[str]:
    """Numbers of the file name tokens (``f03`` and ``scx3`` give ``3``)."""
    return {
        m.group(1).lstrip("0") or "0"
        for t in re.split(r"[_\-. ]+", stem)
        if (m := re.fullmatch(r"[a-z]*(\d+)", t.lower()))
    }


def parse_mqpar_fractions(text: str) -> dict[str, str]:
    """Raw file stem (lowercase) -> fraction number from mqpar.xml.

    Only files with an experiment name give a value. Without an experiment
    the depositor did not set up the experimental design, and the fraction is
    the MaxQuant default. ``named_fraction`` then selects the values that
    the agent can use.
    """
    root = mqpar_root(text)
    if root is None:
        return {}
    files = mqpar_files(root)
    fractions = [(el.text or "").strip() for el in root.findall("fractions/short")]
    experiments = [(el.text or "").strip() for el in root.findall("experiments/string")]
    if not (len(files) == len(fractions) == len(experiments)):
        return {}
    return {
        DATA_EXT.sub("", f).lower(): str(int(fraction))
        for f, fraction, experiment in zip(files, fractions, experiments)
        if experiment and fraction.isdigit()
    }


def named_fraction(data_file: str, fraction: str) -> bool:
    """True when the mqpar.xml fraction of a data file is a fraction number.

    MaxQuant writes 32767 for "no fraction". The file name must also contain
    the number as a token (``F3``, ``SCX3``, ``R03``): depositors also use
    MaxQuant fractions only to control match between runs, and these numbers
    are not in the file names.

    On the manually curated SDRFs of sdrf-annotated-datasets, the value is the
    curated fraction in 0.60 (5936/9900 files, even accessions) and 0.41
    (4356/10636, odd) of the files. In 0.93 and 0.91 of the other files, the
    curated SDRF gives fraction 1 for every file of the project. The agent
    uses the value only for a cell without a value.
    """
    stem = DATA_EXT.sub("", Path(data_file).name)
    return 0 < int(fraction) < 32767 and fraction in name_numbers(stem)


def parse_summary(text: str, unimod) -> dict[str, str | None]:
    """Raw file (lowercase) -> joined terms, from MaxQuant summary.txt."""
    reader = csv.DictReader(io.StringIO(text), delimiter="\t")
    out: dict[str, str | None] = {}
    if not reader.fieldnames or not {"Raw file", "Fixed modifications", "Variable modifications"} <= set(reader.fieldnames):
        return out
    for row in reader:
        raw = (row.get("Raw file") or "").strip()
        if not raw or raw.lower() == "total":
            continue
        fixed = split_names(row.get("Fixed modifications") or "")
        # Many MaxQuant versions leave this column empty although the search
        # had fixed modifications (they are in mqpar.xml): no value.
        if not fixed:
            out[raw.lower()] = None
            continue
        out[raw.lower()] = modification_set(
            fixed,
            split_names(row.get("Variable modifications") or ""),
            unimod,
        )
    return out


def zip_members(url: str, size: int, limit: int) -> list[tuple[str, int, int, int]]:
    """(name, method, compressed size, local header offset) of the parameter
    file members, from the central directory."""
    found = archives.central_directory(url, size)
    if found is None:
        return []
    cd = found[0]
    out, p = [], 0
    while p + 46 <= len(cd) and cd[p:p + 4] == b"PK\x01\x02":
        method = struct.unpack("<H", cd[p + 10:p + 12])[0]
        csize, usize = struct.unpack("<II", cd[p + 20:p + 28])
        nlen, elen, clen = struct.unpack("<HHH", cd[p + 28:p + 34])
        offset = struct.unpack("<I", cd[p + 42:p + 46])[0]
        name = cd[p + 46:p + 46 + nlen].decode("utf-8", "replace")
        extra = cd[p + 46 + nlen:p + 46 + nlen + elen]
        if 0xFFFFFFFF in (csize, usize, offset):
            # ZIP64 sizes and offset, in this order, for the fields that overflow.
            q = 0
            while q + 4 <= len(extra):
                tag, length = struct.unpack("<HH", extra[q:q + 4])
                if tag == 1:
                    vals = list(struct.unpack(f"<{length // 8}Q", extra[q + 4:q + 4 + length - length % 8]))
                    if usize == 0xFFFFFFFF and vals:
                        usize = vals.pop(0)
                    if csize == 0xFFFFFFFF and vals:
                        csize = vals.pop(0)
                    if offset == 0xFFFFFFFF and vals:
                        offset = vals.pop(0)
                q += 4 + length
        # A deflated text file is smaller than the limit; a member whose data
        # is outside the archive is damaged.
        in_range = csize <= limit and offset + csize <= size
        if PARAM_FILE.search(name) and usize <= limit and in_range and method in (0, 8):
            out.append((name, method, csize, offset))
        p += 46 + nlen + elen + clen
    return out


def read_member(url: str, method: int, csize: int, offset: int, limit: int) -> bytes:
    """Member data. The central directory size can be wrong, so the limit
    also applies to the decompressed data."""
    header = archives.fetch(url, offset, 30)
    if header[:4] != b"PK\x03\x04":
        raise ValueError("no local file header")
    nlen, elen = struct.unpack("<HH", header[26:30])
    data = archives.fetch(url, offset + 30 + nlen + elen, csize)
    out = data if method == 0 else zlib.decompressobj(-15).decompress(data, limit + 1)
    if len(out) > limit:
        raise ValueError("member is larger than the limit")
    return out


def file_url(item: dict) -> str:
    urls = [loc.get("value", "") for loc in item.get("publicFileLocations", [])]
    url = next((u for u in urls if u.startswith("ftp://")), "") or next(iter(urls), "")
    return depositor.http_url(url).replace(" ", "%20")


def fetch_accession(accession: str, snapshot: Path, root: Path, args: argparse.Namespace) -> dict:
    files_path = snapshot / "files" / f"{accession}.json"
    items = json.loads(files_path.read_text())
    src_dir = root / accession / "sources"
    manifest_path = src_dir / "search_manifest.tsv"
    limit = args.max_member_mb << 20
    if not (args.reuse and manifest_path.exists()):
        src_dir.mkdir(parents=True, exist_ok=True)
        manifest = []
        zips = 0
        for item in items:
            name = str(item.get("fileName", ""))
            size = int(item.get("fileSizeBytes") or 0)
            url = file_url(item)
            if not url:
                continue
            if PARAM_FILE.search(name) and size <= limit:
                body, status = depositor.download(url, limit)
                local = src_dir / f"search_{depositor.safe_name(name)}"
                if body is not None:
                    local.write_bytes(body)
                manifest.append({"url": url, "member": "", "file": local.name if body else "", "status": status})
            elif name.lower().endswith(".zip") and zips < args.max_zips:
                zips += 1
                try:
                    members = zip_members(url, size or archives.remote_size(url), limit)
                except Exception as err:  # recorded, not fatal
                    manifest.append({"url": url, "member": "", "file": "", "status": f"error:{type(err).__name__}:{err}"})
                    continue
                # The index makes the local name unique; the base name of the
                # member stays at the end, so that its suffix gives the kind.
                for index, (mname, method, csize, offset) in enumerate(members):
                    local = src_dir / (
                        f"search_{depositor.safe_name(Path(name).stem)[:60]}__{zips}_{index}__"
                        f"{depositor.safe_name(mname.rsplit('/', 1)[-1])}"
                    )
                    try:
                        local.write_bytes(read_member(url, method, csize, offset, limit))
                        status = "ok"
                    except Exception as err:
                        status = f"error:{type(err).__name__}:{err}"
                    manifest.append({"url": url, "member": mname, "file": local.name if status == "ok" else "", "status": status})
        with manifest_path.open("w", newline="", encoding="utf-8") as handle:
            writer = csv.DictWriter(handle, fieldnames=["url", "member", "file", "status"], delimiter="\t", lineterminator="\n")
            writer.writeheader()
            writer.writerows(manifest)
    return extract_accession(accession, files_path, root / accession)


def manifest_sources(src_dir: Path) -> list[Path]:
    """Files that the last download wrote (status ``ok`` in
    ``search_manifest.tsv``). Files of an earlier download are not read."""
    manifest = src_dir / "search_manifest.tsv"
    if not manifest.exists():
        return []
    with manifest.open(newline="", encoding="utf-8") as handle:
        names = {r["file"] for r in csv.DictReader(handle, delimiter="\t") if r.get("status") == "ok" and r.get("file")}
    return [src_dir / n for n in sorted(names) if (src_dir / n).is_file()]


def extract_accession(accession: str, files_path: Path, acc_dir: Path) -> dict:
    unimod = unimod_table()
    known = rows_tool.inventory(files_path)
    for member in depositor.archive_member_names(acc_dir):
        known.setdefault(member.lower(), member)
    by_stem: dict[str, list[str]] = {}
    for name in known.values():
        if DATA_EXT.search(name):
            by_stem.setdefault(DATA_EXT.sub("", Path(name).name).lower(), []).append(name)
    # Per source kind (0: mqpar.xml, 1: summary.txt): data file -> {value: source}.
    by_kind: list[dict[str, dict[str, str]]] = [{}, {}]
    fractions: dict[str, dict[str, str]] = {}
    all_sets: set[str | None] = set()
    for path in manifest_sources(acc_dir / "sources"):
        text = path.read_text(encoding="utf-8", errors="replace")
        lower = path.name.lower()
        if lower.endswith(".xml"):
            kind, per_file = 0, parse_mqpar(text, unimod)
            for stem, value in parse_mqpar_fractions(text).items():
                for data_file in by_stem.get(stem, []):
                    fractions.setdefault(data_file, {})[value] = path.name
        elif lower.endswith("summary.txt"):
            kind, per_file = 1, parse_summary(text, unimod)
        else:
            continue
        all_sets.update(per_file.values())
        for stem, value in per_file.items():
            for data_file in by_stem.get(stem, []):
                by_kind[kind].setdefault(data_file, {})[value or ""] = path.name
    # mqpar.xml has priority: it has the fixed modifications of each group.
    values = {**by_kind[1], **by_kind[0]}
    if not values and len(all_sets) == 1 and None not in all_sets:
        only = next(iter(all_sets))
        for names in by_stem.values():
            for data_file in names:
                values[data_file] = {only: "all parameter files of the project"}
    rows = []
    # The file name check comes after the conflict check: two mqpar.xml files
    # that give different fractions for one data file give no value.
    fractions = {
        data_file: found
        for data_file, found in fractions.items()
        if len(found) == 1 and named_fraction(data_file, next(iter(found)))
    }
    for field, per_file in ((FIELD, values), (FRACTION_FIELD, fractions)):
        for data_file, found in sorted(per_file.items()):
            if len(found) != 1 or "" in found:
                continue  # conflicting values, or a name without a Unimod term
            value, source = next(iter(found.items()))
            rows.append({
                "accession": accession, "data_file": data_file, "field": field, "value": value,
                "source_file": source, "source_sheet": "", "source_row": "", "range_end": "", "archive_file": "",
            })
    out = acc_dir / f"{accession}.search_params.row_metadata.tsv"
    if rows:
        with out.open("w", newline="", encoding="utf-8") as handle:
            writer = csv.DictWriter(handle, fieldnames=rows_tool.FIELDS, delimiter="\t", lineterminator="\n")
            writer.writeheader()
            writer.writerows(rows)
    elif out.exists():
        out.unlink()
    return {
        "accession": accession,
        "row_values": sum(r["field"] == FIELD for r in rows),
        "fraction_values": sum(r["field"] == FRACTION_FIELD for r in rows),
        "sets": len(all_sets),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--snapshot", required=True, type=Path)
    parser.add_argument("--accessions-file", required=True, type=Path)
    parser.add_argument("--annotations-dir", required=True, type=Path)
    parser.add_argument("--max-member-mb", type=int, default=5, help="largest parameter file to read")
    parser.add_argument("--max-zips", type=int, default=30, help="ZIP archives to look into, per accession")
    parser.add_argument("--reuse", action="store_true", help="do not download again when sources/search_manifest.tsv exists")
    args = parser.parse_args()
    accessions = [a.strip().upper() for a in args.accessions_file.read_text().split() if a.strip()]
    for accession in accessions:
        try:
            print(json.dumps(fetch_accession(accession, args.snapshot, args.annotations_dir, args)), flush=True)
        except Exception as err:  # one accession must not stop the batch
            print(json.dumps({"accession": accession, "error": f"{type(err).__name__}: {err}"}), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
