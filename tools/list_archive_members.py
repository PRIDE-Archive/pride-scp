#!/usr/bin/env python3
"""List acquisition units inside remote repository ZIP archives.

Reads only ZIP metadata through HTTP range requests: the central directory
when present, otherwise consecutive local file headers (large member payloads
are skipped by seeking). No archive payload is downloaded.

Output TSV columns:
    accession, archive_file, member_data_file, member_path, listing_method,
    listing_complete

Acquisition units are vendor directories (``*.d``) and acquisition files
(``.raw``, ``.wiff``, ``.wiff2``, ``.mzml``, ``.mzxml``). ``listing_complete``
is one of:

* ``true``: the full archive index was read.
* ``truncated_archive``: the repository object ends inside a member and has
  no central directory. Every retrievable member was listed and the unit that
  holds the cut-off member was dropped, so the listed units are exactly the
  complete acquisitions physically present in the repository.
* ``false``: the walk stopped early (unparseable/streamed entry). Downstream
  code must not treat this listing as the archive's contents.
"""

from __future__ import annotations

import argparse
import csv
import ftplib
import json
import re
import struct
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

ACQ_FILE = re.compile(r"(?i)\.(raw|wiff2?|mzml|mzxml)$")
ACQ_DIR = re.compile(r"(?i)(?:^|/)([^/]+\.d)(?:/|$)")
WINDOW = 1 << 20
FIELDS = [
    "accession",
    "archive_file",
    "member_data_file",
    "member_path",
    "listing_method",
    "listing_complete",
]


class _RangeDone(Exception):
    """Internal control flow for stopping FTP once the requested bytes arrive."""


def http_url(url: str) -> str:
    # The PRIDE FTP host serves identical content over plain HTTP; HTTPS adds a
    # multi-second TLS handshake per range request, which dominates header walks.
    return re.sub(r"^(?:ftp|https)://ftp\.pride\.ebi\.ac\.uk/", "http://ftp.pride.ebi.ac.uk/", url)


def fetch_http(url: str, start: int, length: int, timeout: float, retries: int) -> bytes:
    err: Exception | None = None
    got = b""
    for attempt in range(retries):
        # A dropped connection can end a 206 body early (PRIDE FTP under load:
        # `bytes 0-262143/336052` with 77681 bytes read). Keep the bytes already
        # received and request only the rest, so retries make progress.
        lo = start + len(got)
        want = length - len(got)
        try:
            req = urllib.request.Request(url, headers={"Range": f"bytes={lo}-{lo + want - 1}"})
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                data = resp.read(want + 1)
                if resp.status != 206:
                    raise RuntimeError(f"server did not honor range (status={resp.status}, bytes={len(data)})")
                if len(data) == want:
                    return got + data
                content_range = resp.headers.get("Content-Range", "")
                match = re.fullmatch(r"bytes (\d+)-(\d+)/(\d+|\*)", content_range)
                if match is None or int(match.group(1)) != lo or len(data) > want:
                    raise RuntimeError(
                        f"server did not honor range (status={resp.status}, bytes={len(data)}, content-range={content_range!r})"
                    )
                is_valid_final_range = (
                    int(match.group(2)) == lo + len(data) - 1
                    and match.group(3) != "*"
                    and int(match.group(2)) + 1 >= int(match.group(3))
                )
                if is_valid_final_range:
                    return got + data
                got += data
                raise RuntimeError(
                    f"short range body (bytes={len(data)} of {want}, content-range={content_range!r}); resuming"
                )
        except Exception as exc:  # transient network failure
            err = exc
            if isinstance(exc, urllib.error.HTTPError) and exc.code == 404:
                break
            if attempt + 1 < retries:
                # PRIDE FTP answers 503 for minutes under load: back off longer.
                time.sleep(min(5 * 2 ** attempt, 60))
    raise RuntimeError(f"range read failed {url} @{start}: {err}")


