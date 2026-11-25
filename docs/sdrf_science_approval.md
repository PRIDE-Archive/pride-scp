# SDRF science approval and submission gate

Structural validity is not scientific approval. An agent run may produce a locally
valid SDRF while still remaining `SCIENCE_APPROVED=NO` and
`SUBMISSION_ALLOWED=NO`.

This repository supports two release policies:

- `human_review`: the explicit approval manifest below, with a named reviewer.
- `automated_ci`: the upstream validator is the approval authority. Use
  `tools/check_sdrf_automated_ci_gate.py` with the same `parse_sdrf` command used
  by `sdrf-annotated-datasets`. A zero exit status, unique RAW rows, and a
  pinned evidence manifest produce `machine_approved`, `science_approved`, and
  `submission_allowed` as `true` in the gate report. Pass `--raw-inventory` when
  exact inventory closure is required.

The automated policy does not compare against a hidden SDRF reference. It permits
warnings and `not available` values when upstream CI accepts them. Hidden reference
comparison remains evaluation-only.

Example:

```bash
python tools/check_sdrf_automated_ci_gate.py \
  PXD008012.sdrf.tsv evidence/PXD008012.evidence.json \
  --validator parse_sdrf \
  --validator-arg validate-sdrf \
  --validator-arg=--sdrf_file \
  --validator-arg='{candidate}' \
  --validator-arg=--use_ols_cache_only \
  --output PXD008012.automated-ci.json
```

The launcher can use the reusable wrapper after generation:

```bash
tools/run_sdrf_automated_ci_gate.sh \
  output/sdrf/PXD008012.sdrf.tsv \
  output/evidence/PXD008012.evidence.json \
  output
```

It writes `output/automated-ci.json` and replaces `output/SAFETY_FLAGS.txt` with
flags derived from the real validator result. Pass a fourth argument for the RAW
inventory when the package has one.

For Codon, use the container adapter so the host launcher can reach the
validator bundled in the job image:

```bash
VALIDATOR=tools/run_sdrf_container_validator.sh \
SDRF_VALIDATOR_SIF=/path/to/pride-scp-jcode.sif \
tools/run_sdrf_automated_ci_gate.sh ...
```

## Review sequence

1. Generate a comparison with `tools/compare_sdrf_reference.py` when an evaluation
   reference is available. The reference is evaluation-only and must remain hidden
   from the agent.
2. Build the field review packet:

   ```bash
   python tools/build_sdrf_field_review.py comparison.json \
     --accession PXD008012 \
     --candidate PXD008012.sdrf.tsv \
     --reference evaluation-reference.sdrf.tsv \
     --output PXD008012.field-review.json
   ```

3. Review each field against public evidence. Narrative publication evidence can
   support study-level facts, but row-level values need a source-to-RAW mapping.
   Record the evidence-manifest SHA and reviewer decision.
4. Run the SDRF validator and record zero validation errors, unsupported edits,
   candidate-only rows, and duplicate join keys.
5. Create a tab-separated approval manifest with one row per accession. Required
   columns are:

   ```text
   accession
   candidate_path
   candidate_sha256
   review_status
   science_approved
   submission_allowed
   reviewer
   reviewed_at
   evidence_reviewed
   evidence_manifest_path
   evidence_manifest_sha256
   validation_errors
   unsupported_edits
   candidate_only_rows
   duplicate_join_keys
   ```

6. Check the explicit approval manifest before freezing a release:

   ```bash
   python tools/check_sdrf_approval_manifest.py approval.tsv
   ```

   This command passes only when a reviewer explicitly records approval and all
   mechanical checks are zero. It never changes an SDRF or infers approval.
7. Only after that check passes should the existing exact-hash release freezer and
   upstream PR workflow be used.

## V24 PXD008012 status

The V24 candidate has 141 matched rows and zero local validation errors. The
field-review packet records 4,112 evaluation mismatches across 32 shared fields.
The largest review targets are disease, phenotype, cell line, material type,
individual, enrichment process, biological replicate, and technical processing
fields. The candidate remains fail-closed until those values have evidence-backed
review and an explicit reviewer approval manifest.
