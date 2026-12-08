# Python stages

These stages build the publication inputs of the SDRF agent. They need the
packages in `requirements.txt` (Python 3.12).

| Stage | Input | Output |
|---|---|---|
| `01_fetch_pride_publications.py` | `--accessions-file` | publication table from the PRIDE API and Europe PMC |
| `02_download_publication_pdfs.py` | stage 01 table | table with local PDF paths (`--pdf-dir`) |
| `03_resolve_publication_content.py` | stage 02 table | publication manifest with full-text paths (`--content-dir`) |
| `04_run_pride_scp_annotations.py` | stage 03 manifest | per-publication model annotations (optional, uses Ollama) |

`pride_scp_pipeline_common.py` holds shared helpers. Stage 04 runs
`pride_scp_targeted_ollama.py` once per publication.

The stage 03 manifest is the `--publication-manifest` of `pride-scp sdrf-agent`.
Stage 04 writes `<output-dir>/annotations/<PXD>/` (default output directory
`pride_scp_annotations`). Give `<output-dir>/annotations`, for example
`pride_scp_annotations/annotations`, to `--annotations-dir`. See
[`../docs/sdrf_agent.md`](../docs/sdrf_agent.md).

`requirements-bigbio.txt` pins `sdrf-pipelines` (the `parse_sdrf` validator) for
the container image.
