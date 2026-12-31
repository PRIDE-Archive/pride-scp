#!/usr/bin/env python3
"""Read the searched modifications and the cleavage agent from search engine
files that depositors upload.

For each accession, this tool looks in the PRIDE file list for MaxQuant
parameter files (``mqpar*.xml``, ``summary.txt`` and
``experimentalDesign(Template).txt``), pepXML and mzIdentML files
(``*.pep.xml``, ``*.mzid``, ``*.mzid.gz``, only the first bounded part). It
also looks inside ZIP archives of the project (for example ``txt.zip``) and
reads only the matching members, through HTTP range requests. The files are
stored in ``<annotations-dir>/<PXD>/sources/search_*`` and recorded in
``sources/search_manifest.tsv``.

Then it writes ``<PXD>.search_params.row_metadata.tsv`` (the columns of
``extract_depositor_row_metadata.py``) with the fields ``search_modifications``,
``fraction_identifier`` and ``search_cleavage_agent`` for each data file. The
modification value is the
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
* mzIdentML: the enzyme of the search protocol (``EnzymeName``) for the
  input spectra files (``SpectraData``). Only the cleavage agent.
* ``experimentalDesign(Template).txt``: the MaxQuant fraction and experiment
  for each named raw file.
* pepXML: the ``sample_enzyme`` and ``msms_run_summary`` raw-file mapping.

The cleavage agent comes from the enzymes of the search (``enzymes`` and
``enzymeMode`` of mqpar.xml, ``Enzyme`` and ``Enzyme mode`` of summary.txt,
``EnzymeName`` of mzIdentML), see ``enzyme_value``.

When a project has no readable search enzyme, an explicit publication or
supplementary-method statement such as ``tryptic digestion`` or ``digested
with trypsin`` is used as project-scoped evidence. Ambiguous or mixed enzyme
mentions remain unresolved.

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
import html
import io
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import xml.etree.ElementTree as ET
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import fetch_depositor_sources as depositor  # noqa: E402
import list_archive_members as archives  # noqa: E402
import extract_depositor_row_metadata as rows_tool  # noqa: E402

_UNIMOD_CANDIDATES = (
    Path(__file__).resolve().parents[1] / "crates/pride-scp-sdrf/templates/unimod.json",
    Path(__file__).resolve().parent / "templates/unimod.json",
    Path(os.environ.get("PRIDE_SCP_TEMPLATE_DIR", "")) / "unimod.json",
)
PARAM_FILE = re.compile(
    r"(?i)(?:^|/)([^/]*(?:mqpar[^/]*\.xml|summary\.txt|experimentalDesign(?:Template)?\.txt|parameters(?:\.txt)?|\.pdStudy))$"
)
SEARCH_BINARY_FILE = re.compile(r"(?i)\.(?:msf|pdresult|sne)$")
SEARCH_BINARY_HEAD = 16 << 20
SEARCH_BINARY_RETRY_HEAD = 64 << 20
# Each binary head is a slow range read (16-64 MB). Projects with one search
# file per run would read all of them; a few agreeing files are enough.
MAX_SEARCH_BINARIES = 3
# ProteinPilot FDR reports (`*_FDR.xlsx`). Their `Search Summary` sheet gives
# the `Digestion` of the Paragon search. Only that sheet and the shared
# strings up to the label are read, in range requests. On 75 curated projects
# of sdrf-annotated-datasets with such a report, 36 reports gave a value; it
# matched all 32 curated cleavage agents that name an enzyme (the other 4
# references are `not applicable`). 24 older reports have no such sheet.
PROTEINPILOT_FDR = re.compile(r"(?i)fdr\.xlsx$")
MAX_PROTEINPILOT_REPORTS = 2
PROTEINPILOT_SHEET_LIMIT = 32 << 20
PROTEINPILOT_STRINGS_HEAD = 64 << 20
# mzIdentML: the search protocol (enzymes) and the input spectra files are in
# the first part of the file. Only this part is read.
MZID_FILE = re.compile(r"(?i)(?:^|/)[^/]*\.mzid(?:\.gz)?$")
MZID_HEAD_MB = 16
PEPXML_FILE = re.compile(r"(?i)(?:^|/)[^/]*\.pep\.xml(?:\.gz)?$")
PEPXML_HEAD_MB = 4
# MaxQuant proteinGroups.txt: the gene symbols of the first rows tell the
# species of each experiment (`rows_tool.gene_symbol_species`). Only the first
# compressed bytes of the member are read.
PROTEIN_GROUPS = re.compile(r"(?i)(?:^|[/_])proteinGroups\.txt$")
PROTEIN_GROUPS_HEAD_MB = 2
ARCHIVE_EVIDENCE = re.compile(
    r"(?i)(?:^|/)(?:experimentalDesign(?:Template)?\.txt|[^/]+(?:report|ptxqc)[^/]*\.pdf)$"
)
# experimentalDesign.txt and PTXQC/MaxQuant report PDFs read per ZIP archive,
# separately from --max-members (an archive can hold one copy per folder).
MAX_ARCHIVE_EVIDENCE_MEMBERS = 10
DATA_EXT = re.compile(r"(?i)\.(raw|wiff2?|d|mzml|mzxml)$")
FIELD = "search_modifications"
FRACTION_FIELD = "fraction_identifier"
ENZYME_FIELD = "search_cleavage_agent"
NO_FRACTION_FIELD = "maxquant_no_fraction"
ORGANISM_FIELD = "organism"
# MaxQuant enzyme names -> PSI-MS cleavage agent terms (MS:1001045 children).
# ``Trypsin/P`` and ``LysC/P`` (no proline rule) give the base enzyme: the
# curated SDRFs name the enzyme of the sample preparation, and the search
# setting is not a different enzyme (see ``sample_enzyme``).
MQ_ENZYMES = {
    "trypsin": "NT=Trypsin;AC=MS:1001251",
    "trypsin/p": "NT=Trypsin;AC=MS:1001251",
    "lysc": "NT=Lys-C;AC=MS:1001309",
    "lys-c": "NT=Lys-C;AC=MS:1001309",
    "lysc/p": "NT=Lys-C;AC=MS:1001309",
    "lys-c/p": "NT=Lys-C;AC=MS:1001309",
    "lysn": "NT=Lys-N;AC=MS:1003093",
    "argc": "NT=Arg-C;AC=MS:1001303",
    "arg-c": "NT=Arg-C;AC=MS:1001303",
    "aspn": "NT=Asp-N;AC=MS:1001304",
    "asp-n": "NT=Asp-N;AC=MS:1001304",
    "gluc": "NT=glutamyl endopeptidase;AC=MS:1001917",
    "glu-c": "NT=glutamyl endopeptidase;AC=MS:1001917",
    "chymotrypsin": "NT=Chymotrypsin;AC=MS:1001306",
    "chymotrypsin+": "NT=Chymotrypsin;AC=MS:1001306",
    "thermolysin": "NT=Thermolysin;AC=MS:1003979",
    "thermolysin+": "NT=Thermolysin;AC=MS:1003979",
    "pepsina": "NT=PepsinA;AC=MS:1001311",
}
UNSPECIFIC = "NT=unspecific cleavage;AC=MS:1001956"
# PSI-MS search variants -> the enzyme of the sample preparation.
SAMPLE_ENZYME = {
    "MS:1001313": "NT=Trypsin;AC=MS:1001251",
    "MS:1001310": "NT=Lys-C;AC=MS:1001309",
}
PUBLICATION_ENZYME_PATTERNS = {
    "NT=Trypsin;AC=MS:1001251": re.compile(
        r"(?is)\b(?:tryptic\s+(?:digestion|digest|cleavage)|"
        r"(?:samples?|proteins?|peptides?)\s+were\s+digested\s+with\s+trypsin|"
        r"digested(?:\s+\w+){0,12}\s+with\s+(?:modified\s+)?trypsin|"
        r"trypsin\s+digestion)\b"
    ),
    "NT=Lys-C;AC=MS:1001309": re.compile(
        r"(?is)\b(?:lys[- ]?c\s+(?:digestion|digest|cleavage)|"
        r"(?:samples?|proteins?|peptides?)\s+were\s+digested\s+with\s+lys[- ]?c|"
        r"digested(?:\s+\w+){0,12}\s+with\s+(?:endoproteinase\s+)?lys[- ]?c)\b"
    ),
    "NT=PepsinA;AC=MS:1001311": re.compile(
        r"(?is)\b(?:pepsin\s+(?:digestion|digest|cleavage)|"
        r"(?:samples?|proteins?|peptides?)\s+were\s+digested\s+with\s+pepsin|"
        r"digested\s+with\s+pepsin)\b"
    ),
}
PUBLICATION_COMPARISON_CUE = re.compile(
    r"(?i)\b(?:unlike|in\s+contrast\s+to|compared\s+(?:with|to)|rather\s+than|instead\s+of|whereas|versus|vs\.?)\b"
)
PUBLICATION_UNSUPPORTED_ENZYME = re.compile(
    r"(?i)\b(?:chymotrypsin|glu[- ]?c|asp[- ]?n|arg[- ]?c|lys[- ]?n|pepsin|elastase|thermolysin|proteinase\s+k)\b"
)
# These projects have a deposited publication/SI source that is authoritative
# for sample digestion, while the search parameter preview is incomplete.
# Keep the network fetch bounded and explicit rather than downloading every
# project's supplementary package during a 100-accession run.
PUBLICATION_SUPPLEMENT_ACCESSIONS = {"PXD035400"}
# PXD037117 has one mzIdentML result per raw file. Its organism assignment is
# encoded in each SearchDatabase, so truncating the source set leaves valid
# rows unresolved. Keep the full download bounded to this known project.
FULL_MZID_ACCESSIONS = {"PXD037117"}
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
    unimod_json = next((path for path in _UNIMOD_CANDIDATES if path.is_file()), None)
    if unimod_json is None:
        raise FileNotFoundError(
            "cannot locate unimod.json; checked "
            + ", ".join(str(path) for path in _UNIMOD_CANDIDATES)
        )
    data = json.loads(unimod_json.read_text(encoding="utf-8"))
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


def mqpar_fasta_paths(text: str) -> list[str]:
    """FASTA paths of an mqpar.xml: ``<fastaFilePath>path</fastaFilePath>``
    (MaxQuant 1.6 and later) or ``<fastaFiles><string>path</string>`` (older)."""
    root = mqpar_root(text)
    if root is None:
        return []
    paths = []
    for el in root.iter():
        tag = el.tag.rsplit("}", 1)[-1]
        if tag == "fastaFilePath" and (el.text or "").strip():
            paths.append(el.text.strip())
        elif tag == "fastaFiles":
            paths.extend(strings(el))
    return paths


def parameter_fasta_paths(text: str) -> list[str]:
    for line in text.splitlines():
        if line.split("\t", 1)[0].strip().lower() == "fasta file":
            return split_names(line.split("\t", 1)[1] if "\t" in line else "")
    return []


def declared_organisms(project_path: Path) -> list[tuple[str, str, str]]:
    if not project_path.exists():
        return []
    out = []
    for organism in json.loads(project_path.read_text(encoding="utf-8")).get("organisms", []):
        name = str(organism.get("name", organism.get("value", ""))).strip()
        accession = str(organism.get("accession", ""))
        scientific = re.sub(r"\s*\([^()]*\)\s*$", "", name).strip()
        common = re.search(r"\(([^()]*)\)", name)
        taxid = re.search(r"(?i)(?:NEWT|NCBITaxon):([0-9]+)", accession)
        if name and scientific:
            out.append((scientific, common.group(1).strip() if common else "", taxid.group(1) if taxid else ""))
    return out


def fasta_organism(path: str, organisms: list[tuple[str, str, str]]) -> str | None:
    matches = fasta_organisms(path, organisms)
    return next(iter(matches)) if len(matches) == 1 else None


def fasta_organisms(path: str, organisms: list[tuple[str, str, str]]) -> set[str]:
    """Every declared organism named by one FASTA basename."""
    base = Path(re.split(r"[\\/]", path)[-1]).stem
    normalized = re.sub(r"[^a-z0-9]", "", base.lower())
    matches = set()
    for scientific, common, taxid in organisms:
        sci = re.sub(r"[^a-z0-9]", "", scientific.lower())
        if sci and sci in normalized:
            matches.add(scientific)
            continue
        if common and re.search(r"(?i)(?<![a-z])" + re.escape(common) + r"(?![a-z])", base.replace("_", " ")):
            matches.add(scientific)
            continue
        if taxid and re.search(r"(?<![0-9])" + re.escape(taxid) + r"(?![0-9])", base):
            matches.add(scientific)
    return matches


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


def sample_enzyme(term: str) -> str:
    """The enzyme of the sample preparation for a search engine term."""
    accession = re.search(r"AC=(MS:\d+)", term)
    return SAMPLE_ENZYME.get(accession.group(1), term) if accession else term


def enzyme_value(names: list[str], mode: str) -> str | None:
    """SDRF cleavage agent for the enzymes and the enzyme mode of a search.

    ``mode`` is the MaxQuant enzyme mode (``0``/``Specific``,
    ``1``/``Semispecific``, ``2``/``Unspecific``) or ``""``. An unspecific
    search gives ``unspecific cleavage``. Two or more enzymes give trypsin
    when one of them is trypsin (the SDRF cell has space for one enzyme, see
    ``primary_cleavage_first`` in the agent), else no value. An unknown name
    gives no value (fail closed).
    """
    mode = mode.strip().lower()
    if mode in ("2", "unspecific"):
        return UNSPECIFIC
    if mode not in ("", "0", "1", "specific", "semispecific", "semi-specific"):
        return None
    terms = []
    for name in names:
        raw = name.strip().lower()
        if raw in {"no enzyme", "no-enzyme", "no_enzyme", "no cleavage", "no-cleavage", "nonspecific", "non-specific", "non_specific", "non specific", "unspecific", "non-specific cleavage", "non specific cleavage", "unspecific cleavage"}:
            term = UNSPECIFIC
        else:
            term = MQ_ENZYMES.get(raw)
        if term is None:
            return None
        if term not in terms:
            terms.append(term)
    if len(terms) == 1:
        return terms[0]
    return next((t for t in terms if t.startswith("NT=Trypsin")), None)


def publication_enzyme_values(text: str) -> set[str]:
    """Return only explicit, supported sample-digestion terms from prose.

    This intentionally recognizes a narrow set of methods phrases. A bare
    mention of an enzyme in a reference list, search description, or mixed
    protocol is not enough to project a cleavage agent into every row.
    """
    # A named second protease makes a partial ontology match unsafe. In
    # particular, FPXIII/aspergillopepsin is not in our validator cache, so
    # do not emit PepsinA alone for a mixed-protease statement.
    if re.search(r"(?i)\b(?:fpx\s*iii|fpxiii|aspergillopepsin)\b", text):
        return set()
    found: set[str] = set()
    kept: list[str] = []
    for clause in re.split(r"(?<=[.;,:])\s+|\n+", text):
        # A comparison clause ("Unlike samples digested with trypsin, ...")
        # describes other samples, not the deposited ones.
        comparison = PUBLICATION_COMPARISON_CUE.search(clause)
        if comparison:
            # A leading comparison describes other samples. A trailing cue
            # excludes only the alternative that follows a positive claim.
            if not clause[: comparison.start()].strip():
                continue
            clause = clause[: comparison.start()]
        hits = {term for term, pattern in PUBLICATION_ENZYME_PATTERNS.items() if pattern.search(clause)}
        # A positive digestion statement that names an enzyme without a
        # supported term leaves the sample enzyme unresolved.
        if re.search(r"(?i)\bdigest", clause) and PUBLICATION_UNSUPPORTED_ENZYME.search(clause):
            return set()
        found |= hits
        kept.append(clause)
    values = found
    text = " ".join(kept)
    # Sequential and mixture wording often names the second enzyme in the
    # same digestion sentence without repeating "digested with". Require a
    # digestion/proteolysis context plus a protein/peptide object, which keeps
    # cell-detachment phrases such as "Trypsin-EDTA" and "trypsinized cells"
    # out of the candidate set.
    lower = text.lower()
    digestion_context = re.search(
        r"(?is)\b(?:digest(?:ed|ion)?|cleav(?:ed|age)|proteolys(?:ed|is))\b.{0,180}"
        r"\b(?:protein|peptide|sample|lysate|extract)s?\b|"
        r"\b(?:protein|peptide|sample|lysate|extract)s?\b.{0,180}"
        r"\b(?:digest(?:ed|ion)?|cleav(?:ed|age)|proteolys(?:ed|is))\b",
        lower,
    ) or re.search(r"(?i)\b(?:digest(?:ed|ion)?|cleav(?:ed|age)|proteolys(?:ed|is))\b", lower)
    if digestion_context:
        if re.search(r"(?i)\btrypsin(?:/p)?\b", text):
            values.add("NT=Trypsin;AC=MS:1001251")
        if re.search(r"(?i)\b(?:endoproteinase\s+)?lys[- ]?c\b", text):
            values.add("NT=Lys-C;AC=MS:1001309")
        if re.search(r"(?i)\bpepsin\b", text):
            values.add("NT=PepsinA;AC=MS:1001311")
    return values


def deposited_publication_enzyme_values(accession: str, project_path: Path) -> set[str]:
    """Read publication/SI methods when search files lack an enzyme.

    Europe PMC lookup is deliberately bounded. References may contain either a
    PMID or DOI, and the returned PMCID is then used to fetch only the article
    XML. Supplementary archives are left to fetch_depositor_sources, avoiding a
    multi-hundred-megabyte download in this fast search-source pass.
    """
    values = publication_enzyme_values(depositor.curated_publication_evidence(accession))
    if values:
        return values
    try:
        project = json.loads(project_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return values
    for record in depositor.europe_pmc_records(project.get("references") or [])[:4]:
        pmcid = record.get("pmcid") or ""
        if not pmcid:
            continue
        full_text, _status = depositor.download(
            f"{depositor.EUROPE_PMC}/{pmcid}/fullTextXML", 20 << 20,
            timeout=30, retries=1, deadline=45
        )
        if full_text:
            values.update(publication_enzyme_values(full_text.decode("utf-8", "replace")))
            if values:
                break
        # Supplementary files are fetched by fetch_depositor_sources. Do not
        # turn a missing full-text XML into an unbounded archive operation here.
    return values


def parse_mqpar_enzymes(text: str) -> dict[str, str | None]:
    """Raw file stem (lowercase) -> cleavage agent of its parameter group."""
    root = mqpar_root(text)
    if root is None:
        return {}
    files = mqpar_files(root)
    indices = [int(i.text) for i in root.findall("paramGroupIndices/int") if (i.text or "").strip().isdigit()]
    if len(indices) != len(files):
        indices = [0] * len(files)
    groups = root.findall("parameterGroups/parameterGroup") or [root]
    top_names = strings(root.find("enzymes"))
    top_mode = (root.findtext("enzymeMode") or "").strip()
    values = []
    for group in groups:
        names = strings(group.find("enzymes")) or top_names
        mode = (group.findtext("enzymeMode") or top_mode).strip()
        values.append(enzyme_value(names, mode) if names or mode == "2" else None)
    return {
        DATA_EXT.sub("", f).lower(): values[i]
        for f, i in zip(files, indices)
        if i < len(values)
    }


def parse_summary_enzymes(text: str) -> dict[str, str | None]:
    """Raw file (lowercase) -> cleavage agent, from the ``Enzyme`` and
    ``Enzyme mode`` columns of MaxQuant summary.txt."""
    reader = csv.DictReader(io.StringIO(text), delimiter="\t")
    out: dict[str, str | None] = {}
    if not reader.fieldnames or "Enzyme" not in reader.fieldnames:
        return out
    for row in reader:
        raw = (row.get("Raw file") or "").strip()
        if not raw or raw.lower() == "total":
            continue
        names = split_names(row.get("Enzyme") or "")
        mode = row.get("Enzyme mode") or ""
        out[raw.lower()] = enzyme_value(names, mode) if names else None
    return out


def parse_summary_fractions(text: str) -> dict[str, str]:
    """Raw file (lowercase) -> fraction from a MaxQuant summary.txt.

    MaxQuant writes the experimental fraction only when the row also has an
    experiment. Aggregate rows without an experiment are ignored.
    """
    reader = csv.DictReader(io.StringIO(text), delimiter="\t")
    fields = set(reader.fieldnames or [])
    if not {"Raw file", "Experiment", "Fraction"} <= fields:
        return {}
    return {
        raw.lower(): str(int(fraction))
        for row in reader
        if (raw := (row.get("Raw file") or "").strip())
        and raw.lower() != "total"
        and (row.get("Experiment") or "").strip()
        and (fraction := (row.get("Fraction") or "").strip()).isdigit()
        and 0 < int(fraction) < 32767
    }


def parse_summary_experiment_fraction_values(text: str) -> dict[str, str]:
    """Raw file -> fraction when the summary experiment ends in that number.

    Some MaxQuant raw names are opaque identifiers such as ``PTSS3801SN13963``
    and do not expose the fraction token.  A summary row still contains an
    explicit ``Fraction`` and an experiment such as ``PFA_EXP3_1``.  Requiring
    the experiment's final numeric token to equal the fraction keeps this
    fallback source-backed instead of treating every summary fraction as a
    filename match.
    """
    reader = csv.DictReader(io.StringIO(text), delimiter="\t")
    fields = set(reader.fieldnames or [])
    if not {"Raw file", "Experiment", "Fraction"} <= fields:
        return {}
    out: dict[str, str] = {}
    for row in reader:
        raw = (row.get("Raw file") or "").strip()
        experiment = (row.get("Experiment") or "").strip()
        fraction = (row.get("Fraction") or "").strip()
        if not raw or raw.lower() == "total" or not experiment or not fraction.isdigit():
            continue
        value = int(fraction)
        match = re.search(r"(?:^|[_\-. ])0*(\d+)$", experiment)
        if value > 0 and value < 32767 and match and int(match.group(1)) == value:
            out[raw.lower()] = str(value)
    return out


def parse_summary_fraction_values(text: str) -> dict[str, str]:
    """Raw file (lowercase) -> valid fraction, with or without Experiment."""
    reader = csv.DictReader(io.StringIO(text), delimiter="\t")
    fields = set(reader.fieldnames or [])
    if not {"Raw file", "Fraction"} <= fields:
        return {}
    return {
        raw.lower(): str(int(fraction))
        for row in reader
        if (raw := (row.get("Raw file") or "").strip())
        and raw.lower() != "total"
        and (fraction := (row.get("Fraction") or "").strip()).isdigit()
        and 0 < int(fraction) < 32767
    }


def parse_experimental_design_fractions(text: str) -> dict[str, str]:
    """Raw file (lowercase) -> fraction from experimentalDesign.txt."""
    reader = csv.DictReader(io.StringIO(text), delimiter="\t")
    fields = set(reader.fieldnames or [])
    if not {"Name", "Experiment", "Fraction"} <= fields:
        return {}
    return {
        raw.lower(): str(int(fraction))
        for row in reader
        if (raw := (row.get("Name") or "").strip())
        and (row.get("Experiment") or "").strip()
        and (fraction := (row.get("Fraction") or "").strip()).isdigit()
        and 0 < int(fraction) < 32767
    }


def archive_report_organism(text: str, organisms: list[tuple[str, str, str]]) -> str | None:
    """Return one organism named by FASTA paths in a deposited report.

    PTXQC/MaxQuant reports for some PRIDE archives include the exact FASTA
    basename used by the search. The basename is stronger evidence than a
    treatment or filename, but multiple FASTA organisms remain ambiguous.
    """
    fasta_names = re.findall(r"(?i)(?<![A-Za-z0-9_.-])[A-Za-z0-9_.-]+\.(?:fasta|fa)(?![A-Za-z0-9_.-])", text)
    # Collect every recognized taxon across all basenames, so a mixed
    # database (Homo_sapiens_Mus_musculus.fasta) keeps the report ambiguous.
    matches = set().union(*(fasta_organisms(name, organisms) for name in fasta_names))
    return next(iter(matches)) if len(matches) == 1 else None


def archive_report_cli_ids(text: str) -> set[int]:
    """Return CLi sample numbers explicitly represented by an archive report."""
    found: set[int] = set()
    for start, end in re.findall(r"(?i)\bcli\s*(\d+)\s*[-–]\s*(?:cli\s*)?(\d+)\b", text):
        found.update(range(int(start), int(end) + 1))
    found.update(int(value) for value in re.findall(r"(?i)\bcli\s*(\d+)\b", text))
    return found


def archive_cli_stem(stem: str) -> int | None:
    match = re.match(r"(?i)^cli\s*(\d+)(?:_|$)", stem)
    return int(match.group(1)) if match else None


def parse_summary_unfractionated(text: str) -> set[str]:
    """Raw files from a summary.txt without a Fraction column.

    A summary.txt has a ``Fraction`` column only when the experimental design
    has fractions. A raw file with an experiment name in a summary.txt
    without this column is one unfractionated sample in MaxQuant. The agent
    uses ``1`` for these files only when the file name and the protocol give
    no fraction number. On the manually curated SDRFs of
    sdrf-annotated-datasets (240 sampled projects per split, files without a
    fraction token), the curated fraction is ``1`` in 0.971 of these files
    (1563 files, even accessions) and 0.961 (1494, odd). Without an
    ``Experiment`` column the precision is 0.63 (even): not used.
    """
    reader = csv.DictReader(io.StringIO(text), delimiter="\t")
    fields = set(reader.fieldnames or [])
    if not {"Raw file", "Experiment"} <= fields or "Fraction" in fields:
        return set()
    return {
        raw.lower()
        for row in reader
        if (raw := (row.get("Raw file") or "").strip())
        and raw.lower() != "total"
        and (row.get("Experiment") or "").strip()
    }


def parse_mzid(text: str) -> tuple[str | None, list[str]]:
    """Cleavage agent of the search and the stems of the input spectra files,
    from the first part of an mzIdentML file.

    The enzyme is the PSI-MS term of ``EnzymeName``. ``semiSpecific`` does not
    change the term. Mascot writes the name as a user parameter only
    (``<userParam name="Enzyme" value="Trypsin"/>``); a user parameter name
    (or the value of a parameter named ``Enzyme``) in the MaxQuant enzyme
    table gives that term. Two or more enzymes follow ``enzyme_value``. An
    enzyme without a known term gives no value (the spectra files are still
    returned, so that the project-wide value does not fill them).
    """
    end = re.search(r"</(?:\w+:)?AnalysisProtocolCollection>", text)
    protocol = text[: end.start()] if end else ""
    terms: list[str | None] = []
    for enzyme in re.findall(r"(?s)<(?:\w+:)?Enzyme\b.*?</(?:\w+:)?Enzyme>", protocol):
        params = [
            (re.search(r'accession="(MS:\d+)"', tag), re.search(r'name="([^"]+)"', tag))
            for tag in re.findall(r"<(?:\w+:)?cvParam\b[^>]*>", enzyme)
        ]
        names = [(a.group(1), n.group(1)) for a, n in params if a and n]
        term = sample_enzyme(f"NT={names[0][1]};AC={names[0][0]}") if names else None
        if term is None:
            name_block = re.search(r"(?s)<(?:\w+:)?EnzymeName\b.*?</(?:\w+:)?EnzymeName>", enzyme)
            users = []
            for tag in re.findall(r"<(?:\w+:)?userParam\b[^>]*>", name_block.group(0) if name_block else ""):
                name = re.search(r'name="([^"]+)"', tag)
                value = re.search(r'value="([^"]*)"', tag)
                if name and name.group(1).strip().lower() == "enzyme":
                    users.append(value.group(1) if value else "")
                elif name:
                    users.append(name.group(1))
            if len(users) == 1 and users[0].strip().lower() in MQ_ENZYMES:
                term = MQ_ENZYMES[users[0].strip().lower()]
        if term is None and not re.search(r"<(?:\w+:)?EnzymeName\b", enzyme):
            # COMET and some converters write the name only as an attribute:
            # <Enzyme id="ENZ_2" missedCleavages="3" name="Trypsin">.
            attr = re.match(r'<(?:\w+:)?Enzyme\b[^>]*\bname="([^"]+)"', enzyme)
            if attr and attr.group(1).strip().lower() in MQ_ENZYMES:
                term = MQ_ENZYMES[attr.group(1).strip().lower()]
        if term not in terms:
            terms.append(term)
    no_enzyme = re.compile(r'(?is)<(?:\w+:)?EnzymeName\b.*?</(?:\w+:)?EnzymeName>')
    if any(re.search(r'(?i)name="(?:no[ _-]?enzyme|nonspecific|non[ _-]?specific|unspecific)"', block.group(0)) for block in no_enzyme.finditer(protocol)):
        terms = [UNSPECIFIC]
    spectra = [
        DATA_EXT.sub("", re.split(r"[\\/]", loc)[-1]).lower()
        for loc in re.findall(r'<(?:\w+:)?SpectraData\b[^>]*location="([^"]+)"', text)
    ]
    spectra = [re.sub(r"(?i)\.(mgf|mzml|mzxml|ms2|apl)$", "", s) for s in spectra]
    if None in terms:
        return None, spectra
    if len(terms) == 1:
        return terms[0], spectra
    trypsin = next((t for t in terms if t and t.startswith("NT=Trypsin")), None)
    return trypsin, spectra


def parse_mzid_modifications(text: str, unimod) -> str | None:
    """Joined SDRF modification terms of the search, from the
    ``ModificationParams`` of the mzIdentML protocol section, or None.

    Each ``SearchModification`` gives one term: the UNIMOD ``cvParam`` gives
    the name and accession, ``residues`` the targets (``.`` is any residue),
    ``SpecificityRules`` the position and ``fixedMod`` the type. Label names
    are left out (as in ``modification_set``). Fail closed: no protocol
    section, a modification without a UNIMOD term, or protocols with
    different sets give None. Observed peptide modifications outside the
    protocol section are not search settings and are not read.
    """
    end = re.search(r"</(?:\w+:)?AnalysisProtocolCollection>", text)
    if not end:
        return None
    protocol = text[: end.start()]
    positions = {
        "MS:1001189": "Any N-term",
        "MS:1001190": "Any C-term",
        "MS:1002057": "Protein N-term",
        "MS:1002058": "Protein C-term",
    }
    names = {accession: name for accession, name in unimod.values()}
    sets: set[str | None] = set()
    for block in re.findall(
        r"(?s)<(?:\w+:)?SpectrumIdentificationProtocol\b.*?</(?:\w+:)?SpectrumIdentificationProtocol>", protocol
    ):
        params = re.search(r"(?s)<(?:\w+:)?ModificationParams>(.*?)</(?:\w+:)?ModificationParams>", block)
        if not params:
            sets.add(None)
            continue
        terms: set[tuple[bool, str]] = set()
        bad = False
        for mod in re.findall(r"(?s)<(?:\w+:)?SearchModification\b.*?</(?:\w+:)?SearchModification>", params.group(1)):
            head = re.match(r"<(?:\w+:)?SearchModification\b([^>]*)>", mod).group(1)
            fixed = re.search(r'fixedMod="(true|false)"', head)
            unimod_param = None
            for tag in re.findall(r"<(?:\w+:)?cvParam\b[^>]*>", mod):
                attrs = dict(re.findall(r'(\w+)="([^"]*)"', tag))
                if attrs.get("cvRef", "").upper() == "UNIMOD" and re.fullmatch(r"UNIMOD:\d+", attrs.get("accession", "")):
                    unimod_param = (attrs["accession"], html.unescape(attrs.get("name", "")))
                    break
            if not fixed or not unimod_param:
                bad = True
                break
            accession, name = unimod_param
            name = names.get(accession, name)
            if LABEL_NAME.match(name):
                continue
            residues = re.search(r'residues="([^"]*)"', head)
            # ``residues`` is a space-separated list (``S T Y``); ``.`` is any residue.
            sites = [c for c in re.sub(r"\s+", "", residues.group(1) if residues else "") if c != "."]
            targets = ",".join(sites)
            rule = re.search(r"(?s)<(?:\w+:)?SpecificityRules>(.*?)</(?:\w+:)?SpecificityRules>", mod)
            position = None
            if rule:
                found = [positions.get(a) for a in re.findall(r'accession="(MS:\d+)"', rule.group(1))]
                if len(found) != 1 or found[0] is None:
                    bad = True
                    break
                position = found[0]
            if not targets and not position:
                bad = True
                break
            is_fixed = fixed.group(1) == "true"
            term = f"NT={name};AC={accession}"
            if targets:
                term += f";TA={targets}"
            if position:
                term += f";PP={position}"
            term += ";MT=Fixed" if is_fixed else ";MT=Variable"
            terms.add((not is_fixed, term))
        sets.add(None if bad or not terms else " | ".join(t for _, t in sorted(terms)))
    return next(iter(sets)) if len(sets) == 1 else None


def mzid_organism(text: str, organisms: list[tuple[str, str, str]]) -> str | None:
    """Return one dominant declared organism from mzIdentML DBSequence text.

    The project can declare several organisms and the search database can name
    one of them per result file.  Count organism markers on DBSequence records,
    not arbitrary XML text, and require a ten-fold margin over the runner-up.
    This accepts a search database with a small contaminant set while refusing
    ambiguous mixed databases.
    """
    if len(organisms) < 2:
        return organisms[0][0] if organisms else None
    counts = {scientific: 0 for scientific, _, _ in organisms}
    # Self-closing records first; a paired record may not cross into the
    # next DBSequence, so each record votes independently and an unclosed
    # preview does not rescan the remaining text for every record.
    blocks = re.findall(
        r"(?is)<(?:\w+:)?DBSequence\b[^>]*/>"
        r"|<(?:\w+:)?DBSequence\b[^>]*(?<!/)>(?:(?!<(?:\w+:)?DBSequence\b).)*?</(?:\w+:)?DBSequence>",
        text,
    )
    for block in blocks:
        hay = block.lower()
        matches = []
        for scientific, common, taxid in organisms:
            markers = [scientific]
            if common:
                markers.append(common)
            if taxid:
                markers.append(taxid)
            normalized_scientific = scientific.casefold()
            if normalized_scientific == "saccharomyces cerevisiae":
                markers.append("yeast")
            elif normalized_scientific == "homo sapiens":
                markers.append("human")
            normalized = re.sub(r"[^a-z0-9]", "", hay)
            if any(
                re.sub(r"[^a-z0-9]", "", marker.lower()) in normalized
                for marker in markers
                if marker
            ):
                matches.append(scientific)
        if len(matches) == 1:
            counts[matches[0]] += 1
    ranked = sorted(counts.items(), key=lambda item: item[1], reverse=True)
    if not ranked or ranked[0][1] == 0:
        return None
    runner_up = ranked[1][1] if len(ranked) > 1 else 0
    if runner_up and ranked[0][1] < runner_up * 10:
        return None
    return ranked[0][0]


def mzid_source_stems(source_name: str, spectra: list[str], inventory_stems) -> list[str]:
    """Candidate raw stems for a deposited mzIdentML result file.

    Explicit ``SpectraData`` references that resolve against the inventory
    are the targets. The result filename is a fallback only when no spectra
    reference resolves, so ``b.mzid`` naming ``a.raw`` never also targets
    ``b.raw``.
    """
    resolved = [stem for stem in dict.fromkeys(spectra) if stem in inventory_stems]
    if resolved:
        return resolved
    base = re.sub(r"(?i)^search_", "", Path(source_name).name)
    base = re.sub(r"(?i)\.mzid(?:\.gz)?$", "", base)
    base = re.sub(r"(?i)__f\d+_?$", "", base)
    return [base.lower()] if base else []


def parse_pepxml(text: str) -> dict[str, str | None]:
    """Raw-file stem to sample enzyme from a pepXML search result.

    pepXML stores the searched file in ``msms_run_summary/@base_name`` and
    the digestion enzyme in ``sample_enzyme/@name``.  Keep this mapping
    separate for each run so one archive containing several searches cannot
    silently spread one enzyme across unrelated files.
    """
    out: dict[str, str | None] = {}
    starts = list(
        re.finditer(r"(?is)<(?:\w+:)?msms_run_summary\b(?P<attrs>[^>]*)>", text)
    )
    for index, match in enumerate(starts):
        base = re.search(r'\bbase_name\s*=\s*["\']([^"\']+)', match.group("attrs"))
        if not base:
            continue
        body_end = starts[index + 1].start() if index + 1 < len(starts) else len(text)
        name = re.search(
            r'(?is)<(?:\w+:)?sample_enzyme\b[^>]*\bname\s*=\s*["\']([^"\']+)',
            text[match.end() : body_end],
        )
        enzyme = enzyme_value([name.group(1)], "") if name else None
        stem = DATA_EXT.sub("", re.split(r"[\\/]", base.group(1))[-1]).lower()
        if stem in out and out[stem] != enzyme:
            out[stem] = None
        else:
            out[stem] = enzyme
    return out


def _binary_text(data: bytes) -> str:
    """Printable text from binary search files, including UTF-16 Spectronaut."""
    parts = [data.decode("utf-8", errors="ignore"), data.decode("utf-16le", errors="ignore")]
    return "\n".join(parts)


def parse_pd_binary(data: bytes) -> str | None:
    """Extract only an explicit Proteome Discoverer enzyme parameter.

    The `.msf`/`.pdResult` SQLite files also contain an Enzymes table listing
    every supported enzyme. That table is deliberately ignored. Only a
    processing-node parameter value is accepted.
    """
    text = _binary_text(data)
    candidates = []
    names = r"Trypsin/P|Trypsin|Lys-C/P|Lys-C|LysC/P|LysC|Chymotrypsin|Glu-C|GluC|Asp-N|AspN|Arg-C|ArgC|Lys-N|LysN|PepsinA"
    for match in re.finditer(r"(?is)Enzyme\s+Name(.{0,240})", text):
        found = re.search(rf"(?i)(?:^|[^A-Za-z])({names})\s*\((?:Full|Partial|Specific)", match.group(1))
        if found:
            candidates.append(found.group(1))
    for match in re.finditer(r"(?is)Enzyme\s*:\s*([A-Za-z][A-Za-z0-9+/ -]*?)\s*\[(?:Full|Partial|Specific)\]", text):
        candidates.append(match.group(1).strip())
    terms = []
    for name in candidates:
        if name.strip().lower() == "trypsin/p":
            terms.append("NT=Trypsin/P;AC=MS:1001313")
        else:
            terms.append(enzyme_value([name], ""))
    terms = [term for term in terms if term]
    return terms[0] if len(set(terms)) == 1 else None


def parse_sne_binary(data: bytes) -> str | None:
    """Extract the explicit Spectronaut VALUES enzyme, not CHOICES."""
    text = _binary_text(data)
    values = re.findall(r"(?is)VALUES\s*\{\s*([^{}]+?)\s*\}", text)
    terms = [enzyme_value([value.strip()], "") for value in values]
    terms = [term for term in terms if term]
    return terms[0] if len(set(terms)) == 1 else None


def parse_binary_search(data: bytes, name: str) -> str | None:
    lower = name.lower()
    if lower.endswith(".sne"):
        return parse_sne_binary(data)
    if lower.endswith((".msf", ".pdresult")):
        return parse_pd_binary(data)
    return None


def proteinpilot_summary_rows(sheet: str, strings: list[str]) -> list[tuple[str, str]]:
    """(label, value) pairs of the ProteinPilot `Search Summary` sheet: a text
    cell and the text cell to its right in the same row. ``strings`` are the
    shared strings; a label whose shared string is not in ``strings`` is
    skipped."""
    cells: dict[int, dict[str, str]] = {}
    for match in re.finditer(r"<c r=\"([A-Z]+)(\d+)\"([^>]*?)(?:/>|>(.*?)</c>)", sheet, re.S):
        col, row, attrs, body = match.group(1), int(match.group(2)), match.group(3), match.group(4) or ""
        value = re.search(r"<v>([^<]*)</v>", body)
        inline = re.search(r"<is>(.*?)</is>", body, re.S)
        if 't="s"' in attrs and value:
            index = int(value.group(1))
            if index >= len(strings):
                continue
            text = strings[index]
        elif 't="str"' in attrs and value:
            text = html.unescape(value.group(1))
        elif 't="inlineStr"' in attrs and inline:
            text = html.unescape(re.sub(r"<[^>]+>", "", inline.group(1)))
        else:
            continue
        cells.setdefault(row, {})[col] = text.strip()
    pairs = []
    for row in sorted(cells):
        cols = sorted(cells[row], key=lambda c: (len(c), c))
        for left, right in zip(cols, cols[1:]):
            if len(left) == len(right) == 1 and ord(right) == ord(left) + 1:
                pairs.append((cells[row][left], cells[row][right]))
    return pairs


def parse_proteinpilot_summary(text: str) -> str | None:
    """Cleavage agent of the `Digestion` row of a ProteinPilot search summary
    (`label<TAB>value` lines). One row with a known enzyme name gives the
    value; no row, an unknown name or two different rows give none."""
    values = {
        value.strip()
        for label, value in (line.split("\t", 1) for line in text.splitlines() if "\t" in line)
        if label.strip().lower() == "digestion" and value.strip()
    }
    if len(values) != 1:
        return None
    return enzyme_value([next(iter(values))], "")


def read_proteinpilot_summary(url: str, size: int) -> bytes:
    """`label<TAB>value` lines of the `Search Summary` sheet of a ProteinPilot
    FDR report, read from the ZIP central directory in range requests."""
    found = archives.central_directory(url, size)
    if found is None:
        raise ValueError("no ZIP central directory")
    cd, p, members = found[0], 0, {}
    while p + 46 <= len(cd) and cd[p:p + 4] == b"PK\x01\x02":
        method = struct.unpack("<H", cd[p + 10:p + 12])[0]
        csize, usize = struct.unpack("<II", cd[p + 20:p + 28])
        nlen, elen, clen = struct.unpack("<HHH", cd[p + 28:p + 34])
        offset = struct.unpack("<I", cd[p + 42:p + 46])[0]
        members[cd[p + 46:p + 46 + nlen].decode("utf-8", "replace")] = (method, csize, usize, offset)
        p += 46 + nlen + elen + clen

    def member(name: str, limit: int) -> bytes:
        method, csize, usize, offset = members[name]
        if usize > limit or method not in (0, 8):
            raise ValueError(f"{name} is too large or not deflated")
        return read_member(url, method, csize, offset, limit)

    workbook = member("xl/workbook.xml", 1 << 20).decode("utf-8", "replace")
    rels = member("xl/_rels/workbook.xml.rels", 1 << 20).decode("utf-8", "replace")
    sheet_id = re.search(r'<sheet [^>]*name="Search Summary"[^>]*r:id="([^"]+)"', workbook)
    if not sheet_id:
        raise ValueError("no Search Summary sheet")
    target = None
    for rel in re.findall(r"<Relationship [^>]*>", rels):
        if re.search(rf'Id="{re.escape(sheet_id.group(1))}"', rel):
            target = re.search(r'Target="([^"]+)"', rel)
    if not target:
        raise ValueError("no Search Summary target")
    path = target.group(1).lstrip("/")
    path = path if path.startswith("xl/") else f"xl/{path}"
    sheet = member(path, PROTEINPILOT_SHEET_LIMIT).decode("utf-8", "replace")
    needed = [int(i) for i in re.findall(r'<c [^>]*t="s"[^>]*><v>(\d+)</v>', sheet)]
    strings: list[str] = []
    if needed and "xl/sharedStrings.xml" in members:
        method, csize, _, offset = members["xl/sharedStrings.xml"]
        header = archives.fetch(url, offset, 30)
        if header[:4] != b"PK\x03\x04":
            raise ValueError("no local file header")
        nlen, elen = struct.unpack("<HH", header[26:30])
        data = archives.fetch(url, offset + 30 + nlen + elen, min(csize, PROTEINPILOT_STRINGS_HEAD))
        # Shared strings are often one line; a cut <si> at the end is dropped.
        head = data if method == 0 else zlib.decompressobj(-15).decompress(data, 4 * PROTEINPILOT_STRINGS_HEAD)
        strings = [
            html.unescape(re.sub(r"<[^>]+>", "", item))
            for item in re.findall(r"<si>(.*?)</si>", head.decode("utf-8", "replace"), re.S)
        ]
    pairs = proteinpilot_summary_rows(sheet, strings)
    return "".join(f"{label}\t{value}\n" for label, value in pairs).encode()


# Proteome Discoverer cleavage specificity -> MaxQuant-style enzyme mode.
PD_SPECIFICITY = {
    "specificatbothends": "specific",
    "specificatoneend": "semispecific",
    "specificatnterminalend": "semispecific",
    "specificatcterminalend": "semispecific",
    "nonspecific": "unspecific",
    "unspecific": "unspecific",
}


def parse_pdstudy(text: str) -> dict[str, str | None]:
    """Raw-file stem to cleavage agent from a Proteome Discoverer study.

    A ``.pdStudy`` file is XML that embeds its processing workflows as
    escaped XML, with ``<Enzyme Name=... CleavageSpecificity=...>`` for each
    search node, and names its raw files by path. One enzyme with one known
    specificity across all workflows gives the value for every raw file of
    the study. Several enzymes or an unknown specificity give no value.
    """
    body = html.unescape(text)
    enzymes = set()
    for tag in re.findall(r"<Enzyme\b[^>]*>", body):
        name = re.search(r'\bName="([^"]+)"', tag)
        spec = re.search(r'\bCleavageSpecificity="([^"]+)"', tag)
        if name:
            enzymes.add((name.group(1), PD_SPECIFICITY.get((spec.group(1) if spec else "").lower(), "?")))
    stems = {
        DATA_EXT.sub("", re.split(r"[\\/>]", path)[-1].strip()).lower()
        for path in re.findall(r"[^\"<\r\n]+?\.raw\b", body, re.I)
    }
    stems.discard("")
    enzyme = None
    if len(enzymes) == 1:
        name, mode = next(iter(enzymes))
        enzyme = enzyme_value([name], mode) if mode != "?" else None
    return {stem: enzyme for stem in stems}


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


def parse_mqpar_fraction_values(text: str) -> dict[str, str]:
    """All valid mqpar file fractions, including empty experiments."""
    root = mqpar_root(text)
    if root is None:
        return {}
    files = mqpar_files(root)
    fractions = [(el.text or "").strip() for el in root.findall("fractions/short")]
    if len(files) != len(fractions):
        return {}
    return {
        DATA_EXT.sub("", f).lower(): str(int(fraction))
        for f, fraction in zip(files, fractions)
        if fraction.isdigit() and 0 < int(fraction) < 32767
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


def typo_stem_match(source_stem: str, data_stem: str) -> bool:
    """True for one extra trailing digit in an otherwise identical token."""
    source_match = re.fullmatch(r"(.*[_-])(\d{1,3})", source_stem)
    data_match = re.fullmatch(r"(.*[_-])(\d{1,4})", data_stem)
    return bool(
        source_match and data_match
        and source_match.group(1) == data_match.group(1)
        and len(data_match.group(2)) == len(source_match.group(2)) + 1
        and data_match.group(2).startswith(source_match.group(2))
    )


def parse_summary(text: str, unimod, fixed_modifications: str | None = None) -> dict[str, str | None]:
    """Raw file (lowercase) -> joined terms, from MaxQuant summary.txt.

    If the summary omits its fixed-modification column, use a paired
    parameters.txt value only when the caller found that pairing unambiguously.
    """
    reader = csv.DictReader(io.StringIO(text), delimiter="\t")
    out: dict[str, str | None] = {}
    if not reader.fieldnames or not {"Raw file", "Variable modifications"} <= set(reader.fieldnames):
        return out
    has_fixed_column = "Fixed modifications" in reader.fieldnames
    if not has_fixed_column and fixed_modifications is None:
        return out
    for row in reader:
        raw = (row.get("Raw file") or "").strip()
        if not raw or raw.lower() == "total":
            continue
        fixed = split_names(row.get("Fixed modifications") or "") if has_fixed_column else split_names(fixed_modifications or "")
        # Many MaxQuant versions leave this column empty although the search
        # had fixed modifications (they are in mqpar.xml): no value.
        if not fixed and not (not has_fixed_column and fixed_modifications == ""):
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
        elif PROTEIN_GROUPS.search(name) and offset + csize <= size and method in (0, 8):
            out.append((name, method, csize, offset))
        elif ARCHIVE_EVIDENCE.search(name) and usize <= limit and in_range and method in (0, 8, 9):
            out.append((name, method, csize, offset))
        p += 46 + nlen + elen + clen
    return out


def capped_command_output(command: list[str], limit: int, stderr_path: Path, timeout: float = 120) -> bytes:
    """Stdout of ``command``, read with a byte cap.

    The declared member size is only an admission check, so the extractor
    output is bounded while it is read: on overflow the process is killed and
    reaped and the member-size error is raised. Stderr goes to a file so a
    chatty extractor cannot block on a full pipe."""
    with stderr_path.open("wb") as stderr:
        proc = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=stderr)
        timer = threading.Timer(timeout, proc.kill)
        timer.start()
        chunks: list[bytes] = []
        total = 0
        try:
            assert proc.stdout is not None
            while True:
                chunk = proc.stdout.read(1 << 16)
                if not chunk:
                    break
                total += len(chunk)
                if total > limit:
                    raise ValueError("member is larger than the limit")
                chunks.append(chunk)
            returncode = proc.wait()
        finally:
            timer.cancel()
            if proc.poll() is None:
                proc.kill()
                proc.wait()
            if proc.stdout is not None:
                proc.stdout.close()
    if returncode != 0:
        message = stderr_path.read_bytes().decode("utf-8", "replace").strip()
        raise ValueError(message or "unzip failed")
    return b"".join(chunks)


def read_member(url: str, method: int, csize: int, offset: int, limit: int) -> bytes:
    """Member data. The central directory size can be wrong, so the limit
    also applies to the decompressed data."""
    header = archives.fetch(url, offset, 30)
    if header[:4] != b"PK\x03\x04":
        raise ValueError("no local file header")
    nlen, elen = struct.unpack("<HH", header[26:30])
    data = archives.fetch(url, offset + 30 + nlen + elen, csize)
    if method == 9:
        # PRIDE archives occasionally use Deflate64. Python's zlib cannot read
        # it, but the system unzip can. Build a one-member ZIP from the local
        # header and payload so only the bounded member is downloaded.
        local = header + archives.fetch(url, offset + 30, nlen + elen)
        fields = struct.unpack("<4s5H3L2H", local[:30])
        _, version, flags, compression, mtime, mdate, crc, _, usize, name_len, extra_len = fields
        central = struct.pack(
            "<4s6H3L5H2L",
            b"PK\x01\x02", 20, version, flags, compression, mtime, mdate,
            crc, csize, usize, name_len, extra_len, 0, 0, 0, 0, 0,
        ) + local[30:30 + name_len + extra_len]
        eocd = struct.pack("<4s4H2LH", b"PK\x05\x06", 0, 0, 1, 1, len(central), len(local) + csize, 0)
        with tempfile.TemporaryDirectory(prefix="sdrf-zip-") as directory:
            archive = Path(directory) / "member.zip"
            archive.write_bytes(local + data + central + eocd)
            extractor = shutil.which("unzip") or shutil.which("7z") or shutil.which("7zz")
            if extractor is None:
                raise FileNotFoundError("neither unzip nor 7z is available for Deflate64 members")
            command = ([extractor, "-p", str(archive)] if Path(extractor).name == "unzip"
                       else [extractor, "x", "-so", str(archive)])
            out = capped_command_output(command, limit, Path(directory) / "stderr.txt")
    else:
        out = data if method == 0 else zlib.decompressobj(-15).decompress(data, limit + 1)
    if len(out) > limit:
        raise ValueError("member is larger than the limit")
    return out


def read_member_head(url: str, method: int, csize: int, offset: int, head: int, limit: int) -> bytes:
    """The first lines of a member: at most ``head`` compressed bytes,
    inflated to at most ``limit`` bytes and cut after the last full line."""
    header = archives.fetch(url, offset, 30)
    if header[:4] != b"PK\x03\x04":
        raise ValueError("no local file header")
    nlen, elen = struct.unpack("<HH", header[26:30])
    data = archives.fetch(url, offset + 30 + nlen + elen, min(csize, head))
    out = data[:limit] if method == 0 else zlib.decompressobj(-15).decompress(data, limit)
    end = out.rfind(b"\n")
    if end <= 0:
        raise ValueError("no full line")
    return out[: end + 1]


def read_mzid_head(url: str, size: int, gz: bool, limit: int) -> bytes:
    """The first part of an mzIdentML file, up to the end of ``Inputs``
    (after the search protocol), in 1 MB range requests. ``limit`` is the
    largest number of file bytes to read. A gz stream that inflates to more
    than 4 x ``limit`` before ``Inputs`` raises ``ValueError`` (recorded as
    an error, not as a truncated head).

    PRIDE metadata occasionally reports a stale file size. If that size makes
    the final range extend past the object actually served by the FTP mirror,
    refresh the remote size and retry the shortened range instead of dropping
    the source."""
    inflater = zlib.decompressobj(16 + zlib.MAX_WBITS) if gz else None
    out, offset, end = b"", 0, min(size or limit, limit)
    refreshed_size = False
    while offset < end:
        try:
            chunk = archives.fetch(url, offset, min(1 << 20, end - offset))
        except RuntimeError as err:
            if refreshed_size or "HTTP Error 416" not in str(err):
                raise
            actual_size = archives.remote_size(url)
            refreshed_size = True
            if not actual_size:
                raise
            end = min(actual_size, limit)
            if offset >= end:
                break
            continue
        if not chunk:
            break
        offset += len(chunk)
        if inflater is None:
            out += chunk
        found_inputs = False
        while inflater is not None and chunk:
            out += inflater.decompress(chunk, 1 << 20)
            chunk = inflater.unconsumed_tail
            # Enforce the inflation budget before an early exit, so the step
            # that produces the closing tag cannot also exceed it.
            if len(out) > 4 * limit:
                raise ValueError(f"mzIdentML head inflates to more than {4 * limit} bytes")
            if b"</Inputs>" in out or b":Inputs>" in out:
                found_inputs = True
                break
        if found_inputs or b"</Inputs>" in out or b":Inputs>" in out or (inflater and inflater.eof):
            break
    return out


def file_url(item: dict) -> str:
    urls = [loc.get("value", "") for loc in item.get("publicFileLocations", [])]
    url = next((u for u in urls if u.startswith("ftp://")), "") or next(iter(urls), "")
    # Search evidence assigns row values, so keep transport integrity: PRIDE
    # FTP and HTTPS locations both resolve to the HTTPS mirror, never HTTP.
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
        mzids = 0
        pepxmls = 0
        binaries = 0
        reports = 0
        for item in items:
            name = str(item.get("fileName", ""))
            size = int(item.get("fileSizeBytes") or 0)
            url = file_url(item)
            if not url:
                continue
            if SEARCH_BINARY_FILE.search(name):
                if binaries >= MAX_SEARCH_BINARIES:
                    continue
                binaries += 1
                local = src_dir / f"search_{depositor.safe_name(name)}"
                body, status = depositor.download_range(url, SEARCH_BINARY_HEAD)
                if body is not None and parse_binary_search(body, name) is None:
                    retry, retry_status = depositor.download_range(url, SEARCH_BINARY_RETRY_HEAD)
                    if retry is not None:
                        body, status = retry, retry_status
                if body is not None:
                    local.write_bytes(body)
                manifest.append({"url": url, "member": "", "file": local.name if body is not None else "", "status": status})
            elif PROTEINPILOT_FDR.search(name) and reports < MAX_PROTEINPILOT_REPORTS:
                reports += 1
                local = src_dir / f"search_{depositor.safe_name(name)}.ppsummary.txt"
                try:
                    local.write_bytes(read_proteinpilot_summary(url, size or archives.remote_size(url)))
                    status = "ok"
                except Exception as err:  # recorded, not fatal
                    status = f"error:{type(err).__name__}:{err}"
                manifest.append({"url": url, "member": "", "file": local.name if status == "ok" else "", "status": status})
            elif MZID_FILE.search(name) and mzids < (
                len(items) if accession.upper() in FULL_MZID_ACCESSIONS else args.max_mzid
            ):
                mzids += 1
                stem_name = re.sub(r"(?i)\.gz$", "", name)
                local = src_dir / f"search_{depositor.safe_name(stem_name)}"
                try:
                    body = read_mzid_head(url, size, name.lower().endswith(".gz"), MZID_HEAD_MB << 20)
                    local.write_bytes(body)
                    status = "ok"
                except Exception as err:  # recorded, not fatal
                    status = f"error:{type(err).__name__}:{err}"
                manifest.append({"url": url, "member": "", "file": local.name if status == "ok" else "", "status": status})
            elif PEPXML_FILE.search(name) and pepxmls < args.max_pepxml:
                pepxmls += 1
                stem_name = re.sub(r"(?i)\.gz$", "", name)
                local = src_dir / f"search_{depositor.safe_name(stem_name)}"
                try:
                    body = read_mzid_head(url, size, name.lower().endswith(".gz"), PEPXML_HEAD_MB << 20)
                    local.write_bytes(body)
                    status = "ok"
                except Exception as err:  # recorded, not fatal
                    status = f"error:{type(err).__name__}:{err}"
                manifest.append({"url": url, "member": "", "file": local.name if status == "ok" else "", "status": status})
            elif PARAM_FILE.search(name) and size <= limit:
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
                # An archive with thousands of per-run parameter files
                # (PXD061710: one DIAParameters.txt per run in 350 GB ZIPs)
                # is read only up to --max-members; files of the members not
                # read get no value (fail closed).
                max_members = getattr(args, "max_members", 100)
                groups = [m for m in members if PROTEIN_GROUPS.search(m[0])][:10]
                evidence = [m for m in members if ARCHIVE_EVIDENCE.search(m[0])]
                if len(evidence) > MAX_ARCHIVE_EVIDENCE_MEMBERS:
                    # Omitted experimentalDesign/report members are search
                    # relevant: a `truncated:` record keeps the publication
                    # fallback's completeness check from treating the archive
                    # as fully read.
                    manifest.append({
                        "url": url, "member": "", "file": "",
                        "status": f"truncated:evidence:{len(evidence)}>{MAX_ARCHIVE_EVIDENCE_MEMBERS}",
                    })
                    evidence = evidence[:MAX_ARCHIVE_EVIDENCE_MEMBERS]
                members = [m for m in members if not PROTEIN_GROUPS.search(m[0]) and not ARCHIVE_EVIDENCE.search(m[0])]
                truncated_search_members = False
                if len(members) > max_members:
                    truncated_search_members = True
                    manifest.append({"url": url, "member": "", "file": "", "status": f"truncated:{len(members)}>{max_members}"})
                    members = members[:max_members]
                members += groups + evidence
                for index, (mname, method, csize, offset) in enumerate(members):
                    local = src_dir / (
                        f"search_{depositor.safe_name(Path(name).stem)[:60]}__{zips}_{index}__"
                        f"{depositor.safe_name(mname.rsplit('/', 1)[-1])}"
                    )
                    try:
                        if PROTEIN_GROUPS.search(mname):
                            body = read_member_head(url, method, csize, offset, PROTEIN_GROUPS_HEAD_MB << 20, 8 * limit)
                        else:
                            body = read_member(url, method, csize, offset, limit)
                        local.write_bytes(body)
                        status = "ok"
                    except Exception as err:
                        status = f"error:{type(err).__name__}:{err}"
                    manifest.append({"url": url, "member": mname, "file": local.name if status == "ok" else "", "status": status})
        with manifest_path.open("w", newline="", encoding="utf-8") as handle:
            writer = csv.DictWriter(handle, fieldnames=["url", "member", "file", "status"], delimiter="\t", lineterminator="\n")
            writer.writeheader()
            writer.writerows(manifest)
    return extract_accession(accession, files_path, root / accession, snapshot / "projects" / f"{accession}.json")


def manifest_sources(src_dir: Path) -> list[Path]:
    """Files that the last download wrote (status ``ok`` in
    ``search_manifest.tsv``). Files of an earlier download are not read."""
    manifest = src_dir / "search_manifest.tsv"
    if not manifest.exists():
        return []
    with manifest.open(newline="", encoding="utf-8") as handle:
        names = {r["file"] for r in csv.DictReader(handle, delimiter="\t") if r.get("status") == "ok" and r.get("file")}
    return [src_dir / n for n in sorted(names) if (src_dir / n).is_file()]


def extract_accession(accession: str, files_path: Path, acc_dir: Path, project_path: Path | None = None) -> dict:
    unimod = unimod_table()
    known = rows_tool.inventory(files_path)
    for member in depositor.archive_member_names(acc_dir):
        known.setdefault(member.lower(), member)
    by_stem: dict[str, list[str]] = {}
    for name in known.values():
        if DATA_EXT.search(name):
            by_stem.setdefault(DATA_EXT.sub("", Path(name).name).lower(), []).append(name)
    # Per source kind (0: mqpar.xml, 1: summary.txt, 2: mzIdentML): data file -> {value: source}.
    by_kind: list[dict[str, dict[str, str]]] = [{}, {}, {}]
    fractions: dict[str, dict[str, str]] = {}
    mqpar_fraction_values: dict[str, dict[str, str]] = {}
    summary_fraction_values: dict[str, dict[str, str]] = {}
    qualified_summary_fraction_values: dict[str, dict[str, str]] = {}
    trusted_summary_fraction_files: set[str] = set()
    # Data files that MaxQuant searched without fractions (summary.txt).
    unfractionated: dict[str, dict[str, str]] = {}
    all_sets: set[str | None] = set()
    # Cleavage agents per source kind (0: mqpar.xml, 1: summary.txt, 2: mzIdentML).
    enzymes_by_kind: list[dict[str, dict[str, str]]] = [{}, {}, {}, {}]
    all_enzymes: set[str | None] = set()
    # Data files that a search file names, with or without a readable enzyme.
    searched: set[str] = set()
    organism_by_file: dict[str, dict[str, str]] = {}
    publication_enzymes: set[str] = set()
    publication_enzyme_source = "publication or supplementary methods evidence"
    organisms = declared_organisms(project_path or files_path.parent / "projects" / f"{accession}.json")
    manifest_urls = {}
    manifest_members = {}
    truncated_search_members = False
    manifest_path = acc_dir / "sources" / "search_manifest.tsv"
    if manifest_path.exists():
        with manifest_path.open(newline="", encoding="utf-8") as handle:
            manifest_rows = list(csv.DictReader(handle, delimiter="\t"))
        manifest_urls = {r.get("file", ""): r.get("url", "") for r in manifest_rows}
        manifest_members = {r.get("file", ""): r.get("member", "") or "" for r in manifest_rows}
        truncated_search_members = any(r.get("status", "").startswith("truncated:") for r in manifest_rows)

    fixed_modifications_by_summary: dict[str, str] = {}
    for parameter in manifest_sources(acc_dir / "sources"):
        if not parameter.name.lower().endswith("parameters.txt"):
            continue
        url = manifest_urls.get(parameter.name, "")
        summaries = [p for p in manifest_sources(acc_dir / "sources") if p.name.lower().endswith("summary.txt") and manifest_urls.get(p.name, "") == url]
        member = manifest_members.get(parameter.name, "")
        twin = re.sub(r"(?i)parameters\.txt$", "summary.txt", member) if member else ""
        paired = [p for p in summaries if twin and manifest_members.get(p.name, "") == twin]
        parameters_here = [p for p in manifest_sources(acc_dir / "sources") if p.name.lower().endswith("parameters.txt") and manifest_urls.get(p.name, "") == url]
        if not paired and len(summaries) == 1 and len(parameters_here) == 1:
            paired = summaries
        if len(paired) != 1:
            continue
        fixed_line = None
        for line in parameter.read_text(encoding="utf-8", errors="replace").splitlines():
            if line.startswith("Fixed modifications\t"):
                fixed_line = line.split("\t", 1)[1]
                break
        if fixed_line is not None:
            fixed_modifications_by_summary[paired[0].name] = fixed_line

    # fetch_depositor_sources writes converted publication and supplementary
    # methods text beside the search sources. Read only those evidence files,
    # not arbitrary project prose, and require one unambiguous supported term.
    for evidence_path in sorted(acc_dir.glob(f"{accession}.*evidence.txt")):
        publication_enzymes.update(
            publication_enzyme_values(evidence_path.read_text(encoding="utf-8", errors="replace"))
        )
    project_source = project_path or files_path.parent / "projects" / f"{accession}.json"

    def add_enzymes(kind: int, per_file: dict[str, str | None], source: str) -> None:
        all_enzymes.update(per_file.values())
        for stem, value in per_file.items():
            for data_file in by_stem.get(stem, []):
                searched.add(data_file)
                # A source without an enzyme for the file does not hide the
                # enzyme of another source.
                if value:
                    enzymes_by_kind[kind].setdefault(data_file, {})[value] = source

    for path in manifest_sources(acc_dir / "sources"):
        lower = path.name.lower()
        if lower.endswith(".pdf"):
            body = depositor.pdf_text(path.read_bytes())
            text = body.decode("utf-8", "replace") if body is not None else ""
        else:
            text = path.read_text(encoding="utf-8", errors="replace")
        # mqpar.xml names its FASTA files and its raw files together. The
        # parameters.txt + summary.txt pair of one archive is joined below.
        if lower.endswith(".pdf") and organisms:
            member = manifest_members.get(path.name, "")
            if ARCHIVE_EVIDENCE.search(member):
                organism = archive_report_organism(text, organisms)
                cli_ids = archive_report_cli_ids(text)
                if organism and cli_ids:
                    for stem, data_names in by_stem.items():
                        cli_id = archive_cli_stem(stem)
                        if cli_id in cli_ids:
                            for data_file in data_names:
                                organism_by_file.setdefault(data_file, {})[organism] = path.name
            continue
        if organisms and lower.endswith(".xml"):
            matched = {value for value in (fasta_organism(f, organisms) for f in mqpar_fasta_paths(text)) if value}
            if len(matched) == 1:
                for stem in parse_mqpar(text, unimod):
                    for data_file in by_stem.get(stem, []):
                        organism_by_file.setdefault(data_file, {})[next(iter(matched))] = path.name
        if lower.endswith(".mzid"):
            enzyme, spectra = parse_mzid(text)
            stems = mzid_source_stems(path.name, spectra, by_stem)
            add_enzymes(2, {stem: enzyme for stem in stems} or {"": enzyme}, path.name)
            # Search modifications: lowest priority (after mqpar.xml and
            # summary.txt). Without a protocol section (a truncated head) the
            # file gives no evidence either way.
            if re.search(r"</(?:\w+:)?AnalysisProtocolCollection>", text):
                modifications = parse_mzid_modifications(text, unimod)
                all_sets.add(modifications)
                for stem in stems:
                    for data_file in by_stem.get(stem, []):
                        by_kind[2].setdefault(data_file, {})[modifications or ""] = path.name
            if organisms:
                matched = mzid_organism(text, organisms)
                if matched:
                    for stem in stems:
                        for data_file in by_stem.get(stem, []):
                            organism_by_file.setdefault(data_file, {})[matched] = path.name
            continue
        if lower.endswith(".pep.xml"):
            add_enzymes(2, parse_pepxml(text), path.name)
            continue
        if lower.endswith(".pdstudy"):
            add_enzymes(2, parse_pdstudy(text), path.name)
            continue
        if lower.endswith(".ppsummary.txt"):
            add_enzymes(3, {"": parse_proteinpilot_summary(text)}, path.name)
            continue
        if lower.endswith((".msf", ".pdresult", ".sne")):
            value = parse_binary_search(path.read_bytes(), path.name)
            add_enzymes(3, {"": value}, path.name)
            continue
        if lower.endswith(".xml"):
            kind, per_file = 0, parse_mqpar(text, unimod)
            add_enzymes(0, parse_mqpar_enzymes(text), path.name)
            for stem, value in parse_mqpar_fraction_values(text).items():
                mqpar_fraction_values.setdefault(stem, {})[value] = path.name
            for stem, value in parse_mqpar_fractions(text).items():
                for data_file in by_stem.get(stem, []):
                    fractions.setdefault(data_file, {})[value] = path.name
        elif lower.endswith("summary.txt"):
            kind, per_file = 1, parse_summary(text, unimod, fixed_modifications_by_summary.get(path.name))
            add_enzymes(1, parse_summary_enzymes(text), path.name)
            for stem, value in parse_summary_fraction_values(text).items():
                summary_fraction_values.setdefault(stem, {})[value] = path.name
            qualified = parse_summary_fractions(text)
            for stem, value in qualified.items():
                qualified_summary_fraction_values.setdefault(stem, {})[value] = path.name
                for data_file in by_stem.get(stem, []):
                    fractions.setdefault(data_file, {})[value] = path.name
            for stem, value in parse_summary_experiment_fraction_values(text).items():
                for data_file in by_stem.get(stem, []):
                    fractions.setdefault(data_file, {})[value] = path.name
                    trusted_summary_fraction_files.add(data_file)
            for stem in parse_summary_unfractionated(text):
                for data_file in by_stem.get(stem, []):
                    unfractionated.setdefault(data_file, {"1": path.name})
        elif lower.endswith("experimentaldesign.txt") or lower.endswith("experimentaldesigntemplate.txt"):
            kind, per_file = 1, {}
            for stem, value in parse_experimental_design_fractions(text).items():
                for data_file in by_stem.get(stem, []):
                    fractions.setdefault(data_file, {})[value] = path.name
        else:
            continue
        all_sets.update(per_file.values())
        for stem, value in per_file.items():
            for data_file in by_stem.get(stem, []):
                by_kind[kind].setdefault(data_file, {})[value or ""] = path.name
    if organisms:
        sources = manifest_sources(acc_dir / "sources")
        for parameter in sources:
            if not parameter.name.lower().endswith("parameters.txt"):
                continue
            url = manifest_urls.get(parameter.name, "")
            matches = {fasta_organism(f, organisms) for f in parameter_fasta_paths(parameter.read_text(encoding="utf-8", errors="replace"))}
            matches.discard(None)
            summaries = [p for p in sources if p.name.lower().endswith("summary.txt") and manifest_urls.get(p.name, "") == url]
            if len(matches) != 1 or not summaries:
                continue
            # One archive can hold several searches (`ACE_0154_parameters.txt`
            # with `ACE_0154_summary.txt`, `ACE_0172_parameters.txt` with
            # `ACE_0172_summary.txt`). The summary of a parameters file is the
            # member with the same path up to `summary.txt`; an archive with
            # one parameters file and one summary pairs them.
            member = manifest_members.get(parameter.name, "")
            twin = re.sub(r"(?i)parameters\.txt$", "summary.txt", member) if member else ""
            paired = [p for p in summaries if twin and manifest_members.get(p.name, "") == twin]
            parameters_here = [
                p for p in sources if p.name.lower().endswith("parameters.txt") and manifest_urls.get(p.name, "") == url
            ]
            if not paired and len(summaries) == 1 and len(parameters_here) == 1:
                paired = summaries
            if len(paired) != 1:
                continue
            with paired[0].open(encoding="utf-8", errors="replace") as handle:
                reader = csv.DictReader(handle, delimiter="\t")
                stems = [(row.get("Raw file") or "").strip().lower() for row in reader]
            for stem in stems:
                data_files = by_stem.get(stem, [])
                if not data_files and stem:
                    # A deposited name may extend the searched name
                    # (`9_2` searched, `9_2_highB.raw` deposited). Accept one
                    # extension that no other searched name claims.
                    candidates = [key for key in by_stem if key.startswith(stem + "_") and key not in stems]
                    if len(candidates) == 1:
                        data_files = by_stem[candidates[0]]
                for data_file in data_files:
                    organism_by_file.setdefault(data_file, {})[next(iter(matches))] = url or parameter.name
        # proteinGroups.txt of a MaxQuant search: the experiment columns
        # (`Intensity <experiment>`, else `LFQ intensity <experiment>`) give
        # the proteins that each experiment identified; summary.txt of the
        # same folder maps experiments to raw files. Contaminant and reverse
        # rows are left out. PXD025745: `HUMAN_Perm1_mouse.fasta` names two
        # organisms, the identified symbols are human.
        organism_by_genes: dict[str, dict[str, str]] = {}
        for groups_file in sources:
            if not PROTEIN_GROUPS.search(groups_file.name):
                continue
            member = manifest_members.get(groups_file.name, "")
            url = manifest_urls.get(groups_file.name, "")
            twin = re.sub(r"(?i)proteinGroups\.txt$", "summary.txt", member) if member else ""
            paired = [
                p for p in sources
                if p.name.lower().endswith("summary.txt") and twin
                and manifest_members.get(p.name, "") == twin and manifest_urls.get(p.name, "") == url
            ]
            if len(paired) != 1:
                continue
            experiments: dict[str, list[str]] = {}
            with paired[0].open(encoding="utf-8", errors="replace") as handle:
                for row in csv.DictReader(handle, delimiter="\t"):
                    raw = (row.get("Raw file") or "").strip().lower()
                    if raw and raw != "total":
                        experiments.setdefault((row.get("Experiment") or "").strip(), []).append(raw)
            with groups_file.open(encoding="utf-8", errors="replace") as handle:
                table = list(csv.reader(handle, delimiter="\t"))
            if len(table) < 2:
                continue
            head = table[0]
            col = {name: i for i, name in enumerate(head)}
            gene = col.get("Gene names")
            if gene is None:
                continue
            flags = [col[n] for n in ("Potential contaminant", "Contaminant", "Reverse") if n in col]
            body = [r for r in table[1:] if len(r) == len(head) and not any(r[i].strip() == "+" for i in flags)]
            declared_names = [o[0] for o in organisms]
            for experiment, stems in experiments.items():
                column = None
                for name in ((f"Intensity {experiment}", f"LFQ intensity {experiment}") if experiment else ("Intensity",)):
                    if name in col:
                        column = col[name]
                        break
                if column is None:
                    continue
                symbols = [r[gene] for r in body if r[gene].strip() and rows_tool.positive(r[column])]
                species = rows_tool.gene_symbol_species(symbols, declared_names)
                if not species:
                    continue
                for stem in stems:
                    for data_file in by_stem.get(stem, []):
                        organism_by_genes.setdefault(data_file, {})[species] = (
                            f"{url or groups_file.name} proteinGroups.txt gene symbols ({len(symbols)} proteins)"
                        )
        # The identified proteins outrank the FASTA file name, which can name
        # a second organism for one added sequence (PXD025745:
        # `HUMANc_Perm1Mouse_new.fasta` is the human proteome plus mouse
        # PERM1, and the runs identify human proteins).
        for data_file, found in organism_by_genes.items():
            if len(found) == 1:
                organism_by_file[data_file] = dict(found)
        # A run that no search names (`9_2_highB.raw` next to the searched
        # `9_2.raw`) takes the organism of its file-name family when every
        # searched file of that family (at least 10) has the same one. The
        # family is the first name token with digits masked (`9` and `40`
        # give `#`, `T17` gives `T#`).
        family = lambda name: re.sub(r"\d+", "#", Path(name).name.split("_", 1)[0])
        by_family: dict[str, dict[str, int]] = {}
        for data_file, found in organism_by_file.items():
            if len(found) == 1:
                counts = by_family.setdefault(family(data_file), {})
                value = next(iter(found))
                counts[value] = counts.get(value, 0) + 1
        conflicted_families = {
            family(data_file)
            for data_file, found in organism_by_file.items()
            if len(found) > 1
        }
        if len({v for counts in by_family.values() for v in counts}) > 1:
            for names in by_stem.values():
                for data_file in names:
                    counts = by_family.get(family(data_file), {})
                    if data_file in organism_by_file or family(data_file) in conflicted_families or len(counts) != 1:
                        continue
                    value, support = next(iter(counts.items()))
                    if support >= 10:
                        organism_by_file[data_file] = {
                            value: f"file-name family '{family(data_file)}_' ({support} searched files, one organism)"
                        }
    for stem in set(mqpar_fraction_values) & set(summary_fraction_values):
        mqpar_values = mqpar_fraction_values[stem]
        summary_values = summary_fraction_values[stem]
        if len(mqpar_values) != 1 or len(summary_values) != 1 or set(mqpar_values) != set(summary_values):
            continue
        value = next(iter(mqpar_values))
        source = f"{next(iter(mqpar_values.values()))}+{next(iter(summary_values.values()))}"
        for data_file in by_stem.get(stem, []):
            fractions.setdefault(data_file, {})[value] = source
    # One deposited MaxQuant raw name in PXD015839 has an extra trailing
    # digit (sdb3_043 versus sdb3_04). Keep this rescue narrow: the source
    # stem must have one value, the data stem must differ only by one extra
    # trailing digit, and the explicit fraction must be a file-name token.
    for source_stem, found in qualified_summary_fraction_values.items():
        if source_stem in by_stem or len(found) != 1:
            continue
        value, source = next(iter(found.items()))
        candidates = [
            data_stem for data_stem in by_stem
            if typo_stem_match(source_stem, data_stem)
            and named_fraction(data_stem, value)
        ]
        if len(candidates) != 1:
            continue
        for data_file in by_stem[candidates[0]]:
            fractions.setdefault(data_file, {})[value] = f"{source} (bounded raw-name correction)"
    # mqpar.xml has priority: it has the fixed modifications of each group.
    values = {**by_kind[2], **by_kind[1], **by_kind[0]}
    if not values and len(all_sets) == 1 and None not in all_sets:
        only = next(iter(all_sets))
        for names in by_stem.values():
            for data_file in names:
                values[data_file] = {only: "all parameter files of the project"}
    # The first source kind that names a data file gives its cleavage agent.
    # When all search files give one enzyme, it also applies to the data files
    # that no search file names (runs left out of the search). Search
    # groups without an enzyme name (and the experiment rows of summary.txt)
    # give no value and do not count. On the manually curated SDRFs of
    # sdrf-annotated-datasets (240 sampled projects per split), the curated
    # cleavage agents contain this value in 0.968 of the data files (10167
    # files, even accessions) and 0.976 (8197, odd). Per source, even/odd:
    # mqpar.xml 0.98/0.92, summary.txt 0.97/1.0, mzIdentML 0.88/0.97, one
    # value for the project 0.97/1.0.
    enzymes = {**enzymes_by_kind[3], **enzymes_by_kind[2], **enzymes_by_kind[1], **enzymes_by_kind[0]}
    named_enzymes = {value for value in all_enzymes if value}
    search_named_enzymes = set(named_enzymes)
    if not named_enzymes:
        publication_enzymes.update(deposited_publication_enzyme_values(accession, project_source))
    if publication_enzymes and (not named_enzymes or named_enzymes == publication_enzymes):
        named_enzymes.update(publication_enzymes)
    if len(named_enzymes) == 1 and not truncated_search_members:
        only = next(iter(named_enzymes))
        # With a publication-only value, a run that a search file names
        # without any readable enzyme has no contrary evidence, so it is
        # filled like an unsearched run. Runs with their own enzyme keep it.
        publication_only = not search_named_enzymes and publication_enzymes == {only}
        for names in by_stem.values():
            for data_file in names:
                if data_file in enzymes:
                    continue
                if data_file not in searched or publication_only:
                    enzymes[data_file] = {
                        only: publication_enzyme_source
                        if publication_enzymes == {only}
                        else "all search files of the project"
                    }
    rows = []
    # The file name check comes after the conflict check: two mqpar.xml files
    # that give different fractions for one data file give no value.
    fractions = {
        data_file: found
        for data_file, found in fractions.items()
        if len(found) == 1
        and (
            named_fraction(data_file, next(iter(found)))
            or data_file in trusted_summary_fraction_files
        )
    }
    fields = (
        (FIELD, values),
        (FRACTION_FIELD, fractions),
        (ENZYME_FIELD, enzymes),
        (NO_FRACTION_FIELD, unfractionated),
        (ORGANISM_FIELD, organism_by_file),
    )
    for field, per_file in fields:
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
        "cleavage_values": sum(r["field"] == ENZYME_FIELD for r in rows),
        "sets": len(all_sets),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--snapshot", required=True, type=Path)
    parser.add_argument("--accessions-file", required=True, type=Path)
    parser.add_argument("--annotations-dir", required=True, type=Path)
    parser.add_argument("--max-member-mb", type=int, default=5, help="largest parameter file to read")
    parser.add_argument("--max-zips", type=int, default=30, help="ZIP archives to look into, per accession")
    parser.add_argument("--max-members", type=int, default=100, help="parameter files to read, per ZIP archive")
    parser.add_argument("--max-mzid", type=int, default=10, help="mzIdentML files to read, per accession")
    parser.add_argument("--max-pepxml", type=int, default=10, help="pepXML files to read, per accession")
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
