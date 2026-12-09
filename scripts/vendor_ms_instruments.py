#!/usr/bin/env python3
"""Write the instrument model dictionary used to name instruments read from
RAW file headers (``tools/raw_header_instruments.py``).

Input: a PSI-MS controlled vocabulary file (``psi-ms.obo``, from
https://github.com/HUPO-PSI/psi-ms-CV). Output:
``crates/pride-scp-sdrf/templates/ms_instruments.json``: every term below
"instrument model" (MS:1000031) with its name and accession.

Example:
  scripts/vendor_ms_instruments.py psi-ms.obo
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

ROOT = "MS:1000031"
OUT = Path(__file__).resolve().parents[1] / "crates/pride-scp-sdrf/templates/ms_instruments.json"


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    text = Path(sys.argv[1]).read_text(encoding="utf-8")
    version = re.search(r"(?m)^data-version: (\S+)", text)
    names: dict[str, str] = {}
    parents: dict[str, list[str]] = {}
    for block in text.split("\n[Term]\n")[1:]:
        acc = re.search(r"(?m)^id: (MS:\d+)", block)
        name = re.search(r"(?m)^name: (.+)$", block)
        if not acc or not name or re.search(r"(?m)^is_obsolete: true", block):
            continue
        names[acc.group(1)] = name.group(1).strip()
        parents[acc.group(1)] = re.findall(r"(?m)^is_a: (MS:\d+)", block)

    def below_root(acc: str, seen: frozenset = frozenset()) -> bool:
        return any(p == ROOT or (p not in seen and below_root(p, seen | {p})) for p in parents.get(acc, []))

    instruments = sorted(
        ({"name": names[a], "accession": a} for a in names if below_root(a)), key=lambda x: x["accession"]
    )
    OUT.write_text(
        json.dumps(
            {
                "source": "PSI-MS controlled vocabulary, terms below MS:1000031 (instrument model)",
                "version": version.group(1) if version else "",
                "license": "CC BY 4.0",
                "instruments": instruments,
            },
            indent=1,
        )
        + "\n",
        encoding="utf-8",
    )
    print(f"{len(instruments)} instrument models -> {OUT}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
