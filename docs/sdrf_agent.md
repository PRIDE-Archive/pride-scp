# SDRF agent

`pride-scp sdrf-agent` writes SDRF-Proteomics files (single-cell template) for
PRIDE accessions. It reads repository metadata, publications, depositor tables
and archive listings, asks a local Ollama model to resolve the study design, and
compiles the rows deterministically. Values that no source supports stay
`not available`. An external `parse_sdrf` validator gates every output.

## Pipeline

```text
accessions.txt
   |
   |  pride-scp snapshot --accessions-file          PRIDE project + file JSON, SDRF cache
   |  python/stages/01..03                          publication manifest + full texts
   |  python/stages/04 (optional)                   per-publication model annotations
   |  scripts/list_all_archives.sh                  ZIP/RAR/7z member listings
   |  tools/fetch_depositor_sources.py              PRIDE tables, supplements, abstracts (optional)
   |  tools/raw_header_instruments.py               instrument of each RAW file (optional)
   |  tools/extract_depositor_row_metadata.py       depositor row tables (optional)
   |  tools/fetch_search_parameters.py              search modifications and enzyme (optional)
   |  pride-scp sdrf-resolve                        existing curated/submitted SDRFs
   |  pride-scp sdrf-discover-design                author RAW x channel tables
   v
pride-scp sdrf-agent  ->  <output>/sdrf/<PXD>.sdrf.tsv + evidence/ + review/ + audit/
   |
   |  pride-scp sdrf-late-pass                      rerun deterministic row passes (no model)
   |  scripts/merge_best_sdrf_runs.py               keep the best file per accession over runs
   |  tools/compare_sdrf_reference.py               compare with a reference SDRF
   |  tools/audit_sc_sample_roles.py                sample-role check before a PR
```

## Inputs

| Option | Producer | Content |
|---|---|---|
| `--snapshot DIR` | `pride-scp snapshot` | `projects/<PXD>.json`, `files/<PXD>.json`, `sdrf/` |
| `--publication-manifest TSV` | `python/stages/01..03` | one row per publication with local text/PDF paths |
| `--annotations-dir DIR` | stage 04, `list_all_archives.sh`, `fetch_depositor_sources.py`, `raw_header_instruments.py`, `extract_depositor_row_metadata.py`, `fetch_search_parameters.py` | `<PXD>/` with annotation JSON, `*.archive_members.tsv`, `*.row_metadata.tsv`, `*.abstract.evidence.txt` |
| `--resolved-sdrf-dir DIR` | `pride-scp sdrf-resolve` | `resolved/<PXD>.sdrf.tsv` |
| `--design-discovery-dir DIR` | `pride-scp sdrf-discover-design` or the HPC bundle's `design_discovery/` | recovered publication text and author design tables per accession |
| `--explicit-row-mapping-manifest TSV` | curator | optional explicit RAW to sample mappings |
| `--external-validator PATH` | sdrf-pipelines | `parse_sdrf` executable |

`scripts/prepare_hpc_semantic_inputs.py` copies the snapshot, manifest, texts,
annotations, and, when supplied, accession-scoped design-discovery caches for a
set of accessions into one portable bundle for an HPC run. Pass
`--design-discovery-root work/design` to preserve recovered manuscript text such
as an explicit digestion protocol. `scripts/slurm/sdrf_agent.sbatch` automatically
uses the bundle's `design_discovery/` directory when no explicit override is set.

## Local run

Prerequisites: Rust, Python 3.12, Ollama and the `parse_sdrf` validator from
`sdrf-pipelines`:

