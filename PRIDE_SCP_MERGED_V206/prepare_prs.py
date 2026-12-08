#!/usr/bin/env python3
"""Make branches, commits and PR bodies for the 23 PRIDE-SCP SDRFs.

Usage: prepare_prs.py <upstream clone> <bundle dir>
The bundle dir holds sdrf/, validation/, pride/ and merge_provenance.tsv.
The script writes pr/<ACC>.md and pr/manifest.tsv in the bundle dir.
It does not push and does not open PRs.
"""
import collections
import csv
import json
import shutil
import subprocess
import sys
from pathlib import Path

REPO = Path(sys.argv[1])
BUNDLE = Path(sys.argv[2])
OUT = BUNDLE / "pr"
OUT.mkdir(exist_ok=True)

# Existing canonical files that hold the same data files as our SDRF.
IN_PLACE = {
    "PXD006182": "datasets/PXD006182/PXD006182-ms-proteomics.sdrf.tsv",
    "PXD054440": "datasets/PXD054440/PXD054440-dia-acquisition.sdrf.tsv",
    "PXD057685": "datasets/PXD057685/PXD057685-500pghela.sdrf.tsv",
    "PXD070495": "datasets/PXD070495/PXD070495-nf200-tissue-single-cell.sdrf.tsv",
    "PXD073405": "datasets/PXD073405/PXD073405-hela-dda.sdrf.tsv",
}
SANDBOX = {"PXD029320", "PXD034370", "PXD064501", "PXD064518"}

