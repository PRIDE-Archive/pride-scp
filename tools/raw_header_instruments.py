#!/usr/bin/env python3
"""Read the instrument of each Thermo RAW file from its file header.

A Thermo RAW file starts with a header that names the instruments of the
acquisition method in UTF-16 text (for example ``LTQ Orbitrap MS`` or
``Q Exactive - Orbitrap MS``), within the first few kilobytes. This tool
reads only the first ``--header-kb`` kilobytes of each RAW file in PRIDE
(HTTP range read, no full download).

It also runs for projects whose PRIDE record lists zero or one instrument, so
a stale or missing model list can still be corroborated from the headers. The
header lists the instruments of the method as entries such as
``Q Exactive HF - Orbitrap MS``. A file gets an instrument when exactly one
entry names a model of the PSI-MS vocabulary (vendored in
``crates/pride-scp-sdrf/templates/ms_instruments.json``, written by
``scripts/vendor_ms_instruments.py``). The comparison ignores case,
punctuation and the words "LTQ" and "Thermo". Otherwise the file gets no
value (fail closed). When a stale project instrument list omits an exact model
name, the tool accepts that model only after it recurs in at least two RAW
headers. The model can be more exact than the PRIDE record (for example
``LTQ Orbitrap XL`` when PRIDE says ``LTQ Orbitrap``).

Output: ``<annotations-dir>/<PXD>/<PXD>.raw_header.row_metadata.tsv`` in the
row metadata format of ``extract_depositor_row_metadata.py`` (field
``instrument``, value ``NT=<name>;AC=<accession>``).

Example:
  tools/raw_header_instruments.py --snapshot data/snapshot \\
      --accessions-file accessions.txt --annotations-dir work/annotations
"""

from __future__ import annotations

import argparse
import csv
import json
import re
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import extract_depositor_row_metadata as rows_tool  # noqa: E402
import list_archive_members as archive_tool  # noqa: E402

THERMO_MAGIC = "Finnigan".encode("utf-16le")
MODELS = Path(__file__).resolve().parents[1] / "crates/pride-scp-sdrf/templates/ms_instruments.json"
# Instrument entries of the method: "LTQ Orbitrap MS", "Q Exactive HF - Orbitrap MS".
MODEL_ENTRY = re.compile(r"^(.+?)(?: - Orbitrap)? MS$")


def header_text(data: bytes) -> str:
    """Printable UTF-16LE strings of a RAW header, one per line, or "" for
    other files."""
    if THERMO_MAGIC not in data[:64]:
        return ""
    return "\n".join(re.findall(r"[ -~]{3,}", data.decode("utf-16le", errors="replace")))


def model_key(name: str) -> str:
    return re.sub(r"[^a-z0-9]", "", re.sub(r"(?i)\b(ltq|thermo(?: scientific)?)\b", "", name).lower())


def psi_ms_models(path: Path = MODELS) -> dict[str, list[tuple[str, str]]]:
    """model_key -> [(PSI-MS name, accession)] of the vendored instrument models."""
    out: dict[str, list[tuple[str, str]]] = {}
    for item in json.loads(path.read_text(encoding="utf-8"))["instruments"]:
        out.setdefault(model_key(item["name"]), []).append((item["name"], item["accession"]))
    return out


def header_instrument(
    text: str,
    instruments: list[str],
    models: dict[str, list[tuple[str, str]]],
    *,
    allow_unlisted_exact_model: bool = False,
) -> str | None:
    """``NT=<name>;AC=<accession>`` of the one instrument model that the
    instrument entries of the header name, or None.

    The PSI-MS term with the same name as a PRIDE instrument of the project
    has priority when two terms have the same key.
    """
    keys = {
        key
        for line in text.splitlines()
        if (m := MODEL_ENTRY.match(line.strip())) and (key := model_key(m.group(1))) in models
    }
    declared = {n.lower() for n in instruments}
    if allow_unlisted_exact_model:
        # Keep exact model names available for the recovery pass even when a
        # header also contains a non-model method entry.
        keys |= {
            key
            for line in text.splitlines()
            if (key := model_key(line.strip())) and key in models
        }
    if not keys:
        # Newer headers (Orbitrap Exploris) have no method entries in the
        # first kilobytes, but a line with the instrument name. Such a line
        # counts only when it is the name of an instrument that PRIDE lists
        # for the project.
        declared_keys = {model_key(n) for n in instruments}
        keys = {model_key(line) for line in text.splitlines()} & declared_keys
    found = set()
    for key in keys:
        terms = models.get(key, [])
        if len(terms) > 1:
            terms = [t for t in terms if t[0].lower() in declared]
        if len(terms) == 1:
            found.add(terms[0])
    if len(found) != 1:
        return None
    name, accession = found.pop()
    return f"NT={name};AC={accession}"