```bash
python3 -m pip install -r python/requirements.txt -r python/requirements-bigbio.txt
PARSE_SDRF=$(command -v parse_sdrf) || { echo "parse_sdrf not found" >&2; exit 1; }

cargo build --release -p pride-scp-cli
B=target/release/pride-scp

$B snapshot --accessions-file accessions.txt --output data/snapshot
python3 python/stages/01_fetch_pride_publications.py --accessions-file accessions.txt --output work/pubs.tsv
python3 python/stages/02_download_publication_pdfs.py work/pubs.tsv --output work/pubs_pdf.tsv --pdf-dir work/pdfs
python3 python/stages/03_resolve_publication_content.py work/pubs_pdf.tsv --output work/publication_manifest.tsv --content-dir work/content
# Optional. Writes work/annotations/<PXD>/ (needs Ollama, see below).
python3 python/stages/04_run_pride_scp_annotations.py work/publication_manifest.tsv \
  --targeted-script python/stages/pride_scp_targeted_ollama.py --all-valid-content --output-dir work
scripts/list_all_archives.sh accessions.txt data/snapshot work/annotations
# Optional. Run after the archive listings, so that tables can name archive members.
python3 tools/fetch_depositor_sources.py --snapshot data/snapshot \
  --accessions-file accessions.txt --annotations-dir work/annotations
python3 tools/raw_header_instruments.py --snapshot data/snapshot \
  --accessions-file accessions.txt --annotations-dir work/annotations
python3 tools/fetch_search_parameters.py --snapshot data/snapshot \
  --accessions-file accessions.txt --annotations-dir work/annotations
$B sdrf-resolve --accessions-file accessions.txt --snapshot data/snapshot --output work/sdrf_sources
$B sdrf-discover-design --accessions-file accessions.txt --snapshot data/snapshot --output work/design

ollama serve &
printf 'FROM qwen3.6:27b\nPARAMETER temperature 0\n' > Modelfile && ollama create qwen3.6:27b-t0 -f Modelfile

$B sdrf-agent --accessions-file accessions.txt --snapshot data/snapshot \
  --publication-manifest work/publication_manifest.tsv --annotations-dir work/annotations \
  --resolved-sdrf-dir work/sdrf_sources/resolved --design-discovery-dir work/design \
  --model qwen3.6:27b-t0 --external-validator "$PARSE_SDRF" \
  --external-validator-template single-cell --output work/sdrf
```

## Corpus release gate

After generation, `sdrf-release-gate` performs the independent release checks
used for a submission package. It discovers exactly one SDRF per requested
accession, copies the unchanged files into a package directory, runs two
independent `parse_sdrf` installations, records every validator report, writes
`MANIFEST.tsv` with row counts and SHA-256 hashes, and optionally copies the
scientific-agent audit and creates a tarball. Any missing, duplicate, or failed
accession makes the command exit nonzero.

```bash
$B sdrf-release-gate \
  --sdrf-dir work/sdrf \
  --accessions-file accessions.txt \
  --validator-main "$HOME/.venvs/pride-scp-sdrf-main/bin/parse_sdrf" \
  --validator-016 "$HOME/.venvs/pride-scp-sdrf-016/bin/parse_sdrf" \
  --template ms-proteomics \
  --semantic-audit work/scientific_agent_results.tsv \
  --output work/submission_u50 \
  --archive work/submission_u50.tar.gz \
  --force
```

The package contains `release_gate_summary.json`, `validation/`, `MANIFEST.tsv`,
`README.validation.txt`, `sdrf/`, and an optional `audit/` copy. The gate checks
schema/template validation and is intentionally separate from semantic review:
the audit remains visible rather than being treated as proof that every
source-to-file mapping is resolved.

Optional: `--prideqc --prideqc-install-if-missing --prideqc-work-dir DIR` reads
observed TMT reporter channels from deposited RAW files. See
[`sdrf_prideqc_tool.md`](sdrf_prideqc_tool.md).

## SDRF templates

`--templates` selects the column set:

