# Architecture

PRIDE-SCP is a source-grounded discovery and SDRF annotation system for public
mass-spectrometry single-cell proteomics datasets. The implementation separates
high-volume deterministic repository work from bounded semantic interpretation.

## Design invariants

1. **Discovery is recall-first.** A weak or missing publication, sparse
   repository metadata, or an uncertain model decision must not silently remove
   a repository candidate.
2. **Ground truth is never a production lookup.** Frozen reference/GT datasets
   are only for post-hoc evaluation.
3. **Source identity and biological interpretation are separate.** Repository
   aliases, mirrors, and secondary accessions are normalized before biological
   curation.
4. **LLMs propose facts; deterministic code owns acceptance and serialization.**
   Unsupported values remain unresolved.
5. **Existing curated SDRFs are preserved.** Reconstruction is only used when a
   usable source SDRF does not exist.

## Repository acquisition

### PRIDE primary snapshot

`pride-scp snapshot` materializes the primary PRIDE project universe into a
resumable local cache containing project JSON, file manifests, repository SDRF
responses, and retrieval errors.

### ProteomeCentral / PROXI identity registry

`pride-scp registry-snapshot` supplements repository identity with PXD aliases,
native accessions, and hosting-repository provenance. This layer is identity
plumbing; it does not decide SCP inclusion.

## Discovery

`pride-scp discover` scans normalized repository/project evidence using
configuration in `config/discovery_terms.json`. Candidate scoring is
Deterministic and keeps source evidence for later review.

Source scopes keep production and research tasks explicit:

- `pride-primary` — primary PRIDE production catalogue lane;
- `registry-supplement` — PXD aliases not represented by primary PRIDE;
- `all` — union for cross-repository research/audit workflows.

`export-python` writes stable TSV/JSONL contracts for downstream
Python stages.

## Publication and semantic layer

Python stages (`python/stages/01..04`) fetch publication records, download
PDFs, resolve full text and optionally run per-publication model annotations.
Their manifest and annotation files are inputs to the SDRF agent.

## SDRF architecture

The SDRF workflow is intentionally separate from dataset-discovery membership.
A known dataset can have a high-quality SDRF, a weak repository SDRF, a
header-only API response, or no usable SDRF at all.

### Source resolution

`pride-scp sdrf-resolve` selects the highest-trust usable source and stores a
provenance-labelled local copy. Current precedence is:

1. BigBio community-curated SDRF;
2. repository-submitted SDRF;
3. usable local repository/API SDRF.

A file must parse and contain mapped `comment[data file]` rows to be considered
usable. Header-only API responses are recorded but not selected.

### Deterministic audit

`pride-scp sdrf-audit` checks resolved SDRFs without invoking Ollama. It reports:

- structural/schema validity;
- single-cell relation mode;
- missing target metadata;
- repository-file linkage coverage;
- enrichment priority.

Repository linkage is diagnostic and is not allowed to masquerade as SDRF
schema validity.

### Scientific agent

`pride-scp sdrf-agent` reconstructs the study design before it compiles rows:

```text
repository files + publications + depositor tables + archive listings
    -> evidence bundle with stable evidence IDs
    -> agent turns (Ollama) that propose design facts with evidence IDs
    -> deterministic checks of every proposal against the evidence
    -> deterministic row compilation and late row passes
    -> external parse_sdrf validation, with bounded repair cycles
```

A usable resolved SDRF is preserved and only evidence-supported gaps are filled.
The generator does not invent TMT channel assignments or cell identities.
Library fractions, bulk and digest controls, and multi-cell wells are separated
from single cells by deterministic late passes (`sdrf-late-pass` reruns them).
See [`sdrf_agent.md`](sdrf_agent.md).

## Trust boundaries

### Deterministic authority

Rust owns:

- repository enumeration and caching;
- identity normalization;
- candidate membership/scoring;
- evidence IDs and provenance checks;
- source precedence;
- SDRF row preservation and serialization;
- structural validation;
- resumability.

### Model authority

LLMs may:

- interpret bounded source passages;
- propose normalized biological/method metadata;
- identify likely experimental roles when supported by cited evidence.

LLMs may not:

- add a production accession because it appears in GT;
- serialize final SDRF rows;
- invent sample/channel mappings;
- convert missing evidence into certainty;
- override deterministic provenance checks.

## Evaluation boundary

Evaluation consumes already-generated production outputs and compares them to
frozen reference data. Reference data should remain outside Git and outside the
production runtime data flow.
