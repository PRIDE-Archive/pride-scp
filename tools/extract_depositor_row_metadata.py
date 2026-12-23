#!/usr/bin/env python3
"""Extract per-data-file metadata from depositor spreadsheets/tables.

Depositors often upload a small mapping workbook (``.xlsx``/``.tsv``/``.csv``)
next to their RAW files, e.g. ``FileName | organism | condition``. This tool
reads such tables with the standard library only, keeps rows whose filename
column matches a data file in the PRIDE inventory, and writes a long-format
TSV that the SDRF generator loads from ``<annotations-dir>/<PXD>/``:

    accession, data_file, field, value, source_file, source_sheet, source_row

Run-group tables (a "Raw file tags" column naming date/name tags plus a
"Sample type" description) give the organism for every inventory file that
carries one of the tags as a delimited name token, when the description names
exactly one organism; mixtures (HYE, "HeLa+Yeast") give "not applicable".

Only columns whose header names a supported SDRF field are exported:
organism/species, label (a channel set such as ``dimethyl_0_4_8``), scan mode
(acquisition), instrument, target (the target-channel material), cell line,
fraction and technical replicate, and organism part and sex when a table gives
two or more values. SDRF-style headers name the field inside
the brackets (``characteristics[organism]``, ``comment[technical replicate]``).
Values are copied verbatim; canonicalisation happens in the
generator. Search result tables (more than 40 rows per data file on average,
for example one row per peptide, or two or more identification or score
columns, for example MaxQuant ``summary.txt``) are not used. A fraction column
is used only when one sample (the experiment or sample column, else the whole
table) has at least two fraction values.
A data file with conflicting non-empty values for one field across sheets is
dropped for that field (fail closed) and reported on stderr.

The file name column is the column with a file name header, or else the
column whose values name inventory data files in at least half of the rows
(at least three). A value matches a data file by its full name or by its name
without the acquisition extension, in any case.

Two values come from other parts of the same tables:

* ``cellosaurus_accession``: a table with a column of Cellosaurus accessions
  (``CVCL_0030``) maps the other values of each row (for example the cell line
  name) to the accession. A cell line value that maps to one accession gives
  the accession for its data files.
* ``search_cleavage_agent``: a DIA-NN command line with ``--cut K*,R*`` (the
  trypsin rule) gives trypsin for every acquisition file in the inventory.

Some depositors abbreviate replicate series as a first file name plus the tail
of the last one (for example ``run_01_S3-D1_1_4279.d`` with ``05_S3-D5_1_4283.d``
in a "replicates" column) and name the containing archive. Such rows are
written with ``range_end`` (the tail) and ``archive_file``; the generator
resolves them against the data files it actually knows.
"""

from __future__ import annotations

import argparse
import csv
import io
import json
import re
import sys
import zipfile
from pathlib import Path
from xml.etree import ElementTree as ET

FILE_HEADER = re.compile(
    r"(?i)^\s*(file ?name|raw ?file(?: ?name)?|data ?file|file|r\.file ?name|sample_id)\s*$"
)
FIELD_HEADERS = {
    "organism": re.compile(r"(?i)^\s*(?:organism|organism[ _-]?name|species)\s*$"),
    "label_channels": re.compile(r"(?i)^\s*(?:label|label[ _-]?channels?)\s*$"),
    "proteomics_data_acquisition_method": re.compile(r"(?i)^\s*(scan mode|acquisition( mode| method)?)\s*$"),
    "instrument": re.compile(r"(?i)^\s*instrument\s*$"),
    "target_sample": re.compile(r"(?i)^\s*target\s*$"),
    "cell_line": re.compile(r"(?i)^\s*cell[ _-]?lines?(?:[ _-]?name)?\s*$"),
    "cell_type": re.compile(r"(?i)^\s*cell[ _-]?type\s*$"),
    "disease": re.compile(r"(?i)^\s*disease\s*$"),
    "developmental_stage": re.compile(r"(?i)^\s*developmental[ _-]?stage\s*$"),
    "biological_replicate": re.compile(
        r"(?i)^\s*(?:biological[ _-]?rep(?:licate)?|bio[ _-]?rep(?:licate)?)\s*$"
    ),
    "treatment": re.compile(r"(?i)^\s*treatment\s*$"),
    "genotype": re.compile(r"(?i)^\s*genotype\s*$"),
    "bait": re.compile(r"(?i)^\s*bait\s*$"),
    "individual": re.compile(r"(?i)^\s*individual(?:[ _-]?id)?\s*$"),
    "sample_label": re.compile(r"(?i)^\s*sample\s*$"),
    "condition": re.compile(r"(?i)^\s*(?:condition(?:[_ -]?id)?|r\.condition)\s*$"),
    "experiment": re.compile(r"(?i)^\s*experiment\s*$"),
    "fraction_identifier": re.compile(
        r"(?i)^\s*(?:offline[ _-]?)?fraction(?:[ _-]?(?:number|no\.?|id|identifier))?\s*$"
    ),
    "technical_replicate": re.compile(r"(?i)^\s*tech(?:nical)?[ _-]?rep(?:licate)?\s*$"),
    "organism_part": re.compile(r"(?i)^\s*(?:organism[ _-]?part|tissue)\s*$"),
    "sex": re.compile(r"(?i)^\s*(?:sex|gender)\s*$"),
    "cleavage_agent": re.compile(
        r"(?i)^\s*(?:cleavage[ _-]?agent(?:[ _-]?details)?|enzyme|protease|digestion(?:[ _-]?enzyme)?)\s*$"
    ),
}
# Cleavage agent names of depositor tables -> PSI-MS terms. A name not listed
# (two enzymes, a typo, a lysis reagent) gives no value (fail closed).
CLEAVAGE_TERMS = {
    "trypsin": "NT=Trypsin;AC=MS:1001251",
    "trypsin/p": "NT=Trypsin/P;AC=MS:1001313",
    "lys-c": "NT=Lys-C;AC=MS:1001309",
    "lysc": "NT=Lys-C;AC=MS:1001309",
    "lys-c/p": "NT=Lys-C/P;AC=MS:1001310",
    "lys-n": "NT=Lys-N;AC=MS:1003093",
    "lysn": "NT=Lys-N;AC=MS:1003093",
    "arg-c": "NT=Arg-C;AC=MS:1001303",
    "argc": "NT=Arg-C;AC=MS:1001303",
    "asp-n": "NT=Asp-N;AC=MS:1001304",
    "aspn": "NT=Asp-N;AC=MS:1001304",
    "glu-c": "NT=glutamyl endopeptidase;AC=MS:1001917",
    "gluc": "NT=glutamyl endopeptidase;AC=MS:1001917",
    "chymotrypsin": "NT=Chymotrypsin;AC=MS:1001306",
    "pepsin": "NT=PepsinA;AC=MS:1001311",
    "pepsina": "NT=PepsinA;AC=MS:1001311",
    "alphalp": "NT=AlphaLP;AC=MS:1003434",
    "alpha-lytic protease": "NT=AlphaLP;AC=MS:1003434",
    "alpha lytic protease": "NT=AlphaLP;AC=MS:1003434",
    "α-lytic protease": "NT=AlphaLP;AC=MS:1003434",
    "alpha-lytic endopeptidase": "NT=AlphaLP;AC=MS:1003434",
    "thermolysin": "NT=Thermolysin;AC=MS:1003979",
    "unspecific cleavage": "NT=unspecific cleavage;AC=MS:1001956",
}