- `single-cell` (default): the single-cell column set. The output does not change.
- `auto`: `sdrf-detect-templates` rules select the templates for each accession
  (technology, sample and experiment layers of
  [bigbio/sdrf-templates](https://github.com/bigbio/sdrf-templates)). If
  `single-cell` is selected, the single-cell column set is used. Otherwise the
  columns are the union of the selected templates: required, recommended, and
  columns that already have a value.
- a comma-separated list, for example `ms-proteomics,human`: these templates are used.

In template mode, the agent fills cells only from sources and records each
source as an issue. A rule fills a cell only when the cell is empty and the
source gives one value. Corpus precision is measured on the even accessions of
sdrf-annotated-datasets. Sources:

- PRIDE project metadata: organism, only when there is one value; PTMs, when
  the protocol text names no modification; instrument, only when there is one
  value; label free, when no labeling word (TMT, iTRAQ, SILAC, label, heavy,
  and others) occurs in the project record or the data file names (precision
  0.99).
- Protocol text: modifications, tolerances, dissociation method, acquisition
  method (DDA or DIA, only when the text names one; precision 0.97). The
  modification patterns cover carbamidomethyl, oxidation, protein N-terminal
  acetyl, phospho, deamidation and pyro-Glu from Gln or Glu (precision 0.89
  even and 0.88 odd against manually curated sets). TMT, SILAC and other
  labels are not taken from the text (precision below 0.75).
- MaxQuant search settings (`tools/fetch_search_parameters.py`): the fixed
  and variable modifications of each data file, from `mqpar.xml` (the
  parameter group of the file) or `summary.txt`, also inside project ZIP
  archives (HTTP range reads). These have priority over the protocol text.
  A modification name without a Unimod term, conflicting sets, or an empty
  fixed modification column in `summary.txt` give no value. SILAC and
  isobaric labels are not included. The Unimod names come from
  `crates/pride-scp-sdrf/templates/unimod.json` (written by
  `scripts/vendor_unimod.py`). Rows with the same set as the manually curated
  row (labels left out): 0.59 even (384 projects) and 0.51 odd (413
  projects), against 0.46 and 0.35 for the protocol text rule on the same
  rows. Most differences are modifications of the search that the curated
  file does not list, for example protein N-terminal acetyl (recall 0.96,
  precision 0.81 even and 0.77 odd).
- Search engine enzyme (`tools/fetch_search_parameters.py`): the enzymes of
  `mqpar.xml`, `summary.txt` and the first part of mzIdentML files give the
  cleavage agent of a data file without a value. `Trypsin/P` gives trypsin.
  When all search files give one enzyme, the data files that no search file
  names get it too. Precision 0.968 even and 0.976 odd (data files of 240
  sampled projects per split).
- MaxQuant without fractions (`tools/fetch_search_parameters.py`): a raw file
  with an experiment name in a `summary.txt` that has an `Experiment` column
  and no `Fraction` column gets fraction `1`, when the file name and the
  protocol give no fraction number. This evidence has priority over an
  ambiguous numeric file-name token. Precision 0.971 even (1563 files) and
  0.961 odd (1494 files), files without a fraction token. When PRIDE stores a
  wrapped acquisition such as `run.d.zip`, archive listings map the inner
  `run.d` search name to the repository file. The SDRF keeps the repository
  file name and does not expand the wrapped acquisition into extra rows.
- Protocol text enzyme: when the sample and data processing protocols name
  exactly one enzyme, it is the cleavage agent of the rows without a value
  (precision 0.986 even and odd). When the protocols name no enzyme and the
  sample processing protocol names one other PRIDE project ("processed as in
  the project PXD051640"), the protocols of that project give the enzyme
  (`<PXD>.referenced_protocol.txt`, written by
  `tools/fetch_depositor_sources.py`). Curated agreement 4/4 even, no odd
  cases.
- File names: fraction, biological replicate and technical replicate tokens.
  In a fractionated project, a numbered file series gives the fraction number
  and one source name for each series. A cell line in the file name is used
  only when the project text names the same cell line near the word "cell"
  (precision 0.88). A numbered series keeps its name when a fraction was run
  again on another day (date prefix) or has a timestamp suffix. A trailing
  well-like token (`_A07`) gives the fraction number when the numbers run from
  1 without gaps (precision 0.87). The Cellosaurus accession and name come from the vendored
  dictionary `crates/pride-scp-sdrf/templates/cell_lines.json`. To update it,
  run `scripts/vendor_cell_lines.py` with a Cellosaurus `cellosaurus.txt` and
  a Cell Ontology `cl-basic.obo`.
- Cell line donor facts: when the cell line of a row is known, the Cellosaurus
  entry gives the sex (female or male), the age (only SDRF forms such as
  `30Y6M`) and the cell type (a Cell Ontology term; not for stem cell lines).
  Agreement with curated rows of the same cell line: sex 1.00, age 0.95 even
  and 0.96 odd, cell type 0.85 even and 0.75 odd. Most cell type differences
  are cells that the experiment differentiated (myoblast to myotube).
- Depositor and publication tables (`tools/fetch_depositor_sources.py`):
  cell line, Cellosaurus accession and fraction for each data file, and the
  cleavage agent from a DIA-NN `--cut K*,R*` setting. A table value has
  priority over the file name rules. Search result tables (many rows per data
  file, or identification count columns) are not used. A fraction column is
  used only when one sample has two or more fraction values. On 493 corpus
  accessions with a publication, 14 have usable tables; all values that a
  curated SDRF can check agree (fraction 264/264, cell line 33/33, cleavage
  agent 9/9, odd accessions).
- MaxQuant fraction sources (`tools/fetch_search_parameters.py`): a `Fraction` column in
  `summary.txt` is used only for rows with a non-empty `Experiment`, and only when
  the number is also a token in the data file name. `experimentalDesign.txt` and
  `experimentalDesignTemplate.txt` use the same guard. When an `mqpar.xml` has
  empty experiment names, its fraction is used only when a `summary.txt` gives
  the same raw-file value. A uniquely bounded raw-name correction can add one
  trailing digit when the explicit fraction is also a file-name token. These
  rules keep search fractions ahead of ambiguous numeric file-name series.
- Depositor run annotations (`tools/extract_depositor_row_metadata.py`): a
  `Condition` value ending in `fraction_A`, `fraction_B`, and similar codes is
  converted to an ordinal only when every sample group has the same set of at
  least two codes. Acquisition names with a centroid suffix such as
  `.c.mzXML` resolve to tables that omit that suffix. Search-result tables are
  still excluded.
- PRIDE sibling file names: a non-RAW file that contains one complete raw-file
  stem and a bounded `inj1`, `inj2`, or technical-replicate token can provide
  technical replicate values. The rule requires every acquisition to have one
  sibling, balanced contiguous values, and no ambiguous sibling. Preparation
  wording such as `technical replicates were completed` or `technical
  duplicates were pooled` keeps the default technical replicate `1`; injection
  wording still needs file-level evidence.
- Technical replicate column of a depositor table, also in an SDRF-style
  table (`comment[technical replicate]`; the brackets name the field). Only
  positive integers. On the depositor tables of 500 corpus accessions, 2
  projects have such a column: 30/30 data files agree (even accession) and
  27/33 (odd accession). The column is the declaration of the depositor, so
  the agent uses it before the file name rules.
- Cell lines in a list in the project text ("H3255, 11-18, PC9 and H1975
  cell lines") that the vendored dictionary does not have
  (`tools/fetch_depositor_sources.py`). The list must also name a dictionary
  cell line, and the name must be a Cellosaurus primary name (Cellosaurus API).
  Data files whose name starts with the name get the cell line and its
  Cellosaurus accession (`<PXD>.listed_cell_line.row_metadata.tsv`). The
  curated cell line agrees for 53/53 data files (6 projects, even) and 8/8
  (9 projects, odd).
- Publication title instrument: when PRIDE lists two or more instruments and
  the publication titles (PRIDE reference lines) name exactly one of them, the
  runs without an instrument get it. A name inside a longer named name does
  not count. The curated instrument agrees for 191/191 data files (3
  projects, even) and 150/150 (4 projects, odd).
- Publication abstracts (Europe PMC): added to the project text for the cell
  line rule.
- RAW file headers (`tools/raw_header_instruments.py`), for projects with two
  or more PRIDE instruments: the instrument model of each Thermo RAW file, read
  from the method entries in the first 64 kB of the file (HTTP range read).
  Newer headers (Orbitrap Exploris) have no method entries there; then a header
  line that is the name of a PRIDE instrument of the project gives the model.
  Failed reads are read again, one at a time. The
  model must be one PSI-MS instrument term
  (`crates/pride-scp-sdrf/templates/ms_instruments.json`, written by
  `scripts/vendor_ms_instruments.py`). Agreement with curated SDRFs (sample of
  six files in each of 120 projects): 0.74 even, 0.73 odd; 0.96 of the files
  get a model. Many disagreements are curated values that cannot be the model of
  the file: a generic term ("mass spectrometer"), a family name ("LTQ
  Orbitrap" when the header says "LTQ Orbitrap Velos"), or an instrument that
  does not write RAW files (timsTOF, TripleTOF).
- File names that name two taxa (`Hela60_Ecoli10`), or a mixed-proteome tag
  (`HYE124`) and no single taxon, give the organism `not applicable` when PRIDE
  lists two or more organisms: the sample has no single organism. Curated
  SDRFs instead use one species, or one row for each species.
- Organism of a strain: when PRIDE lists exactly two organisms, a binomial
  species and a strain of that species (`Escherichia coli` and `Escherichia
  coli K-12`), the organism is the species. Names of environmental samples
  and metagenomes are not used. The curated value is the species or the
  strain in 3/3 even and 4/4 odd projects. It is the species in 2/3 and 2/4.
- Template conventions: biological replicate `1` when no source numbers the
  replicates; fraction identifier `1` when the protocol does not name
  fractionation. Fractionation words in a sentence about the LC columns only
  (trap column, analytical column, nano-LC), with no offline method (high pH,
  SCX, gel, HILIC), do not name fractionation (curated fraction `1` in 852/852
  rows even and 985/994 odd). The `human-gut` template gives the host
  organism `Homo sapiens` (precision 0.973 even, 0.986 odd).

Cells without a source stay `not available`. A value that does not match a
value pattern of its template column (the `pattern` and `identifier`
validators, vendored as `value_patterns`) becomes `not available` when the
column accepts it; for example a sentence in `characteristics[individual]`,
which takes an identifier. In `auto` mode, a detected experiment template
(for example `cell-lines`) is not declared when no row has a value in one of
its required columns. TMT, iTRAQ and SILAC designs
get one row for each channel only when the sources give the plex size. Other
multiplexed designs give the error `template_multiplex_label_unresolved`,
because the channel rows need a curator. When the rows have DDA and DIA runs,
the draft does not declare the `dia-acquisition` template. The validator gets
the templates that the draft declares (one `--template` each). The templates
are vendored in
`crates/pride-scp-sdrf/templates/sdrf_templates.json`. To update them, run
`scripts/vendor_sdrf_templates.py`.

To see the templates that `auto` selects, without the agent:

```bash
$B sdrf-detect-templates --snapshot data/snapshot --accessions-file accessions.txt \
  --output work/templates.jsonl
```

Each line has the templates, the signal for each template, and the layers
without a signal (`uncertain`). The detector uses the PRIDE project record and
file names only. The sample layer comes from the project organisms. To check
the rules against curated SDRF files (for example
`sdrf-annotated-datasets/datasets`), run
`tools/evaluate_template_detection.py --predictions work/templates.jsonl --datasets DIR --split odd`.
It prints precision and recall for each template and exact match for each layer.

## HPC run

`scripts/slurm/sdrf_agent.sbatch` runs the agent inside the PRIDE-SCP SIF with a
job-local Ollama server on one GPU. It uses `apptainer`, or `singularity` if
`apptainer` is not available. All paths come from environment variables:

```bash
export PRIDE_SCP_SIF=/path/pride-scp.sif PRIDE_SCP_BIN=pride-scp
export OLLAMA_MODEL_DIR=/path/ollama-models INPUT_BUNDLE=/path/bundle
export ACCESSIONS=/path/accessions.txt OUT=/path/output
mkdir -p logs
sbatch --output=logs/%j.out scripts/slurm/sdrf_agent.sbatch
```

The job uses the `parse_sdrf` in the image. To use a different validator, set
`PARSE_SDRF` to a path that is executable inside the container and add its
directories to `EXTRA_BINDS`. The job checks the validator before it starts.

The job fails (exit 3) when no requested accession gives a draft. Partial
results are in `$OUT/scientific_agent_results.tsv` and
`$OUT/scientific_agent_summary.json` (`successful`, `errors`,
`incomplete_drafts`).

The Ollama server listens on a random loopback port. Loopback is not isolated
from other jobs on a shared node, so the job starts the agent only after `ss`
shows that the port belongs to its own `ollama` process. A process of another
user on that port stops the job. For full isolation, run on an exclusive node
(`#SBATCH --exclusive`).

The container build is described in [`github_container_registry.md`](github_container_registry.md).

## Post-processing

- `pride-scp sdrf-late-pass --sdrf IN --evidence EVIDENCE.json --output OUT`
  reapplies the deterministic row passes (library fractions, bulk and digest
  controls, digest masses and species digest mixes, multi-cell wells) to a
  finished file without model calls.
- `tools/audit_sc_sample_roles.py [--strict] FILE.sdrf.tsv ...` checks the
  sample roles of single-cell files (bigbio/sdrf-annotated-datasets#6793).
  Errors: "single cell" with more than one cell per well, and organism
  against cell type or cell line. Warnings: "single cell" runs whose names
  give a library fraction, bulk material, a digest mass or a species mix;
  one organism part, cell type or cell line for rows of two species; and
  run-name conditions (PLUS/MIN, WT/KO) that no column records. Run it on
  each file before a PR. `--strict` also fails on warnings.
- `scripts/merge_best_sdrf_runs.py --output DIR RUN1 RUN2 ...` keeps, per
  accession, the run output with the fewest validator errors.
- `tools/score_sdrf_reference.py --reference REF.tsv [REF2.tsv ...] --candidate OUT.tsv`
  scores a generated file against curated reference files: row coverage, and
  per-column agreement after normalization (case, key=value order, ftp/https).
  Free identifiers (source name, assay name, individual, biological replicate)
  are scored by grouping agreement.
