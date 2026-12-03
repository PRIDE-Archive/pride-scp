# PXD029320 author-table recovery, 2026-12-03

## Executed changes

Native evidence extraction previously retained only the head and tail of long
project protocols. Commit `c86f14f` retains bounded middle continuations too, fixes
UTF-8 byte-budget overflow, and tests normalization, budget, and tail priority.
Its library suite passed with 418 tests and one ignored test.

`tools/recover_reticle_author_rows.py` fetches the small RETICLE author mapping
tables at immutable revision `80bfd8e337725b6e22779d060a330c92ccd37e0c`.
Every downloaded table is checked against its Git blob ID. The extractor joins
`results/scMS/*/meta.txt` to the corresponding `data/*/file_sample_mapping.txt`
using exact RAW identity, plate, and sample. It rejects unmatched RAWs, ambiguous
joins, duplicate reporters, invalid wells, conflicting concrete metadata, and
non-cell reporter channels assigned a cell well. It never derives biology from
RAW filename tokens or invents replicate numbering.

This is a project-specific recovery pre-step. Its output is supplied to the
native agent through `--resolved-sdrf-dir`. It does not add general automatic
internet discovery to the native CLI.

The optional deposited project JSON is phrase-checked before applying preparation
fields, and only exact well-mapped rows receive single-cell status, one cell per
well, FACS, and trypsin. Unknown reporter roles remain unknown. Reporter labels
use canonical PRIDE identifiers accepted by the pinned validator, with TMTpro
chemistry retained separately in the extracted observations.

## Reproduction

```sh
python3 -m unittest discover -s tests -p test_reticle_author_rows.py -v
python3 tools/recover_reticle_author_rows.py --fetch \
  --source-root work/pxd029320_recovery_20261203/refetched-author-sources \
  --source-tree work/pxd029320_recovery_20261203/refetched-author-tree.json \
  --candidate work/pxd029320_recovery_20261203/PXD029320.v177-baseline.sdrf.tsv \
  --project-json work/codex_curation_batch_v1/workspaces/PXD029320/inputs/snapshot_refresh/projects/PXD029320.json \
  --output-dir work/pxd029320_recovery_20261203/final-recovered
```

All 13 network-free extractor tests passed. Automatic pinned-source fetching and
full recovery were also executed successfully against real author tables.

## Observed results and limitations

- Input: 97 RAW rows from the actual v177 candidate.
- Exact mappings: 58 RAWs, 928 reporter observations, 812 distinct plate/well IDs.
- Output: 967 provisional rows, retaining all 97 RAW identities.
- 39 RAWs remain unexpanded, and 116 reporter observations lack cell wells.
- Biological replicate numbering is not established by a plate/well identity.
  Technical replicate and fraction semantics are also not established by these
  tables. Existing baseline values for untouched fields are not newly verified.
- No submission-ready claim is made. The summary explicitly records
  `submission_ready: false`.

The candidate was staged separately at
`/nfs/research/juan/singj/PXD029320_AUTHOR_RECOVERY_20261203_v181/recovered/PXD029320.sdrf.tsv`.
The pinned `parse_sdrf validate-sdrf` single-cell validator ran with full cached
ontologies and without skipping ontology checks. Home quota initially blocked
ontology initialization. Redirecting HOME and XDG_CACHE_HOME to the isolated
project package fixed that infrastructure issue without deleting user data.

After canonical reporter-label correction, validation still fails on biological
replicate values and missing cleavage/cell identifiers in unresolved rows. It
reports no reporter-label ontology errors. Detailed output is retained in
`validation/recovered-canonical.stdout` and `.stderr` in the package.
This is evidence recovery, not a passing accession or an updated 23-project score.

## Native agent integration

The first native run used commit `c86f14f`, binary SHA256
`46348c5ac80f5c6e7003625f2e700ff060ed1714e0ac4ae4e74183b9fc3ccf6a`,
and Slurm job `47916593`. It completed in 4m12s of agent execution. The process
succeeded, but the draft did not pass validation: six reported issues concern
biological replicate values and unresolved cell identifiers, including repeated
validator modes. All 967 rows and all 97 RAW identities survived compilation.
An exact comparison of RAW, reporter, source name, and cell identifier confirms
that all 812 recovered cell mappings were preserved.