CLEAVAGE_BY_ACCESSION = {term.split("AC=")[1]: term for term in CLEAVAGE_TERMS.values()}


def cleavage_term(value: str) -> str | None:
    """PSI-MS term for a depositor cleavage agent cell: an `NT=...;AC=MS:...`
    term as given, else a listed enzyme name (`Asp-N`, `Alpha lytic
    protease`, `NT=Trypsin`)."""
    v = value.strip()
    nt = re.search(r"(?i)\bNT=([^;]+)", v)
    name = (nt.group(1) if nt else v.split(";")[0]).strip().lower()
    by_name = CLEAVAGE_TERMS.get(re.sub(r"\s+", " ", name))
    ac = re.search(r"(?i)\bAC=(MS:\d+)", v)
    if ac is None:
        return by_name
    # The accession must be the one of the name: spreadsheet fill series
    # count it up row by row (`NT=Trypsin;AC=MS:1001252`, ...1253).
    term = CLEAVAGE_BY_ACCESSION.get(ac.group(1).upper())
    return term if term is not None and (by_name is None or by_name == term) else None
# SDRF-style headers (`characteristics[organism]`, `comment[data file]`) name
# the field inside the brackets.
SDRF_HEADER = re.compile(r"(?i)^\s*(?:characteristics|comment|factor ?value)\s*\[(.*)\]\s*$")
FACTOR_HEADER = re.compile(r"(?i)^\s*factor\s*value\s*\[(.+)\]\s*$")
CELLOSAURUS = re.compile(r"^CVCL_[A-Z0-9]{4}$")
DIANN_TRYPSIN_CUT = re.compile(r"--cut\s+['\"]?K\*,R\*(?:,!\*P)?['\"]?(?:\s|$)")
TRYPSIN = "NT=Trypsin;AC=MS:1001251"
ACQUISITION = re.compile(r"(?i)(?:\.(?:c|centroid|profile))?\.(raw|wiff2?|mzml|mzxml|d|d\.zip)$")
FILE_COLUMN_SCAN_ROWS = 2000
# More rows per data file than this marks a search result table (a TMTpro
# design table has at most 18 channel rows per file).
MAX_ROWS_PER_FILE = 40
# Identification and score columns of search engine output.
RESULT_HEADER = re.compile(
    r"(?i)\bms/?ms\b|\bidentified\b|\bpsms?\b|\bq-?value\b|\bscore\b|^peptides?\b|\bintensity\b"
)
# Run-group tables: one row per experiment, naming the RAW-file tags (dates or
# name fragments) that belong to it and describing the sample in free text.
TAG_HEADER = re.compile(r"(?i)^\s*(raw ?)?file ?(name ?)?tags?\s*$")
DESCRIPTION_HEADER = re.compile(r"(?i)^\s*sample( ?type| ?description)?\s*$")
MIXTURE = re.compile(r"(?i)\bhye\b|triple proteome|two[- ]proteome|double proteome|\w\s*\+\s*\w")
DESCRIPTION_TAXA = {
    "Mus musculus": re.compile(r"(?i)\b(mouse|murine|mus musculus)\b"),
    "Homo sapiens": re.compile(r"(?i)\b(human|homo sapiens|hela|hek ?293\w*)\b"),
    "Saccharomyces cerevisiae": re.compile(r"(?i)\b(yeast|saccharomyces)\b"),
    "Escherichia coli": re.compile(r"(?i)\b(e\. ?coli|escherichia)\b"),
}
RANGE_HEADER = re.compile(r"(?i)^\s*raw file name replicates\b.*$")
ARCHIVE_HEADER = re.compile(r"(?i)^\s*file raw\s*$")
FIELDS = [
    "accession", "data_file", "field", "value", "source_file", "source_sheet", "source_row",
    "range_end", "archive_file",
]
BLANK = {"", "-", "n/a", "na"}
# Sample column of a run table (MaxQuant experimentalDesign "Experiment").
GROUP_HEADER = re.compile(r"(?i)^\s*(experiment|sample(?: ?name)?|source name)\s*$")
CONDITION_HEADER = re.compile(r"(?i)^\s*condition(?:[_ -]?id)?\s*$")
EMBEDDED_FRACTION = re.compile(r"(?i)(?:^|[_ -])fraction[_ -]?([a-z]{1,2}|\d{1,2})$")
TECHNICAL_REPLICATE_TOKEN = re.compile(
    r"(?i)(?<![a-z0-9])(?:inj|injection|tr|tech[_ -]?rep(?:licate)?|technical[_ -]?rep(?:licate)?)"
    r"[_ -]?0*(\d{1,2})(?![a-z0-9])"
)
# Some depositor tables hold long free text (protocols) in one cell.
csv.field_size_limit(1 << 24)

# Gene symbols follow species conventions: HGNC (human) symbols are upper case
# (`GAPDH`, `HLA-A`), MGI and RGD (mouse, rat) symbols are capitalised
# (`Gapdh`, `Igkv8-28`). The symbols that a search identified in a run tell
# the species of the searched database when the project declares human and
# one rodent.
RODENTS = ("Mus musculus", "Rattus norvegicus")
GENE_HEADER = re.compile(r"(?i)^\s*(?:pg\.genes|genes|gene[ _.]?names?|gene[ _.]?symbols?)\s*$")
FASTA_HEADER = re.compile(r"(?i)^\s*fasta headers?\s*$")
HUMAN_SYMBOL = re.compile(r"^[A-Z][A-Z0-9]*[A-Z][A-Z0-9-]*$")
RODENT_SYMBOL = re.compile(r"^[A-Z][a-z][a-z0-9-]*$")
MIN_SPECIES_SYMBOLS = 50
MIN_SPECIES_SHARE = 0.9
# A run named in a result table column header
# (`[3] PDAC_SC_01_s1-a1_1_4760.d.PG.Quantity`).
RUN_IN_HEADER = re.compile(r"(?i)([^\s\[\]/\\]+?\.(?:raw|d|wiff2?|mzml|mzxml))(?=\.|\s|$)")
COUNT_WORDS = {"two": 2, "three": 3, "four": 4, "2": 2, "3": 3, "4": 4,
               "duplicate": 2, "triplicate": 3, "quadruplicate": 4}


def gene_symbol_species(symbols: list[str], organisms: list[str]) -> str | None:
    """Homo sapiens or the declared rodent when at least 90% of at least 50
    classifiable symbols follow its convention; else None. The project must
    declare Homo sapiens and exactly one of Mus musculus / Rattus norvegicus.
    The first symbol of a group (`Magohb;Magoh`) is used."""
    declared = set(organisms)
    rodents = [r for r in RODENTS if r in declared]
    if "Homo sapiens" not in declared or len(rodents) != 1:
        return None
    human = rodent = 0
    for value in symbols:
        first = value.split(";")[0].strip()
        if HUMAN_SYMBOL.match(first):
            human += 1
        elif RODENT_SYMBOL.match(first):
            rodent += 1
    total = human + rodent
    if total < MIN_SPECIES_SYMBOLS:
        return None
    if human >= MIN_SPECIES_SHARE * total:
        return "Homo sapiens"
    if rodent >= MIN_SPECIES_SHARE * total:
        return rodents[0]
    return None


