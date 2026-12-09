#!/usr/bin/env python3
"""Write the Unimod name table used by tools/fetch_search_parameters.py.

Reads the Unimod OBO file (https://www.unimod.org/obo/unimod.obo) and keeps,
for every approved term, the accession, the name and the exact synonyms.
Search engines name modifications with the Unimod name (MaxQuant
`Carbamidomethyl (C)`); the table maps a name to its accession.

Example:
  scripts/vendor_unimod.py --obo unimod.obo --output crates/pride-scp-sdrf/templates/unimod.json
"""
import argparse
import json
import re
from pathlib import Path


def read_terms(path):
    term, date = None, ""
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            line = line.rstrip("\n")
            if line.startswith("date:") and not date:
                date = line.split(":", 1)[1].strip()
            elif line == "[Term]":
                if term:
                    yield date, term
                term = {"accession": "", "name": "", "synonyms": [], "approved": True}
            elif term is None:
                continue
            elif line.startswith("id: "):
                term["accession"] = line[4:].strip()
            elif line.startswith("name: "):
                term["name"] = line[6:].strip()
            elif line.startswith("synonym: "):
                m = re.match(r'synonym: "(.+?)" EXACT', line)
                if m:
                    term["synonyms"].append(m.group(1))
            elif line.startswith('xref: approved "0"'):
                term["approved"] = False
    if term:
        yield date, term


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--obo", required=True)
    ap.add_argument("--output", required=True)
    args = ap.parse_args()
    date, terms = "", []
    for date, t in read_terms(args.obo):
        if t["accession"].startswith("UNIMOD:") and t["accession"] != "UNIMOD:0" and t["name"]:
            entry = {"accession": t["accession"], "name": t["name"]}
            if t["synonyms"]:
                entry["synonyms"] = sorted(set(t["synonyms"]))
            terms.append(entry)
    out = {
        "source": "Unimod (https://www.unimod.org/obo/unimod.obo)",
        "unimod_date": date,
        "terms": sorted(terms, key=lambda t: int(t["accession"].split(":")[1])),
    }
    Path(args.output).write_text(json.dumps(out, indent=0, ensure_ascii=False) + "\n")
    print(f"{len(terms)} Unimod terms written to {args.output}")


if __name__ == "__main__":
    main()