That execution exposed another native ingestion defect: source-row excerpts
filled the evidence budget before project protocols were added. Commit `ea9d009`
reserves a quarter of the pre-project evidence packet for project metadata,
without truncating full source-table reads. Its 967-row/long-Unicode-protocol
regression verifies both source mappings and middle protocol retention under
item and byte limits. The complete native suite passed with 419 tests and one
ignored test. The second targeted run, Slurm `47929933`, completed with the same
six validation issues. It recovered project evidence, but alphabetically earlier
CV bookkeeping exhausted the item cap after only the protocol head was retained.
Commit `f574717` prioritizes the preparation protocol ahead of these leaves.
The regression now includes 50 CV objects before the protocol, and the complete
native suite again passed: 419 tests, one ignored.

Protocol-priority targeted run `47936247` uses commit `f574717`, with the debug-profile
acceptance binary SHA256
`ddc119a6cda1d562d5644de548bb90541b34153588fe63240065b809c359be8a`.
Real evidence-packet assertions passed: 128 initial items, 51,790 UTF-8 bytes,
67 source-row excerpts, 40 project items, and two protocol continuations.
Both trypsin preparation and diluted-standard methods are now present. Dynamically
read agent context is separate from the bounded initial evidence packet.
Run `47936247` completed with 967 rows, 97 RAWs and all 812 exact recovered
RAW/reporter/source/cell identities preserved. It still failed validation with
six reports, so no passing accession or new full-run pass count is claimed.

## Additional source-safety defect exposed by output auditing

The recovered input explicitly retains unknown biological replicates for the
812 mapped cells. Comparing actual native outputs exposed an older compiler
fallback that replaced those unknowns with trailing source-name numbers: for
example `plate3_M5` became biological replicate `5`. These are well coordinates,
not source-backed replicate definitions. The inference appeared in both audited
native outputs. The agent itself recorded biological replicate
semantics as unresolved, so this was deterministic compiler behavior, not a
supported agent decision. Existing concrete source replicate values must remain
untouched, and missing definitions must remain unresolved.
Commit `e1733b1` removes this biological-replicate fallback for imported SDRFs.
Regressions preserve unknowns for `plate3_M5` and `plate3_E21`, while retaining
explicit source replicate values. The full suite passed: 420 tests, one ignored.
The technical-replicate and fraction fallbacks are unchanged by this narrow fix.

The native compiler also filled trypsin values in previously unresolved rows.
The preservation check is not an endorsement of those additional assignments:
only the 812 well-scoped preparation claims have been verified here. Unresolved
reporter/standard roles and replicate semantics still need source closure.

## Final source-safety acceptance

Slurm job `47947923` ran commit `e1733b1` in the isolated package
`/nfs/research/juan/singj/PXD029320_AUTHOR_RECOVERY_20261203_v184`.
The debug-profile acceptance binary SHA256 was
`36f4a2b602651db92fa61832ba8a57a03533cf639595e563ea9f6432f2831e2f`.
The real native run and subsequent assertion/download task completed successfully.
This means the execution and preservation checks passed, not that the SDRF passed.

Observed native output:

- 967 rows and all 97 input RAW identities preserved.
- All 812 exact RAW/reporter/source/cell mappings preserved.
- All 812 source-unknown biological replicates remain `not available`, with no
  well-number substitution. The other 155 baseline values remain `not applicable`.
- Initial evidence packet: 128 items and 51,790 UTF-8 bytes, with the preparation
  protocol continuations retained and both trypsin and diluted-standard methods.
- 155 rows still lack cell identifiers.
- Validation failed with eight reports: four `external_validator_biological_replicate`,
  two `external_validator_cell_identifier`, and two `external_validator_failure`
  reports from the unresolved cell-identifier pattern checks.

The increase from six to eight reports is the expected exposure of unresolved
biological replicates after removing fabricated values. It is not a passing
result and must not be hidden by restoring unsafe inference. Defining biological
replicates and resolving reporter/standard roles and identifiers remains necessary.
The 116 reporter observations without wells and 39 unexpanded RAW rows must not
be relabeled as single cells merely to satisfy the single-cell validator.

Acceptance details are saved as `validation/native-v184-acceptance.json` in the
remote package and `work/pxd029320_recovery_20261203/native-v184-acceptance.json`
locally. Full native artifacts are retained in the remote `output-agent` and local
`work/pxd029320_recovery_20261203/native-v184` directories. Final local checks passed:
420 Rust library tests, one ignored test, 13 extractor tests, formatting, and diff
checks. No fresh full-23-project pass count is claimed.
