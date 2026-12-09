#!/usr/bin/env python3
"""Write the cell line dictionary used by template mode.

Reads a Cellosaurus text release (https://www.cellosaurus.org, CC BY 4.0) and
a PRIDE project snapshot. Keeps the cell lines whose name or synonym occurs in
the title, description or sample protocol of at least --min-projects PRIDE
projects within six words of "cell", and in at least half of the projects
that use them at all. This keeps the file small and leaves out gene, protein
and lab words that look like cell line names. Synonyms without a digit are
not used. Names without a digit are matched case-sensitively; names with a
digit are matched without case and separators (`HEK-293` = `HEK293`). Names
shorter than 4 characters (3 with a digit) and quantities (`24h`) are not
used. When two entries have the same primary name, the entry with a BRENDA
Tissue Ontology cross-reference is kept.

Each entry also has the donor sex, age and cell type when Cellosaurus gives
them in a form that SDRF uses (see donor_facts). The Cell Ontology file gives
the cell type names (http://purl.obolibrary.org/obo/cl/cl-basic.obo, CC BY 4.0).

Example:
  scripts/vendor_cell_lines.py --cellosaurus cellosaurus.txt --cl cl-basic.obo \
      --snapshot data/snapshot --output crates/pride-scp-sdrf/templates/cell_lines.json
"""
import argparse
import json
import re
from collections import defaultdict
from pathlib import Path


def norm(name):
    return re.sub(r"[^a-z0-9]", "", name.lower())


QUANTITY = re.compile(r"\d+(h|hr|hrs|min|d|s|cm|mm|um|nm|kd|kda|x|g|ml|ul|mg|ug|ng)")


def usable(name):
    """Long enough, not a plain number and not a quantity such as 24h."""
    n = norm(name)
    letters = sum(c.isalpha() for c in n)
    has_digit = any(c.isdigit() for c in n)
    if QUANTITY.fullmatch(n):
        return False
    return letters >= 1 and (len(n) >= 4 or (len(n) == 3 and has_digit))


def read_cellosaurus(path):
    entry, version = {}, ""
    with open(path, encoding="utf-8", errors="replace") as handle:
        for line in handle:
            if line.startswith(" Version:"):
                version = line.split(":", 1)[1].strip()
            key, value = line[:2], line[5:].rstrip("\n")
            if key == "ID":
                entry = {"name": value, "synonyms": [], "species": [], "bto": False,
                         "sex": "", "age": "", "category": "", "cell_type_cl": ""}
            elif key == "AC":
                entry["accession"] = value
            elif key == "SY":
                entry["synonyms"] = [s.strip() for s in value.split(";") if s.strip()]
            elif key == "DR" and value.startswith("BTO;"):
                entry["bto"] = True
            elif key == "SX":
                entry["sex"] = value.strip()
            elif key == "AG":
                entry["age"] = value.strip()
            elif key == "CA":
                entry["category"] = value.strip()
            elif key == "CC" and value.startswith("Cell type:"):
                m = re.search(r"CL=CL_(\d+)", value)
                entry["cell_type_cl"] = f"CL:{m.group(1)}" if m else ""
            elif key == "OX":
                m = re.search(r"! (.+)$", value)
                if m:
                    entry["species"].append(m.group(1).strip())
            elif line.startswith("//") and entry:
                yield version, entry
                entry = {}


def read_obo_names(path):
    """Term id (`CL:0000066`) to name, from an OBO file."""
    names, term_id = {}, None
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            if line.startswith("["):
                term_id = None
            elif line.startswith("id: "):
                term_id = line[4:].strip()
            elif line.startswith("name: ") and term_id:
                names[term_id] = line[6:].strip()
    return names


def cl_version(path):
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            if line.startswith("data-version:"):
                return line.split(":", 1)[1].strip()
            if line.startswith("["):
                break
    return ""


# Lines grown from stem cells are often differentiated before the experiment,
# so the Cellosaurus cell type of the parent line does not apply.
STEM_CELL_CATEGORIES = {"Embryonic stem cell", "Induced pluripotent stem cell"}
SDRF_AGE = re.compile(r"\d+Y(\d+M)?(\d+D)?|\d+M(\d+D)?|\d+D")


def donor_facts(entry, cl_names):
    """Sex, age and cell type of the donor cells, in SDRF form. Only values
    with an SDRF form are kept: female or male, an age such as `30Y6M`, and a
    Cell Ontology term."""
    facts = {}
    if entry["sex"] in ("Female", "Male"):
        facts["sex"] = entry["sex"].lower()
    if SDRF_AGE.fullmatch(entry["age"]):
        facts["age"] = entry["age"]
    cl = entry["cell_type_cl"]
    if cl in cl_names and entry["category"] not in STEM_CELL_CATEGORIES:
        facts["cell_type"] = cl_names[cl]
        facts["cell_type_accession"] = cl
    return facts


