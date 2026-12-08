# Data contracts

Generated runtime state lives under `data/` or `work/` and is intentionally not
tracked by Git.

## PRIDE snapshot

```text
data/snapshot/
  accessions.txt
  project_pages/
  projects/PXD....json
  files/PXD....json
  sdrf/PXD....sdrf.tsv
  errors/
  snapshot_summary.json
```

The repository/API SDRF cache is raw source state. A cache file existing does
not imply that it contains usable SDRF rows.

## Registry supplement

```text
data/snapshot/registry/
  pages/
  projects/
  accessions.txt
  registry_accessions.tsv
  registry_summary.json
```

Records preserve hosting repository, PXD aliases, and native accessions.

## Discovery

Typical discovery output:

```text
data/discovery*/
  candidates.tsv
  candidates.jsonl
  project_discovery_audit.tsv
  discovery_summary.json
```

Candidate JSONL contains the source evidence that triggered retention.

## Python bridge

`export-python` writes a stable bridge such as:

```text
data/python_bridge/
  candidate_accessions.txt
  candidate_manifest.tsv
  semantic_candidates.jsonl
```

## SDRF source resolution

```text
data/sdrf_sources/
  cache/PXD.../
  resolved/PXD....sdrf.tsv
  audit/PXD....sdrf_source_audit.json
  sdrf_source_resolution.tsv
  sdrf_source_resolution_summary.json
```

Each selected source records source kind, URL, local path, usability status,
and deterministic content fingerprint.

## SDRF deterministic audit

```text
data/sdrf_audit/
  sdrf_audit_results.tsv
  sdrf_audit_summary.json
  review/PXD....sdrf.review.tsv
```

Important audit dimensions include structural validity, relation mode, missing
metadata, and repository-linkage status.

## SDRF agent

```text
<output>/
  sdrf/PXD....sdrf.tsv                    final SDRF
  evidence/PXD....evidence.json           evidence bundle (input to sdrf-late-pass)
  review/PXD....sdrf.review.tsv           per-field review table
  audit/PXD....scientific_agent.json      agent turns, tool actions, validator cycles
  workspaces/PXD.../                      agent working files
  scientific_agent_results.tsv
  scientific_agent_summary.json
```

## Reference/GT data

Frozen reference collections are evaluation-only. Keep them outside the
production data flow and out of Git. Evaluation scripts may compare generated
outputs with those files after production inference is complete.