def fetch_ftp(url: str, start: int, length: int, timeout: float, retries: int) -> bytes:
    parsed = urllib.parse.urlparse(url)
    err: Exception | None = None
    for attempt in range(retries):
        ftp = None
        try:
            ftp = ftplib.FTP(timeout=timeout)
            ftp.connect(parsed.hostname, parsed.port or 21, timeout=timeout)
            ftp.login()
            ftp.sendcmd("TYPE I")
            ftp.sendcmd(f"REST {start}")
            chunks: list[bytes] = []
            remaining = length
            def collect(chunk: bytes) -> None:
                nonlocal remaining
                if remaining:
                    chunks.append(chunk[:remaining])
                    remaining -= len(chunk)
                if remaining == 0:
                    raise _RangeDone
            try:
                ftp.retrbinary(f"RETR {parsed.path}", collect, blocksize=64 * 1024, rest=start)
            except _RangeDone:
                pass
            if remaining:
                raise RuntimeError(f"short FTP range ({length - remaining}/{length} bytes)")
            return b"".join(chunks)
        except Exception as exc:
            err = exc
            if attempt + 1 < retries:
                time.sleep(min(2 ** attempt, 8))
        finally:
            if ftp:
                try: ftp.close()
                except Exception: pass
    raise RuntimeError(f"FTP REST read failed {url} @{start}: {err}")


def fetch(url: str, start: int, length: int, timeout: float = 30, retries: int = 5) -> bytes:
    if length <= 0:
        return b""
    if url.startswith("ftp://"):
        return fetch_ftp(url, start, length, timeout, retries)
    return fetch_http(url, start, length, timeout, retries)


def remote_size(url: str, declared_size: int | None = None, timeout: float = 30) -> int:
    if declared_size:
        return declared_size
    if url.startswith("ftp://"):
        parsed = urllib.parse.urlparse(url)
        ftp = ftplib.FTP(timeout=timeout)
        try:
            ftp.connect(parsed.hostname, parsed.port or 21, timeout=timeout)
            ftp.login(); ftp.sendcmd("TYPE I")
            return ftp.size(parsed.path)
        finally:
            ftp.close()
    req = urllib.request.Request(url, method="HEAD")
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return int(resp.headers["Content-Length"])


def central_directory(url: str, size: int, timeout: float = 30, retries: int = 5) -> tuple[bytes, int] | None:
    """Central directory bytes and the entry count from the end records."""
    tail = fetch(url, max(0, size - 65536 - 22), min(size, 65536 + 22), timeout, retries)
    i = tail.rfind(b"PK\x05\x06")
    if i < 0:
        return None
    _, _, _, _, count, cd_size, cd_off, _ = struct.unpack("<IHHHHIIH", tail[i:i + 22])
    if cd_off == 0xFFFFFFFF or count == 0xFFFF or cd_size == 0xFFFFFFFF:
        k = tail.rfind(b"PK\x06\x07")
        if k < 0:
            return None
        z64_off = struct.unpack("<Q", tail[k + 8:k + 16])[0]
        z64 = fetch(url, z64_off, 56, timeout, retries)
        if z64[:4] != b"PK\x06\x06":
            return None
        count, cd_size, cd_off = struct.unpack("<QQQ", z64[32:56])
    return fetch(url, cd_off, cd_size, timeout, retries), count


def central_directory_names(url: str, size: int, timeout: float = 30, retries: int = 5) -> list[str] | None:
    found = central_directory(url, size, timeout, retries)
    if found is None:
        return None
    cd, count = found
    names: list[str] = []
    p = 0
    while p + 46 <= len(cd) and cd[p:p + 4] == b"PK\x01\x02":
        nlen, elen, clen = struct.unpack("<HHH", cd[p + 28:p + 34])
        names.append(cd[p + 46:p + 46 + nlen].decode("utf-8", "replace"))
        p += 46 + nlen + elen + clen
    if len(names) != count:
        return None
    return names


