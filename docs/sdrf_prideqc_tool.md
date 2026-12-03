# prideQC evidence in the SDRF agent

The scientific agent can optionally invoke the official `prideQC` Python package to collect observed TMT reporter-channel evidence from deposited RAW files.

## Enablement

The action is opt-in:

```bash
pride-scp sdrf-agent \
  --accession PXD000000 \
  --snapshot data/snapshot \
  --prideqc \
  --prideqc-install-if-missing \
  --prideqc-work-dir work/prideqc
```

Discovery order:

1. `PRIDEQC_BIN`, when it names an executable.
2. `PRIDEQC_PYTHON`, when it names a Python interpreter with `prideqc` importable.
3. `prideqc` on `PATH`.
4. An isolated `uv` environment under `--prideqc-work-dir`, only when `--prideqc-install-if-missing` is set.

`PRIDEQC_INPUT_DIR` can point at a local RAW cache. Without local files, the agent asks prideQC to fetch a bounded selection from the PRIDE accession using a temporary SDRF filename selection.

## Safety contract

The model can request `RUN_PRIDEQC_TMT_REPORTER_EVIDENCE` only when the feature is enabled and evidence search is permitted. The runner records command logs, prideQC version output, accession, selected RAW basenames, and the generated packet under the work directory.

The packet is ingested as corroborating evidence only. prideQC's own `tmt_reporter_evidence` status remains preserved. The agent does not convert reporter peaks into carrier, reference, or single-cell roles automatically. Rust still requires source-backed observations and applies the existing row, branch, scope, and validator guards.

The action is bounded by `--prideqc-max-files`, which defaults to 128. Partial prideQC packets can be consumed when the package writes a packet alongside per-file errors. A missing executable, failed fetch, empty packet, or missing accession match is reported as `tool_unavailable` and leaves the SDRF unchanged.