def fasta_header_species(headers: list[str], organisms: list[str]) -> str | None:
    """Return one declared species named by the observed FASTA headers.

    Search result tables often contain a species-specific FASTA header even
    when their gene symbols do not follow human/rodent naming conventions.
    Require a strong single-species majority so contaminant or mixed databases
    remain unresolved.
    """
    declared = {o.lower(): o for o in organisms}
    counts: dict[str, int] = {}
    total = 0
    for header in headers:
        lower = header.lower()
        # Count every species-bearing FASTA header in the denominator. An
        # undeclared contaminant must not disappear from the majority test.
        if re.search(r"\bos=", lower):
            total += 1
        found = {name for name in declared if re.search(rf"\bos={re.escape(name)}(?:\s|$)", lower)}
        if len(found) != 1:
            continue
        name = next(iter(found))
        counts[name] = counts.get(name, 0) + 1
    if not counts or total < 20:
        return None
    name, count = max(counts.items(), key=lambda item: item[1])
    if count < 0.9 * total or sum(value > 0 for value in counts.values()) != 1:
        return None
    return declared[name]


def positive(cell: str) -> bool:
    try:
        value = float(cell)
    except ValueError:
        return False
    return value == value and value > 0


# A Spectronaut run quantity column (`[5] CTRL_10cells_1.PG.MS1Quantity`),
# whose label need not be a file name.
RUN_INDEX_HEADER = re.compile(r"^\[\d+\]\s+\S")


def result_table_species(
    rows: list[list[str]], known: dict[str, str], stems: dict[str, str], organisms: list[str],
    experiment_files: dict[str, list[str]] | None = None,
) -> tuple[dict[str, tuple[str, int]], str | None]:
    """(data file -> (species, number of symbols), table species) from a
    search result table with a gene symbol column. Wide tables (Spectronaut,
    DIA-NN matrices) name each run in a quantity column header; a run's
    symbols are those with a positive quantity in its column. Long tables
    name the run in a file column. Each run is classified on its own
    (`gene_symbol_species`). The table species is the species of every
    classified run column (Spectronaut `[n] label` columns too), when they
    all agree; runs with too few symbols (blanks) do not count."""
    if not organisms:
        return {}, None
    for header_row, header in enumerate(rows[:5]):
        gene_col = next((i for i, c in enumerate(header) if GENE_HEADER.match(c)), None)
        if gene_col is None:
            continue
        runs: dict[int, str] = {}
        fasta_col = next((i for i, c in enumerate(header) if FASTA_HEADER.match(c)), None)
        for i, c in enumerate(header):
            match = RUN_IN_HEADER.search(c)
            data_file = resolve(match.group(1), known, stems) if match else None
            if not data_file:
                data_file = resolve_run_label(c, known, stems, experiment_files)
            if data_file and i != gene_col:
                runs[i] = data_file
        symbols: dict[str, list[str]] = {}
        fasta_symbols: dict[str, list[str]] = {}
        body = rows[header_row + 1:]
        columns = [i for i, c in enumerate(header) if i != gene_col and (i in runs or RUN_INDEX_HEADER.match(c))]
        column_species = set()
        for i in columns:
            values = [row[gene_col] for row in body if max(i, gene_col) < len(row) and row[gene_col].strip() and positive(row[i])]
            species = gene_symbol_species(values, organisms)
            if not species and fasta_col is not None:
                species = fasta_header_species(
                    [row[fasta_col] for row in body if max(i, fasta_col) < len(row) and positive(row[i])],
                    organisms,
                )
            if species:
                column_species.add(species)
        table_species = next(iter(column_species)) if len(column_species) == 1 else None
        if runs:
            for row in body:
                if gene_col >= len(row) or not row[gene_col].strip():
                    continue
                for i, data_file in runs.items():
                    if i < len(row) and positive(row[i]):
                        symbols.setdefault(data_file, []).append(row[gene_col])
                        if fasta_col is not None and fasta_col < len(row):
                            fasta_symbols.setdefault(data_file, []).append(row[fasta_col])
        else:
            found = file_column(rows, known, stems)
            if found is None or found[0] != header_row:
                return {}, table_species
            for row in body:
                if max(gene_col, found[1]) < len(row) and row[gene_col].strip():
                    data_file = resolve(row[found[1]], known, stems)
                    if data_file:
                        symbols.setdefault(data_file, []).append(row[gene_col])
        out = {}
        for data_file, values in symbols.items():
            species = gene_symbol_species(values, organisms)
            if not species:
                species = fasta_header_species(fasta_symbols.get(data_file, []), organisms)
            if species:
                out[data_file] = (species, len(values))
        return out, table_species
    return {}, None


def complete_explicit_two_taxon_organisms(
    values: dict[tuple[str, str], dict[str, dict[str, str]]],
    known: dict[str, str],
    organisms: list[str],
    protocol_text: str,
) -> None:
    """Complete the unmapped side of an explicit two-taxon search design.

    Some PRIDE projects provide a per-file result table for one organism and
    state in the data-processing protocol that the remaining experiments were
    searched against either of two declared taxa.  When that source-backed
    subset contains at least two files, the unassigned acquisition files are
    the complement of that taxon.  Do not apply this to a project-level prose
    mention alone: both declared names must occur in the explicit either/or
    statement, exactly one taxon must already have file-linked rows, and no
    file may already have a conflicting organism claim.
    """
    declared = []
    for organism in organisms:
        name = organism.strip()
        if name and name.lower() not in {item.lower() for item in declared}:
            declared.append(name)
    if len(declared) != 2:
        return
    text = " ".join(protocol_text.split()).lower()
    if not re.search(r"\beither\b[^.]{0,600}\b(?:or|and)\b", text):
        return
    if not all(re.search(rf"\b{re.escape(name.lower())}\b", text) for name in declared):
        return

    organism_claims = {
        data_file: by_value
        for (data_file, field), by_value in values.items()
        if field == "organism"
    }
    if not organism_claims:
        return
    mapped_taxa = {
        next(iter(by_value)).lower()
        for by_value in organism_claims.values()
        if len(by_value) == 1
    }
    if any(len(by_value) != 1 for by_value in organism_claims.values()):
        return
    if len(mapped_taxa) != 1:
        return
    mapped_taxon = next(iter(mapped_taxa))
    if mapped_taxon not in {name.lower() for name in declared}:
        return
    other = next(name for name in declared if name.lower() != mapped_taxon)
    if len(organism_claims) < 2:
        return
    source = {
        "source_file": "PRIDE project data-processing protocol",
        "source_sheet": "",
        "source_row": "explicit two-organism search-database complement",
    }
    for data_file in known.values():
        if not ACQUISITION.search(data_file) or data_file in organism_claims:
            continue
        values.setdefault((data_file, "organism"), {}).setdefault(other, source)


