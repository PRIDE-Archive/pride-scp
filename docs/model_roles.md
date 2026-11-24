# Model roles

PRIDE-SCP uses small local language models as bounded source interpreters. They
are not discovery engines and they are not ground truth.

## Active model use

### Publication/repository extraction

Default model: `qwen2.5:3b` through local Ollama.

The model receives a bounded evidence packet and returns structured factual
proposals. Every accepted non-reserved assertion must be supported by valid
source evidence or deterministic derivation.

### SDRF reconstruction/enrichment

The SDRF lane uses the same principle:

1. Rust classifies repository files and infers a study-design scaffold.
2. Rust extracts field-relevant evidence windows.
3. Ollama proposes only unresolved metadata.
4. Rust repairs provenance/semantic errors.
5. Rust constructs or enriches SDRF rows.

The model never writes the final TSV.

## Deterministic safeguards

Examples include:

- repository/file transport values cannot become biological metadata;
- analysis software cannot become a mass-spectrometer or isolation method;
- acquisition-method vocabulary is separated from separation/sample-prep
  language;
- existing resolved SDRF values are locked unless intentionally missing;
- unsupported multiplex channel mappings remain unresolved;
- blank or `uncertain` study-design hints are non-assertive;
- exact-value provenance recovery is limited to field-relevant evidence.

## Historical model lanes

Earlier Phi/Gemma/MiniCheck experiments remain useful for historical error
analysis but are not part of the maintained production decision path unless
explicitly reintroduced and revalidated. Their run artifacts belong in local
archives or development documentation rather than the repository front page.

## General prompt boundary

The user-facing request may be broad, for example `generate/correct/fill-in this SDRF for this PRIDE project`, but the runtime contract is narrower:

```text
PRIDE project + candidate SDRF + content-addressed evidence
    -> bounded model proposals/deltas
    -> deterministic provenance and semantic adjudication
    -> Rust-owned SDRF construction or enrichment
    -> validation and explicit abstention/review state
```

The model returns proposals or `WorkspaceDelta` mutations, never a replacement TSV. Missing evidence is a terminal abstention or human-review state, not permission to infer from filenames, neighboring rows, or project patterns.

## Release gate for a generic SDRF lane

A lane is not released from the pilot until a frozen multi-accession suite shows:

- zero wrong edits on tempting unsupported and ambiguous cases;
- every accepted value has row-specific, field-specific evidence and provenance;
- deterministic validation passes after application;
- abstention leaves the candidate unchanged and is auditable;
- reruns are reproducible from content-addressed inputs;
- reports keep `SCIENCE_APPROVED=NO` and `SUBMISSION_ALLOWED=NO` unless a separate human workflow authorizes otherwise.

PXD061287 is a smoke test, not sufficient generic evidence, because its condition is guessable from sample-ID prefixes.

The executable multi-accession check is:

```sh
python3 tools/check_sdrf_agent_release_gate.py
```

It requires at least two generated accessions and rejects any case with a failed
local validation, hard validation errors, unmeasured or nonzero unsupported edits,
incomplete row linkage, duplicate join keys, unresolved blocking findings, or an
exposed reference. A passing evaluation gate still reports
`SCIENCE_APPROVED=false` and `SUBMISSION_ALLOWED=false`.

## Evaluation rule

Frozen GT/reference annotations may score model outputs after a run. They may
not be placed in prompts, used as accession allow-lists, or supplied as SDRF
field evidence.