def project_text(path):
    try:
        p = json.loads(path.read_text())
    except (OSError, ValueError):
        return ""
    return " ".join(str(p.get(k) or "") for k in ("title", "projectDescription", "sampleProcessingProtocol"))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--cellosaurus", required=True)
    ap.add_argument("--cl", required=True, help="Cell Ontology OBO file (cl-basic.obo), for cell type names")
    ap.add_argument("--snapshot", required=True, help="PRIDE snapshot with projects/<PXD>.json")
    ap.add_argument("--min-projects", type=int, default=3)
    ap.add_argument("--output", required=True)
    args = ap.parse_args()

    # Count, for each project, the names that occur within six words of
    # "cell"/"cells"/"cell line". Exact-case words and lower-case n-grams
    # (1-3 tokens joined without separators) are counted.
    exact_df, norm_df = defaultdict(int), defaultdict(int)
    exact_all, norm_all = defaultdict(int), defaultdict(int)
    for path in sorted((Path(args.snapshot) / "projects").glob("*.json")):
        words = re.findall(r"[A-Za-z0-9]+(?:[-.][A-Za-z0-9]+)*", project_text(path))
        for w in set(words):
            exact_all[w] += 1
        for g in set(re.sub(r"[^a-z0-9]", "", w.lower()) for w in words):
            norm_all[g] += 1
        near = set()
        for i, w in enumerate(words):
            if w.lower().startswith("cell"):
                near.update(range(max(0, i - 6), i + 7))
        exact, grams = set(), set()
        for i in sorted(near):
            if i >= len(words):
                continue
            exact.add(words[i])
            parts = []
            for k in range(3):
                if i + k >= len(words):
                    break
                parts.extend(re.findall(r"[a-z0-9]+", words[i + k].lower()))
                grams.add("".join(parts))
                for j in range(1, len(parts)):
                    grams.add("".join(parts[:j]))
        for w in exact:
            exact_df[w] += 1
        for g in grams:
            norm_df[g] += 1

    cl_names = read_obo_names(args.cl)
    version, kept = "", []
    for version, entry in read_cellosaurus(args.cellosaurus):
        names = [entry["name"]] + entry["synonyms"]
        matched = []
        for name in names:
            if not usable(name):
                continue
            if any(c.isdigit() for c in name):
                count = norm_df.get(norm(name), 0)
                total = norm_all.get(norm(name), 0)
            elif name == entry["name"]:
                count = exact_df.get(name, 0)
                total = exact_all.get(name, 0)
            else:
                # Synonyms without a digit are often plain words ("Cancer").
                continue
            # Most uses must be next to "cell": gene names (TET2) and lab
            # words (Set2) are used without it.
            if count >= args.min_projects and count >= 0.5 * total:
                matched.append(name)
        if matched:
            kept.append({
                "name": entry["name"],
                "accession": entry.get("accession", ""),
                "match": sorted(set(matched)),
                "species": entry["species"],
                "bto": entry["bto"],
                **donor_facts(entry, cl_names),
            })
    # A matched form that names several cell lines is ambiguous. It is kept
    # only for the one cell line that has it as its primary name. When two
    # entries have the same primary name (`HT-29` and `HT29`), the one with a
    # BRENDA Tissue Ontology cross-reference (the widely used line) is kept.
    def key(m):
        return m if not any(c.isdigit() for c in m) else norm(m)

    owners = defaultdict(set)
    primary = defaultdict(set)
    for e in kept:
        for m in e["match"]:
            owners[key(m)].add(e["accession"])
            if key(m) == key(e["name"]):
                primary[key(m)].add(e["accession"])
    has_bto = {e["accession"]: e["bto"] for e in kept}
    for k, accs in primary.items():
        with_bto = {a for a in accs if has_bto[a]}
        if len(accs) > 1 and len(with_bto) == 1:
            primary[k] = with_bto
    for e in kept:
        e["match"] = [
            m for m in e["match"]
            if len(owners[key(m)]) == 1 or primary[key(m)] == {e["accession"]}
        ]
    kept = [e for e in kept if e["match"]]
    for e in kept:
        del e["bto"]
    out = {
        "source": "Cellosaurus (https://www.cellosaurus.org), CC BY 4.0; cell type names: Cell Ontology, CC BY 4.0",
        "cellosaurus_version": version,
        "cl_version": cl_version(args.cl),
        "min_projects": args.min_projects,
        "cell_lines": sorted(kept, key=lambda e: e["name"].lower()),
    }
    Path(args.output).write_text(json.dumps(out, indent=0, ensure_ascii=False) + "\n")
    print(f"{len(kept)} cell lines written to {args.output}")


if __name__ == "__main__":
    main()