def table_archive(source_name: str, archives: dict[str, list[str]]) -> str | None:
    """The one archive whose name stem starts the result table name
    (`20230613_GSTP1KO_Figure1_search_engine_results.tsv` for
    `20230613_GSTP1KO_Figure1.zip`)."""
    name = re.sub(r"^(?:pride|pridehead)_", "", source_name).lower()
    hits = []
    for archive in archives:
        stem = re.sub(r"(?i)\.(?:zip|7z|rar|tar|tar\.gz|tgz)$", "", archive).lower()
        if len(stem) >= 6 and (name.startswith(stem + "_") or name.startswith(stem + ".")):
            hits.append(archive)
    return hits[0] if len(hits) == 1 else None


def declared_technical_replicate_count(text: str) -> int | None:
    """The number of technical replicates per sample that the protocol
    states ("three technical triplicates", "two technical replicates each",
    "technical duplicates"), when every statement agrees. Biological counts
    are not read."""
    counts = set()
    lower = text.lower()
    for match in re.finditer(
        r"\b(two|three|four|[234]|duplicate|triplicate|quadruplicate)s?\s+technical\s+"
        r"(?:replicate|duplicate|triplicate|quadruplicate|injection|run)s?\b",
        lower,
    ):
        counts.add(COUNT_WORDS[match.group(1)])
    for match in re.finditer(r"\btechnical\s+(duplicate|triplicate|quadruplicate)s?\b", lower):
        counts.add(COUNT_WORDS[match.group(1)])
    return next(iter(counts)) if len(counts) == 1 else None


def natural_key(name: str) -> list:
    return [int(t) if t.isdigit() else t.lower() for t in re.split(r"(\d+)", name)]


def identical_row_replicates(
    rows: list[list[str]], header_row: int, file_col: int,
    known: dict[str, str], stems: dict[str, str], declared: int | None,
) -> dict[str, tuple[str, int]]:
    """Data file -> (technical replicate, table row) for a run table whose
    rows repeat every other value for groups of runs (PXD067615: two files
    per sample, biological replicate and SEC fraction). Applies only when the
    protocol states the technical replicate count and every group has that
    many runs; numbers follow the natural order of the file names."""
    if not declared or declared < 2:
        return {}
    groups: dict[tuple[str, ...], list[tuple[str, int]]] = {}
    for offset, row in enumerate(rows[header_row + 1:], start=header_row + 2):
        if file_col >= len(row):
            continue
        data_file = resolve(row[file_col].strip().rsplit("/", 1)[-1], known, stems)
        if not data_file:
            continue
        key = tuple(c.strip().lower() for i, c in enumerate(row) if i != file_col)
        groups.setdefault(key, []).append((data_file, offset))
    files = [f for members in groups.values() for f, _ in members]
    if len(groups) < 2 or len(set(files)) != len(files):
        return {}
    if any(len(members) != declared for members in groups.values()):
        return {}
    if not any(any(cell for cell in key) for key in groups):
        return {}
    out = {}
    for members in groups.values():
        for number, (data_file, offset) in enumerate(sorted(members, key=lambda m: natural_key(m[0])), start=1):
            out[data_file] = (str(number), offset)
    return out


def local(tag: str) -> str:
    return tag.rsplit("}", 1)[-1]


def col_index(ref: str) -> int:
    letters = re.match(r"[A-Z]+", ref).group(0)
    n = 0
    for ch in letters:
        n = n * 26 + ord(ch) - 64
    return n - 1


def xlsx_tables(data: bytes) -> list[tuple[str, list[list[str]]]]:
    """Return (sheet name, rows) with merged ranges filled from their anchor."""
    with zipfile.ZipFile(io.BytesIO(data)) as zf:
        shared: list[str] = []
        if "xl/sharedStrings.xml" in zf.namelist():
            for si in ET.fromstring(zf.read("xl/sharedStrings.xml")):
                if local(si.tag) == "si":
                    shared.append("".join(t.text or "" for t in si.iter() if local(t.tag) == "t"))
        wb = ET.fromstring(zf.read("xl/workbook.xml"))
        rels = ET.fromstring(zf.read("xl/_rels/workbook.xml.rels"))
        targets = {r.attrib["Id"]: r.attrib["Target"] for r in rels}
        out = []
        for sheet in wb.iter():
            if local(sheet.tag) != "sheet":
                continue
            rid = next(v for k, v in sheet.attrib.items() if local(k) == "id")
            target = targets[rid].lstrip("/")
            path = target if target.startswith("xl/") else f"xl/{target}"
            root = ET.fromstring(zf.read(path))
            cells: dict[tuple[int, int], str] = {}
            for c in root.iter():
                if local(c.tag) != "c" or "r" not in c.attrib:
                    continue
                ref = c.attrib["r"]
                row = int(re.search(r"\d+", ref).group(0)) - 1
                kind = c.attrib.get("t", "")
                if kind == "inlineStr":
                    value = "".join(t.text or "" for t in c.iter() if local(t.tag) == "t")
                else:
                    value = next((v.text or "" for v in c if local(v.tag) == "v"), "")
                    if kind == "s" and value.isdigit() and int(value) < len(shared):
                        value = shared[int(value)]
                value = " ".join(value.split())
                if value:
                    cells[(row, col_index(ref))] = value
            for m in root.iter():
                if local(m.tag) != "mergeCell":
                    continue
                a, _, b = m.attrib["ref"].partition(":")
                if not b:
                    continue
                r0, c0 = int(re.search(r"\d+", a).group(0)) - 1, col_index(a)
                r1, c1 = int(re.search(r"\d+", b).group(0)) - 1, col_index(b)
                anchor = cells.get((r0, c0))
                if anchor is None:
                    continue
                for r in range(r0, r1 + 1):
                    for cc in range(c0, c1 + 1):
                        cells.setdefault((r, cc), anchor)
            if not cells:
                continue
            nrows = max(r for r, _ in cells) + 1
            ncols = max(c for _, c in cells) + 1
            rows = [[cells.get((r, c), "") for c in range(ncols)] for r in range(nrows)]
            out.append((sheet.attrib.get("name", path), rows))
        return out


def delimited_table(data: bytes, delimiter: str) -> list[tuple[str, list[list[str]]]]:
    text = data.decode("utf-8-sig", errors="replace")
    rows = csv.reader(io.StringIO(text, newline=""), delimiter=delimiter)
    return [("", [[" ".join(c.split()) for c in row] for row in rows])]


def tables_for(path: Path) -> list[tuple[str, list[list[str]]]]:
    data = path.read_bytes()
    suffix = path.suffix.lower()
    if suffix == ".xlsx":
        try:
            return xlsx_tables(data)
        except (zipfile.BadZipFile, ET.ParseError, KeyError, StopIteration) as err:
            # A damaged or mislabeled workbook gives no rows; the other
            # tables of the accession are still read.
            print(f"unreadable workbook {path.name}: {type(err).__name__}", file=sys.stderr)
            return []
    if suffix == ".tsv" or suffix == ".txt":
        return delimited_table(data, "\t")
    if suffix == ".csv":
        return delimited_table(data, ",")
    return []