# Dataset notes. STE-flavored: short active sentences, no semicolons.
NOTES = {
    "PXD004174": [
        "The PRIDE protocol states that the runs used an Impact HD (Bruker) or a Fusion (Thermo) analyzer.",
        "The agent output gave both instruments in each row. This PR sets one instrument for each row from the vendor file format:",
        "- `.d.zip` files (7): impact HD (MS:1002667).",
        "- `.raw` files (8): Orbitrap Fusion (MS:1002416).",
        "This is the only change to the agent output.",
    ],
    "PXD004892": [
        "The PRIDE protocol states that each run used 10-15 µg of protein extract.",
        "Thus each row is a pooled protein extract, not one cell.",
        "Isolation protocol, cell identifier and cells per well are \"not applicable\".",
        "The study is top-down proteomics. Cleavage agent is \"not applicable\".",
    ],
    "PXD006182": [
        "This PR updates the existing file in place. The data files and rows do not change.",
        "The PR adds the single-cell template layer and its columns to the 19 reference runs.",
        "Sample type stays \"reference\". Isolation protocol is \"not applicable\".",
        "Cells per well is \"not applicable\" for the same reason. The agent output had an empty value in this column. This is the only change to the agent output.",
    ],
    "PXD029320": [
        "The sandbox has two draft files for this accession. This PR adds one file to `datasets/` that holds all 97 data files.",
        "812 rows are single cells. Their TMT channels come from the channel layout in the sources.",
        "39 diluted-standard runs have no channel layout in any source. Each of these runs is one \"pooled\" row.",
        "This PR does not change `sandbox/PXD029320/`. Reviewers can remove the sandbox drafts after the merge.",
    ],
    "PXD034370": [
        "The paper describes 4 untagged cells, 4 tagged cells and 200 carrier cells in each TMT 10-plex.",
        "No source gives the channel of each cell. Each run is one \"pooled\" row with cell identifier \"not applicable\".",
        "The sandbox draft gives one TMT channel and one cell identifier for each run. No source in our evidence supports these values.",
        "This PR does not change `sandbox/PXD034370/`.",
    ],
    "PXD042367": [
        "Each row is one laser-microdissected tissue region. The organism and organ come from the archive that holds the run:",
        "- `Figure3_TonsilTitration.rar` and `Figure4_tonsil_niches.rar`: Homo sapiens, tonsil (\"Applied to human tonsil\").",
        "- `Figure2_MouseLiverTitration.rar`: Mus musculus, liver.",
        "- `Figure1_AntigenRetrieval.rar`: Mus musculus, liver. The paper cites liver tissue amounts for Figures 1C-1E.",
        "- `ExtendedDataFigure2g_BufferComparison.rar`: Mus musculus, liver. The PRIDE description states \"Benchmarking in the murine liver\". No source names the species for this archive directly.",
        "A tissue region is not one cell. Cell identifier is \"not applicable\". 6 runs with \"singlecell\" in the file name are single cells.",
        "Biological replicate is 1 because no source counts more than one animal or donor.",
    ],
    "PXD045500": [
        "Organism values come from the depositor table that links raw-file tags to sample descriptions.",
        "HYE mixture runs have organism \"not applicable\" because they contain three species.",
        "Single-cell rows use the HeLa line that the paper names for its single cells.",
        "2 \"Mouse IP\" rows are Mus musculus, as the depositor table states.",
    ],
    "PXD054440": [
        "This PR updates the existing file in place. The data files and rows do not change.",
        "The PR adds the single-cell template layer and its columns.",
        "6 rows change cells per well from \"not available\" to \"1\".",
    ],
    "PXD057685": [
        "This PR updates the existing file in place. The data files and rows do not change.",
        "The PR adds the single-cell template layer and its columns.",
        "Sample type changes from \"control sample\" to \"quality control sample\".",
    ],
    "PXD064501": [
        "The sandbox draft has more values than this file. It has organism part \"heart\", cell type \"cardiac muscle cell\", TMT batch identifiers and 14 carrier rows.",
        "Reviewers can copy these values into this file if a source supports them.",
        "This PR does not change `sandbox/PXD064501/`.",
    ],
    "PXD064518": [
        "The sandbox draft has more values than this file. It has organism part \"heart\", cell type \"cardiac muscle cell\", TMT batch identifiers and 81 carrier rows.",
        "Reviewers can copy these values into this file if a source supports them.",
        "This PR does not change `sandbox/PXD064518/`.",
    ],
    "PXD069039": [
        "PRIDE links this dataset to an Arabidopsis paper in Planta (10.1007/s00425-025-04891-y). That paper does not describe this dataset.",
        "The annotation does not use that paper. The related paper is 10.1021/acs.jproteome.5c00972, which PRIDE links to the sibling dataset PXD073405.",
        "The PRIDE protocol names a lyophilized HeLa protein digest standard as the sample material. Each row is a \"bulk control\" with no cell identifier.",
        "Cleavage agent is \"not applicable\" because the standard arrived already digested. No source names the vendor enzyme.",
    ],
    "PXD070495": [
        "This PR updates the existing file in place. The data files and rows do not change.",
        "The PR adds the single-cell columns for preparation batch, carrier channel and reference channel.",
    ],
    "PXD073405": [
        "This PR updates the existing file in place. The data files and rows do not change.",
        "The PR adds the single-cell template layer and its columns.",
        "Sample type changes from \"control sample\" to \"quality control sample\".",
    ],
    "PXD081782": [
        "Organism values come from row identity and from the paper:",
        "- HYE mixture runs have organism \"not applicable\" because they contain three species.",
        "- Runs in `RAW.zip` are Mus musculus. The paper states that the authors searched the RAW264.7 dataset against the mouse UniProt database.",
        "- HeLa runs are Homo sapiens.",
    ],
}

# Items that need a human decision, in addition to the validator warnings.
CHECKS = {
    "PXD025634": ["Organism part is \"Epithelial cell\". This is a cell type, not an organism part."],
    "PXD029320": ["Organism part is \"Blood cell\". This is a cell type, not an organism part."],
    "PXD045500": ["Organism part is \"Cell culture\" for all rows, including the HYE mixture runs."],
    "PXD042367": [
        "Instrument is \"timsTOF Pro 2 and timsTOF SCP\" for all rows. No source in our evidence links each run to one instrument.",
        "Check the species of `ExtendedDataFigure2g_BufferComparison.rar` against the paper.",
    ],
    "PXD004174": [
        "Cleavage agent is \"not applicable\" for all rows. The PRIDE protocol states that the authors digested the extracts, but it does not name the enzyme. Set the enzyme from the paper.",
    ],
    "PXD071819": ["Cell type is a list of four cell types for all rows. No source links each run to one cell type."],
    "PXD081782": [
        "Organism part is \"Macrophage\" for all rows, including the HeLa and HYE runs.",
        "Isolation protocol \"Tecan Uno single-cell dispenser\" is not in the single-cell template value list.",
    ],
    "PXD064501": ["Compare this file with the sandbox draft before the merge."],
    "PXD064518": ["Compare this file with the sandbox draft before the merge."],
    "PXD034370": ["Compare this file with the sandbox draft before the merge."],
    "PXD069039": ["Check the cleavage agent value \"not applicable\" for the commercial digest standard."],
}


