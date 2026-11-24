# De novo SDRF benchmark path

The de novo lane uses the maintained scientific-agent path. It does not use the
legacy v99 one-cell editor or its one-edit audit.

## Contract

1. Stage a candidate SDRF that preserves file identity (`source name` and
   `comment[data file]`; `comment[file uri]` is preserved when present) and sets all other
   cells to `not available`.
2. Put that candidate in a `resolved_sdrf_dir` as `{PXD}.sdrf.tsv`.
3. Pass the PRIDE project/file snapshots and bounded evidence sources to
   `pride-scp sdrf-agent`.
4. Let the model return typed workspace commands. Rust reduces those commands,
   projects supported branch/row claims, writes the TSV, and validates it.
5. Compare the resulting TSV with the hidden deposited reference only after the
   run.

The model never writes a replacement TSV. Multiple supported edits are allowed
because the Rust workspace agent applies a sequence of typed claims and branches,
not raw text patches. Missing evidence remains unresolved or routes to review.

An identity-only skeleton is not treated as an existing deposited SDRF. When it is
supplied through `resolved_sdrf_dir`, Rust uses it only as visible row identity input
while still excluding any snapshot SDRF from the evidence packet. The merge path
preserves protected `source name` and `comment[data file]` values, does not infer a
single-cell relation from one-file-per-row cardinality, and does not add single-cell-only
columns or a forced single-cell template to an identity-only skeleton.

## Reference invocation

```sh
pride-scp sdrf-agent \
  --accession PXD061287 \
  --snapshot work/codex_curation_batch_v1/workspaces/PXD061287/inputs/snapshot_refresh \
  --resolved-sdrf-dir <staged-candidate-dir> \
  --manuscript-text PRIDE_SCP_V99_STEP2_PXD061287_20261117/source/PXD061287_condition_mask/metadata_PRIDE.csv \
  --output <run-output-dir> \
  --model qwen3.6:27b-t02 \
  --max-agent-turns 12 \
  --max-tool-actions 20 \
  --max-validator-cycles 3
```

The deposited reference must stay outside the staged candidate, evidence packet,
and model-visible output tree. The benchmark scorer reads it only after the run.

## Second-accession smoke case

`PXD020586` is staged from the locally validated SDRF artifact at
`work/full105_candidate_stage_v2/PXD020586/PXD020586.sdrf.tsv`. The staged
candidate contains 4,050 rows and preserves only `source name`,
`comment[data file]`, and `comment[file uri]`. The model-visible inputs are the
PRIDE project/file snapshots plus publication-backed evidence.

This is a fail-closed smoke case, not a positive release gate. Codon job
`42001706` completed in 4m48s with `evidence_exhausted`, `locally_valid=false`,
10,290 validation errors, and 4,050/4,050 reference rows matched. The generated
candidate had 15 extra repository-control rows and unresolved multiplex
branch/channel-to-RAW mapping. A safe run may therefore produce a partial
scaffold or abstain. It must not infer row identities from filename order or
unresolved channel layout.

The comparison tool pairs repeated `comment[data file]` keys by occurrence, so
valid multiplexed SDRFs are scored without treating duplicate raw files as an
error.

This is an evaluation path, not a science or submission approval path:
`SCIENCE_APPROVED=NO` and `SUBMISSION_ALLOWED=NO`.

## BigBio gate candidates

The current `bigbio/sdrf-annotated-datasets` checkout was retrieved at commit
`ed9f745e50c3cb58357fff36244df0d163d15f72`. Its gold-standard list identifies
`PXD008012` as a small smoke dataset and `PXD000136` as a complete plant-proteomics
dataset.

`PXD008012` was run blind on Codon job `42012617` using the repository SDRF as a
post-run-only reference. The agent stopped at `evidence_exhausted`, produced 143 rows
for 141 reference rows, and had 2,115 shared-cell mismatches. It is not a positive gate.

`PXD000136` was selected as the narrower follow-up candidate because its BigBio SDRF has
144 rows and the local PRIDE snapshot has exactly 144 RAW files. Its SDRF has no
`comment[file uri]`, so the stager now preserves `source name` and `comment[data file]`
while treating the URI column as optional. Codon job `42034581` completed with
`evidence_exhausted` after 6 turns, 3 tool actions, and 576 validation errors. The
recovered blind comparison matched all 144 join keys with no extra rows, but found 2,160
cell mismatches and 8 candidate-only columns. The candidate is fail-closed and is not a
positive gate.

The patched rerun used package
`PRIDE_SCP_DENOVO_PXD000136_BIGBIO_ED9F745E_V4_FIX1` and Codon job `42128611`.
It preserved all 144 row/file links and removed the prior `run_000N` source-name
substitution and forced single-cell columns/template. The run still stopped
fail-closed with 288 validation errors and `locally_valid=false`. Blind comparison
found 4,464 shared-cell mismatches and only `comment[file uri]` as a candidate-only
column. The raw mismatch count is not directly comparable with job `42034581` because
V4 retained the full masked skeleton header, whereas V3 omitted many reference-only
columns. The meaningful regression changes were source identity preservation and a
validation-error reduction from 576 to 288. This remains not a positive gate.

A follow-up code-only fix now fills a deterministic project-level instrument for a
fully masked identity skeleton. It is covered by the Rust test suite but has not yet
had a second GPU rerun.