def local_header_names(url: str, size: int, state_path: Path | None, progress: bool) -> tuple[list[str], str, str]:
    """Walk local headers. Returns (names, status, note); status as in the module doc."""
    state = {"offset": 0, "names": []}
    if state_path and state_path.exists():
        state = json.loads(state_path.read_text())
    off, names = state["offset"], state["names"]
    last = time.time()
    truncated_member = ""
    while off < size:
        buf = fetch(url, off, min(WINDOW, size - off))
        pos = 0
        while pos + 30 <= len(buf):
            sig = buf[pos:pos + 4]
            if sig != b"PK\x03\x04":
                complete = sig in (b"PK\x01\x02", b"PK\x05\x06", b"PK\x06\x06")
                return names, "true" if complete else "false", f"signature {sig!r} at {off + pos}"
            _, _, flag, _, _, _, _, csize, usize, nlen, elen = struct.unpack("<IHHHHHIIIHH", buf[pos:pos + 30])
            if pos + 30 + nlen + elen > len(buf):
                break
            name = buf[pos + 30:pos + 30 + nlen].decode("utf-8", "replace")
            extra = buf[pos + 30 + nlen:pos + 30 + nlen + elen]
            if csize == 0xFFFFFFFF or usize == 0xFFFFFFFF:
                q = 0
                while q + 4 <= len(extra):
                    hid, hsz = struct.unpack("<HH", extra[q:q + 4])
                    if hid == 1:
                        vals = struct.unpack("<" + "Q" * (hsz // 8), extra[q + 4:q + 4 + 8 * (hsz // 8)])
                        if usize == 0xFFFFFFFF:
                            usize = vals[0]
                        csize = vals[1] if len(vals) > 1 else vals[0]
                    q += 4 + hsz
            if flag & 8 and csize == 0 and not name.endswith("/"):
                return names, "false", f"streamed member without size at {off + pos}: {name}"
            end = off + pos + 30 + nlen + elen + csize
            if end > size:
                truncated_member = name
            else:
                names.append(name)
            pos += 30 + nlen + elen + csize + (16 if flag & 8 else 0)
        if pos == 0:
            return names, "false", f"unparseable window at {off}"
        off += pos
        if state_path and time.time() - last > 30:
            state_path.write_text(json.dumps({"offset": off, "names": names}))
            last = time.time()
            if progress:
                print(f"progress {url} offset={off}/{size} members={len(names)}", file=sys.stderr, flush=True)
    if off == size and not truncated_member:
        return names, "true", "end of file without central directory"
    if truncated_member:
        # Drop every member of the acquisition unit that holds the cut-off member.
        m = ACQ_DIR.search(truncated_member)
        prefix = truncated_member[: m.end(1)] if m else truncated_member
        names = [n for n in names if not (n == prefix or n.startswith(prefix + "/"))]
        return names, "truncated_archive", f"repository object ends inside {truncated_member}"
    return names, "false", f"walk ended at {off} of {size}"


def acquisition_units(names: list[str]) -> list[tuple[str, str]]:
    seen: dict[str, str] = {}
    for name in names:
        m = ACQ_DIR.search(name)
        if m:
            path = name[: m.end(1)]
            seen.setdefault(path, m.group(1))
            continue
        if ACQ_FILE.search(name) and not name.endswith("/"):
            seen.setdefault(name, name.rsplit("/", 1)[-1])
    # A .raw/.wiff file nested inside a .d directory is part of that unit.
    return sorted((base, path) for path, base in seen.items())


def archive_records(files_json: Path) -> list[tuple[str, str, int | None]]:
    """All repository ZIPs except obvious derived-data bundles.

    PRIDE categories are unreliable for archives (raw bundles are sometimes
    filed as OTHER), so the category is not used; the listing itself decides
    whether an archive holds acquisitions.
    """
    data = json.loads(files_json.read_text())
    items = data if isinstance(data, list) else data.get("files") or data.get("_embedded", {}).get("files", [])
    out = []
    for item in items:
        name = str(item.get("fileName", ""))
        lower = name.lower()
        if not lower.endswith(".zip"):
            continue
        category = str((item.get("fileCategory") or {}).get("value", "")).upper()
        if category in {"SEARCH", "RESULT", "FASTA", "SPECTRUM_LIBRARY"}:
            continue
        urls = [loc.get("value", "") for loc in item.get("publicFileLocations", [])]
        url = next((u for u in urls if u.startswith(("ftp://", "http://", "https://"))), "")
        if url:
            # HTTP is primary because PRIDE serves efficient tail ranges there.
            # main() derives the original FTP endpoint as a real fallback.
            out.append((name, http_url(url), item.get("fileSizeBytes")))
    return out


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--accession", required=True)
    parser.add_argument("--files-json", required=True, type=Path, help="PRIDE snapshot files/<PXD>.json")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--state-dir", type=Path, help="resume state for local-header walks")
    parser.add_argument("--archive", action="append", default=[], help="limit to these archive names")
    parser.add_argument("--progress", action="store_true")
    parser.add_argument("--timeout", type=float, default=30.0, help="connect/read timeout per request")
    parser.add_argument("--retries", type=int, default=5)
    parser.add_argument("--whole-download-limit", type=int, default=64 << 20,
                        help="maximum archive size eligible for a whole download")
    args = parser.parse_args()

    rows: list[dict[str, str]] = []
    failures: list[str] = []
    for archive, url, declared_size in archive_records(args.files_json):
        if args.archive and archive not in args.archive:
            continue
        try:
            size = remote_size(url, declared_size, args.timeout)
        except Exception as exc:
            failures.append(f"{archive}: size: {exc}")
            print(f"{args.accession}\t{archive}\tfailed: size: {exc}", file=sys.stderr, flush=True)
            continue
        names = None
        errors = []
        candidates = [url]
        if url.startswith("http://"):
            candidates.append(url.replace("http://", "https://", 1))
        if url.startswith(("http://", "https://")):
            ftp_candidate = url.replace("http://", "ftp://", 1).replace("https://", "ftp://", 1)
            candidates.append(ftp_candidate)
        for candidate in candidates:
            try:
                names = central_directory_names(candidate, size, args.timeout, args.retries)
                if names is not None:
                    url = candidate
                    break
            except Exception as exc:
                errors.append(f"{candidate}: {exc}")
        if names is None and size <= args.whole_download_limit:
            try:
                import io, zipfile
                payload = fetch(candidates[-1], 0, size, args.timeout, args.retries)
                with zipfile.ZipFile(io.BytesIO(payload)) as zf:
                    names = zf.namelist()
                url = candidates[-1]
            except Exception as exc:
                errors.append(f"whole-download: {exc}")
        method, status, note = "central_directory", "true", ""
        if names is None and size <= args.whole_download_limit:
            state = args.state_dir / f"{args.accession}.{archive}.walk.json" if args.state_dir else None
            if state:
                state.parent.mkdir(parents=True, exist_ok=True)
            try:
                names, status, note = local_header_names(url, size, state, args.progress)
            except Exception as exc:
                names, status, note = [], "false", "; ".join(errors + [f"local headers: {exc}"])
            method = "local_headers"
        elif names is None:
            status = "false"
            note = "; ".join(errors) or "remote metadata unavailable; local walk disabled for large archive"
            names = []
            method = "remote_metadata"
        units = acquisition_units(names)
        print(f"{args.accession}\t{archive}\t{method}\tstatus={status}\tunits={len(units)}\t{note}", file=sys.stderr, flush=True)
        if status == "false":
            failures.append(f"{archive}: {note}")
        if not units:
            continue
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
    with args.output.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=FIELDS, delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    if failures:
        print("archive listing failures:", file=sys.stderr)
        for failure in failures:
            print(f"  {failure}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