# Round-1 review fixes (Timo Sachsenberg, 2026-12). A key ending in "+" appends.
import os
CURATION_URL = "https://github.com/PRIDE-Archive/pride-scp/blob/" + os.environ.get("PRIDE_SCP_SHA", "master") + "/PRIDE_SCP_MERGED_V206/curation"
LATE_PASS_ONLY = {"PXD015175", "PXD045500"}
_r1 = json.load(open(Path(__file__).with_name("review_round1.json")))
for _k, _v in _r1["notes"].items():
    if _k.endswith("+"):
        NOTES[_k[:-1]] = NOTES.get(_k[:-1], []) + _v
    else:
        NOTES[_k] = _v
for _k, _v in _r1["checks"].items():
    if _v is None:
        CHECKS.pop(_k, None)
    else:
        CHECKS[_k] = _v


def read(path):
    rows = list(csv.reader(open(path, newline=""), delimiter="\t"))
    return rows[0], rows[1:]


def counts(header, rows, column):
    if column not in header:
        return None
    i = header.index(column)
    return collections.Counter(r[i] for r in rows)


def fmt(counter, top=4):
    if not counter:
        return "not present"
    items = [f"`{k}` ({v})" if k else f"(empty) ({v})" for k, v in counter.most_common(top)]
    more = len(counter) - top
    return ", ".join(items) + (f", and {more} more values" if more > 0 else "")


def label_summary(counter):
    if not counter:
        return "not present"
    if len(counter) > 4:
        return f"{len(counter)} TMT channel labels"
    return fmt(counter)