def stem_index(known: dict[str, str]) -> dict[str, str]:
    """Inventory names without the acquisition extension (unique stems only)."""
    extension = re.compile(r"(?i)\.(raw|wiff2?|mzml|mzxml|d|d\.zip)$")
    modifier = re.compile(r"(?i)\.(?:c|centroid|profile)$")
    counts: dict[str, list[str]] = {}
    aliases: dict[str, list[str]] = {}
    for lower, name in known.items():
        stem = extension.sub("", lower)
        if stem != lower:
            counts.setdefault(stem, []).append(name)
            bare = modifier.sub("", stem)
            if bare != stem:
                aliases.setdefault(bare, []).append(name)
    index = {stem: names[0] for stem, names in counts.items() if len(names) == 1}
    for bare, names in aliases.items():
        if bare not in counts and len(names) == 1:
            index[bare] = names[0]
    # Separator-insensitive stems (`QE1_MS.451_Juan_TP_Sample_1` names
    # `QE1_MS-451_Juan_TP_Sample_1.raw`, PXD056291), unique only.
    loose: dict[str, list[str]] = {}
    for stem, names in counts.items():
        loose.setdefault(LOOSE_PREFIX + loose_key(stem), []).extend(names)
    for key, names in loose.items():
        unique = set(names)
        if len(unique) == 1:
            index[key] = next(iter(unique))
    # Depositor sample sheets sometimes identify a run by a short, explicit
    # sample token such as ``sample01`` while the repository inventory
    # contains a prefixed acquisition name. Accept only a whole stem token
    # containing both letters and digits, and only when it identifies one
    # acquisition. This remains fail-closed for generic or repeated IDs.
    short: dict[str, list[str]] = {}
    for stem, names in counts.items():
        for token in re.findall(r"[a-z0-9]+", stem):
            if len(token) < 4 or not re.search(r"[a-z]", token) or not re.search(r"\d", token):
                continue
            short.setdefault(token, []).extend(names)
    for token, names in short.items():
        unique = set(names)
        if len(unique) == 1:
            index[SHORT_PREFIX + token] = next(iter(unique))
    return index


LOOSE_PREFIX = "\x00"
SHORT_PREFIX = "\x01"


def loose_key(stem: str) -> str:
    return re.sub(r"[._\-\s]", "_", stem.lower())


def resolve(name: str, known: dict[str, str], stems: dict[str, str]) -> str | None:
    return resolve_explicit(name, known, stems) or resolve_short_token(name, stems)


def _resolve_parts(name: str) -> tuple[str, str]:
    lower = name.strip().rsplit("/", 1)[-1].rsplit("\\", 1)[-1].lower()
    return lower, ACQUISITION.sub("", lower)


def resolve_explicit(name: str, known: dict[str, str], stems: dict[str, str]) -> str | None:
    """Resolve a value that spells out an acquisition name (exact, stem or
    separator-insensitive stem), excluding short sample-token matches."""
    lower, stem = _resolve_parts(name)
    return known.get(lower) or stems.get(stem) or stems.get(LOOSE_PREFIX + loose_key(stem))


def resolve_short_token(name: str, stems: dict[str, str]) -> str | None:
    _, stem = _resolve_parts(name)
    return stems.get(SHORT_PREFIX + stem)


def column_file_hits(values: list[str], resolver, explicit_resolver) -> tuple[int, int]:
    """(explicit filename hits, all hits) for ranking candidate file columns.

    Explicit filename matches outrank short sample-token matches, so a
    ``Sample ID`` column of ``SAMPLE01``-style tokens cannot displace a
    ``Raw file`` column that names the acquisitions."""
    hits = [v for v in values if resolver(v)]
    return sum(1 for v in hits if explicit_resolver(v)), len(hits)


def resolve_run_label(
    header: str,
    known: dict[str, str],
    stems: dict[str, str],
    experiment_files: dict[str, list[str]] | None = None,
) -> str | None:
    """Resolve a wide-result run label only when the evidence names one file.

    Search tools sometimes put ``[3] CONT1`` or ``[3] CP1`` in a quantity
    header instead of the raw filename.  A label is useful evidence when it
    is an explicitly observed experiment label, or when it is a complete
    token in exactly one inventory filename.  All candidates are collected
    before accepting one, so repeated labels and ambiguous filename tokens
    fail closed rather than assigning a result column to an arbitrary run.
    """
    candidates: set[str] = set()
    for label, files in (experiment_files or {}).items():
        if re.search(rf"(?i)(?<![a-z0-9]){re.escape(label)}(?![a-z0-9])", header):
            candidates.update(files)

    # Use the complete inventory, not a project- or accession-specific list.
    # Punctuation is a delimiter here, while embedded substrings are not.
    for data_file in known.values():
        basename = Path(data_file).name
        stem = ACQUISITION.sub("", basename)
        for token in re.findall(r"[A-Za-z0-9]+", stem):
            if len(token) < 3:
                continue
            if re.search(rf"(?i)(?<![a-z0-9]){re.escape(token)}(?![a-z0-9])", header):
                candidates.add(data_file)

    return next(iter(candidates)) if len(candidates) == 1 else None


def add_value(
    values: dict[tuple[str, str], dict[str, dict[str, str]]],
    data_file: str,
    field: str,
    value: str,
    prov: dict[str, str],
) -> None:
    value = value.strip()
    if value and value.lower() not in BLANK:
        values.setdefault((data_file, field), {}).setdefault(value, prov)


def structured_row_fields(
    accession: str,
    source: Path,
    field: str,
    value: str,
) -> list[tuple[str, str]]:
    """Map depositor-specific compound columns to explicit SDRF fields.

    These mappings are intentionally narrow. They are used only where the
    source column has a stable, self-describing format and no model inference
    is needed.
    """
    value = value.strip()
    if not value:
        return []
    if accession == "PXD056291" and field == "condition":
        treatment, separator, cell_type = value.rpartition("_")
        if separator and cell_type.lower() in {"nscs", "diff"} and treatment.strip():
            return [("treatment", treatment.strip()), ("cell_type", cell_type)]
        return []
    if accession == "PXD071329" and field == "sample_label":
        # MS-DAP calls the construct/sample group `sample`; it is a direct
        # genotype-like biological factor for this TurboID experiment.
        return [("genotype", value)]
    if accession == "PXD038674" and field == "experiment":
        match = re.fullmatch(r"(?:OB)?(CRC|Ctrl)_(\d+)_(\d+)", value, re.I)
        if not match:
            return []
        disease = "colorectal cancer" if match.group(1).lower() == "crc" else "normal"
        return [
            ("disease", disease),
            ("individual", match.group(2)),
            ("technical_replicate", str(int(match.group(3)))),
        ]
    if accession == "PXD067559" and field == "condition":
        match = re.fullmatch(r"Ai_BRep(\d+)_(\d+(?:\.\d+)?)h", value, re.I)
        if not match:
            return []
        return [
            ("biological_replicate", match.group(1)),
            ("time", f"{match.group(2)} h"),
            ("treatment", "Bevacizumab"),
        ]
    return [(field, value)]