MODEL_TERMS = psi_ms_models()


def raw_files(files: list[dict]) -> list[tuple[str, str]]:
    out: dict[str, tuple[str, str]] = {}
    for f in files:
        name = str(f.get("fileName", ""))
        if not name.lower().endswith(".raw"):
            continue
        urls = [loc.get("value", "") for loc in f.get("publicFileLocations", [])]
        url = next((u for u in urls if u.startswith("ftp://")), "")
        if url:
            out.setdefault(name.casefold(), (name, archive_tool.http_url(url)))
    return list(out.values())


def instruments_for(accession: str, snapshot: Path, root: Path, header_bytes: int, workers: int) -> dict:
    project = json.loads((snapshot / "projects" / f"{accession}.json").read_text())
    instruments = sorted({str(i.get("name", "")).strip() for i in project.get("instruments") or []} - {""})
    out_path = root / accession / f"{accession}.raw_header.row_metadata.tsv"
    files = raw_files(json.loads((snapshot / "files" / f"{accession}.json").read_text()))

    def one(item: tuple[str, str]) -> tuple[str, str | None, str]:
        name, url = item
        try:
            text = header_text(archive_tool.fetch(url, 0, header_bytes))
        except Exception as err:  # a failed read gives no value
            return name, None, f"error:{type(err).__name__}"
        value = header_instrument(text, instruments, MODEL_TERMS)
        if value:
            return name, value, "ok"
        value = header_instrument(
            text,
            instruments,
            MODEL_TERMS,
            allow_unlisted_exact_model=True,
        )
        return name, value, "unlisted" if value else "not_thermo"

    with ThreadPoolExecutor(max_workers=workers) as pool:
        results = list(pool.map(one, files))
    # Parallel reads can fail when the server limits connections. Read the
    # failed files again, one at a time.
    for i, (_, _, status) in enumerate(results):
        if status.startswith("error"):
            results[i] = one(files[i])
    # Corroboration counts distinct RAW files whose header names the model in
    # either recognized format (`Q Exactive HF MS` is `ok`, a bare
    # `Q Exactive HF` line is `unlisted`).
    model_files: dict[str, set[str]] = {}
    for name, value, status in results:
        if value and status in ("ok", "unlisted"):
            model_files.setdefault(value, set()).add(name.casefold())
    declared_keys = {model_key(n) for n in instruments}

    def declared_model(value: str) -> bool:
        # Fast path: the header names the model PRIDE lists. When PRIDE lists
        # fewer than two instruments, any other model needs two RAW headers.
        name = re.match(r"NT=([^;]+);", value)
        return bool(name) and model_key(name.group(1)) in declared_keys

    rows = [
        {
            "accession": accession, "data_file": name, "field": "instrument", "value": value,
            "source_file": name, "source_sheet": "RAW file header", "source_row": "",
            "range_end": "", "archive_file": "",
        }
        for name, value, status in sorted(results)
        if value and (
            (status == "ok" and (len(instruments) >= 2 or declared_model(value)))
            or len(model_files.get(value, set())) >= 2
        )
    ]
    if rows:
        out_path.parent.mkdir(parents=True, exist_ok=True)
        with out_path.open("w", newline="", encoding="utf-8") as handle:
            writer = csv.DictWriter(handle, fieldnames=rows_tool.FIELDS, delimiter="\t", lineterminator="\n")
            writer.writeheader()
            writer.writerows(rows)
    elif out_path.exists():
        out_path.unlink()
    return {
        "accession": accession,
        "instruments": len(instruments),
        "raw_files": len(files),
        "assigned": len(rows),
        "failed": sum(1 for _, _, s in results if s.startswith("error")),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--snapshot", required=True, type=Path)
    parser.add_argument("--accessions-file", required=True, type=Path)
    parser.add_argument("--annotations-dir", required=True, type=Path)
    parser.add_argument("--header-kb", type=int, default=64, help="bytes to read from each RAW file")
    parser.add_argument("--workers", type=int, default=8, help="parallel range reads")
    args = parser.parse_args()
    accessions = [a.strip().upper() for a in args.accessions_file.read_text().split() if a.strip()]
    for accession in accessions:
        try:
            result = instruments_for(
                accession, args.snapshot, args.annotations_dir, args.header_kb << 10, args.workers
            )
        except Exception as err:  # one accession must not stop the batch
            result = {"accession": accession, "error": f"{type(err).__name__}: {err}"}
        print(json.dumps(result), flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