prov = {r["accession"]: r for r in csv.DictReader(open(BUNDLE / "merge_provenance.tsv"), delimiter="\t")}
manifest = []
for acc in sorted(prov):
    src = BUNDLE / "sdrf" / f"{acc}.sdrf.tsv"
    if acc in IN_PLACE:
        target, mode = IN_PLACE[acc], "update"
    elif acc in SANDBOX:
        target, mode = f"datasets/{acc}/{acc}.sdrf.tsv", "promote"
    else:
        target, mode = f"datasets/{acc}/{acc}.sdrf.tsv", "add"
    header, rows = read(src)
    files = {r[header.index("comment[data file]")] for r in rows}
    templates = sorted({r[i] for r in rows for i, h in enumerate(header) if h == "comment[sdrf template]"})
    project = json.load(open(BUNDLE / "pride" / f"{acc}.json"))
    title = project.get("title", "").strip()
    dois = [r.get("doi") for r in project.get("references", []) if r.get("doi")]
    if acc == "PXD069039":
        dois = ["10.1021/acs.jproteome.5c00972"]
    if acc in ("PXD064501", "PXD064518"):
        dois = []
    warnings = [l.strip() for l in open(BUNDLE / "validation" / f"{acc}.txt") if l.startswith("WARNING")]
    errors = [l for l in open(BUNDLE / "validation" / f"{acc}.txt") if l.startswith("ERROR")]
    assert not errors, (acc, errors)

    if mode == "add":
        summary = f"This PR adds a single-cell SDRF for {acc}."
        pr_title = f"Add single-cell SDRF for {acc}"
    elif mode == "promote":
        summary = f"This PR adds a single-cell SDRF for {acc} to `datasets/`. A draft for this accession is in `sandbox/`."
        pr_title = f"Add single-cell SDRF for {acc} to datasets"
    else:
        summary = f"This PR adds the single-cell template layer to the existing SDRF for {acc}."
        pr_title = f"Add single-cell template layer to {acc} SDRF"

    lines = ["## Summary", "", summary, ""]
    lines.append(f"- Accession: [{acc}](https://www.ebi.ac.uk/pride/archive/projects/{acc})")
    lines.append(f"- Project title: {title}")
    if dois:
        lines.append("- Publication: " + ", ".join(f"[{d}](https://doi.org/{d})" for d in dois))
    else:
        lines.append("- Publication: PRIDE lists no journal article for this accession.")
    lines.append(f"- File: `{target}`")
    lines.append(f"- Rows: {len(rows)}. Data files: {len(files)}.")
    lines.append("- Templates: " + ", ".join(f"`{t}`" for t in templates))
    lines.append("")
    lines.append("## Annotation")
    lines.append("")
    for col, name in [
        ("characteristics[organism]", "Organism"),
        ("characteristics[organism part]", "Organism part"),
        ("characteristics[cell type]", "Cell type"),
        ("characteristics[sample type]", "Sample type"),
        ("characteristics[single cell isolation protocol]", "Isolation protocol"),
        ("characteristics[cells per well]", "Cells per well"),
        ("comment[proteomics data acquisition method]", "Acquisition"),
        ("comment[instrument]", "Instrument"),
    ]:
        lines.append(f"- {name}: {fmt(counts(header, rows, col))}")
    lines.append(f"- Label: {label_summary(counts(header, rows, 'comment[label]'))}")
    lines.append("")
    if acc in NOTES:
        lines.append("## Dataset notes")
        lines.append("")
        prev_list = None
        for n in NOTES[acc]:
            is_list = n.startswith("- ")
            if prev_list is not None and is_list != prev_list:
                lines.append("")
            lines.append(n)
            prev_list = is_list
        lines.append("")
    lines.append("## Method")
    lines.append("")
    lines.append("The PRIDE-SCP SDRF agent (pride-scp-sdrf v0.5.5) made this file.")
    lines.append("The agent uses the PRIDE record, the publication, depositor tables and raw file names as evidence.")
    lines.append("The agent writes \"not available\" when no source gives a value. The agent does not invent sample relations.")
    if (BUNDLE / "curation" / f"{acc}.py").exists():
        url = f"{CURATION_URL}/{acc}.py"
        lines.append(f"After review, `pride-scp sdrf-late-pass` and the dataset script [`{acc}.py`]({url}) changed this file. Each rule in the script cites its source.")
    elif acc in LATE_PASS_ONLY:
        lines.append("After review, `pride-scp sdrf-late-pass` changed this file. This pass makes rows with more than one cell per well `pooled`.")
    lines.append("")
    lines.append("## Validation")
    lines.append("")
    lines.append("```")
    lines.append(f"parse_sdrf validate-sdrf --sdrf_file {target} --use_ols_cache_only")
    lines.append("```")
    lines.append("")
    noun = "warning" if len(warnings) == 1 else "warnings"
    lines.append(f"sdrf-pipelines 0.1.8.dev7 (main) gives 0 errors and {len(warnings)} {noun}.")
    for w in warnings:
        lines.append(f"- `{w}`")
    lines.append("")
    checks = list(CHECKS.get(acc, []))
    for w in warnings:
        if "agreement could not be verified" in w:
            continue
        checks.append(f"Validator warning: `{w.replace('WARNING: ', '')}`")
    if checks:
        lines.append("## Reviewer checks")
        lines.append("")
        for c in checks:
            lines.append(f"- [ ] {c}")
        lines.append("")
    if os.environ.get("PR_READY"):
        lines.append("A person must review the annotation before the merge.")
    else:
        lines.append("This is a draft PR. A person must review the annotation before the merge.")
    body = "\n".join(lines).rstrip() + "\n"
    (OUT / f"{acc}.md").write_text(body)
    branch = f"pride-scp/{acc}-single-cell-v206"
    manifest.append((acc, mode, target, branch, pr_title))

with open(OUT / "manifest.tsv", "w") as fh:
    fh.write("accession\tmode\ttarget\tbranch\ttitle\n")
    for row in manifest:
        fh.write("\t".join(row) + "\n")
print(f"wrote {len(manifest)} PR bodies to {OUT}")