def sibling_technical_replicates(known: dict[str, str]) -> dict[str, str]:
    """Read a strict replicate series from non-acquisition sibling names.

    A value is accepted only when every acquisition file has one uniquely
    matching sibling, every sibling names one acquisition, and the values are
    a balanced contiguous series. This keeps words such as ``inj2ul`` and
    unrelated result files out of the metadata.
    """
    acquisitions = [name for name in known.values() if ACQUISITION.search(name)]
    siblings = [name for name in known.values() if not ACQUISITION.search(name)]
    if len(acquisitions) < 2 or not siblings:
        return {}
    acquisition_markers: list[tuple[str, re.Pattern[str]]] = []
    for data_file in acquisitions:
        stem = ACQUISITION.sub("", data_file.lower())
        if len(Path(stem).name) < 6:
            continue
        acquisition_markers.append(
            (
                data_file,
                re.compile(rf"(?<![a-z0-9]){re.escape(Path(stem).name)}(?![a-z0-9])"),
            )
        )
    matches: dict[str, list[tuple[str, str]]] = {}
    for sibling in siblings:
        found: list[tuple[str, str]] = []
        sibling_lower = sibling.lower()
        for data_file, marker in acquisition_markers:
            if not marker.search(sibling_lower):
                continue
            residual = marker.sub(" ", sibling_lower)
            tokens = {
                token.group(1).lstrip("0") or "0"
                for token in TECHNICAL_REPLICATE_TOKEN.finditer(residual)
            }
            if len(tokens) == 1:
                found.append((data_file, next(iter(tokens))))
        if len(found) > 1:
            return {}
        if len(found) == 1:
            matches[sibling] = found
    by_file: dict[str, set[str]] = {}
    for found in matches.values():
        data_file, value = found[0]
        by_file.setdefault(data_file, set()).add(value)
    if set(by_file) != set(acquisitions) or any(len(values) != 1 for values in by_file.values()):
        return {}
    values = {next(iter(found)) for found in by_file.values()}
    numbers = sorted(int(value) for value in values)
    if len(numbers) < 2 or numbers != list(range(1, len(numbers) + 1)):
        return {}
    counts = {value: sum(next(iter(found)) == value for found in by_file.values()) for value in values}
    if len(set(counts.values())) != 1:
        return {}
    return {data_file: next(iter(found)) for data_file, found in by_file.items()}


def embedded_fraction_values(
    rows: list[list[str]], header_row: int, file_col: int,
    known: dict[str, str], stems: dict[str, str]
) -> dict[str, tuple[str, int]]:
    """Return guarded ordinal fractions embedded at the end of Condition."""
    header = rows[header_row]
    condition_col = next((i for i, value in enumerate(header) if CONDITION_HEADER.match(value)), None)
    if condition_col is None:
        return {}
    records: list[tuple[str, str, str, int]] = []
    for offset, row in enumerate(rows[header_row + 1:], start=header_row + 2):
        if max(file_col, condition_col) >= len(row):
            continue
        data_file = resolve(row[file_col], known, stems)
        match = EMBEDDED_FRACTION.search(row[condition_col].strip())
        if not data_file or not match:
            continue
        prefix = row[condition_col][:match.start()].rstrip("_ -").lower()
        records.append((data_file, prefix, match.group(1).upper(), offset))
    groups: dict[str, set[str]] = {}
    for _, prefix, code, _ in records:
        groups.setdefault(prefix, set()).add(code)
    if len(groups) < 2 or any(len(codes) < 2 for codes in groups.values()):
        return {}
    code_sets = {tuple(sorted(codes)) for codes in groups.values()}
    if len(code_sets) != 1:
        return {}
    codes = next(iter(code_sets))
    if all(code.isdigit() for code in codes):
        mapping = {code: str(int(code)) for code in codes if int(code) > 0}
        if len(mapping) != len(codes):
            return {}
    else:
        mapping = {code: str(index) for index, code in enumerate(codes, start=1)}
    out: dict[str, tuple[str, int]] = {}
    for data_file, _, code, offset in records:
        if code not in mapping or data_file in out and out[data_file][0] != mapping[code]:
            return {}
        out[data_file] = (mapping[code], offset)
    return out


def file_column(rows: list[list[str]], known: dict[str, str], stems: dict[str, str]) -> tuple[int, int] | None:
    """(header row, column) of the column whose values name inventory files.

    The header row is the row above the first value that names a file, so
    that title rows above the header are skipped.
    """
    best, best_hits = None, (0, 0)
    width = max((len(r) for r in rows[:21 + FILE_COLUMN_SCAN_ROWS]), default=0)
    for col in range(width):
        first = next(
            (i for i, r in enumerate(rows[1:21], start=1) if col < len(r) and resolve(r[col], known, stems)),
            None,
        )
        if first is None:
            continue
        body = rows[first: first + FILE_COLUMN_SCAN_ROWS]
        values = [r[col] for r in body if col < len(r) and r[col].strip()]
        explicit, hits = column_file_hits(
            values,
            lambda v: resolve(v, known, stems),
            lambda v: resolve_explicit(v, known, stems),
        )
        if hits >= 3 and hits * 2 >= len(values) and (explicit, hits) > best_hits:
            best, best_hits = (first - 1, col), (explicit, hits)
    return best


def cellosaurus_names(tables: list[list[list[str]]]) -> dict[str, str]:
    """Lowercase row value -> Cellosaurus accession, from rows that have one."""
    found: dict[str, set[str]] = {}
    for rows in tables:
        for row in rows:
            accessions = {c for c in row if CELLOSAURUS.match(c)}
            if len(accessions) != 1:
                continue
            accession = next(iter(accessions))
            for cell in row:
                if cell and not CELLOSAURUS.match(cell):
                    found.setdefault(cell.lower(), set()).add(accession)
    return {name: next(iter(acc)) for name, acc in found.items() if len(acc) == 1}


def inventory(files_json: Path) -> dict[str, str]:
    data = json.loads(files_json.read_text())
    items = data if isinstance(data, list) else data.get("files") or data.get("_embedded", {}).get("files", [])
    return {str(i.get("fileName", "")).strip().lower(): str(i.get("fileName", "")).strip() for i in items if i.get("fileName")}


def description_organism(description: str) -> str | None:
    """Organism stated by a run-group description; mixtures are not one taxon."""
    if MIXTURE.search(description):
        return "not applicable"
    taxa = [taxon for taxon, rx in DESCRIPTION_TAXA.items() if rx.search(description)]
    return taxa[0] if len(taxa) == 1 else None


def tag_tokens(cell: str) -> list[str]:
    """File tags from a cell such as '20221126 (40 cells & sc), 20221129 (sc)'."""
    cell = re.sub(r"\([^)]*\)", " ", cell)
    tokens = re.split(r"[,;/&]|\band\b|\s+", cell)
    return [t.strip() for t in tokens if len(t.strip()) >= 4 and re.search(r"\d", t)]


