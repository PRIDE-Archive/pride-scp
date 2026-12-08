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
   |  tools/extract_depositor_row_metadata.py       depositor row tables (optional)
   |  pride-scp sdrf-resolve                        existing curated/submitted SDRFs
   |  pride-scp sdrf-discover-design                author RAW x channel tables
   v
pride-scp sdrf-agent  ->  <output>/sdrf/<PXD>.sdrf.tsv + evidence/ + review/ + audit/
   |
   |  pride-scp sdrf-late-pass                      rerun deterministic row passes (no model)
   |  scripts/merge_best_sdrf_runs.py               keep the best file per accession over runs
   |  tools/compare_sdrf_reference.py               compare with a reference SDRF
```

## Inputs

| Option | Producer | Content |
|---|---|---|
| `--snapshot DIR` | `pride-scp snapshot` | `projects/<PXD>.json`, `files/<PXD>.json`, `sdrf/` |
| `--publication-manifest TSV` | `python/stages/01..03` | one row per publication with local text/PDF paths |
| `--annotations-dir DIR` | stage 04, `list_all_archives.sh`, `extract_depositor_row_metadata.py` | `<PXD>/` with annotation JSON, `*.archive_members.tsv`, `*.row_metadata.tsv` |
| `--resolved-sdrf-dir DIR` | `pride-scp sdrf-resolve` | `resolved/<PXD>.sdrf.tsv` |
| `--design-discovery-dir DIR` | `pride-scp sdrf-discover-design` | author design tables per accession |
| `--explicit-row-mapping-manifest TSV` | curator | optional explicit RAW to sample mappings |
| `--external-validator PATH` | sdrf-pipelines | `parse_sdrf` executable |

`scripts/prepare_hpc_semantic_inputs.py` copies the snapshot, manifest, texts and
annotations for a set of accessions into one portable bundle for an HPC run.

## Local run

```bash
cargo build --release -p pride-scp-cli
B=target/release/pride-scp

$B snapshot --accessions-file accessions.txt --output data/snapshot
python3 python/stages/01_fetch_pride_publications.py --accessions-file accessions.txt --output work/pubs.tsv
python3 python/stages/02_download_publication_pdfs.py work/pubs.tsv --output work/pubs_pdf.tsv --pdf-dir work/pdfs
python3 python/stages/03_resolve_publication_content.py work/pubs_pdf.tsv --output work/publication_manifest.tsv --content-dir work/content
scripts/list_all_archives.sh accessions.txt data/snapshot work/annotations
$B sdrf-resolve --accessions-file accessions.txt --snapshot data/snapshot --output work/sdrf_sources
$B sdrf-discover-design --accessions-file accessions.txt --snapshot data/snapshot --output work/design

ollama serve &
printf 'FROM qwen3.6:27b\nPARAMETER temperature 0\n' > Modelfile && ollama create qwen3.6:27b-t0 -f Modelfile

$B sdrf-agent --accessions-file accessions.txt --snapshot data/snapshot \
  --publication-manifest work/publication_manifest.tsv --annotations-dir work/annotations \
  --resolved-sdrf-dir work/sdrf_sources/resolved --design-discovery-dir work/design \
  --model qwen3.6:27b-t0 --external-validator "$(command -v parse_sdrf)" \
  --external-validator-template single-cell --output work/sdrf
```

Optional: `--prideqc --prideqc-install-if-missing --prideqc-work-dir DIR` reads
observed TMT reporter channels from deposited RAW files. See
[`sdrf_prideqc_tool.md`](sdrf_prideqc_tool.md).

## HPC run

`scripts/slurm/sdrf_agent.sbatch` runs the agent inside the PRIDE-SCP SIF with a
private Ollama server on one GPU. All paths come from environment variables:

```bash
export PRIDE_SCP_SIF=/path/pride-scp.sif PRIDE_SCP_BIN=/path/pride-scp
export OLLAMA_MODEL_DIR=/path/ollama-models INPUT_BUNDLE=/path/bundle
export ACCESSIONS=/path/accessions.txt OUT=/path/output PARSE_SDRF=/path/parse_sdrf
sbatch --output=logs/%j.out scripts/slurm/sdrf_agent.sbatch
```

The container build is described in [`github_container_registry.md`](github_container_registry.md).

## Post-processing

- `pride-scp sdrf-late-pass --sdrf IN --evidence EVIDENCE.json --output OUT`
  reapplies the deterministic row passes (library fractions, bulk and digest
  controls, multi-cell wells) to a finished file without model calls.
- `scripts/merge_best_sdrf_runs.py --output DIR RUN1 RUN2 ...` keeps, per
  accession, the run output with the fewest validator errors.
