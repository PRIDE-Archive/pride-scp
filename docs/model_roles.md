# Model roles

PRIDE-SCP uses local language models through Ollama as bounded source
interpreters. They do not discover datasets and they are not ground truth.

## Publication extraction (Python stage 04)

`python/stages/pride_scp_targeted_ollama.py` sends bounded evidence packets
from the publication text to the model and gets structured factual proposals.
The default model is `qwen2.5:3b`. Each accepted assertion that is not a
reserved value must have source evidence or a deterministic derivation.

## SDRF agent (`pride-scp sdrf-agent`)

The production runs use `qwen3.6:27b-t0`, a temperature-0 variant of
`qwen3.6:27b` (see `scripts/slurm/sdrf_agent.sbatch`). The CLI default is
`qwen2.5:3b`. Use `--model` to select the model.

The runtime contract is:

```text
PRIDE project + candidate SDRF + content-addressed evidence
    -> bounded model proposals and WorkspaceDelta mutations
    -> deterministic provenance and semantic adjudication
    -> Rust-owned SDRF construction or enrichment
    -> validation and explicit abstention or review state
```

The model never writes the final TSV. Missing evidence gives an abstention or a
human-review state. It does not give permission to infer values from file
names, adjacent rows, or project patterns.

## Deterministic safeguards

- Repository and file transport values cannot become biological metadata.
- Analysis software cannot become a mass spectrometer or an isolation method.
- Acquisition-method vocabulary is kept apart from separation and
  sample-preparation language.
- Resolved values in an existing SDRF are locked unless they are missing.
- Multiplex channel mappings without source support stay unresolved.
- Blank or `uncertain` study-design hints do not assert values.
- Exact-value provenance recovery uses only field-relevant evidence.

## Evaluation rule

Reference annotations can score model outputs after a run. Do not put them in
prompts, use them as accession allow-lists, or supply them as SDRF field
evidence.