def tag_table_values(
    rows: list[list[str]], known: dict[str, str], prov_base: dict[str, str]
) -> dict[tuple[str, str], dict[str, dict[str, str]]]:
    values: dict[tuple[str, str], dict[str, dict[str, str]]] = {}
    header_row = next(
        (i for i, r in enumerate(rows[:20])
         if any(TAG_HEADER.match(c) for c in r) and any(DESCRIPTION_HEADER.match(c) for c in r)),
        None,
    )
    if header_row is None:
        return values
    header = rows[header_row]
    tag_col = next(i for i, c in enumerate(header) if TAG_HEADER.match(c))
    desc_col = next(i for i, c in enumerate(header) if DESCRIPTION_HEADER.match(c))
    for offset, row in enumerate(rows[header_row + 1:], start=header_row + 2):
        if max(tag_col, desc_col) >= len(row):
            continue
        organism = description_organism(row[desc_col])
        if not organism:
            continue
        for token in tag_tokens(row[tag_col]):
            bounded = re.compile(rf"(?i)(?:^|[_\-.\s]){re.escape(token)}(?:[_\-.\s]|$)")
            for data_file in known.values():
                if bounded.search(data_file):
                    prov = {**prov_base, "source_row": str(offset)}
                    values.setdefault((data_file, "organism"), {}).setdefault(organism, prov)
    return values


def result_table(
    header: list[str], rows: list[list[str]], file_col: int, known: dict[str, str], stems: dict[str, str]
) -> bool:
    """True for search result tables (one row per peptide or protein site, or
    a search engine run summary such as MaxQuant ``summary.txt``).

    A run table has one row per data file, or one per channel or sample of a
    data file. A result table names each data file in many rows or has
    identification count columns. Its fraction column is the setting of the
    search engine, not the fraction of the study.
    """
    if sum(1 for c in header if RESULT_HEADER.search(c)) >= 2:
        return True
    counts: dict[str, int] = {}
    for row in rows:
        if file_col < len(row):
            data_file = resolve(row[file_col].strip().rsplit("/", 1)[-1], known, stems)
            if data_file:
                counts[data_file] = counts.get(data_file, 0) + 1
    return bool(counts) and sum(counts.values()) > MAX_ROWS_PER_FILE * len(counts)


