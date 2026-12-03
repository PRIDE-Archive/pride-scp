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
