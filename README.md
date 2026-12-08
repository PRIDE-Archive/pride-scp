# PRIDE-SCP

PRIDE-SCP finds public mass-spectrometry single-cell proteomics (SCP) datasets in
PRIDE and writes SDRF-Proteomics files for them.

- **Discovery** (`snapshot`, `discover`) builds a local PRIDE snapshot and scores
  accessions as SCP candidates. Scoring is deterministic and recall-first.
- **SDRF agent** (`sdrf-agent`) reconstructs the study design of one accession from
  repository metadata, publications, depositor tables and archive listings, then
  compiles SDRF rows deterministically. A local Ollama model proposes values,
  Rust code checks and serializes them, and the external `parse_sdrf` validator
  gates the result. Values without a source stay `not available`.

The SDRFs that this agent produced are published in
[bigbio/sdrf-annotated-datasets](https://github.com/bigbio/sdrf-annotated-datasets).

## Build

```bash
cargo build --release -p pride-scp-cli      # target/release/pride-scp
python3 -m pip install -r python/requirements.txt
scripts/check_repo.sh                        # same checks as CI
```

The Rust toolchain is pinned in `rust-toolchain.toml`. Python helpers target 3.12.

## Commands

| Command | Purpose |
|---|---|
| `snapshot` | Snapshot PRIDE project metadata, file lists and SDRFs (all projects or `--accessions-file`). |
| `registry-snapshot` | Add ProteomeCentral/PROXI aliases that PRIDE does not list. |
| `discover` | Score SCP candidates from the snapshot. |
| `export-python` | Write a candidate list and manifest for the Python publication stages. |
| `sdrf-resolve` | Collect usable existing SDRFs (BigBio curated first, then repository submitted). |
| `sdrf-audit` | Validate resolved SDRFs without a model. |
| `sdrf-discover-design` | Recover author RAW x channel design tables from publications and linked repositories. |
| `sdrf-agent` | Generate single-cell SDRFs with the scientific agent. |
| `sdrf-late-pass` | Rerun the deterministic row passes on a finished SDRF. No model calls. |

Run `pride-scp <command> --help` for options. The full SDRF workflow, inputs and
an HPC (Slurm + Singularity) example are in [`docs/sdrf_agent.md`](docs/sdrf_agent.md).

## Layout

```text
crates/pride-scp-core       shared types
crates/pride-scp-index      PRIDE / ProteomeCentral snapshot
crates/pride-scp-discovery  SCP candidate scoring
crates/pride-scp-sdrf       SDRF resolver, evidence, scientific agent, row passes
crates/pride-scp-cli        `pride-scp` command line
python/stages/              publication fetch, PDF download, full text, annotations
tools/                      archive member listing, depositor tables, SDRF comparison
scripts/                    input bundling, run merging, Slurm job, CI checks
containers/                 Docker image (Rust + Python + Ollama + parse_sdrf) and SIF build
config/                     discovery terms
docs/                       design and operation notes
tests/                      fixtures and Python tool tests
```

Snapshots, manuscripts, model weights and run outputs are local data and are not
tracked (see `.gitignore`).

## Evaluation boundary

Reference SDRFs and benchmark accession lists are for evaluation after a run.
Production code must not read them as runtime truth. See
[`docs/model_roles.md`](docs/model_roles.md) and [`docs/data_contracts.md`](docs/data_contracts.md).

## Containers

`containers/Dockerfile` builds the runtime image. CI publishes it to GHCR and
derives the Singularity/Apptainer SIF from the same image. See
[`docs/github_container_registry.md`](docs/github_container_registry.md).

## License

Apache-2.0. See [`LICENSE`](LICENSE).