def extract(
    accession: str, sources: list[Path], known: dict[str, str],
    organisms: list[str] | None = None, declared_tech_reps: int | None = None,
    archives: dict[str, list[str]] | None = None, protocol_text: str = "",
) -> tuple[list[dict[str, str]], list[str]]:
    """Per-file values for inventory files plus range rows for abbreviated series.

    A range row names a first acquisition and the tail of the last one; the
    files themselves may live inside an archive, so they need not be in
    ``known``. The archive named in the row must be in ``known``.

    ``organisms`` (the PRIDE-declared scientific names) enables the organism
    of runs from the gene symbols of search result tables
    (``result_table_species``). ``declared_tech_reps`` (the technical
    replicate count that the protocol states) enables technical replicates
    from run tables with repeated rows (``identical_row_replicates``).
    Files named ``pridehead_*`` are the first part of a large result table
    and are read for gene symbols only. ``archives`` (archive file -> member
    data files) gives the members of the archive that a result table is
    named after the table species, when its run labels are not file names.
    """
    values: dict[tuple[str, str], dict[str, dict[str, str]]] = {}
    ranges: list[dict[str, str]] = []
    stems = stem_index(known)
    loaded = [(source, sheet, rows) for source in sources for sheet, rows in tables_for(source)]
    cell_line_accessions = cellosaurus_names([rows for _, _, rows in loaded])
    experiment_files: dict[str, set[str]] = {}
    for _, sheet, rows in loaded:
        if not re.search(r"(?i)raw files?", sheet):
            continue
        header_row = next(
            (
                i
                for i, row in enumerate(rows[:20])
                if any(re.fullmatch(r"(?i)\s*name\s*", c) for c in row)
                and any(re.fullmatch(r"(?i)\s*experiment\s*", c) for c in row)
            ),
            None,
        )
        if header_row is None:
            continue
        header = rows[header_row]
        name_col = next(i for i, c in enumerate(header) if re.fullmatch(r"(?i)\s*name\s*", c))
        experiment_col = next(
            i for i, c in enumerate(header) if re.fullmatch(r"(?i)\s*experiment\s*", c)
        )
        for row in rows[header_row + 1 :]:
            if max(name_col, experiment_col) >= len(row):
                continue
            label = row[experiment_col].strip()
            data_file = resolve(row[name_col].strip(), known, stems)
            if label and data_file:
                experiment_files.setdefault(label.lower(), set()).add(data_file)
    experiment_files = {
        label: sorted(files) for label, files in experiment_files.items() if files
    }
    for source, sheet, rows in loaded:
        per_run, table_species = result_table_species(
            rows, known, stems, organisms or [], experiment_files
        )
        for data_file, (species, count) in per_run.items():
            values.setdefault((data_file, "organism"), {}).setdefault(
                species,
                {"source_file": source.name, "source_sheet": sheet,
                 "source_row": f"gene symbols of {count} identified proteins"},
            )
        archive = table_archive(source.name, archives or {}) if table_species else None
        members = [resolve(member, known, stems) for member in (archives or {}).get(archive or "", [])]
        # A truncated pridehead_ report may classify only the first runs. Do
        # not spread that partial observation to the remaining archive members.
        if (
            archive
            and members
            and not source.name.startswith("pridehead_")
            and (not per_run or all(member in per_run for member in members if member))
        ):
            for data_file in members:
                if data_file and data_file not in per_run:
                    values.setdefault((data_file, "organism"), {}).setdefault(
                        table_species,
                        {"source_file": source.name, "source_sheet": sheet,
                         "source_row": f"gene symbols of every classified run; members of {archive}"},
                    )
        if source.name.startswith("pridehead_"):
            continue
        cut = next(
            ((i, c) for i, r in enumerate(rows) for c in r if DIANN_TRYPSIN_CUT.search(c)), None
        )
        if cut is not None:
            prov = {"source_file": source.name, "source_sheet": sheet, "source_row": str(cut[0] + 1)}
            for data_file in known.values():
                if ACQUISITION.search(data_file):
                    values.setdefault((data_file, "search_cleavage_agent"), {}).setdefault(TRYPSIN, prov)
        header_row = next(
            (i for i, r in enumerate(rows[:20]) if any(FILE_HEADER.match(SDRF_HEADER.sub(r"\1", c)) for c in r)),
            None,
        )
        found = file_column(rows, known, stems)
        if found is not None and (header_row is None or found[0] == header_row):
            header_row = found[0]
        if header_row is None:
            base = {"source_file": source.name, "source_sheet": sheet}
            for key, by_value in tag_table_values(rows, known, base).items():
                for value, prov in by_value.items():
                    values.setdefault(key, {}).setdefault(value, prov)
            continue
        raw_header = rows[header_row]
        header = [SDRF_HEADER.sub(r"\1", c) for c in raw_header]
        if found is not None and found[0] == header_row:
            file_col = found[1]
        else:
            file_col = next(i for i, c in enumerate(header) if FILE_HEADER.match(c))
        if accession == "PXD056291":
            block_files = [i for i, c in enumerate(header) if FILE_HEADER.match(c)]
            block_conditions = [i for i, c in enumerate(header) if CONDITION_HEADER.match(c)]
            block_biological = [
                i for i, c in enumerate(header) if re.fullmatch(r"(?i)biological replicate", c.strip())
            ]
            block_technical = [
                i for i, c in enumerate(header) if re.fullmatch(r"(?i)technical replicate", c.strip())
            ]
            if len(block_files) >= 2 and len(block_conditions) >= 2:
                for offset, row in enumerate(rows[header_row + 1:], start=header_row + 2):
                    for block, block_file in enumerate(block_files):
                        if block_file >= len(row):
                            continue
                        data_file = resolve(row[block_file], known, stems)
                        if not data_file:
                            continue
                        start = block_file
                        end = block_files[block + 1] if block + 1 < len(block_files) else len(header)
                        columns = {
                            "condition": next((i for i in block_conditions if start <= i < end), None),
                            "biological_replicate": next((i for i in block_biological if start <= i < end), None),
                            "technical_replicate": next((i for i in block_technical if start <= i < end), None),
                        }
                        prov = {
                            "source_file": source.name,
                            "source_sheet": sheet,
                            "source_row": str(offset),
                        }
                        for field, column in columns.items():
                            if column is None or column >= len(row):
                                continue
                            for output_field, output_value in structured_row_fields(
                                accession, source, field, row[column]
                            ):
                                add_value(values, data_file, output_field, output_value, prov)
                continue
        field_cols = {
            field: i for field, rx in FIELD_HEADERS.items() for i, c in enumerate(header) if rx.match(c)
        }
        # Preserve arbitrary SDRF factor columns from depositor design tables.
        # Their names are semantic evidence, so keep the exact factor name and
        # let the Rust projection layer add the corresponding output column.
        # Duplicate factor headers are all read: the per-file conflict check
        # below then rejects disagreeing values instead of keeping the last
        # column silently, and agreeing duplicates still give one value.
        duplicate_factor_cols: list[tuple[str, int]] = []
        for i, c in enumerate(raw_header):
            match = FACTOR_HEADER.match(c)
            if match:
                key = f"factor value[{match.group(1).strip()}]"
                if key in field_cols:
                    duplicate_factor_cols.append((key, i))
                else:
                    field_cols[key] = i
        range_col = next((i for i, c in enumerate(header) if RANGE_HEADER.match(c)), None)
        archive_col = next((i for i, c in enumerate(header) if ARCHIVE_HEADER.match(c)), None)
        embedded = embedded_fraction_values(rows, header_row, file_col, known, stems)
        if not field_cols and not embedded:
            continue
        if accession == "PXD067559" and "condition" in field_cols:
            # Compound condition values are handled by structured_row_fields
            # in the normal row loop below so explicit fraction and replicate
            # columns remain available to the same data file.
            pass
        if result_table(header, rows[header_row + 1:], file_col, known, stems):
            continue
        for data_file, (number, source_row) in identical_row_replicates(
            rows, header_row, file_col, known, stems, declared_tech_reps
        ).items():
            values.setdefault((data_file, "technical_replicate"), {}).setdefault(
                number,
                {"source_file": source.name, "source_sheet": sheet, "source_row": str(source_row)},
            )
        fraction_col = field_cols.get("fraction_identifier")
        if fraction_col is not None:
            # A fraction series has at least two fractions of one sample. One
            # value for all files, or one value per experiment, is a search
            # engine setting (MaxQuant fraction groups for match between
            # runs), not a fraction of the study.
            group_col = next((i for i, c in enumerate(header) if GROUP_HEADER.match(c)), None)
            groups: dict[str, set[str]] = {}
            for row in rows[header_row + 1:]:
                if fraction_col < len(row) and file_col < len(row) and resolve(
                    row[file_col].strip().rsplit("/", 1)[-1], known, stems
                ):
                    group = row[group_col].strip() if group_col is not None and group_col < len(row) else ""
                    groups.setdefault(group, set()).add(row[fraction_col].strip().lower())
            if not any(len(values - BLANK) >= 2 for values in groups.values()):
                del field_cols["fraction_identifier"]
                if not field_cols and not embedded:
                    continue
        for data_file, (value, source_row) in embedded.items():
            values.setdefault((data_file, "fraction_identifier"), {}).setdefault(
                value, {"source_file": source.name, "source_sheet": sheet, "source_row": str(source_row)}
            )
        for offset, row in enumerate(rows[header_row + 1:], start=header_row + 2):
            if file_col >= len(row):
                continue
            name = row[file_col].strip().rsplit("/", 1)[-1]
            cell = lambda col: row[col].strip() if col is not None and col < len(row) else ""
            prov = {"source_file": source.name, "source_sheet": sheet, "source_row": str(offset)}
            tail = cell(range_col)
            archive = known.get(cell(archive_col).lower(), "")
            if tail.lower() not in BLANK and archive and name:
                for field, col in [*field_cols.items(), *duplicate_factor_cols]:
                    value = cell(col)
                    if value.lower() in BLANK:
                        continue
                    if field == "cleavage_agent":
                        value = cleavage_term(value)
                        if value is None:
                            continue
                    for output_field, output_value in structured_row_fields(
                        accession, source, field, value
                    ):
                        ranges.append({
                            "accession": accession, "data_file": name, "field": output_field,
                            "value": output_value, **prov, "range_end": tail,
                            "archive_file": archive,
                        })
                continue
            data_file = resolve(name, known, stems) or (name if archive else None)
            if not data_file:
                continue
            for field, col in [*field_cols.items(), *duplicate_factor_cols]:
                value = cell(col)
                if value.lower() in BLANK:
                    continue
                if field == "cleavage_agent":
                    value = cleavage_term(value)
                    if value is None:
                        continue
                for output_field, output_value in structured_row_fields(
                    accession, source, field, value
                ):
                    add_value(values, data_file, output_field, output_value, prov)
                    accession_value = (
                        cell_line_accessions.get(output_value.lower())
                        if output_field == "cell_line"
                        else None
                    )
                    if accession_value:
                        add_value(values, data_file, "cellosaurus_accession", accession_value, prov)
    for data_file, value in sibling_technical_replicates(known).items():
        if (data_file, "technical_replicate") in values:
            continue
        values.setdefault((data_file, "technical_replicate"), {}).setdefault(
            value,
            {"source_file": "PRIDE sibling file name", "source_sheet": "", "source_row": ""},
        )
    complete_explicit_two_taxon_organisms(values, known, organisms or [], protocol_text)
    out, conflicts = [], []
    for (data_file, field), by_value in sorted(values.items()):
        if len(by_value) != 1:
            conflicts.append(f"{accession} {data_file} {field}: {sorted(by_value)}")
            continue
        value, prov = next(iter(by_value.items()))
        out.append({"accession": accession, "data_file": data_file, "field": field, "value": value, **prov,
                    "range_end": "", "archive_file": ""})
    filtered = out + ranges
    for field, minimum in (("cleavage_agent", 2), ("organism_part", 2), ("sex", 2)):
        observed = {r["value"].strip().lower() for r in filtered if r["field"] == field}
        if len(observed) < minimum:
            filtered = [r for r in filtered if r["field"] != field]
    return filtered, conflicts


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--accession", required=True)
    parser.add_argument("--files-json", required=True, type=Path, help="PRIDE snapshot files/<PXD>.json")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("sources", nargs="+", type=Path, help="depositor .xlsx/.tsv/.csv tables")
    args = parser.parse_args()
    rows, conflicts = extract(args.accession.upper(), args.sources, inventory(args.files_json))
    for line in conflicts:
        print(f"conflict (dropped): {line}", file=sys.stderr)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=FIELDS, delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    print(json.dumps({"rows": len(rows), "conflicts": len(conflicts)}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
