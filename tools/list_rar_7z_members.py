#!/usr/bin/env python3
"""List acquisition units inside remote RAR and 7z repository archives.

Companion to ``list_archive_members.py`` (ZIP). Archive payloads are never
downloaded: a lazily fetched, block-cached HTTP range reader is handed to
``rarfile`` / ``py7zr``, which only read archive headers (RAR file headers are
interleaved with data and are reached by seeking; the 7z header sits at the end
of the archive). Output uses the same TSV schema as the ZIP lister, so the SDRF
agent loads it unchanged as ``<annotations>/<PXD>/<PXD>.archive_members.tsv``.

Run with:  uv run --with rarfile --with py7zr tools/list_rar_7z_members.py ...
"""

from __future__ import annotations

import argparse
import csv
import io
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from list_archive_members import FIELDS, acquisition_units, fetch, http_url, remote_size  # noqa: E402

BLOCK = 256 * 1024


class HttpRangeFile(io.RawIOBase):
    """Seekable read-only file over HTTP range requests with a block cache."""

    def __init__(self, url: str, size: int):
        self.url, self.size, self.pos = url, size, 0
        self.cache: dict[int, bytes] = {}
        self.requests = 0

    def readable(self) -> bool:
        return True

    def seekable(self) -> bool:
        return True

    def tell(self) -> int:
        return self.pos

    def seek(self, offset: int, whence: int = io.SEEK_SET) -> int:
        base = {io.SEEK_SET: 0, io.SEEK_CUR: self.pos, io.SEEK_END: self.size}[whence]
        self.pos = max(0, base + offset)
        return self.pos

    def _block(self, index: int) -> bytes:
        if index not in self.cache:
            if len(self.cache) > 256:
                self.cache.clear()
            start = index * BLOCK
            self.cache[index] = fetch(self.url, start, min(BLOCK, self.size - start))
            self.requests += 1
        return self.cache[index]

    def read(self, n: int = -1) -> bytes:
        if n is None or n < 0:
            n = self.size - self.pos
        n = min(n, self.size - self.pos)
        out = bytearray()
        while n > 0:
            block = self._block(self.pos // BLOCK)
            off = self.pos % BLOCK
            chunk = block[off:off + n]
            if not chunk:
                break
            out += chunk
            self.pos += len(chunk)
            n -= len(chunk)
        return bytes(out)

    def readinto(self, buffer) -> int:
        data = self.read(len(buffer))
        buffer[: len(data)] = data
        return len(data)


def archive_records(files_json: Path, selected: set[str] | None = None) -> list[tuple[str, str]]:
    data = json.loads(files_json.read_text())
    items = data if isinstance(data, list) else data.get("files") or data.get("_embedded", {}).get("files", [])
    out = []
    # Peak list archives (`andromeda_*.rar` of MaxQuant .apl files) hold no
    # acquisitions when the project has RAW files; RAR headers are spread
    # through the archive, so listing a multi-GB one takes many range reads.
    has_raw = any(
        str((i.get("fileCategory") or {}).get("value", "")).upper() == "RAW"
        and not str(i.get("fileName", "")).lower().endswith((".rar", ".7z", ".zip"))
        for i in items
    )
    for item in items:
        name = str(item.get("fileName", ""))
        if not name.lower().endswith((".rar", ".7z")):
            continue
        category = str((item.get("fileCategory") or {}).get("value", "")).upper()
        if category in {"SEARCH", "RESULT", "FASTA", "SPECTRUM_LIBRARY"}:
            continue
        if category == "PEAK" and has_raw and name not in (selected or set()):
            continue
        urls = [loc.get("value", "") for loc in item.get("publicFileLocations", [])]
        url = next((u for u in urls if u.startswith(("ftp://", "http://", "https://"))), "")
        if url:
            out.append((name, http_url(url)))
    return out


def member_names(archive: str, handle: HttpRangeFile) -> tuple[list[str], str, str]:
    try:
        if archive.lower().endswith(".rar"):
            import rarfile

            with rarfile.RarFile(handle) as rf:
                return [i.filename.replace("\\", "/") for i in rf.infolist()], "true", ""
        import py7zr

        with py7zr.SevenZipFile(handle, mode="r") as zf:
            return [n.replace("\\", "/") for n in zf.getnames()], "true", ""
    except Exception as exc:  # unreadable/encrypted/truncated: never claim completeness
        return [], "false", f"{type(exc).__name__}: {exc}"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--accession", required=True)
    parser.add_argument("--files-json", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--archive", action="append", default=[])
    args = parser.parse_args()

    rows: list[dict[str, str]] = []
    # A host that refuses every range read (persistent HTTP 503 for files the
    # HTTP mirror does not serve yet) would cost the full retry backoff for
    # each of hundreds of archives. After this many consecutive archives that
    # fail on the HTTP status, the rest of the project is skipped.
    unavailable_limit = 3
    unavailable = 0
    for archive, url in archive_records(args.files_json, set(args.archive)):
        if args.archive and archive not in args.archive:
            continue
        if unavailable >= unavailable_limit:
            print(
                f"{args.accession}\t{archive}\tskipped\tstatus=false\tunits=0\trequests=0\thost unavailable for {unavailable} consecutive archives",
                file=sys.stderr,
                flush=True,
            )
            continue
        handle = HttpRangeFile(url, remote_size(url))
        names, status, note = member_names(archive, handle)
        unavailable = unavailable + 1 if status == "false" and "HTTP Error 5" in note else 0
        units = acquisition_units(names)
        method = "rar_headers" if archive.lower().endswith(".rar") else "7z_header"
        print(
            f"{args.accession}\t{archive}\t{method}\tstatus={status}\tunits={len(units)}\trequests={handle.requests}\t{note}",
            file=sys.stderr,
            flush=True,
        )
        for base, path in units:
            rows.append({
                "accession": args.accession,
                "archive_file": archive,
                "member_data_file": base,
                "member_path": path,
                "listing_method": method,
                "listing_complete": status,
            })
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open("w", newline="", encoding="utf-8") as fh:
        writer = csv.DictWriter(fh, fieldnames=FIELDS, delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    return 0


if __name__ == "__main__":
    sys.exit(main())
